//! A conversation in short, to tell what it was about: what the user wrote and the last
//! answer to each, from its beginning and its end.
use std::collections::HashMap;

use super::search::find;
use super::transcripts::{Message, Role};
use crate::core::text::clean;

#[derive(Clone, Debug, PartialEq)]
pub struct Entry {
    pub role: Role,
    pub ts: i64,
    pub text: String,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Conversation {
    pub entries: Vec<Entry>,
    /// Entries left out: before which one (or after the last), and how many.
    pub gaps: Vec<(usize, usize)>,
    /// The entry that was asked for.
    pub focus: Option<usize>,
}

const FIRST: usize = 30;
const LAST: usize = 10;
const LONGEST: usize = 1500;

/// Written into the user's messages by Claude Code; tag and content.
const NOTES: [&str; 7] = ["system-reminder", "task-notification", "local-command-caveat", "local-command-stdout", "local-command-stderr", "command-name", "command-message"];
/// Only the tag goes; the user wrote what is inside.
const MARKS: [&str; 2] = ["pasted_content", "command-args"];

/// The next `<name …>` or `</name …>` at or after `from`: where it starts and ends.
fn tag(s: &str, open: &str, from: usize) -> Option<(usize, usize)> {
    let mut at = from;
    loop {
        let start = at + s[at..].find(open)?;
        let after = start + open.len();
        if s[after..].starts_with([' ', '>']) {
            return Some((start, after + s[after..].find('>')? + 1));
        }
        at = after;
    }
}

/// `s` without the tags starting with `open`, each up to its `close` if there is one to look for.
fn without(s: &str, open: &str, close: Option<&str>) -> String {
    let (mut out, mut at) = (String::with_capacity(s.len()), 0);
    while let Some((start, end)) = tag(s, open, at) {
        out += &s[at..start];
        at = close.map_or(end, |c| tag(s, c, end).map_or(s.len(), |t| t.1));
    }
    out + &s[at..]
}

/// What the user wrote themself.
pub fn own_words(text: &str) -> String {
    let mut s = text.to_string();
    for name in NOTES {
        s = without(&s, &format!("<{name}"), Some(&format!("</{name}")));
    }
    for name in MARKS {
        s = without(&without(&s, &format!("<{name}"), None), &format!("</{name}"), None);
    }
    let s = s.trim();
    if s.starts_with("[Request interrupted") { String::new() } else { s.into() }
}

/// Around a message that was looked for.
const BEFORE: usize = 6;
const AFTER: usize = 10;

fn shown(text: &str) -> String {
    let mut out = String::new();
    let mut left = LONGEST;
    for l in text.lines() {
        if left == 0 {
            break;
        }
        let indent = l.len() - l.trim_start_matches(' ').len();
        let line = clean(l, left);
        // At most one empty line in a row.
        if line.is_empty() && (out.is_empty() || out.ends_with("\n\n")) {
            continue;
        }
        left -= line.chars().count();
        out += &" ".repeat(indent.min(12));
        out += &line;
        out.push('\n');
    }
    out.truncate(out.trim_end().len());
    if left == 0 {
        out.push('…');
    }
    out
}

/// The text from a little before the line with the first of `words`, if that is far down.
fn from_words<'t>(text: &'t str, words: &str) -> &'t str {
    let at = find(text, words).first().map_or(0, |r| r.start);
    if text[..at].chars().count() < LONGEST * 2 / 3 {
        return text;
    }
    let line = text[..at].rfind('\n').map_or(0, |i| i + 1);
    let near = text[..at].char_indices().rev().nth(200).map_or(0, |c| c.0);
    &text[line.max(near)..]
}

/// `full`: uuid -> whole text; a message without one isn't part of the talk.
pub fn conversation<'m>(messages: impl Iterator<Item = &'m Message>, full: &HashMap<Box<str>, String>, focus: Option<(&str, &str)>) -> Conversation {
    let mut all: Vec<Entry> = Vec::new();
    let mut wanted = None;
    for m in messages {
        let Some(t) = full.get(&m.uuid) else { continue };
        let text = if m.role == Role::User { own_words(t) } else { t.clone() };
        let this = focus.filter(|f| f.0 == &*m.uuid);
        let text = shown(this.map_or(text.as_str(), |f| from_words(&text, f.1)));
        if text.is_empty() {
            continue;
        }
        // Of an answer in many steps only the last one, which sums it up.
        if m.role == Role::Assistant && all.last().is_some_and(|e| e.role == Role::Assistant) && wanted != Some(all.len() - 1) {
            all.pop();
        }
        if this.is_some() {
            wanted = Some(all.len());
        }
        all.push(Entry { role: m.role, ts: m.ts, text });
    }
    if let Some(i) = wanted {
        let (from, to) = (i.saturating_sub(BEFORE), (i + AFTER + 1).min(all.len()));
        let gaps = [(0, from), (to - from, all.len() - to)].into_iter().filter(|g| g.1 > 0).collect();
        return Conversation { entries: all.drain(from..to).collect(), gaps, focus: Some(i - from) };
    }
    let skipped = all.len().saturating_sub(FIRST + LAST);
    all.drain(FIRST.min(all.len())..FIRST.min(all.len()) + skipped);
    Conversation { entries: all, gaps: if skipped > 0 { vec![(FIRST, skipped)] } else { Vec::new() }, focus: None }
}
