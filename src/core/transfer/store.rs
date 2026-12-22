//! The transfer tool's own state, in the same format as the earlier versions so their
//! backups stay undoable: state.json (links, own writes, org overrides) and one backup file
//! per write operation in backups/.
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::json;

use super::io::{Code, Json, Res, err, parse_json};
use crate::core::fs_link::write_file_atomic;
use crate::core::log;
use crate::core::time::now_ms;
use crate::core::profile_store::{READ_ONLY, read_patiently, set_aside};

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OpEntry {
    pub file: PathBuf,
    /// None = the file didn't exist.
    pub before: Option<String>,
    /// None = the op deleted it.
    pub after_hash: Option<String>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Op {
    /// "<createdAt>-<type>", sorts by time; also the backup's file name.
    pub id: String,
    #[serde(rename = "type", default)]
    pub kind: String,
    #[serde(default)]
    pub desc: String,
    #[serde(default)]
    pub created_at: i64,
    #[serde(default)]
    pub undone: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub undone_at: Option<i64>,
    pub entries: Vec<OpEntry>,
}

/// "<digits>-<letters>": the id becomes a file name, so nothing else is accepted.
fn is_op_id(id: &str) -> bool {
    id.split_once('-').is_some_and(|(t, k)| {
        !t.is_empty() && t.len() <= 20 && t.bytes().all(|c| c.is_ascii_digit()) && !k.is_empty() && k.len() <= 20 && k.bytes().all(|c| c.is_ascii_lowercase())
    })
}

pub struct TransferStore {
    file: PathBuf,
    backups: PathBuf,
    /// Set when state.json was damaged and put aside, or couldn't be read.
    pub warning: Option<String>,
    /// It is there but unknown: never replaced, and so nothing is transferred either.
    read_only: bool,
    org_overrides: BTreeMap<String, String>,
    links: Vec<(String, String)>,
    written: BTreeMap<String, f64>,
    legacy_names: BTreeMap<String, String>,
}

pub const KEEP_OPS: usize = 100;

impl TransferStore {
    pub fn open(dir: &Path) -> TransferStore {
        let mut s = TransferStore {
            file: dir.join("state.json"),
            backups: dir.join("backups"),
            warning: None,
            read_only: false,
            org_overrides: BTreeMap::new(),
            links: Vec::new(),
            written: BTreeMap::new(),
            legacy_names: BTreeMap::new(),
        };
        let _ = std::fs::create_dir_all(&s.backups);
        match read_patiently(&s.file) {
            Ok(None) => {}
            Ok(Some(bytes)) => {
                if parse_json(&bytes).and_then(|j| s.read_state(&j)).is_none() {
                    let aside = set_aside(&s.file, "corrupt");
                    s.read_only = aside.is_err();
                    s.warning = Some(match aside {
                        Ok(a) => format!("Aktarım ayar dosyası (state.json) bozuk bulundu; {a} olarak saklandı ve boş ayarlarla devam ediliyor."),
                        Err(e) => format!("Aktarım ayar dosyası (state.json) bozuk ve kenara alınamadı ({e}); aktarım yapılmayacak."),
                    });
                }
            }
            Err(e) => {
                s.read_only = true;
                s.warning = Some(format!("Aktarım ayar dosyası şu an okunamıyor ({e}); aktarım yapılmayacak. Programı kapatıp yeniden aç."));
            }
        }
        s
    }

    fn read_state(&mut self, j: &Json) -> Option<()> {
        let o = j.as_object()?;
        let map = |k: &str| match o.get(k) {
            None => Some(serde_json::Map::new()),
            Some(v) => v.as_object().cloned(),
        };
        let texts = |m: serde_json::Map<String, Json>| -> BTreeMap<String, String> {
            m.into_iter().filter_map(|(k, v)| Some((k, v.as_str()?.to_string()))).collect()
        };
        let (names, orgs, written) = (map("accountNames")?, map("orgOverrides")?, map("written")?);
        let links = match o.get("links") {
            None => Vec::new(),
            Some(l) => l.as_array()?.iter().filter_map(|p| Some((p.get(0)?.as_str()?.into(), p.get(1)?.as_str()?.into()))).collect(),
        };
        self.legacy_names = texts(names);
        self.org_overrides = texts(orgs);
        self.written = written.into_iter().filter_map(|(k, v)| Some((k, v.as_f64()?))).collect();
        self.links = links;
        Some(())
    }

    fn save(&self) -> Res<()> {
        if self.read_only {
            return err(Code::WriteFailed, READ_ONLY);
        }
        let j = json!({ "orgOverrides": self.org_overrides, "links": self.links, "written": self.written });
        let text = serde_json::to_vec_pretty(&j).expect("düz veri");
        write_file_atomic(&self.file, &text).or_else(|e| err(Code::WriteFailed, format!("Aktarım ayarları kaydedilemedi: {e}")))
    }

    pub fn org_override(&self, account: &str) -> &str {
        self.org_overrides.get(account).map_or("", String::as_str)
    }
    pub fn links(&self) -> &[(String, String)] {
        &self.links
    }
    pub fn add_link(&mut self, a: &str, b: &str) -> Res<()> {
        self.links.push((a.into(), b.into()));
        self.save()
    }
    /// Forgets links to a record that no longer exists.
    pub fn drop_links(&mut self, key: &str) -> Res<()> {
        let before = self.links.len();
        self.links.retain(|(a, b)| a != key && b != key);
        if self.links.len() == before { Ok(()) } else { self.save() }
    }
    pub fn written(&self) -> &BTreeMap<String, f64> {
        &self.written
    }
    /// file -> mtime, or None to forget a file this tool deleted.
    pub fn mark_written(&mut self, updates: Vec<(String, Option<f64>)>) -> Res<()> {
        for (f, m) in updates {
            match m {
                Some(m) => self.written.insert(f, m),
                None => self.written.remove(&f),
            };
        }
        self.save()
    }
    /// Account nicknames found in a migrated state.json (the app keeps names elsewhere).
    pub fn take_legacy_names(&mut self) -> BTreeMap<String, String> {
        std::mem::take(&mut self.legacy_names)
    }

    /// Newest first.
    fn op_ids(&self) -> Vec<String> {
        let mut ids: Vec<String> = std::fs::read_dir(&self.backups)
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|e| e.file_name().to_str()?.strip_suffix(".json").filter(|i| is_op_id(i)).map(String::from))
            .collect();
        // By time as a number: a longer one isn't newer just because it sorts so.
        let time = |id: &str| id.split('-').next().and_then(|t| t.parse::<u64>().ok()).unwrap_or(0);
        ids.sort_by(|a, b| time(b).cmp(&time(a)).then_with(|| b.cmp(a)));
        ids
    }

    fn read_op(&self, id: &str) -> Option<Op> {
        let bytes = std::fs::read(self.backups.join(format!("{id}.json"))).ok()?;
        serde_json::from_slice::<Op>(&bytes).ok().filter(|op| op.id == id)
    }

    pub fn save_op(&self, op: &Op) -> Res<()> {
        // Every write starts here, so this stops it before anything is touched.
        if self.read_only {
            return err(Code::WriteFailed, format!("Hiçbir şey yazılmadı: {READ_ONLY}."));
        }
        if !is_op_id(&op.id) {
            return err(Code::BadBackup, "Yedek adı geçersiz.");
        }
        let text = serde_json::to_vec(op).or_else(|e| err(Code::WriteFailed, e.to_string()))?;
        write_file_atomic(&self.backups.join(format!("{}.json", op.id)), &text)
            .or_else(|e| err(Code::WriteFailed, format!("Yedek kaydedilemedi; hiçbir şey yazılmadı: {e}")))?;
        for id in self.op_ids().iter().filter(|id| **id != op.id).skip(KEEP_OPS - 1) {
            let _ = std::fs::remove_file(self.backups.join(format!("{id}.json")));
        }
        Ok(())
    }

    /// Newest operation not undone that `usable` accepts.
    pub fn last_op(&self, usable: impl Fn(&Op) -> bool) -> Option<Op> {
        self.op_ids().iter().filter_map(|id| self.read_op(id)).find(|op| !op.undone && usable(op))
    }

    pub fn list_ops(&self, limit: usize) -> Vec<Op> {
        self.op_ids().iter().filter_map(|id| self.read_op(id)).take(limit).collect()
    }
}

/// One-time import of the Node tool's data folder (state.json + backups) into `dir`, if
/// `dir` has no state yet. Returns true if something was imported.
pub fn import_legacy(legacy: &Path, dir: &Path) -> bool {
    if dir.join("state.json").exists() || !legacy.join("state.json").is_file() {
        return false;
    }
    let backups = dir.join("backups");
    if std::fs::create_dir_all(&backups).is_err() || std::fs::copy(legacy.join("state.json"), dir.join("state.json")).is_err() {
        return false;
    }
    for e in std::fs::read_dir(legacy.join("backups")).into_iter().flatten().flatten() {
        let name = e.file_name();
        // Only real ones: an operation "from the future" would stand in the way of every undo.
        let real = |id: &str| {
            is_op_id(id)
                && id.split('-').next().and_then(|t| t.parse::<i64>().ok()).is_some_and(|t| t <= now_ms())
                && std::fs::read(e.path()).ok().and_then(|b| serde_json::from_slice::<Op>(&b).ok()).is_some_and(|op| op.id == id && !op.entries.is_empty())
        };
        let wanted = name.to_str().and_then(|n| n.strip_suffix(".json")).is_some_and(real);
        if wanted && !backups.join(&name).exists() {
            let _ = std::fs::copy(e.path(), backups.join(&name));
        }
    }
    log::info("Eski Bağlam Aktarımı verisi taşındı.");
    true
}
