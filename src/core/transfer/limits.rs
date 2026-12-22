//! Usage limits, as far as this machine knows them.
//!
//! The limit percentages live on Anthropic's servers and are only handed to a signed-in
//! client; Desktop's Code tab doesn't save them anywhere. What *is* saved: when an account
//! hits a limit, Claude Code writes the refusal into the transcript (`"status":"rejected"`
//! with `resetsAt`). This module reads those lines and tells, per account, which limit is
//! full and when it reopens. Read-only; never touches credentials.
use std::collections::{BTreeMap, HashMap};
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use super::io::{Json, parse_json, stat_file};
use super::sessions::Account;
use crate::core::fs_link::write_file_atomic;
use crate::core::process_monitor::CodeSession;
use crate::core::time::{DAYS, MONTHS, local, parse_iso_ms};

const DAY_MS: i64 = 86_400_000;
/// Longest limit window is a week; a file untouched for longer can't hold one still in force.
const MAX_WINDOW_MS: i64 = 8 * DAY_MS;
/// Desktop writes the refusal a moment after it creates/touches the record.
const SLACK_MS: i64 = 2 * 60 * 1000;

#[derive(Clone, Debug, PartialEq)]
pub enum EventKind {
    /// An answer the API really produced.
    Answer,
    Refusal { limit: String, resets_ms: i64 },
}

#[derive(Clone, Debug, PartialEq)]
pub struct LimitEvent {
    /// The transcript's sessionId (= a record's cliSessionId).
    pub session_id: String,
    pub at_ms: i64,
    pub kind: EventKind,
}

fn find(hay: &[u8], needle: &[u8]) -> bool {
    hay.windows(needle.len()).any(|w| w == needle)
}

fn rejected_info(o: &Json) -> Option<&Json> {
    [o.get("quotaLimits"), o.get("apiErrorParams").and_then(|p| p.get("rate_limit_info"))]
        .into_iter()
        .flatten()
        .find(|i| i.get("status").and_then(Json::as_str) == Some("rejected"))
}

/// Refusals in a transcript's text (top-level fields only; quoted tool output never counts),
/// plus the latest real answer per conversation: an answer after a refusal means the limit
/// was lifted early (a reset the user spent, extra usage, ...).
pub fn parse_limit_events(text: &[u8]) -> Vec<LimitEvent> {
    let mut out: Vec<LimitEvent> = Vec::new();
    let mut answers: HashMap<String, usize> = HashMap::new();
    for line in text.split(|b| *b == b'\n') {
        // Cheap filter first: only assistant lines and refusals matter.
        if !find(line, b"\"assistant\"") && !(find(line, b"\"rejected\"") && find(line, b"\"rateLimitType\"")) {
            continue;
        }
        let Some(o) = parse_json(line) else { continue };
        let str_of = |k: &str| o.get(k).and_then(Json::as_str).unwrap_or("");
        let (session_id, at_ms) = (str_of("sessionId").to_string(), parse_iso_ms(str_of("timestamp")));
        if session_id.is_empty() || at_ms <= 0 {
            continue;
        }
        if let Some(i) = rejected_info(&o) {
            let resets_ms = (i.get("resetsAt").and_then(Json::as_f64).unwrap_or(0.0) * 1000.0) as i64;
            if resets_ms > 0 {
                let limit = i.get("rateLimitType").and_then(Json::as_str).unwrap_or("").to_string();
                out.push(LimitEvent { session_id, at_ms, kind: EventKind::Refusal { limit, resets_ms } });
            }
            continue;
        }
        // A real answer: an assistant message the API produced, not an error stand-in.
        let real = str_of("type") == "assistant"
            && o.get("isApiErrorMessage") != Some(&Json::Bool(true))
            && o.get("error").is_none()
            && o.get("message").is_some_and(|m| m.is_object() && m.get("model").and_then(Json::as_str) != Some("<synthetic>"));
        if !real {
            continue;
        }
        match answers.get(&session_id) {
            Some(i) => out[*i].at_ms = out[*i].at_ms.max(at_ms),
            None => {
                answers.insert(session_id.clone(), out.len());
                out.push(LimitEvent { session_id, at_ms, kind: EventKind::Answer });
            }
        }
    }
    out
}

/// A Desktop record a refusal may belong to.
#[derive(Clone, Debug)]
pub struct SessionRef {
    pub account_id: String,
    pub cli_ids: Vec<String>,
    pub last_activity_ms: f64,
    /// 0 = unknown
    pub file_created_ms: f64,
}

pub fn session_refs(accounts: &[Account]) -> Vec<SessionRef> {
    accounts
        .iter()
        .flat_map(|a| a.records())
        .map(|r| SessionRef {
            account_id: r.account_id.clone(),
            cli_ids: r.chain().into_iter().map(String::from).collect(),
            last_activity_ms: r.num("lastActivityAt"),
            file_created_ms: r.created_ms,
        })
        .filter(|r| !r.cli_ids.is_empty())
        .collect()
}

/// "This conversation ran under this account from..to", seen live from Desktop's CLI
/// processes while this app runs. Exact, unlike the record heuristic below.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Sighting {
    #[serde(rename = "s")]
    pub session_id: String,
    #[serde(rename = "a")]
    pub account_id: String,
    /// Process start.
    #[serde(rename = "from")]
    pub from_ms: i64,
    /// Last seen alive.
    #[serde(rename = "to")]
    pub to_ms: i64,
}

/// Kept in a small file so refusals stay attributable after a restart.
pub struct SightingLog {
    file: PathBuf,
    items: Vec<Sighting>,
    saved_ms: i64,
    dirty: bool,
}

impl SightingLog {
    pub fn open(file: PathBuf) -> Self {
        let items = std::fs::read(&file).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
        SightingLog { file, items, saved_ms: 0, dirty: false }
    }

    pub fn all(&self) -> &[Sighting] {
        &self.items
    }

    /// Saves right away when something new turned up, else at most once a minute.
    pub fn observe(&mut self, live: &[CodeSession], now: i64) {
        for cs in live {
            let same = |s: &&mut Sighting| s.session_id == cs.session_id && s.account_id == cs.account_id && s.from_ms == cs.started_ms;
            match self.items.iter_mut().find(same) {
                Some(s) => {
                    self.dirty |= s.to_ms != now;
                    s.to_ms = now;
                }
                None => {
                    let (session_id, account_id) = (cs.session_id.clone(), cs.account_id.clone());
                    self.items.push(Sighting { session_id, account_id, from_ms: cs.started_ms, to_ms: now });
                    (self.dirty, self.saved_ms) = (true, 0);
                }
            }
        }
        let before = self.items.len();
        self.items.retain(|s| s.to_ms >= now - MAX_WINDOW_MS);
        if self.items.len() != before {
            (self.dirty, self.saved_ms) = (true, 0);
        }
        if self.dirty && now - self.saved_ms >= 60_000 {
            let text = serde_json::to_vec(&self.items).unwrap_or_default();
            if write_file_atomic(&self.file, &text).is_ok() {
                (self.dirty, self.saved_ms) = (false, now);
            }
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct AccountLimit {
    pub limit: String,
    pub resets_ms: i64,
}

/// account id -> limits still in force, one per type, sorted by type.
pub type LimitMap = BTreeMap<String, Vec<AccountLimit>>;

/// The account that ran `session` at `at`, if it can be told.
fn account_at<'a>(session: &str, at: i64, seen: &'a [Sighting], refs: &'a [SessionRef]) -> Option<&'a str> {
    // Seen running then: the latest-started process that covers the moment.
    let live = seen.iter().filter(|s| s.session_id == session && s.from_ms <= at + SLACK_MS && at <= s.to_ms + SLACK_MS).max_by_key(|s| s.from_ms);
    if let Some(s) = live {
        return Some(&s.account_id);
    }
    // A copy transferred in later didn't exist at that moment. If none did, it happened on
    // another computer, to an account that may not even be here.
    let existed = |r: &&SessionRef| r.file_created_ms <= 0.0 || r.file_created_ms <= (at + SLACK_MS) as f64;
    let cands: Vec<&SessionRef> = refs.iter().filter(|r| r.cli_ids.iter().any(|c| c == session)).filter(existed).collect();
    // The account that was working then: first activity at/after the moment; else the latest before it.
    let from = (at - SLACK_MS) as f64;
    let after = cands.iter().filter(|r| r.last_activity_ms >= from).min_by(|a, b| a.last_activity_ms.total_cmp(&b.last_activity_ms));
    after.or_else(|| cands.iter().max_by(|a, b| a.last_activity_ms.total_cmp(&b.last_activity_ms))).map(|r| r.account_id.as_str())
}

/// Who hit each limit: the account a sighting shows running that conversation at the time;
/// failing that (this app wasn't running), a guess from Desktop's records. A limit is
/// dropped once the same account got an answer after the refusal.
pub fn attribute_limits(events: &[LimitEvent], seen: &[Sighting], refs: &[SessionRef], now: i64) -> LimitMap {
    let mut answered: HashMap<&str, i64> = HashMap::new();
    for e in events.iter().filter(|e| e.kind == EventKind::Answer) {
        if let Some(acc) = account_at(&e.session_id, e.at_ms, seen, refs) {
            let t = answered.entry(acc).or_insert(0);
            *t = e.at_ms.max(*t);
        }
    }
    let mut out = LimitMap::new();
    for e in events {
        let EventKind::Refusal { limit, resets_ms } = &e.kind else { continue };
        if *resets_ms <= now {
            continue;
        }
        let Some(acc) = account_at(&e.session_id, e.at_ms, seen, refs) else { continue };
        if answered.get(acc).is_some_and(|t| *t > e.at_ms) {
            continue; // lifted early
        }
        let list = out.entry(acc.to_string()).or_default();
        match list.iter_mut().find(|l| l.limit == *limit) {
            Some(l) => l.resets_ms = l.resets_ms.max(*resets_ms),
            None => list.push(AccountLimit { limit: limit.clone(), resets_ms: *resets_ms }),
        }
    }
    out.values_mut().for_each(|l| l.sort_by(|a, b| a.limit.cmp(&b.limit)));
    out
}

/// "5 saatlik limit dolu · açılış 21:30" (local time)
pub fn describe_limit(l: &AccountLimit, now: i64) -> String {
    let name = match l.limit.as_str() {
        "five_hour" => "5 saatlik limit",
        "seven_day" => "Haftalık limit",
        "seven_day_opus" => "Haftalık Opus limiti",
        "seven_day_sonnet" => "Haftalık Sonnet limiti",
        _ => "Kullanım limiti",
    };
    let (r, n) = (local(l.resets_ms), local(now));
    let hm = format!("{:02}:{:02}", r.hour, r.minute);
    let when = match r.day_number() - n.day_number() {
        ..=0 => hm,
        1 => format!("yarın {hm}"),
        2..=6 => format!("{} {hm}", DAYS[r.weekday]),
        _ => format!("{} {} {hm}", r.day, MONTHS[r.month - 1]),
    };
    format!("{name} dolu · açılış {when}")
}

struct Cached {
    /// Bytes parsed, up to the last complete line.
    consumed: u64,
    /// File size at the last read.
    seen: u64,
    events: Vec<LimitEvent>,
}

/// Transcripts only grow: reads just the bytes appended since the last scan (a shrunk file
/// is re-read whole). Skips files untouched for longer than any limit lasts.
#[derive(Default)]
pub struct LimitScanner {
    cache: HashMap<PathBuf, Cached>,
}

fn read_from(p: &Path, offset: u64) -> Option<Vec<u8>> {
    let mut f = std::fs::File::open(p).ok()?;
    f.seek(SeekFrom::Start(offset)).ok()?;
    let mut buf = Vec::new();
    f.read_to_end(&mut buf).ok()?;
    Some(buf)
}

impl LimitScanner {
    pub fn scan(&mut self, projects_root: &Path, now: i64) -> Vec<LimitEvent> {
        let mut next = HashMap::new();
        let mut out = Vec::new();
        for d in std::fs::read_dir(projects_root).into_iter().flatten().flatten() {
            for f in std::fs::read_dir(d.path()).into_iter().flatten().flatten() {
                let p = f.path();
                if p.extension().is_none_or(|e| e != "jsonl") {
                    continue;
                }
                let Some(st) = stat_file(&p).filter(|s| !s.is_dir && s.mtime_ms >= (now - MAX_WINDOW_MS) as f64) else { continue };
                let mut c = self.cache.remove(&p).filter(|c| c.consumed <= st.size).unwrap_or(Cached { consumed: 0, seen: 0, events: Vec::new() });
                if c.consumed < st.size
                    && c.seen != st.size
                    && let Some(tail) = read_from(&p, c.consumed)
                {
                    c.seen = st.size; // an unfinished last line isn't read again until it grows
                    if let Some(nl) = tail.iter().rposition(|b| *b == b'\n') {
                        c.events.extend(parse_limit_events(&tail[..=nl]));
                        c.consumed += nl as u64 + 1;
                    }
                }
                out.extend(c.events.iter().cloned());
                next.insert(p, c);
            }
        }
        self.cache = next;
        out
    }
}
