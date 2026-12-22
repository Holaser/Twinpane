//! Which window a claude:// link belongs to. Windows gives every such link to one program,
//! by default to Claude's main window; a Google sign-in started in a profile's window then
//! never gets its answer. When the user makes Twinpane the default, it passes them on.
//!
//! A link can carry a sign-in code: it is handed on and never stored, logged or shown.
//! Claude itself refuses a code in a window that did not ask for it.
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

const GOOGLE: &str = "claude://login/google-auth?";
/// Desktop notes this when it sends the user to the browser.
const STARTED: &str = "Using system browser for: /login/app-google-auth";
/// A busy window writes a lot while the user is in the browser.
const TAIL: u64 = 4 * 1024 * 1024;

/// Safe to hand on as one quoted argument.
pub fn is_link(url: &str) -> bool {
    url.get(..9).is_some_and(|s| s.eq_ignore_ascii_case("claude://"))
        && url.len() < 20_000
        && !url.ends_with('\\')
        && !url.chars().any(|c| c == '"' || c.is_control())
}

pub fn is_google_answer(url: &str) -> bool {
    url.get(..GOOGLE.len()).is_some_and(|s| s.eq_ignore_ascii_case(GOOGLE))
}

pub struct Window {
    /// None = the main window.
    pub data_dir: Option<PathBuf>,
    pub logs: PathBuf,
    pub signed_in: bool,
}

/// When a window last began a Google sign-in, as its log writes the time.
fn started(logs: &Path) -> Option<String> {
    // The log is renamed to main1.log when it is full.
    ["main.log", "main1.log"].iter().find_map(|name| {
        let mut f = std::fs::File::open(logs.join(name)).ok()?;
        let len = f.metadata().ok()?.len();
        f.seek(SeekFrom::Start(len.saturating_sub(TAIL))).ok()?;
        let mut tail = Vec::new();
        f.take(TAIL).read_to_end(&mut tail).ok()?;
        let text = String::from_utf8_lossy(&tail);
        let line = text.lines().rev().find(|l| l.contains(STARTED))?;
        line.get(..19).map(String::from)
    })
}

/// The open window that began a Google sign-in last. If no log tells, the only one nobody is
/// signed in to. None = the main window.
pub fn window_for_google(open: &[Window]) -> Option<&Path> {
    let last = open.iter().filter_map(|w| Some((started(&w.logs)?, w))).max_by(|a, b| a.0.cmp(&b.0));
    let mut waiting = open.iter().filter(|w| !w.signed_in);
    let w = last.map(|l| l.1).or_else(|| waiting.next().filter(|_| waiting.next().is_none()))?;
    w.data_dir.as_deref()
}
