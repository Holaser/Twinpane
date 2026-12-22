//! Everything the app does with profiles, independent of any UI.
//!
//! A profile = one Desktop data folder (its own sign-in). Its claude-code-sessions folder
//! is a junction to the main Desktop's, so every window lists the same contexts; records
//! are filed per account, so accounts never mix.
//!
//! Where a profile lives matters. The Store version of Desktop runs with file-system
//! redirection for AppData: through a junction in a folder there it can read and overwrite
//! records but not create new files ("EEXIST"), and it saves every record by creating a
//! temp file first. A profile under AppData therefore never saves anything it does. Profile
//! folders belong outside AppData; `relocate` moves the ones made by earlier versions.
use std::cell::RefCell;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use super::desktop_locator::{self, DesktopInstall, Roots, account_of, find_main_data_dir};
use super::fs_link::{create_junction, final_path, is_reparse_point, junction_target, move_dir, remove_junction, remove_tree_no_follow};
use super::paths::{env_dir, is_within, name_of, normalize, same_path};
use super::process_monitor::{DesktopProcess, WindowDir, list_desktop_processes};
use super::profile_store::{Profile, ProfileStore, is_profile_id};
use super::text::clean;
use super::time::now_ms;
use super::transfer::locks::OpenWindow;
use super::{launcher, log};

pub const SESSIONS: &str = "claude-code-sessions";
pub const PALETTE: [&str; 8] = ["#D97757", "#4F8EF7", "#3DBE8B", "#B07CF2", "#F2B53A", "#E5577B", "#38B6C9", "#8C9AA8"];

type ListProcesses = Box<dyn Fn() -> Result<Vec<DesktopProcess>, String> + Send>;
type FindInstall = Box<dyn Fn() -> Option<DesktopInstall> + Send>;
type Launch = Box<dyn Fn(&DesktopInstall, Option<&Path>) -> Result<(), String> + Send>;

pub struct ServiceEnv {
    pub roots: Roots,
    /// The user's home folder; never deletable, never a profile.
    pub home: PathBuf,
    /// New profile folders are created here.
    pub profiles_root: PathBuf,
    /// Where earlier versions created them.
    pub old_profiles_root: PathBuf,
    pub list_processes: ListProcesses,
    pub find_install: FindInstall,
    pub launch: Launch,
}

impl ServiceEnv {
    pub fn real(app_dir: &Path) -> Option<ServiceEnv> {
        let home = env_dir("USERPROFILE")?;
        Some(ServiceEnv {
            roots: Roots::real()?,
            profiles_root: home.join("ClaudeProfiller").join("profiller"),
            old_profiles_root: app_dir.join("profiller"),
            home,
            list_processes: Box::new(list_desktop_processes),
            find_install: Box::new(desktop_locator::find_install),
            launch: Box::new(|app, dir| launcher::launch_desktop(app, dir, None)),
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LinkState {
    /// Junction to the main session list.
    Ok,
    /// Not set up yet (set up automatically on open).
    Missing,
    /// The window was opened before linking and made its own list.
    OwnFolder,
    /// A junction pointing elsewhere.
    WrongTarget,
    /// Main Desktop data folder not found.
    NoMain,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ProfileView {
    /// Empty for the main Desktop.
    pub id: String,
    pub name: String,
    pub color: String,
    pub data_dir: PathBuf,
    pub is_main: bool,
    pub running: bool,
    pub folder_missing: bool,
    /// Empty until signed in.
    pub account_id: String,
    /// Nickname, or "Hesap 1a2b3c4d".
    pub account_label: String,
    pub link: LinkState,
    /// Lives where Desktop can't save its records; see the module notes.
    pub needs_move: bool,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Snapshot {
    pub install_found: bool,
    pub main_dir: Option<PathBuf>,
    /// Main first.
    pub profiles: Vec<ProfileView>,
    /// Labels of accounts open in two or more windows.
    pub duplicate_accounts: Vec<String>,
    /// Open windows whose folder isn't listed.
    pub unknown_running: Vec<PathBuf>,
    /// Some Desktop process couldn't be examined: treat everything as possibly open.
    pub unreadable: bool,
}

/// (message for the user, profile id)
pub type OpResult = Result<(String, String), String>;

pub struct ProfileService {
    pub store: ProfileStore,
    env: ServiceEnv,
    install: RefCell<Option<DesktopInstall>>,
}

impl Snapshot {
    /// Every open window with the account it uses; an unidentifiable one has no account and
    /// so blocks every write.
    pub fn open_windows(&self) -> Vec<OpenWindow> {
        let w = |name: &str, account_id: &str| OpenWindow { name: name.into(), account_id: account_id.into() };
        let mut out: Vec<OpenWindow> = self.profiles.iter().filter(|v| v.running).map(|v| w(&v.name, &v.account_id)).collect();
        out.extend(self.unknown_running.iter().map(|d| w(&name_of(d), &account_of(d))));
        if self.unreadable {
            out.push(w("Claude", ""));
        }
        out
    }
}

impl ProfileService {
    pub fn new(store: ProfileStore, env: ServiceEnv) -> Self {
        ProfileService { store, env, install: RefCell::new(None) }
    }

    fn install(&self, refresh: bool) -> Option<DesktopInstall> {
        let mut known = self.install.borrow_mut();
        if refresh || known.is_none() {
            *known = (self.env.find_install)();
        }
        known.clone()
    }

    pub fn main_dir(&self) -> Option<PathBuf> {
        find_main_data_dir(&self.env.roots)
    }

    pub fn account_label(&self, account: &str) -> String {
        match self.store.account_name(account) {
            _ if account.is_empty() => String::new(),
            "" => format!("Hesap {}", account.chars().take(8).collect::<String>()),
            n => n.to_string(),
        }
    }

    fn virtualized(&self, dir: &Path) -> bool {
        // Only the Store version is redirected. Unknown install: assume it is.
        !matches!(*self.install.borrow(), Some(DesktopInstall::Classic { .. }))
            && [&self.env.roots.local_app_data, &self.env.roots.app_data].iter().any(|r| is_within(dir, r))
    }

    fn link_state(&self, dir: &Path, main: Option<&Path>) -> LinkState {
        let Some(main) = main else { return LinkState::NoMain };
        let link = dir.join(SESSIONS);
        match junction_target(&link) {
            Some(t) if same_path(&t, &main.join(SESSIONS)) => LinkState::Ok,
            Some(_) => LinkState::WrongTarget,
            None if std::fs::symlink_metadata(&link).is_ok() => LinkState::OwnFolder,
            None => LinkState::Missing,
        }
    }

    /// Err when the window is open, or when that can't be ruled out.
    fn require_closed(&self, p: &Profile, why: &str) -> Result<(), String> {
        let procs = (self.env.list_processes)().map_err(|e| format!("Açık pencereler okunamadı ({e}); güvenlik için işlem yapılmadı."))?;
        if procs.iter().any(|x| x.dir == WindowDir::Unknown) {
            return Err("Açık bir Claude penceresinin hangi profile ait olduğu anlaşılamadı; güvenlik için işlem yapılmadı. Claude pencerelerini kapatıp tekrar dene.".into());
        }
        if is_running(&p.data_dir, &procs, self.main_dir().as_deref()) {
            return Err(format!("“{}” penceresi açık. {why} Pencereyi tamamen kapat (tepsideki simgesinden Quit), sonra tekrar dene.", p.name));
        }
        Ok(())
    }

    fn ensure_link(&self, p: &Profile) -> Result<(), String> {
        let main = self.main_dir();
        let st = self.link_state(&p.data_dir, main.as_deref());
        let main = match (st, main) {
            (LinkState::Ok, _) => return Ok(()),
            (LinkState::NoMain, _) | (_, None) => return Err(NO_MAIN.into()),
            (_, Some(m)) => m,
        };
        self.require_closed(p, "Açıkken bağlam listesi bağlanamaz.")?;
        // Desktop's main folder may have changed since this one was added; linking the main
        // list to itself would lose it.
        self.reject_protected(&p.data_dir)?;
        if !p.data_dir.is_dir() {
            // Made anew it would open signed out, and hide where the real one went.
            return Err(format!("Profil klasörü bulunamadı: {}", p.data_dir.display()));
        }
        let link = p.data_dir.join(SESSIONS);
        match st {
            LinkState::WrongTarget => remove_junction(&link)?,
            LinkState::OwnFolder => {
                // The window made its own list before linking: keep it aside, never delete.
                let aside = p.data_dir.join(format!("{SESSIONS}.onceki-{}", now_ms()));
                std::fs::rename(&link, &aside).map_err(|e| format!("Pencerenin kendi bağlam listesi kenara alınamadı: {e}"))?;
                log::info(format!("Kenara alındı: {}", aside.display()));
            }
            _ => {}
        }
        create_junction(&link, &main.join(SESSIONS))?;
        log::info(format!("Bağlantı kuruldu: {}", link.display()));
        Ok(())
    }

    fn save(&self) -> Result<(), String> {
        self.store.save().map_err(|e| format!("Ayarlar kaydedilemedi: {e}"))
    }

    /// A move that was cut off between moving the folder and saving where it went: the
    /// folder is at its new place already, only the list still names the old one.
    fn finish_moves(&mut self) {
        let mut found = false;
        for p in self.store.profiles().to_vec() {
            let to = normalize(&self.env.profiles_root.join(&p.id));
            let gone = |d: &Path| std::fs::symlink_metadata(d).is_err();
            if self.app_created(&p) && gone(&p.data_dir) && to.is_dir() && !is_reparse_point(&to) && let Some(x) = self.store.find_mut(&p.id) {
                x.data_dir = to;
                found = true;
                log::info(format!("Yarım kalan taşıma tamamlandı: {}", p.id));
            }
        }
        if found && let Err(e) = self.save() {
            log::error(e);
        }
    }

    /// Once per start: finishes an interrupted move; on the very first run adds the existing
    /// second-window folder from the earlier script version.
    pub fn startup(&mut self) {
        self.finish_moves();
        if self.store.existed() {
            return;
        }
        let legacy = self.env.roots.local_app_data.join("Claude-Ikinci");
        if legacy.is_dir() && self.store.find_by_dir(&legacy).is_none() {
            let _ = self.adopt("İkinci Pencere", &legacy);
        }
        let _ = self.store.save();
    }

    pub fn snapshot(&self) -> Snapshot {
        let install_found = self.install(false).is_some();
        let main = self.main_dir();
        let (procs, mut unreadable) = match (self.env.list_processes)() {
            Ok(p) => (p, false),
            Err(_) => (Vec::new(), true),
        };
        unreadable |= procs.iter().any(|p| p.dir == WindowDir::Unknown);
        let mut s = Snapshot { install_found, main_dir: main.clone(), unreadable, ..Default::default() };

        let view = |id: &str, name: &str, color: &str, dir: &Path, is_main: bool| {
            let account_id = account_of(dir);
            ProfileView {
                id: id.into(),
                name: name.into(),
                color: color.into(),
                data_dir: dir.into(),
                is_main,
                running: is_running(dir, &procs, main.as_deref()),
                folder_missing: !dir.is_dir(),
                account_label: self.account_label(&account_id),
                account_id,
                link: if is_main { LinkState::Ok } else { self.link_state(dir, main.as_deref()) },
                needs_move: !is_main && self.virtualized(dir),
            }
        };
        if let Some(m) = &main {
            s.profiles.push(view("", self.store.main_name(), "#8C9AA8", m, true));
        }
        for p in self.store.profiles() {
            s.profiles.push(view(&p.id, &p.name, &p.color, &p.data_dir, false));
        }

        let mut open: BTreeMap<&str, usize> = BTreeMap::new();
        for v in s.profiles.iter().filter(|v| v.running && !v.account_id.is_empty()) {
            *open.entry(&v.account_id).or_default() += 1;
        }
        s.duplicate_accounts = open.into_iter().filter(|(_, n)| *n > 1).map(|(a, _)| self.account_label(a)).collect();
        for p in &procs {
            let WindowDir::Dir(d) = &p.dir else { continue };
            let listed = main.as_deref().is_some_and(|m| same_path(d, m)) || self.store.find_by_dir(d).is_some();
            if !listed && !s.unknown_running.iter().any(|u| same_path(u, d)) {
                s.unknown_running.push(d.clone());
            }
        }
        s
    }

    pub fn create(&mut self, name: &str, color: &str, open_after: bool) -> OpResult {
        let name = clean_name(name)?;
        if self.main_dir().is_none() {
            return Err(NO_MAIN.into());
        }
        let id = self.store.new_id();
        let dir = normalize(&self.env.profiles_root.join(&id));
        let color = if is_color(color) { color } else { PALETTE[self.store.profiles().len() % PALETTE.len()] };
        let p = Profile { id: id.clone(), name: name.clone(), color: color.into(), data_dir: dir.clone(), created_at: now_ms() };
        std::fs::create_dir_all(&dir).map_err(|e| format!("Profil klasörü oluşturulamadı: {} ({e})", dir.display()))?;
        self.ensure_link(&p)?;
        self.store.add(p);
        self.save()?;
        log::info(format!("Profil oluşturuldu: {id}"));
        if !open_after {
            return Ok((format!("“{name}” profili oluşturuldu."), id));
        }
        self.open(&id)?;
        Ok((format!("“{name}” profili oluşturuldu ve açılıyor. Açılan pencerede bu profil için hesabınla giriş yap."), id))
    }

    pub fn adopt(&mut self, name: &str, dir: &Path) -> OpResult {
        let name = clean_name(name)?;
        let dir = normalize(dir);
        if !dir.is_dir() {
            return Err(format!("Klasör bulunamadı: {}", dir.display()));
        }
        launcher::data_dir_arg(&dir)?;
        if dir.as_os_str().to_string_lossy().starts_with(r"\\") {
            return Err("Ağ üzerindeki bir klasör profil olarak kullanılamaz.".into());
        }
        if self.store.find_by_dir(&dir).is_some() {
            return Err("Bu klasör zaten listede.".into());
        }
        self.reject_protected(&dir)?;
        if !["config.json", "Local State", SESSIONS].iter().any(|f| dir.join(f).exists()) {
            return Err("Bu klasör bir Claude Desktop veri klasörüne benzemiyor.".into());
        }
        let id = self.store.new_id();
        let color = PALETTE[self.store.profiles().len() % PALETTE.len()];
        let p = Profile { id: id.clone(), name: name.clone(), color: color.into(), data_dir: dir, created_at: now_ms() };
        self.store.add(p.clone());
        self.save()?;
        log::info(format!("Klasör listeye eklendi: {id}"));
        let mut msg = format!("“{name}” listeye eklendi.");
        // Linking needs the window closed; if it's open, it gets linked on the next open.
        if self.require_closed(&p, "").is_ok()
            && self.main_dir().is_some()
            && let Err(e) = self.ensure_link(&p)
        {
            msg += &format!(" Bağlam listesi bağlanamadı: {e}");
        }
        Ok((msg, id))
    }

    /// "" = main Desktop. Brings the window to the front if it is already open.
    pub fn open(&mut self, id: &str) -> OpResult {
        let Some(app) = self.install(false) else { return Err("Claude Desktop bulunamadı. Önce Claude Desktop'ı kur.".into()) };
        if id.is_empty() {
            (self.env.launch)(&app, None)?;
            return Ok(("Ana pencere açılıyor.".into(), String::new()));
        }
        self.finish_moves();
        let mut p = self.store.find(id).cloned().ok_or(NOT_FOUND)?;
        let mut moved = false;
        // Not provably closed: just bring it to the front, change nothing.
        if self.require_closed(&p, "").is_ok() {
            if self.virtualized(&p.data_dir) && self.app_created(&p) {
                match self.relocate(id) {
                    Ok(_) => moved = true,
                    Err(e) => log::error(format!("Profil taşınamadı: {e}")),
                }
                // Either way: it may have moved before something later failed.
                p = self.store.find(id).cloned().ok_or(NOT_FOUND)?;
            }
            self.ensure_link(&p)?;
        }
        if (self.env.launch)(&app, Some(&p.data_dir)).is_err() {
            // Desktop may have been updated or reinstalled.
            let app = self.install(true).ok_or("Claude Desktop bulunamadı.")?;
            (self.env.launch)(&app, Some(&p.data_dir))?;
        }
        log::info(format!("Profil açılıyor: {id}"));
        let note = if moved { " Profil klasörü, yaptıklarının kaydedilebilmesi için yeni yerine taşındı." } else { "" };
        Ok((format!("“{}” açılıyor.{note}", p.name), id.into()))
    }

    /// Opens a window that an update closed; Desktop may be installed elsewhere now.
    pub fn reopen(&mut self, id: &str) -> OpResult {
        self.install(true);
        self.open(id)?;
        let name = self.store.find(id).map_or("", |p| &p.name);
        Ok((format!("“{name}”, Claude güncellendiği için kapanmıştı; yeniden açıldı."), id.into()))
    }

    /// Made by this app (as opposed to a folder the user added).
    fn app_created(&self, p: &Profile) -> bool {
        is_profile_id(&p.id)
            && [&self.env.profiles_root, &self.env.old_profiles_root].iter().any(|r| same_path(&p.data_dir, &r.join(&p.id)))
    }

    /// Moves a profile's folder out of AppData so its window can save records again.
    /// A rename on the same drive: all or nothing, sign-in and settings move with it.
    pub fn relocate(&mut self, id: &str) -> OpResult {
        let p = self.store.find(id).cloned().ok_or(NOT_FOUND)?;
        if !self.virtualized(&p.data_dir) {
            return Ok((format!("“{}” zaten doğru yerde.", p.name), id.into()));
        }
        self.require_closed(&p, "Açıkken klasörü taşınamaz.")?;
        if !p.data_dir.is_dir() {
            return Err(format!("Klasör bulunamadı: {}", p.data_dir.display()));
        }
        if is_reparse_point(&p.data_dir) {
            return Err("Profil klasörünün kendisi bir bağlantı; taşınmadı.".into());
        }
        self.reject_protected(&p.data_dir)?;
        let to = normalize(&self.env.profiles_root.join(&p.id));
        if std::fs::symlink_metadata(&to).is_ok() {
            return Err(format!("Yeni yer dolu, taşınmadı: {}", to.display()));
        }
        move_dir(&p.data_dir, &to).map_err(|e| match e.raw_os_error() {
            Some(17) => "Profil klasörü başka bir sürücüde olduğu için taşınamadı.".to_string(),
            Some(5 | 32) => format!("“{}” klasörü hâlâ kullanımda. Pencereyi tamamen kapatıp birkaç saniye sonra tekrar dene.", p.name),
            _ => format!("Profil klasörü taşınamadı: {e}"),
        })?;
        if let Some(x) = self.store.find_mut(id) {
            x.data_dir = to.clone();
        }
        if let Err(e) = self.save() {
            let back = move_dir(&to, &p.data_dir);
            if let (Ok(()), Some(x)) = (&back, self.store.find_mut(id)) {
                x.data_dir = p.data_dir.clone();
            }
            return Err(e);
        }
        log::info(format!("Profil taşındı: {id} -> {}", to.display()));
        let moved = self.store.find(id).cloned().ok_or(NOT_FOUND)?;
        self.ensure_link(&moved)?;
        Ok((format!("“{}” taşındı. Bu pencerede yapılanlar artık kaydedilebilecek.", p.name), id.into()))
    }

    pub fn repair(&mut self, id: &str) -> OpResult {
        let p = self.store.find(id).cloned().ok_or(NOT_FOUND)?;
        self.ensure_link(&p)?;
        Ok((format!("“{}” bağlam listesi bağlı.", p.name), id.into()))
    }

    /// `id` "" = the main window.
    pub fn rename(&mut self, id: &str, name: &str) -> OpResult {
        let name = clean_name(name)?;
        if id.is_empty() {
            self.store.set_main_name(&name);
        } else {
            self.store.find_mut(id).ok_or(NOT_FOUND)?.name = name.clone();
        }
        self.save()?;
        Ok((format!("Profil adı değişti: {name}"), id.into()))
    }

    pub fn set_color(&mut self, id: &str, color: &str) -> OpResult {
        if !is_color(color) {
            return Err("Geçersiz renk.".into());
        }
        self.store.find_mut(id).ok_or(NOT_FOUND)?.color = color.into();
        self.save()?;
        Ok((String::new(), id.into()))
    }

    pub fn set_account_name(&mut self, account: &str, name: &str) -> OpResult {
        if account.is_empty() {
            return Err("Bu pencerede henüz giriş yapılmamış.".into());
        }
        let name = tidy(name);
        self.store.set_account_name(account, &name);
        self.save()?;
        Ok((if name.is_empty() { "Hesap adı kaldırıldı.".into() } else { format!("Hesap adı kaydedildi: {name}") }, String::new()))
    }

    /// The main Desktop's folder, anything containing it or inside it, and the user's own
    /// top-level folders are never a profile: a later "delete the folder" would reach them.
    fn reject_protected(&self, dir: &Path) -> Result<(), String> {
        let refuse = || Err("Bu klasör profil olarak kullanılamaz: ana Desktop'ın ya da Windows'un kendi klasörlerinden biri.".to_string());
        // Both as written and as it really resolves (short names, links on the way).
        for d in [Some(normalize(dir)), final_path(dir)].into_iter().flatten() {
            if let Some(main) = self.main_dir() {
                let real = final_path(&main).unwrap_or_else(|| main.clone());
                if [&main, &real].iter().any(|m| is_within(&d, m) || is_within(m, &d)) {
                    return refuse();
                }
            }
            let r = &self.env.roots;
            let mut whole = vec![self.env.home.clone(), r.local_app_data.clone(), r.app_data.clone()];
            whole.extend([self.env.profiles_root.clone(), self.env.old_profiles_root.clone()]);
            if d.parent().is_none() || whole.iter().any(|w| is_within(w, &d)) {
                return refuse();
            }
            let own = ["Desktop", "Documents", "Downloads", "Pictures", "Music", "Videos", "OneDrive", ".claude"];
            if own.iter().any(|n| same_path(&d, &self.env.home.join(n))) || is_within(&d, &self.env.home.join(".claude")) {
                return refuse();
            }
        }
        Ok(())
    }

    pub fn remove(&mut self, id: &str, delete_folder: bool) -> OpResult {
        let p = self.store.find(id).cloned().ok_or(NOT_FOUND)?;
        self.require_closed(&p, "Açıkken silinemez.")?;
        let mut kept = None;
        if delete_folder && std::fs::symlink_metadata(&p.data_dir).is_ok() {
            self.reject_protected(&p.data_dir)?;
            // A folder the user added is deleted only if it clearly is a Desktop data folder.
            // (Its first two files alone are common to many programs.)
            let ours = !account_of(&p.data_dir).is_empty() || std::fs::symlink_metadata(p.data_dir.join(SESSIONS)).is_ok();
            let looks_like_desktop = ours && p.data_dir.join("config.json").is_file() && p.data_dir.join("Local State").is_file();
            if !self.app_created(&p) && !looks_like_desktop {
                return Err("Bu klasörü uygulama oluşturmadı ve bir Claude veri klasörü olduğu kesin değil; silinmedi. “Yalnızca listeden kaldır”ı kullanabilirsin.".into());
            }
            kept = self.keep_own_lists(&p)?;
            // Unlink first: the shared session list must never be reached by the delete.
            let link = p.data_dir.join(SESSIONS);
            if junction_target(&link).is_some() {
                remove_junction(&link).map_err(|e| format!("Bağlantı kaldırılamadı, hiçbir şey silinmedi: {e}"))?;
            }
            remove_tree_no_follow(&p.data_dir).map_err(|e| format!("Profil klasörü tamamen silinemedi: {e}"))?;
        }
        self.store.remove(id);
        self.save()?;
        log::info(format!("Profil kaldırıldı: {id} (klasör silindi: {delete_folder})"));
        let msg = match kept {
            Some(to) => format!("“{}” ve girişi silindi. İçindeki, başka yerde olmayan bağlam kayıtları burada saklandı: {}", p.name, to.display()),
            None if delete_folder => format!("“{}” ve girişi silindi.", p.name),
            None => format!("“{}” listeden kaldırıldı; klasörü duruyor.", p.name),
        };
        Ok((msg, String::new()))
    }

    /// Session lists that are really in the profile's folder (made before it was linked, or
    /// set aside by `ensure_link`) exist nowhere else: moved out before the folder is deleted.
    fn keep_own_lists(&self, p: &Profile) -> Result<Option<PathBuf>, String> {
        let fail = |e: std::io::Error| format!("Profilin kendi bağlam kayıtları saklanamadı, hiçbir şey silinmedi: {e}");
        let own: Vec<_> = std::fs::read_dir(&p.data_dir)
            .map_err(fail)?
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().starts_with(SESSIONS))
            .filter(|e| e.path().is_dir() && !is_reparse_point(&e.path()) && has_files(&e.path(), 4))
            .collect();
        if own.is_empty() {
            return Ok(None);
        }
        let to = self.env.profiles_root.with_file_name("saklanan-baglamlar").join(format!("{}-{}", p.id, now_ms()));
        for e in own {
            move_dir(&e.path(), &to.join(e.file_name())).map_err(fail)?;
        }
        log::info(format!("Profilin kendi bağlam kayıtları saklandı: {}", p.id));
        Ok(Some(to))
    }
}

/// Whether there is any file in `dir`, up to `depth` folders down; links are not entered.
fn has_files(dir: &Path, depth: usize) -> bool {
    std::fs::read_dir(dir).into_iter().flatten().flatten().any(|e| {
        let folder = e.path().is_dir();
        !folder || depth > 0 && !is_reparse_point(&e.path()) && has_files(&e.path(), depth - 1)
    })
}

const NO_MAIN: &str = "Ana Claude Desktop klasörü bulunamadı. Desktop'ta giriş yapıp Code bölümünde bir oturum başlat, sonra tekrar dene.";
const NOT_FOUND: &str = "Profil bulunamadı.";

fn is_running(dir: &Path, procs: &[DesktopProcess], main: Option<&Path>) -> bool {
    procs.iter().any(|p| match &p.dir {
        WindowDir::Dir(d) => same_path(d, dir),
        WindowDir::Main => main.is_some_and(|m| same_path(m, dir)),
        WindowDir::Unknown => false, // reported separately
    })
}

/// Trimmed, single line, at most 60 characters.
pub fn tidy(s: &str) -> String {
    clean(s, 60)
}

fn clean_name(s: &str) -> Result<String, String> {
    let n = tidy(s);
    if n.is_empty() { Err("Profil adı boş olamaz.".into()) } else { Ok(n) }
}

pub fn is_color(s: &str) -> bool {
    s.len() == 7 && s.starts_with('#') && s[1..].bytes().all(|c| c.is_ascii_hexdigit())
}

