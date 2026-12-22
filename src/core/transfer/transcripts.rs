//! Read-only access to Claude Code transcripts (~/.claude/projects/*/<id>.jsonl).
//! Only `carry` ever writes one, and never without keeping what was there.
use std::collections::HashMap;
use std::io::{BufRead, BufReader, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use serde::Deserialize;
use serde_json::value::RawValue;

use super::io::{fix_lone_surrogates, is_uuid, stat_file};
use crate::core::time::parse_iso_ms;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Role {
    User,
    Assistant,
}

#[derive(Clone, Debug)]
pub struct Message {
    pub uuid: Box<str>,
    pub role: Role,
    pub ts: i64,
    /// Prose only, trimmed, at most 200 characters; empty for pure tool traffic.
    pub text: Box<str>,
    pub tools: u32,
    /// Position among the file's lines that carry a uuid.
    pub at: u32,
}

#[derive(Clone, Debug, Default)]
pub struct Transcript {
    /// uuid -> position
    pub uuids: HashMap<Box<str>, u32>,
    /// Position of the line each line continues; NO_PARENT for the first. One file can hold
    /// several branches: a rewind, or two accounts that both went on from the same message.
    parents: Vec<u32>,
    /// In file order.
    pub messages: Vec<Message>,
    pub first_ts: i64,
    /// Of the last message; other lines (attachments, notes) don't count as use.
    pub last_ts: i64,
    pub title: String,
    title_is_custom: bool,
    /// Distinct working folders, in order of appearance (the first few).
    pub cwds: Vec<String>,
    /// Model of the last real answer.
    pub model: String,
    pub from_desktop: bool,
    /// Account that last ran it, where Claude Code noted that (some versions only).
    pub owner: String,
}

impl Transcript {
    pub fn prose(&self) -> impl Iterator<Item = &Message> {
        self.messages.iter().filter(|m| !m.text.is_empty())
    }
    pub fn message_at(&self, at: u32) -> Option<&Message> {
        self.messages.binary_search_by_key(&at, |m| m.at).ok().map(|i| &self.messages[i])
    }
    /// The line and everything before it in its own branch, newest first.
    pub fn branch(&self, tip: u32) -> impl Iterator<Item = u32> {
        std::iter::successors(Some(tip), |at| self.parents.get(*at as usize).copied().filter(|p| *p != NO_PARENT))
    }
}

const NO_PARENT: u32 = u32::MAX;

impl Body<'_> {
    /// The written text and the number of tool calls.
    fn prose(&self) -> (String, u32) {
        let (mut prose, mut tools) = (String::new(), 0);
        if let Some(s) = text(self.content) {
            prose = s;
        } else if let Some(blocks) = self.content.and_then(|c| serde_json::from_str::<Vec<&RawValue>>(c.get()).ok()) {
            for b in blocks.iter().filter_map(|b| serde_json::from_str::<Block>(b.get()).ok()) {
                match text(b.kind).as_deref() {
                    Some("text") => {
                        if !prose.is_empty() {
                            prose.push('\n');
                        }
                        prose += &text(b.text).unwrap_or_default();
                    }
                    Some("tool_use") => tools += 1,
                    _ => {}
                }
            }
        }
        (prose, tools)
    }
}

/// Every field raw, so one of an unexpected type never drops the whole line.
#[derive(Deserialize)]
struct Line<'a> {
    #[serde(borrow, default)]
    uuid: Option<&'a RawValue>,
    #[serde(borrow, default, rename = "parentUuid")]
    parent: Option<&'a RawValue>,
    /// Across a /compact, where parentUuid is null.
    #[serde(borrow, default, rename = "logicalParentUuid")]
    logical_parent: Option<&'a RawValue>,
    #[serde(borrow, default, rename = "type")]
    kind: Option<&'a RawValue>,
    #[serde(borrow, default)]
    timestamp: Option<&'a RawValue>,
    #[serde(borrow, default)]
    message: Option<&'a RawValue>,
    #[serde(borrow, default)]
    cwd: Option<&'a RawValue>,
    #[serde(borrow, default)]
    entrypoint: Option<&'a RawValue>,
    #[serde(borrow, default, rename = "customTitle")]
    custom_title: Option<&'a RawValue>,
    #[serde(borrow, default, rename = "aiTitle")]
    ai_title: Option<&'a RawValue>,
    #[serde(borrow, default, rename = "accountUuid")]
    account: Option<&'a RawValue>,
    #[serde(borrow, default, rename = "isMeta")]
    meta: Option<&'a RawValue>,
    #[serde(borrow, default, rename = "isCompactSummary")]
    summary: Option<&'a RawValue>,
}

#[derive(Deserialize)]
struct Body<'a> {
    #[serde(borrow, default)]
    content: Option<&'a RawValue>,
    #[serde(borrow, default)]
    model: Option<&'a RawValue>,
}

#[derive(Deserialize)]
struct Block<'a> {
    #[serde(borrow, default, rename = "type")]
    kind: Option<&'a RawValue>,
    #[serde(borrow, default)]
    text: Option<&'a RawValue>,
}

fn text(r: Option<&RawValue>) -> Option<String> {
    let s = r?.get();
    if !s.starts_with('"') {
        return None;
    }
    serde_json::from_str(s).ok().or_else(|| serde_json::from_str(&fix_lone_surrogates(s)?).ok())
}

fn clip(s: &str, n: usize) -> Box<str> {
    let s = s.trim();
    s.char_indices().nth(n).map_or(s, |(i, _)| &s[..i]).into()
}

impl Transcript {
    pub fn parse(bytes: &[u8]) -> Transcript {
        let mut t = Transcript::default();
        t.append(bytes);
        t
    }

    fn append(&mut self, bytes: &[u8]) {
        for line in bytes.split(|b| *b == b'\n') {
            if let Ok(s) = std::str::from_utf8(line)
                && !s.trim().is_empty()
            {
                self.line(s);
            }
        }
    }

    fn line(&mut self, s: &str) {
        let Ok(l) = serde_json::from_str::<Line>(s) else { return };
        let kind = text(l.kind).unwrap_or_default();
        match kind.as_str() {
            "custom-title" => {
                if let Some(t) = text(l.custom_title).filter(|t| !t.trim().is_empty()) {
                    self.title = t;
                    self.title_is_custom = true;
                }
            }
            "ai-title" if !self.title_is_custom => {
                if let Some(t) = text(l.ai_title).filter(|t| !t.trim().is_empty()) {
                    self.title = t;
                }
            }
            "session-owner" => self.owner = text(l.account).unwrap_or_default(),
            _ => {}
        }
        let Some(uuid) = text(l.uuid).filter(|u| !u.is_empty()).map(String::into_boxed_str) else { return };
        if self.uuids.contains_key(&uuid) {
            return;
        }
        let at = self.uuids.len() as u32;
        // Always an earlier line, so branches can't loop. Unknown: the line before.
        let known = |p| text(p).and_then(|u| self.uuids.get(u.as_str()).copied());
        self.parents.push(known(l.parent).or_else(|| known(l.logical_parent)).unwrap_or(at.checked_sub(1).unwrap_or(NO_PARENT)));
        self.uuids.insert(uuid.clone(), at);
        let ts = text(l.timestamp).map_or(0, |s| parse_iso_ms(&s));
        if self.first_ts == 0 {
            self.first_ts = ts;
        }
        if self.cwds.len() < 8
            && let Some(c) = text(l.cwd)
            && !self.cwds.contains(&c)
        {
            self.cwds.push(c);
        }
        if !self.from_desktop {
            self.from_desktop = text(l.entrypoint).is_some_and(|e| e.starts_with("claude-desktop"));
        }
        let role = match kind.as_str() {
            "user" => Role::User,
            "assistant" => Role::Assistant,
            _ => return,
        };
        self.last_ts = self.last_ts.max(ts);
        let body = l.message.and_then(|m| serde_json::from_str::<Body>(m.get()).ok());
        if role == Role::Assistant
            && let Some(m) = body.as_ref().and_then(|b| text(b.model)).filter(|m| m != "<synthetic>")
        {
            self.model = m;
        }
        let (prose, tools) = body.map_or_else(Default::default, |b| b.prose());
        self.messages.push(Message { uuid, role, ts, text: clip(&prose, 200), tools, at });
    }
}

struct Cached {
    mtime_ms: f64,
    size: u64,
    /// Bytes parsed so far, up to the last complete line, and the few bytes before that point.
    consumed: u64,
    mark: Vec<u8>,
    value: Arc<Transcript>,
}

const MARK: u64 = 128;

#[derive(Default)]
pub struct TranscriptReader {
    index: HashMap<String, PathBuf>,
    cache: HashMap<PathBuf, Cached>,
}

impl TranscriptReader {
    /// id -> file, rebuilt per call (a directory listing; cheap). The same id in two project
    /// folders: the larger, more complete file counts.
    pub fn index(&mut self, projects_root: &Path) {
        self.index.clear();
        let mut sizes: HashMap<String, u64> = HashMap::new();
        for d in std::fs::read_dir(projects_root).into_iter().flatten().flatten() {
            if !d.path().is_dir() {
                continue;
            }
            for f in std::fs::read_dir(d.path()).into_iter().flatten().flatten() {
                let name = f.file_name();
                let Some(id) = name.to_str().and_then(|n| n.strip_suffix(".jsonl")).filter(|i| is_uuid(i)) else { continue };
                let size = f.metadata().map_or(0, |m| m.len());
                if sizes.get(id).is_none_or(|s| size > *s) {
                    sizes.insert(id.into(), size);
                    self.index.insert(id.into(), f.path());
                }
            }
        }
        let live: std::collections::HashSet<&PathBuf> = self.index.values().collect();
        self.cache.retain(|p, _| live.contains(p));
    }

    pub fn ids(&self) -> impl Iterator<Item = (&str, &Path)> {
        self.index.iter().map(|(k, v)| (k.as_str(), v.as_path()))
    }
    pub fn path(&self, id: &str) -> Option<PathBuf> {
        self.index.get(id).cloned()
    }
    pub fn has(&self, id: &str) -> bool {
        self.index.contains_key(id)
    }

    /// uuid -> whole text of the messages a person would read (`Message` holds only the start
    /// of it), without what Claude Code itself put in. Reads the file again; nothing is kept.
    pub fn full_texts(&self, id: &str) -> std::io::Result<HashMap<Box<str>, String>> {
        let path = self.index.get(id).ok_or(std::io::ErrorKind::NotFound)?;
        let mut out = HashMap::new();
        for line in BufReader::new(std::fs::File::open(path)?).split(b'\n') {
            let line = line?;
            let Some(l) = std::str::from_utf8(&line).ok().and_then(|s| serde_json::from_str::<Line>(s).ok()) else { continue };
            let set = |r: Option<&RawValue>| r.is_some_and(|r| r.get() == "true");
            if !matches!(text(l.kind).as_deref(), Some("user" | "assistant")) || set(l.meta) || set(l.summary) {
                continue;
            }
            let (Some(uuid), Some(b)) = (text(l.uuid), l.message.and_then(|m| serde_json::from_str::<Body>(m.get()).ok())) else { continue };
            let (prose, _) = b.prose();
            if !prose.trim().is_empty() {
                out.entry(uuid.into()).or_insert(prose);
            }
        }
        Ok(out)
    }

    /// None if the id has no file or it can't be read. Transcripts only grow: when one did,
    /// just the new part is parsed.
    pub fn load(&mut self, id: &str) -> Option<Arc<Transcript>> {
        let path = self.index.get(id)?.clone();
        let st = stat_file(&path)?;
        if let Some(c) = self.cache.get(&path)
            && c.mtime_ms == st.mtime_ms
            && c.size == st.size
            && c.consumed == st.size
        {
            return Some(c.value.clone());
        }
        let mut f = std::fs::File::open(&path).ok()?;
        let mut base = None;
        if let Some(c) = self.cache.remove(&path)
            && st.size >= c.consumed
        {
            // Still the same file? The bytes before the resume point must be unchanged.
            let mut mark = vec![0; c.mark.len()];
            f.seek(SeekFrom::Start(c.consumed - c.mark.len() as u64)).ok()?;
            if f.read_exact(&mut mark).is_ok() && mark == c.mark {
                base = Some(c);
            }
        }
        let (consumed, mark, mut value) = match base {
            Some(c) => (c.consumed, c.mark, c.value),
            None => (0, Vec::new(), Arc::new(Transcript::default())),
        };
        f.seek(SeekFrom::Start(consumed)).ok()?;
        let mut tail = Vec::new();
        f.read_to_end(&mut tail).ok()?;
        let complete = tail.iter().rposition(|b| *b == b'\n').map_or(0, |i| i + 1);
        Arc::make_mut(&mut value).append(&tail[..complete]);
        let mark = if complete == 0 { mark } else { tail[complete.saturating_sub(MARK as usize)..complete].to_vec() };
        let c = Cached { mtime_ms: st.mtime_ms, size: st.size, consumed: consumed + complete as u64, mark, value: value.clone() };
        self.cache.insert(path, c);
        if complete < tail.len() {
            // A last line without its newline: shown now, parsed again once it is complete.
            Arc::make_mut(&mut value).append(&tail[complete..]);
        }
        Some(value)
    }
}
