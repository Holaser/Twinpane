//! Profile operations on a fake machine: a main Desktop folder, a process list we control,
//! a launcher that records calls.
mod common;
use claude_profiller::core::desktop_locator::{DesktopInstall, Roots};
use claude_profiller::core::fs_link::{create_junction, junction_target};
use claude_profiller::core::paths::same_path;
use claude_profiller::core::process_monitor::{DesktopProcess, WindowDir};
use claude_profiller::core::profile_service::{LinkState, ProfileService, SESSIONS, ServiceEnv};
use claude_profiller::core::profile_store::{Profile, ProfileStore};
use claude_profiller::core::reopen::ReopenWatch;
use common::*;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

struct Fx {
    t: TempDir,
    main: PathBuf,
    procs: Arc<Mutex<Result<Vec<DesktopProcess>, String>>>,
    launches: Arc<Mutex<Vec<Option<PathBuf>>>>,
    svc: ProfileService,
}

fn fx() -> Fx {
    let t = TempDir::new();
    let main = t.at("local\\Claude-Data\\claude_abc");
    write_text(&main.join("claude-code-sessions\\acc-a\\org\\local_1.json"), "{}");
    write_text(&main.join("config.json"), r#"{"lastKnownAccountUuid":"acc-a"}"#);
    let procs = Arc::new(Mutex::new(Ok(Vec::new())));
    let launches = Arc::new(Mutex::new(Vec::new()));
    let (p, l) = (procs.clone(), launches.clone());
    let env = ServiceEnv {
        roots: Roots { local_app_data: t.at("local"), app_data: t.at("roam"), classic: false },
        home: t.at("ev"),
        profiles_root: t.at("ev\\ClaudeProfiller\\profiller"),
        old_profiles_root: t.at("local\\ClaudeProfiller\\profiller"),
        list_processes: Box::new(move || p.lock().unwrap().clone()),
        find_install: Box::new(|| Some(DesktopInstall::Store { aumid: "X!Claude".into() })),
        launch: Box::new(move |_, d| {
            l.lock().unwrap().push(d.map(Path::to_path_buf));
            Ok(())
        }),
    };
    let (store, _) = ProfileStore::load(t.at("local\\ClaudeProfiller\\profiles.json"));
    Fx { svc: ProfileService::new(store, env), t, main, procs, launches }
}

impl Fx {
    fn run(&self, dir: WindowDir) {
        self.procs.lock().unwrap().as_mut().unwrap().push(DesktopProcess { pid: 1, dir });
    }
    fn run_dir(&self, dir: &Path) {
        self.run(WindowDir::Dir(dir.into()));
    }
    fn close_all(&self) {
        *self.procs.lock().unwrap() = Ok(Vec::new());
    }
    fn dir(&self, id: &str) -> PathBuf {
        self.svc.store.find(id).unwrap().data_dir.clone()
    }
    fn session(&self) -> PathBuf {
        self.main.join("claude-code-sessions\\acc-a\\org\\local_1.json")
    }
    /// A profile as the C++ version made it: under AppData.
    fn old_profile(&mut self) -> (String, PathBuf) {
        let id = "ab12cd34".to_string();
        let dir = self.t.at("local\\ClaudeProfiller\\profiller\\ab12cd34");
        write_text(&dir.join("config.json"), r#"{"lastKnownAccountUuid":"acc-b"}"#);
        write_text(&dir.join("Network\\Cookies"), "giriş");
        create_junction(&dir.join(SESSIONS), &self.main.join(SESSIONS)).unwrap();
        self.svc.store.add(Profile { id: id.clone(), name: "Okul".into(), color: "#4F8EF7".into(), data_dir: dir.clone(), created_at: 1 });
        self.svc.store.save().unwrap();
        (id, dir)
    }
}

#[test]
fn a_new_profile_gets_its_own_folder_a_linked_session_list_and_opens() {
    let mut f = fx();
    let (_, id) = f.svc.create("İş", "", true).unwrap();
    let dir = f.dir(&id);
    assert!(dir.join("claude-code-sessions\\acc-a\\org\\local_1.json").exists());
    assert!(same_path(f.launches.lock().unwrap()[0].as_deref().unwrap(), &dir));
    let v = &f.svc.snapshot().profiles[1];
    assert!(!v.needs_move && v.link == LinkState::Ok, "new profiles are made where Desktop can save");
    let (again, _) = ProfileStore::load(f.t.at("local\\ClaudeProfiller\\profiles.json"));
    assert_eq!(again.profiles().len(), 1);
}

#[test]
fn a_profile_under_appdata_moves_out_with_its_sign_in_when_opened() {
    let mut f = fx();
    let (id, old) = f.old_profile();
    assert!(f.svc.snapshot().profiles[1].needs_move);
    f.svc.open(&id).unwrap();
    let new = f.dir(&id);
    assert!(same_path(&new, &f.t.at("ev\\ClaudeProfiller\\profiller\\ab12cd34")));
    assert!(!old.exists());
    assert_eq!(raw(&new.join("Network\\Cookies")), "giriş");
    assert!(same_path(&junction_target(&new.join(SESSIONS)).unwrap(), &f.main.join(SESSIONS)));
    assert!(same_path(f.launches.lock().unwrap()[0].as_deref().unwrap(), &new));
    let v = &f.svc.snapshot().profiles[1];
    assert!(!v.needs_move && v.link == LinkState::Ok && v.account_id == "acc-b");
    assert!(f.session().exists());
}

#[test]
fn a_profile_is_not_moved_while_its_window_is_or_may_be_open() {
    let mut f = fx();
    let (id, old) = f.old_profile();
    f.run_dir(&old);
    assert!(f.svc.relocate(&id).is_err());
    f.svc.open(&id).unwrap(); // just comes to the front
    assert!(old.exists() && same_path(&f.dir(&id), &old));
    f.close_all();
    f.run(WindowDir::Unknown);
    assert!(f.svc.relocate(&id).is_err());
    *f.procs.lock().unwrap() = Err("okunamadı".into());
    assert!(f.svc.relocate(&id).is_err());
    assert!(old.exists());
}

#[test]
fn a_profile_whose_new_place_is_taken_still_opens_where_it_is() {
    let mut f = fx();
    let (id, old) = f.old_profile();
    write_text(&f.t.at("ev\\ClaudeProfiller\\profiller\\ab12cd34\\x"), "dolu");
    assert!(f.svc.relocate(&id).is_err());
    f.svc.open(&id).unwrap();
    assert!(same_path(&f.dir(&id), &old) && f.launches.lock().unwrap().len() == 1);
}

#[test]
fn the_main_window_and_the_others_can_be_renamed() {
    let mut f = fx();
    let (_, id) = f.svc.create("İş", "", false).unwrap();
    assert_eq!(f.svc.snapshot().profiles[0].name, "Ana pencere");
    f.svc.rename("", " Evdeki ").unwrap();
    f.svc.rename(&id, "Okul").unwrap();
    assert!(f.svc.rename("", "  ").is_err());
    let names: Vec<_> = f.svc.snapshot().profiles.iter().map(|p| p.name.clone()).collect();
    assert_eq!(names, ["Evdeki", "Okul"]);
    let (again, _) = ProfileStore::load(f.t.at("local\\ClaudeProfiller\\profiles.json"));
    assert_eq!((again.main_name(), again.profiles()[0].name.as_str()), ("Evdeki", "Okul"));
}

#[test]
fn snapshot_shows_which_windows_are_open_with_which_account() {
    let mut f = fx();
    let (_, id) = f.svc.create("İkinci", "", false).unwrap();
    let dir = f.dir(&id);
    write_text(&dir.join("config.json"), r#"{"lastKnownAccountUuid":"acc-b"}"#);
    f.svc.set_account_name("acc-b", "Hesabım").unwrap();
    let before = f.svc.snapshot();
    assert_eq!(before.profiles.len(), 2);
    assert!(before.profiles[0].is_main && !before.profiles[0].running);
    assert_eq!(before.profiles[1].account_label, "Hesabım");
    f.run(WindowDir::Main);
    f.run_dir(&dir);
    let s = f.svc.snapshot();
    assert!(s.profiles.iter().all(|p| p.running) && s.duplicate_accounts.is_empty() && s != before);
}

#[test]
fn an_unreadable_process_list_is_reported_not_taken_for_everything_closed() {
    let f = fx();
    assert!(!f.svc.snapshot().unreadable);
    f.run(WindowDir::Unknown);
    assert!(f.svc.snapshot().unreadable);
    *f.procs.lock().unwrap() = Err("x".into());
    assert!(f.svc.snapshot().unreadable);
}

#[test]
fn the_same_account_open_in_two_windows_is_flagged() {
    let mut f = fx();
    let (_, id) = f.svc.create("B", "", false).unwrap();
    let dir = f.dir(&id);
    write_text(&dir.join("config.json"), r#"{"lastKnownAccountUuid":"acc-a"}"#);
    f.run(WindowDir::Main);
    f.run_dir(&dir);
    assert_eq!(f.svc.snapshot().duplicate_accounts, ["Hesap acc-a"]);
}

#[test]
fn an_open_unlisted_window_is_reported_and_can_be_adopted() {
    let mut f = fx();
    let other = f.t.at("ClaudeBaşka");
    write_text(&other.join("config.json"), "{}");
    f.run_dir(&other);
    assert_eq!(f.svc.snapshot().unknown_running.len(), 1);
    f.svc.adopt("Eski", &other).unwrap();
    let s = f.svc.snapshot();
    // Open: not linked yet, linked on the next open after closing.
    assert!(s.profiles[1].link == LinkState::Missing && s.unknown_running.is_empty());
    assert!(f.svc.adopt("Tekrar", &other).is_err());
}

#[test]
fn folders_that_are_not_a_second_window_cannot_be_adopted() {
    let mut f = fx();
    write_text(&f.t.at("ev\\Desktop\\config.json"), "{}");
    write_text(&f.t.at("ev\\config.json"), "{}");
    write_text(&f.t.at("rastgele\\not.txt"), "x");
    create_junction(&f.t.at("dolambac"), &f.main).unwrap();
    let main = f.main.clone();
    let bad = [main.clone(), main.join(SESSIONS), f.t.at("local"), f.t.at("local\\Claude-Data"), f.t.0.clone(), f.t.at("ev"), f.t.at("ev\\Desktop"), f.t.at("rastgele"), f.t.at("dolambac"), "C:\\".into()];
    for dir in bad {
        assert!(f.svc.adopt("Kötü", &dir).is_err(), "{}", dir.display());
    }
    assert!(f.svc.store.profiles().is_empty());
}

#[test]
fn a_window_that_made_its_own_list_gets_it_set_aside_and_linked() {
    let mut f = fx();
    let other = f.t.at("eski");
    write_text(&other.join("claude-code-sessions\\acc-b\\org\\scheduled-tasks.json"), "{}");
    f.svc.adopt("Eski", &other).unwrap();
    assert!(junction_target(&other.join(SESSIONS)).is_some());
    let aside = std::fs::read_dir(&other).unwrap().flatten().find(|e| e.file_name().to_string_lossy().starts_with("claude-code-sessions.onceki-")).unwrap();
    assert!(aside.path().join("acc-b\\org\\scheduled-tasks.json").exists());
}

#[test]
fn linking_is_refused_while_that_window_is_open() {
    let mut f = fx();
    let other = f.t.at("acik");
    write_text(&other.join("claude-code-sessions\\x"), "");
    f.run_dir(&other);
    let (_, id) = f.svc.adopt("Açık", &other).unwrap();
    assert!(f.svc.repair(&id).is_err());
    assert!(junction_target(&other.join(SESSIONS)).is_none());
    f.svc.open(&id).unwrap(); // just brings it to the front
    assert_eq!(f.launches.lock().unwrap().len(), 1);
}

#[test]
fn deleting_a_profile_removes_its_sign_in_but_never_the_shared_list() {
    let mut f = fx();
    let (_, id) = f.svc.create("Sil", "", false).unwrap();
    let dir = f.dir(&id);
    write_text(&dir.join("Network\\Cookies"), "x");
    f.run_dir(&dir);
    assert!(f.svc.remove(&id, true).is_err());
    *f.procs.lock().unwrap() = Err("okunamadı".into());
    assert!(f.svc.remove(&id, true).is_err());
    f.close_all();
    f.svc.remove(&id, true).unwrap();
    assert!(!dir.exists() && f.session().exists() && f.svc.store.profiles().is_empty());
}

#[test]
fn an_adopted_folder_is_deleted_only_if_it_clearly_is_a_desktop_one() {
    let mut f = fx();
    let other = f.t.at("belirsiz");
    write_text(&other.join("config.json"), "{}");
    write_text(&other.join("tez.docx"), "önemli");
    let (_, id) = f.svc.adopt("Belirsiz", &other).unwrap();
    assert!(f.svc.remove(&id, true).is_err());
    assert!(other.join("tez.docx").exists());
    f.svc.remove(&id, false).unwrap();
    assert!(other.join("tez.docx").exists());
}

#[test]
fn a_tampered_list_cannot_make_delete_reach_protected_folders() {
    let mut f = fx();
    for (i, dir) in [f.main.clone(), f.t.at("local"), f.t.at("ev")].into_iter().enumerate() {
        write_text(&dir.join("config.json"), "{}");
        write_text(&dir.join("Local State"), "{}");
        let id = format!("0000000{i}");
        f.svc.store.add(Profile { id: id.clone(), name: "x".into(), color: "#000000".into(), data_dir: dir.clone(), created_at: 1 });
        assert!(f.svc.remove(&id, true).is_err(), "{}", dir.display());
        assert!(dir.join("Local State").exists());
    }
    assert!(f.session().exists());
}

#[test]
fn first_run_picks_up_the_earlier_scripts_folder() {
    let mut f = fx();
    write_text(&f.t.at("local\\Claude-Ikinci\\config.json"), "{}");
    f.svc.startup();
    assert_eq!(f.svc.store.profiles()[0].name, "İkinci Pencere");
    // Not this app's own folder: moved only when the user asks.
    let id = f.svc.store.profiles()[0].id.clone();
    f.svc.open(&id).unwrap();
    assert!(f.t.at("local\\Claude-Ikinci").exists());
    f.svc.relocate(&id).unwrap();
    assert!(!f.t.at("local\\Claude-Ikinci").exists() && f.dir(&id).join("config.json").exists());
}

#[test]
fn the_main_desktop_opens_without_a_data_folder_argument() {
    let mut f = fx();
    f.svc.open("").unwrap();
    assert_eq!(*f.launches.lock().unwrap(), [None]);
}

// --- found in review ---

#[test]
fn a_profile_list_that_cannot_be_read_is_never_replaced() {
    use std::os::windows::fs::OpenOptionsExt;
    let mut f = fx();
    f.svc.create("İş", "#000000", false).unwrap();
    let file = f.t.at("local\\ClaudeProfiller\\profiles.json");
    let before = raw(&file);
    let held = std::fs::File::options().read(true).share_mode(0).open(&file).unwrap();
    let (store, warning) = ProfileStore::load(file.clone());
    drop(held);
    assert!(warning.is_some());
    f.svc.store = store;
    f.svc.startup();
    assert!(f.svc.create("Yeni", "#000000", false).is_err());
    assert_eq!(raw(&file), before);
}

#[test]
fn a_move_cut_off_before_saving_is_finished() {
    let mut f = fx();
    let old = f.t.at("local\\ClaudeProfiller\\profiller\\0000000a");
    let new = f.t.at("ev\\ClaudeProfiller\\profiller\\0000000a");
    write_text(&new.join("config.json"), "{}"); // already moved; the list doesn't know
    f.svc.store.add(Profile { id: "0000000a".into(), name: "x".into(), color: "#000000".into(), data_dir: old.clone(), created_at: 1 });
    f.svc.open("0000000a").unwrap();
    assert!(!old.exists());
    assert!(same_path(&f.dir("0000000a"), &new));
    assert_eq!(f.launches.lock().unwrap().len(), 1);
}

#[test]
fn a_missing_profile_folder_is_not_made_anew() {
    let mut f = fx();
    let dir = f.t.at("Ek\\is");
    f.svc.store.add(Profile { id: "0000000b".into(), name: "x".into(), color: "#000000".into(), data_dir: dir.clone(), created_at: 1 });
    assert!(f.svc.open("0000000b").is_err());
    assert!(!dir.exists() && f.launches.lock().unwrap().is_empty());
}

#[test]
fn deleting_a_profile_keeps_records_found_nowhere_else() {
    let mut f = fx();
    let (_, id) = f.svc.create("İş", "#000000", false).unwrap();
    write_text(&f.dir(&id).join("claude-code-sessions.onceki-5\\acc\\org\\local_9.json"), "kayıt");
    let (msg, _) = f.svc.remove(&id, true).unwrap();
    assert!(msg.contains("saklandı"));
    let kept = f.t.at("ev\\ClaudeProfiller\\saklanan-baglamlar");
    let dir = std::fs::read_dir(&kept).unwrap().flatten().next().unwrap().path();
    assert_eq!(raw(&dir.join("claude-code-sessions.onceki-5\\acc\\org\\local_9.json")), "kayıt");
    assert!(f.session().exists());
}

#[test]
fn the_main_list_is_never_linked_to_itself() {
    let mut f = fx();
    // Listed earlier, and since then Desktop's main folder has come to be the same one.
    f.svc.store.add(Profile { id: "0000000c".into(), name: "x".into(), color: "#000000".into(), data_dir: f.main.clone(), created_at: 1 });
    assert!(f.svc.repair("0000000c").is_err());
    f.svc.store.add(Profile { id: "0000000d".into(), name: "x".into(), color: "#000000".into(), data_dir: f.main.join("alt"), created_at: 1 });
    std::fs::create_dir_all(f.main.join("alt")).unwrap();
    assert!(f.svc.repair("0000000d").is_err());
    assert!(f.session().exists());
}

#[test]
fn another_programs_folder_is_not_deleted() {
    let mut f = fx();
    let dir = f.t.at("roam\\BaskaUygulama");
    for n in ["config.json", "Local State"] {
        write_text(&dir.join(n), "{}");
    }
    f.svc.store.add(Profile { id: "0000000e".into(), name: "x".into(), color: "#000000".into(), data_dir: dir.clone(), created_at: 1 });
    assert!(f.svc.remove("0000000e", true).is_err());
    assert!(dir.join("Local State").exists());
}

/// A profile whose window's log ends with these lines.
fn logged(fx: &mut Fx, lines: &str) -> String {
    let id = fx.svc.create("İş", "", false).unwrap().1;
    write_text(&fx.dir(&id).join("logs\\main.log"), format!("2026-12-17 09:00:00 [info] Starting app {{\n{lines}"));
    id
}

#[test]
fn a_window_closed_by_an_update_is_opened_again_until_it_runs() {
    let mut fx = fx();
    let id = logged(&mut fx, "2026-12-17 22:16:12 [info] Windows session ending (close-app) - quitting the app\n");
    let mut w = ReopenWatch::default();
    // Closed before this app was looking: not its business.
    assert!(w.tick(&fx.svc.snapshot(), 0).is_empty());
    assert!(w.tick(&fx.svc.snapshot(), 60_000).is_empty());
    fx.run_dir(&fx.dir(&id));
    assert!(w.tick(&fx.svc.snapshot(), 100_000).is_empty());
    // An unreadable process list is no reason to think it closed.
    *fx.procs.lock().unwrap() = Err("x".into());
    assert!(w.tick(&fx.svc.snapshot(), 101_000).is_empty());
    fx.close_all();
    assert!(w.tick(&fx.svc.snapshot(), 102_000).is_empty(), "the update may still be running");
    assert_eq!(w.tick(&fx.svc.snapshot(), 122_000), [id.as_str()]);
    fx.svc.reopen(&id).unwrap();
    assert_eq!(fx.launches.lock().unwrap().last().unwrap().as_deref(), Some(fx.dir(&id).as_path()));
    // Not there yet: tried again, later each time, and not forever.
    assert!(w.tick(&fx.svc.snapshot(), 124_000).is_empty());
    let tries = (124..2000).filter(|s| !w.tick(&fx.svc.snapshot(), s * 1000).is_empty()).count();
    assert_eq!(tries, 5);
    // Seen running: done.
    fx.run_dir(&fx.dir(&id));
    w.tick(&fx.svc.snapshot(), 3_000_000);
    fx.close_all();
    w.tick(&fx.svc.snapshot(), 3_002_000);
    fx.run_dir(&fx.dir(&id));
    assert!(w.tick(&fx.svc.snapshot(), 3_030_000).is_empty());
}

#[test]
fn a_window_closed_by_the_user_or_a_shutdown_stays_closed() {
    let old = "2026-12-17 22:16:12 [info] Windows session ending (close-app) - quitting the app\n2026-12-17 22:20:00 [info] Starting app {\n";
    let shutdown = "2026-12-17 22:16:12 [info] Windows session ending (shutdown) - quitting the app\n";
    for lines in [old, shutdown, "2026-12-17 22:16:12 [info] beforeQuit: handler is ready for quit\n"] {
        let mut fx = fx();
        let id = logged(&mut fx, lines);
        let mut w = ReopenWatch::default();
        fx.run_dir(&fx.dir(&id));
        w.tick(&fx.svc.snapshot(), 0);
        fx.close_all();
        assert!((1..100).all(|s| w.tick(&fx.svc.snapshot(), s * 10_000).is_empty()), "{lines}");
    }
}
