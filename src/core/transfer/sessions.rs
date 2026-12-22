//! Desktop's session records: <sessions root>/<account>/<org>/local_*.json
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use super::io::{FileStat, Json, is_uuid, parse_json, sha256_hex, stat_file};

#[derive(Clone, Debug, Default)]
pub struct Record {
    /// "<account>/<org>/local_x.json"
    pub key: String,
    pub file: PathBuf,
    pub account_id: String,
    pub org_id: String,
    pub mtime_ms: f64,
    pub created_ms: f64,
    /// None if unreadable.
    pub data: Option<Arc<Json>>,
    /// sha256 of the bytes `data` came from.
    pub hash: Option<String>,
    /// Has the fields this tool relies on; anything else is never written.
    pub known: bool,
}

impl Record {
    pub fn field(&self, name: &str) -> Option<&Json> {
        self.data.as_deref()?.get(name)
    }
    /// String field or "".
    pub fn str(&self, name: &str) -> &str {
        self.field(name).and_then(Json::as_str).unwrap_or("")
    }
    /// Number field or 0.
    pub fn num(&self, name: &str) -> f64 {
        self.field(name).and_then(Json::as_f64).unwrap_or(0.0)
    }
    /// The conversation file this record points at; "" after /clear, until the next message.
    pub fn cli_id(&self) -> &str {
        self.str("cliSessionId")
    }
    /// All conversation ids this record has pointed at, oldest first.
    pub fn chain(&self) -> Vec<&str> {
        let prior = self.field("priorCliSessionIds").and_then(Json::as_array);
        let mut out: Vec<&str> = prior.into_iter().flatten().filter_map(Json::as_str).filter(|s| is_uuid(s)).collect();
        if is_uuid(self.cli_id()) {
            out.push(self.cli_id());
        }
        out
    }
}

/// A usable record has our three fields. After /clear Desktop drops cliSessionId until the
/// next message; such a record is still known through its earlier conversations.
pub fn is_known_record(d: Option<&Json>) -> bool {
    let Some(d) = d.filter(|d| d.is_object()) else { return false };
    let text = |k: &str| d.get(k).and_then(Json::as_str);
    let prior = match d.get("priorCliSessionIds") {
        None => &[][..],
        Some(Json::Array(a)) => a,
        Some(_) => return false,
    };
    let points_somewhere = match d.get("cliSessionId") {
        None | Some(Json::Null) => prior.iter().any(|p| p.as_str().is_some_and(is_uuid)),
        Some(v) => v.as_str().is_some_and(is_uuid),
    };
    text("sessionId").is_some_and(|s| s.starts_with("local_")) && text("cwd").is_some() && points_somewhere
}

#[derive(Clone, Debug, Default)]
pub struct Org {
    pub id: String,
    pub latest_mtime: f64,
    pub records: Vec<Record>,
}

#[derive(Clone, Debug, Default)]
pub struct Account {
    pub id: String,
    pub orgs: Vec<Org>,
    /// Filled by the caller; see `active_org_id`.
    pub active_org_id: String,
}

impl Account {
    pub fn records(&self) -> impl Iterator<Item = &Record> {
        self.orgs.iter().flat_map(|o| &o.records)
    }
}

struct Cached {
    stat: FileStat,
    data: Option<Arc<Json>>,
    hash: Option<String>,
}

/// Re-parses only files whose mtime/size changed since the last scan.
#[derive(Default)]
pub struct SessionScanner {
    cache: HashMap<PathBuf, Cached>,
}

/// Desktop ignores records over 10 MB; so does this.
const MAX_RECORD: u64 = 10 * 1024 * 1024;

fn uuid_dirs(dir: &Path) -> Vec<String> {
    let mut out: Vec<String> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
        .filter_map(|e| e.file_name().into_string().ok())
        .filter(|n| is_uuid(n))
        .collect();
    out.sort();
    out
}

/// local_<hex and dashes>.json
pub fn is_record_name(name: &str) -> bool {
    name.strip_prefix("local_")
        .and_then(|n| n.strip_suffix(".json"))
        .is_some_and(|id| !id.is_empty() && id.bytes().all(|c| c.is_ascii_hexdigit() || c == b'-'))
}

impl SessionScanner {
    /// `own_writes`: file -> mtime of this tool's last write, so our own writes don't look
    /// like Desktop activity.
    pub fn scan(&mut self, root: &Path, own_writes: &BTreeMap<String, f64>) -> Vec<Account> {
        let mut accounts = Vec::new();
        for acc in uuid_dirs(root) {
            let mut a = Account { id: acc.clone(), ..Default::default() };
            for org in uuid_dirs(&root.join(&acc)) {
                let dir = root.join(&acc).join(&org);
                let mut o = Org { id: org.clone(), ..Default::default() };
                let mut names: Vec<String> =
                    std::fs::read_dir(&dir).into_iter().flatten().flatten().filter_map(|e| e.file_name().into_string().ok()).collect();
                names.sort();
                for name in names {
                    let file = dir.join(&name);
                    let Some(st) = stat_file(&file) else { continue };
                    let ours = own_writes.get(file.to_string_lossy().as_ref()).is_some_and(|m| (m - st.mtime_ms).abs() < 0.01);
                    // Temp files (ours or Desktop's) are not activity worth following.
                    if !ours && !name.ends_with(".tmp") {
                        o.latest_mtime = o.latest_mtime.max(st.mtime_ms);
                    }
                    if st.is_dir || !is_record_name(&name) || st.size > MAX_RECORD {
                        continue;
                    }
                    let (data, hash) = self.load(&file, st);
                    o.records.push(Record {
                        key: format!("{acc}/{org}/{name}"),
                        account_id: acc.clone(),
                        org_id: org.clone(),
                        mtime_ms: st.mtime_ms,
                        created_ms: st.created_ms,
                        known: is_known_record(data.as_deref()),
                        file,
                        data,
                        hash,
                    });
                }
                a.orgs.push(o);
            }
            accounts.push(a);
        }
        accounts
    }

    fn load(&mut self, file: &Path, stat: FileStat) -> (Option<Arc<Json>>, Option<String>) {
        if let Some(c) = self.cache.get(file)
            && c.hash.is_some()
            && c.stat == stat
        {
            return (c.data.clone(), c.hash.clone());
        }
        let bytes = std::fs::read(file).ok();
        let data = bytes.as_deref().and_then(parse_json).map(Arc::new);
        let hash = bytes.as_deref().map(sha256_hex);
        self.cache.insert(file.into(), Cached { stat, data: data.clone(), hash: hash.clone() });
        (data, hash)
    }

    pub fn forget(&mut self, file: &Path) {
        self.cache.remove(file);
    }
}

/// Desktop lists only the org folder it currently uses: the one it touched most recently.
pub fn active_org_id(a: &Account, override_id: &str) -> String {
    if a.orgs.iter().any(|o| o.id == override_id) {
        return override_id.into();
    }
    let mut best: Option<&Org> = None;
    for o in &a.orgs {
        if best.is_none_or(|b| o.latest_mtime > b.latest_mtime) {
            best = Some(o);
        }
    }
    best.map_or(String::new(), |o| o.id.clone())
}
