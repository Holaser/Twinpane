//! Finding a conversation by something said in it. Upper and lower case and Turkish letters
//! count as the same ("siparis" finds "Sipariş").
use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::sync::Arc;

use super::contexts::views;
use super::io::{FileStat, stat_file};
use super::ops::TransferOps;
use super::reading::own_words;
use super::store::TransferStore;
use super::transcripts::Role;
use crate::core::text::clean;

/// One conversation; its newest message with the words.
#[derive(Clone, Debug, PartialEq)]
pub struct Hit {
    /// Context, or lost conversation.
    pub context: String,
    /// The copy that shows the message.
    pub record: String,
    pub title: String,
    /// Accounts that list it; none = lost.
    pub accounts: Vec<String>,
    /// "" = only the title matches.
    pub message: String,
    pub role: Role,
    pub ts: i64,
    /// The words with a little text around them.
    pub excerpt: String,
    /// Messages with the words.
    pub count: usize,
}

/// Message -> its whole text.
type Whole = HashMap<Box<str>, String>;

/// Whole texts of the conversation files searched so far.
#[derive(Default)]
pub struct Texts(HashMap<String, (FileStat, Arc<Whole>)>);

pub const MOST: usize = 50;

/// One character for one, so positions stay the same.
fn fold(c: char) -> char {
    match c {
        'ı' | 'I' | 'İ' | 'î' | 'Î' => 'i',
        'ş' | 'Ş' => 's',
        'ğ' | 'Ğ' => 'g',
        'ç' | 'Ç' => 'c',
        'ö' | 'Ö' => 'o',
        'ü' | 'Ü' | 'û' | 'Û' => 'u',
        'â' | 'Â' => 'a',
        c if c.is_ascii() => c.to_ascii_lowercase(),
        c => c.to_lowercase().next().unwrap_or(c),
    }
}

fn words(query: &str) -> Vec<Vec<char>> {
    query.split_whitespace().map(|w| w.chars().map(fold).collect()).collect()
}

/// Where the words of `query` stand in `text` (bytes), in order; empty unless all of them do.
pub fn find(text: &str, query: &str) -> Vec<Range<usize>> {
    find_words(text, &words(query))
}

fn find_words(text: &str, words: &[Vec<char>]) -> Vec<Range<usize>> {
    let chars: Vec<(usize, char)> = text.char_indices().map(|(i, c)| (i, fold(c))).collect();
    let mut out: Vec<Range<usize>> = Vec::new();
    for w in words {
        let before = out.len();
        let mut i = 0;
        while i + w.len() <= chars.len() {
            if chars[i].1 == w[0] && chars[i..i + w.len()].iter().map(|c| c.1).eq(w.iter().copied()) {
                let end = chars.get(i + w.len()).map_or(text.len(), |c| c.0);
                out.push(chars[i].0..end);
                i += w.len();
            } else {
                i += 1;
            }
        }
        if out.len() == before {
            return Vec::new();
        }
    }
    out.sort_by_key(|r| (r.start, r.end));
    // "sipariş" and "sipa" may cover the same place.
    out.dedup_by(|b, a| {
        let over = b.start < a.end;
        if over {
            a.end = a.end.max(b.end);
        }
        over
    });
    out
}

/// One line around the first place.
fn excerpt(text: &str, at: &Range<usize>) -> String {
    let start = text[..at.start].char_indices().rev().take(50).last().map_or(at.start, |c| c.0);
    // From the beginning of a word.
    let start = if start == 0 { 0 } else { text[start..at.start].find(char::is_whitespace).map_or(start, |i| start + i) };
    let cut = if start > 0 { "…" } else { "" };
    let line: String = text[start..].split_whitespace().take(60).collect::<Vec<_>>().join(" ");
    format!("{cut}{}", clean(&line, 240))
}

impl TransferOps {
    fn texts(&mut self, id: &str) -> Arc<Whole> {
        let Some(st) = self.transcripts.path(id).and_then(|p| stat_file(&p)) else { return Arc::default() };
        if let Some((_, t)) = self.texts.0.get(id).filter(|(old, _)| *old == st) {
            return t.clone();
        }
        let t = Arc::new(self.transcripts.full_texts(id).unwrap_or_default());
        self.texts.0.insert(id.into(), (st, t.clone()));
        t
    }

    /// Conversations that contain every word of `query` in one message or in their title,
    /// newest first. Side sessions only if `side`.
    pub fn search(&mut self, store: &TransferStore, query: &str, side: bool) -> Vec<Hit> {
        let words = words(query);
        if words.is_empty() {
            return Vec::new();
        }
        let snap = self.snapshot(store);
        let mut out = Vec::new();
        for ctx in &snap.contexts {
            if !side && ctx.records.iter().all(super::ops::is_side_session) {
                continue;
            }
            let mut accounts: Vec<String> = Vec::new();
            for r in &ctx.records {
                if !accounts.contains(&r.account_id) {
                    accounts.push(r.account_id.clone());
                }
            }
            let all = views(ctx, &mut self.transcripts);
            let mut hit = Hit {
                context: ctx.id.clone(),
                record: String::new(),
                title: ctx.title.clone(),
                accounts,
                message: String::new(),
                role: Role::User,
                ts: all.iter().map(|v| v.last_ts).max().unwrap_or(0),
                excerpt: String::new(),
                count: 0,
            };
            let mut seen: HashSet<Box<str>> = HashSet::new();
            for v in &all {
                let texts = self.texts(v.r.cli_id());
                for m in v.messages() {
                    let Some(t) = texts.get(&m.uuid).filter(|_| seen.insert(m.uuid.clone())) else { continue };
                    hit.look(&m.uuid, m.role, m.ts, t, &v.r.key, &words);
                }
            }
            out.extend(hit.found(&words));
        }
        for o in self.orphans(&snap) {
            let (Some(t), texts) = (self.transcripts.load(&o.id), self.texts(&o.id)) else { continue };
            let mut hit = Hit {
                context: o.id,
                record: String::new(),
                title: o.title,
                accounts: Vec::new(),
                message: String::new(),
                role: Role::User,
                ts: o.last_ts,
                excerpt: String::new(),
                count: 0,
            };
            for m in &t.messages {
                if let Some(t) = texts.get(&m.uuid) {
                    hit.look(&m.uuid, m.role, m.ts, t, "", &words);
                }
            }
            out.extend(hit.found(&words));
        }
        out.sort_by_key(|h| std::cmp::Reverse(h.ts));
        out.truncate(MOST);
        out
    }
}

impl Hit {
    fn look(&mut self, uuid: &str, role: Role, ts: i64, text: &str, record: &str, words: &[Vec<char>]) {
        let own;
        let text = if role == Role::User {
            own = own_words(text);
            &own
        } else {
            text
        };
        let at = find_words(text, words);
        let Some(first) = at.first() else { return };
        self.count += 1;
        if self.count == 1 || ts >= self.ts {
            (self.message, self.record, self.role, self.ts) = (uuid.into(), record.into(), role, ts);
            self.excerpt = excerpt(text, first);
        }
    }

    fn found(self, words: &[Vec<char>]) -> Option<Hit> {
        (self.count > 0 || !find_words(&self.title, words).is_empty()).then_some(self)
    }
}
