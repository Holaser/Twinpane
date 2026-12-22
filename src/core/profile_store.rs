//! The app's own settings: profile list and account nicknames (profiles.json).
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use super::fs_link::{random_hex, write_file_atomic};
use super::paths::same_path;
use super::time::now_ms;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Profile {
    /// Short random hex, stable.
    pub id: String,
    #[serde(default)]
    pub name: String,
    /// "#RRGGBB"
    #[serde(default = "default_color")]
    pub color: String,
    pub data_dir: PathBuf,
    #[serde(default)]
    pub created_at: i64,
}

fn default_color() -> String {
    "#D97757".into()
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct File {
    #[serde(default)]
    version: u32,
    profiles: Vec<Profile>,
    #[serde(default)]
    account_names: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    main_name: String,
}

pub struct ProfileStore {
    file: PathBuf,
    profiles: Vec<Profile>,
    /// accountUuid -> nickname; Desktop's files carry no account names.
    names: BTreeMap<String, String>,
    /// What the user calls the main window; "" = its usual name.
    main_name: String,
    existed: bool,
    /// The file is there but couldn't be read or set aside: saving would replace it with
    /// what little is known here.
    read_only: bool,
}

/// Reads a settings file, waiting out a virus scanner or backup program that holds it for a
/// moment. None = doesn't exist.
pub fn read_patiently(file: &Path) -> std::io::Result<Option<Vec<u8>>> {
    let mut tries = 0;
    loop {
        match std::fs::read(file) {
            Ok(b) => return Ok(Some(b)),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(e) if tries >= 10 => return Err(e),
            Err(_) => tries += 1,
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
}

pub const READ_ONLY: &str = "ayar dosyası açılışta okunamadı, üzerine yazılmıyor; programı kapatıp yeniden aç";

impl ProfileStore {
    /// Loads the file. A damaged one is set aside, never overwritten, and the second value
    /// explains what happened. A missing file is a normal first run.
    pub fn load(file: PathBuf) -> (ProfileStore, Option<String>) {
        let mut s = ProfileStore { file, profiles: Vec::new(), names: BTreeMap::new(), main_name: String::new(), existed: false, read_only: false };
        let bytes = match read_patiently(&s.file) {
            Ok(Some(b)) => b,
            Ok(None) => return (s, None),
            Err(e) => {
                (s.existed, s.read_only) = (true, true);
                return (s, Some(format!("Ayar dosyası şu an okunamıyor ({e}); profil listesi boş görünüyor ama silinmedi. Programı kapatıp yeniden aç.")));
            }
        };
        let parsed = serde_json::from_slice::<File>(&bytes).ok().filter(|f| {
            let mut ids: Vec<_> = f.profiles.iter().map(|p| &p.id).collect();
            ids.sort();
            ids.dedup();
            ids.len() == f.profiles.len() && f.profiles.iter().all(|p| is_profile_id(&p.id) && p.data_dir.is_absolute())
        });
        if let Some(f) = parsed {
            s.profiles = f.profiles;
            s.names = f.account_names;
            s.main_name = f.main_name;
            s.existed = true;
            return (s, None);
        }
        let aside = match set_aside(&s.file, "bozuk") {
            Ok(a) => a,
            Err(e) => {
                (s.existed, s.read_only) = (true, true);
                return (s, Some(format!("Ayar dosyası bozuk ve kenara alınamadı ({e}); değişiklikler kaydedilmeyecek.")));
            }
        };
        let warning = format!(
            "Ayar dosyası bozuk bulundu; {aside} olarak saklandı ve boş listeyle devam ediliyor. \
             Profil klasörleri silinmedi, “Klasör ekle” ile geri ekleyebilirsin."
        );
        (s, Some(warning))
    }

    pub fn save(&self) -> Result<(), String> {
        if self.read_only {
            return Err(READ_ONLY.into());
        }
        let f = File { version: 1, profiles: self.profiles.clone(), account_names: self.names.clone(), main_name: self.main_name.clone() };
        write_file_atomic(&self.file, &serde_json::to_vec_pretty(&f).map_err(|e| e.to_string())?)
    }

    pub fn main_name(&self) -> &str {
        if self.main_name.is_empty() { "Ana pencere" } else { &self.main_name }
    }
    pub fn set_main_name(&mut self, name: &str) {
        self.main_name = name.into();
    }

    pub fn existed(&self) -> bool {
        self.existed
    }
    pub fn profiles(&self) -> &[Profile] {
        &self.profiles
    }
    pub fn find(&self, id: &str) -> Option<&Profile> {
        self.profiles.iter().find(|p| p.id == id)
    }
    pub fn find_mut(&mut self, id: &str) -> Option<&mut Profile> {
        self.profiles.iter_mut().find(|p| p.id == id)
    }
    pub fn find_by_dir(&self, dir: &Path) -> Option<&Profile> {
        self.profiles.iter().find(|p| same_path(&p.data_dir, dir))
    }
    pub fn add(&mut self, p: Profile) {
        self.profiles.push(p);
    }
    pub fn remove(&mut self, id: &str) {
        self.profiles.retain(|p| p.id != id);
    }
    pub fn new_id(&self) -> String {
        loop {
            let id = random_hex(8);
            if self.find(&id).is_none() {
                return id;
            }
        }
    }

    pub fn account_name(&self, account: &str) -> &str {
        self.names.get(account).map_or("", String::as_str)
    }
    pub fn set_account_name(&mut self, account: &str, name: &str) {
        if name.is_empty() {
            self.names.remove(account);
        } else {
            self.names.insert(account.into(), name.into());
        }
    }
}

/// Ids end up in folder names and command lines: 8 hex digits, nothing else.
pub fn is_profile_id(id: &str) -> bool {
    id.len() == 8 && id.bytes().all(|c| c.is_ascii_hexdigit())
}

/// Renames a damaged file to "<name>.<tag>-<ms>" and returns the new name.
pub fn set_aside(file: &Path, tag: &str) -> std::io::Result<String> {
    let mut name = file.as_os_str().to_owned();
    name.push(format!(".{tag}-{}", now_ms()));
    let aside = PathBuf::from(name);
    std::fs::rename(file, &aside)?;
    Ok(super::paths::name_of(&aside))
}
