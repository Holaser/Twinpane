//! Small file, hash, id and JSON helpers shared by the transfer modules.
use std::io;
use std::path::Path;

use serde_json::Value;
use sha2::{Digest, Sha256};

use crate::core::fs_link::random_bytes;
use crate::core::time::filetime_ms;

pub use crate::core::cmdline::is_uuid;

/// Records keep their original field order when rewritten (serde_json `preserve_order`).
pub type Json = Value;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Code {
    BadRequest,
    NotFound,
    UnknownFormat,
    TranscriptMissing,
    NoOrg,
    LeaderUnreadable,
    Diverged,
    DesktopLocked,
    ChangedMeanwhile,
    WriteFailed,
    Nothing,
    StaleUndo,
    UndoConflict,
    BadBackup,
    NoDesktop,
}

#[derive(Clone, Debug)]
pub struct TransferError {
    pub code: Code,
    pub msg: String,
    /// Undo conflicts: id and description of the operation.
    pub op: Option<(String, String)>,
}

impl std::fmt::Display for TransferError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.msg)
    }
}

pub type Res<T> = Result<T, TransferError>;

pub fn err<T>(code: Code, msg: impl Into<String>) -> Res<T> {
    Err(TransferError { code, msg: msg.into(), op: None })
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FileStat {
    pub mtime_ms: f64,
    pub created_ms: f64,
    pub size: u64,
    pub is_dir: bool,
}

pub fn stat_file(p: &Path) -> Option<FileStat> {
    use std::os::windows::fs::MetadataExt;
    let m = std::fs::metadata(p).ok()?;
    let created = m.creation_time();
    Some(FileStat {
        mtime_ms: filetime_ms(m.last_write_time()),
        created_ms: if created == 0 { 0.0 } else { filetime_ms(created) },
        size: m.file_size(),
        is_dir: m.is_dir(),
    })
}

/// File content; None only when it doesn't exist. Any other failure is an error, so an
/// unreadable file is never mistaken for a missing one.
pub fn read_opt(p: &Path) -> io::Result<Option<Vec<u8>>> {
    match std::fs::read(p) {
        Ok(b) => Ok(Some(b)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

pub fn sha256_hex(bytes: &[u8]) -> String {
    Sha256::digest(bytes).iter().map(|b| format!("{b:02x}")).collect()
}

pub fn random_uuid() -> String {
    let mut b: [u8; 16] = random_bytes();
    b[6] = (b[6] & 0x0F) | 0x40;
    b[8] = (b[8] & 0x3F) | 0x80;
    let h: String = b.iter().map(|x| format!("{x:02x}")).collect();
    format!("{}-{}-{}-{}-{}", &h[..8], &h[8..12], &h[12..16], &h[16..20], &h[20..])
}

/// JSON.stringify writes half an emoji (a string cut in the middle) as a lone "\ud83d",
/// which strict parsers refuse. Replaces those escapes with U+FFFD; None if there are none.
pub fn fix_lone_surrogates(s: &str) -> Option<String> {
    let b = s.as_bytes();
    let unit = |i: usize| -> Option<u16> {
        let h = b.get(i..i + 6).filter(|h| h.starts_with(b"\\u"))?;
        u16::from_str_radix(std::str::from_utf8(&h[2..]).ok()?, 16).ok()
    };
    let (mut out, mut from, mut i) = (String::new(), 0, 0);
    while i < b.len() {
        if b[i] != b'\\' {
            i += 1;
            continue;
        }
        match unit(i) {
            Some(0xD800..=0xDBFF) if matches!(unit(i + 6), Some(0xDC00..=0xDFFF)) => i += 12,
            Some(0xD800..=0xDFFF) => {
                out.push_str(&s[from..i]);
                out.push_str("\\ufffd");
                i += 6;
                from = i;
            }
            _ => i += 2, // any other escape, including "\\"
        }
    }
    if out.is_empty() {
        return None;
    }
    out.push_str(&s[from..]);
    Some(out)
}

pub fn parse_json(bytes: &[u8]) -> Option<Json> {
    let s = std::str::from_utf8(bytes).ok()?;
    let s = s.strip_prefix('\u{feff}').unwrap_or(s);
    serde_json::from_str(s).ok().or_else(|| serde_json::from_str(&fix_lone_surrogates(s)?).ok())
}
