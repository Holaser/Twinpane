//! Conversations that exist on disk but are in no account's list.
//!
//! A window whose records couldn't be saved (see `profile_service`) left its new
//! conversations and new branches of old ones only as conversation files.
use std::collections::HashSet;
use std::path::{Component, Path, Prefix};
use std::sync::Arc;

use super::sessions::Record;
use crate::core::text::clean;
use super::reading::own_words;
use super::transcripts::{Role, Transcript, TranscriptReader};

#[derive(Clone, Debug, PartialEq)]
pub struct Orphan {
    pub id: String,
    pub title: String,
    pub cwd: String,
    pub model: String,
    pub first_ts: i64,
    pub last_ts: i64,
    pub message_count: usize,
    /// Account that ran it, if the file says so; usually empty.
    pub owner: String,
    /// Listed conversations it shares history with.
    pub related: Vec<String>,
    /// Older unlisted stretches of this same conversation, not shown on their own.
    pub parts: Vec<String>,
}

/// Claude Code's project folder name for a working folder: everything but letters and
/// digits becomes "-".
pub fn encode_cwd(cwd: &str) -> String {
    cwd.encode_utf16().map(|c| char::from_u32(c as u32).filter(char::is_ascii_alphanumeric).unwrap_or('-')).collect()
}

/// A full path on a drive of this computer. Merely looking at one on the network (`\\\\server\\…`)
/// signs the user in there, so a path that came with a file is checked with this first.
pub fn on_local_drive(path: &str) -> bool {
    let p = Path::new(path);
    p.is_absolute() && matches!(p.components().next(), Some(Component::Prefix(x)) if matches!(x.kind(), Prefix::Disk(_)))
}

/// Its own title, else its first words.
pub fn title_of(t: &Transcript) -> String {
    let title = if t.title.trim().is_empty() {
        let first = t.prose().filter(|m| m.role == Role::User).take(10).map(|m| own_words(&m.text)).find(|s| !s.is_empty()).unwrap_or_default();
        let line = first.lines().next().unwrap_or("");
        let cut = if line.chars().count() > 70 { "…" } else { "" };
        line.chars().take(70).collect::<String>() + cut
    } else {
        t.title.clone()
    };
    let title = clean(&title, 200);
    if title.is_empty() { "Adsız oturum".into() } else { title }
}

pub fn find_orphans<'a>(records: impl Iterator<Item = &'a Record>, reader: &mut TranscriptReader) -> Vec<Orphan> {
    let mut listed: HashSet<String> = HashSet::new();
    // Folders by name: one brought in from another computer names only that one's.
    let mut folders: Vec<String> = Vec::new();
    for r in records {
        folders.push(r.str("cwd").into());
        listed.extend(r.chain().into_iter().map(String::from));
        listed.insert(r.str("lastAssistantCliSessionId").into());
    }
    let all: Vec<(String, String)> = reader
        .ids()
        .map(|(id, p)| (id.to_string(), p.parent().and_then(Path::file_name).map_or(String::new(), |d| d.to_string_lossy().into_owned())))
        .collect();
    let mut loaded: Vec<(String, String, Arc<Transcript>)> = Vec::new();
    let mut known: Vec<(String, Arc<Transcript>)> = Vec::new();
    for (id, folder) in all {
        let Some(t) = reader.load(&id) else { continue };
        if listed.contains(&id) {
            known.push((id, t));
        } else if t.from_desktop && t.prose().next().is_some() {
            loaded.push((id, folder, t));
        }
    }
    // Everything in it is also in a listed conversation, or in a longer unlisted one: an
    // older branch, nothing to recover.
    let part_of = |t: &Transcript, k: &Transcript| t.prose().all(|m| k.uuids.contains_key(&m.uuid));
    loaded.sort_by_key(|(_, _, t)| std::cmp::Reverse((t.messages.len(), t.last_ts)));
    let mut whole: Vec<(String, String, Arc<Transcript>, Vec<String>)> = Vec::new();
    for (id, folder, t) in loaded {
        if known.iter().any(|(_, k)| part_of(&t, k)) {
            continue;
        }
        match whole.iter_mut().find(|w| part_of(&t, &w.2)) {
            Some(w) => w.3.push(id),
            None => whole.push((id, folder, t, Vec::new())),
        }
    }
    let mut out = Vec::new();
    for (id, folder, t, parts) in whole {
        let mut related: Vec<(i64, String)> = known
            .iter()
            .filter(|(_, k)| t.messages.iter().any(|m| k.uuids.contains_key(&m.uuid)))
            .map(|(id, k)| (k.last_ts, id.clone()))
            .collect();
        related.sort();
        let Some(cwd) = t.cwds.iter().chain(&folders).find(|c| encode_cwd(c) == folder).or_else(|| t.cwds.iter().find(|c| on_local_drive(c))) else { continue };
        out.push(Orphan {
            id,
            title: title_of(&t),
            cwd: cwd.clone(),
            model: t.model.clone(),
            first_ts: t.first_ts,
            last_ts: t.last_ts,
            message_count: t.prose().count(),
            owner: t.owner.clone(),
            related: related.into_iter().map(|(_, id)| id).collect(),
            parts,
        });
    }
    out.sort_by_key(|o| std::cmp::Reverse(o.last_ts));
    out
}
