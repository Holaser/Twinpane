//! Small append-only log in the app's data folder, for troubleshooting.
//! Conversation titles, account ids in full and file contents are never written here.
use std::fs::{File, OpenOptions};
use std::io::Write;
use std::path::Path;
use std::sync::Mutex;

use super::time;

static FILE: Mutex<Option<File>> = Mutex::new(None);

/// A log over 1 MB is kept once as "<name>.eski" and a new one started.
pub fn open(file: &Path) {
    if let Some(dir) = file.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    if std::fs::metadata(file).is_ok_and(|m| m.len() > 1024 * 1024) {
        let mut old = file.as_os_str().to_owned();
        old.push(".eski");
        let _ = std::fs::rename(file, old);
    }
    *FILE.lock().unwrap_or_else(|e| e.into_inner()) = OpenOptions::new().append(true).create(true).open(file).ok();
}

pub fn info(msg: impl AsRef<str>) {
    write("info", msg.as_ref());
}
pub fn error(msg: impl AsRef<str>) {
    write("hata", msg.as_ref());
}

fn write(level: &str, msg: &str) {
    let mut g = FILE.lock().unwrap_or_else(|e| e.into_inner());
    let Some(f) = g.as_mut() else { return };
    let t = time::local(time::now_ms());
    // People attach this file to reports; their user name is in every path.
    let home = std::env::var("USERPROFILE").ok().filter(|h| h.len() > 3);
    let msg = home.map_or(msg.to_string(), |h| msg.replace(&h, "%USERPROFILE%"));
    // One entry = one line, whatever the message contains.
    let msg: String = msg.chars().map(|c| if c.is_control() { ' ' } else { c }).collect();
    let _ = writeln!(
        f,
        "{:04}-{:02}-{:02} {:02}:{:02}:{:02} [{level}] {msg}",
        t.year, t.month, t.day, t.hour, t.minute, t.second
    );
}
