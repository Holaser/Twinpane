//! Path comparison the Windows way: case-insensitive, normalised.
use std::ffi::OsStr;
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::path::{Path, PathBuf};

use windows::Win32::Globalization::{CSTR_EQUAL, CompareStringOrdinal};

/// Null-terminated UTF-16, for Win32 calls.
pub fn wide(s: impl AsRef<OsStr>) -> Vec<u16> {
    s.as_ref().encode_wide().chain(Some(0)).collect()
}

/// Absolute, normalised, no trailing separator; for comparing and storing.
pub fn normalize(p: &Path) -> PathBuf {
    let abs = std::path::absolute(p).unwrap_or_else(|_| p.to_path_buf());
    let mut w: Vec<u16> = abs.as_os_str().encode_wide().map(|c| if c == b'/' as u16 { b'\\' as u16 } else { c }).collect();
    while w.len() > 3 && w.last() == Some(&(b'\\' as u16)) {
        w.pop();
    }
    std::ffi::OsString::from_wide(&w).into()
}

pub fn iequals(a: &OsStr, b: &OsStr) -> bool {
    let (a, b): (Vec<u16>, Vec<u16>) = (a.encode_wide().collect(), b.encode_wide().collect());
    iequals_w(&a, &b)
}

fn iequals_w(a: &[u16], b: &[u16]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    // SAFETY: both slices are valid for their lengths, which the binding passes along.
    a.is_empty() || unsafe { CompareStringOrdinal(a, b, true) == CSTR_EQUAL }
}

pub fn same_path(a: &Path, b: &Path) -> bool {
    iequals(normalize(a).as_os_str(), normalize(b).as_os_str())
}

/// True if `child` is `parent` itself or lies somewhere below it.
pub fn is_within(child: &Path, parent: &Path) -> bool {
    let c: Vec<u16> = normalize(child).as_os_str().encode_wide().collect();
    let p: Vec<u16> = normalize(parent).as_os_str().encode_wide().collect();
    let sep = b'\\' as u16;
    if p.is_empty() || c.len() < p.len() || !iequals_w(&c[..p.len()], &p) {
        return false;
    }
    c.len() == p.len() || p.last() == Some(&sep) || c[p.len()] == sep
}

/// File or folder name as text (for display).
pub fn name_of(p: &Path) -> String {
    p.file_name().unwrap_or(p.as_os_str()).to_string_lossy().into_owned()
}

/// Value of an environment variable holding a folder; None when unset or not absolute.
pub fn env_dir(name: &str) -> Option<PathBuf> {
    let p = PathBuf::from(std::env::var_os(name)?);
    p.is_absolute().then_some(p)
}
