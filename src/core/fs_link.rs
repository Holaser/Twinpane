//! Directory junctions and a delete that never follows them.
//!
//! A profile's claude-code-sessions folder is a junction to the main Desktop's one.
//! Deleting "through" it would wipe the main session list, so every delete in this app
//! goes through `remove_tree_no_follow`, which removes a junction as a link only.
use std::ffi::OsString;
use std::fs::OpenOptions;
use std::io::{self, Write};
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
use std::os::windows::io::AsRawHandle;
use std::path::{Path, PathBuf};
use std::time::Duration;

use windows::Win32::Foundation::{GENERIC_WRITE, HANDLE};
use windows::Win32::Storage::FileSystem::{
    FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT, FILE_NAME_NORMALIZED, GetFinalPathNameByHandleW,
    MAXIMUM_REPARSE_DATA_BUFFER_SIZE, MOVEFILE_REPLACE_EXISTING, MOVEFILE_WRITE_THROUGH, MoveFileExW,
};
use windows::Win32::System::IO::DeviceIoControl;
use windows::Win32::System::Ioctl::{FSCTL_GET_REPARSE_POINT, FSCTL_SET_REPARSE_POINT};
use windows::core::PCWSTR;

use super::paths::{normalize, wide};

const ATTR_REPARSE: u32 = 0x400;
const TAG_MOUNT_POINT: u32 = 0xA000_0003;
/// Bytes before the path buffer in a mount-point REPARSE_DATA_BUFFER.
const HEADER: usize = 16;

/// `\\?\` form, so long paths work in direct Win32 calls.
fn long_path(p: &Path) -> PathBuf {
    let n = normalize(p);
    let s = n.as_os_str().to_string_lossy();
    let mut out = OsString::new();
    if s.starts_with(r"\\?\") {
        return n;
    } else if s.starts_with(r"\\") {
        out.push(r"\\?\UNC\");
        let rest: Vec<u16> = n.as_os_str().encode_wide().skip(2).collect();
        out.push(OsString::from_wide(&rest));
    } else {
        out.push(r"\\?\");
        out.push(n.as_os_str());
    }
    out.into()
}

pub fn is_reparse_point(p: &Path) -> bool {
    std::fs::symlink_metadata(p).is_ok_and(|m| m.file_attributes() & ATTR_REPARSE != 0)
}

fn open_reparse(p: &Path, write: bool) -> io::Result<std::fs::File> {
    OpenOptions::new()
        .access_mode(if write { GENERIC_WRITE.0 } else { 0 })
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT.0 | FILE_FLAG_BACKUP_SEMANTICS.0)
        .open(long_path(p))
}

/// Creates `link` as a junction pointing at `target`. `link` must not exist.
pub fn create_junction(link: &Path, target: &Path) -> Result<(), String> {
    let print: Vec<u16> = normalize(target).as_os_str().encode_wide().collect();
    let sub: Vec<u16> = r"\??\".encode_utf16().chain(print.iter().copied()).collect();
    let (sub_len, print_len) = (sub.len() * 2, print.len() * 2);
    let data_len = HEADER - 8 + sub_len + 2 + print_len + 2;
    if data_len + 8 > MAXIMUM_REPARSE_DATA_BUFFER_SIZE as usize {
        return Err("Bağlantı kurulamadı: yol çok uzun".into());
    }
    let mut buf = Vec::with_capacity(8 + data_len);
    buf.extend_from_slice(&TAG_MOUNT_POINT.to_le_bytes());
    for v in [data_len, 0, 0, sub_len, sub_len + 2, print_len] {
        buf.extend_from_slice(&(v as u16).to_le_bytes());
    }
    for part in [&sub, &print] {
        part.iter().for_each(|c| buf.extend_from_slice(&c.to_le_bytes()));
        buf.extend_from_slice(&[0, 0]);
    }

    std::fs::create_dir(long_path(link)).map_err(|e| format!("Bağlantı klasörü oluşturulamadı: {e}"))?;
    let set = || -> Result<(), String> {
        let f = open_reparse(link, true).map_err(|e| format!("Bağlantı açılamadı: {e}"))?;
        let mut ret = 0;
        // SAFETY: the handle is open for the call and `buf` is a complete reparse buffer of the given length.
        unsafe {
            DeviceIoControl(
                HANDLE(f.as_raw_handle()),
                FSCTL_SET_REPARSE_POINT,
                Some(buf.as_ptr().cast()),
                buf.len() as u32,
                None,
                0,
                Some(&mut ret),
                None,
            )
        }
        .map_err(|e| format!("Bağlantı kurulamadı: {}", e.message()))
    };
    set().inspect_err(|_| {
        let _ = std::fs::remove_dir(long_path(link));
    })
}

/// Target of a junction, or None if `p` is not a junction (or doesn't exist).
pub fn junction_target(p: &Path) -> Option<PathBuf> {
    if !is_reparse_point(p) {
        return None;
    }
    let f = open_reparse(p, false).ok()?;
    let mut buf = vec![0u8; MAXIMUM_REPARSE_DATA_BUFFER_SIZE as usize];
    let mut ret = 0;
    // SAFETY: the handle is open for the call and the output buffer has the given length.
    unsafe {
        DeviceIoControl(
            HANDLE(f.as_raw_handle()),
            FSCTL_GET_REPARSE_POINT,
            None,
            0,
            Some(buf.as_mut_ptr().cast()),
            buf.len() as u32,
            Some(&mut ret),
            None,
        )
    }
    .ok()?;
    let data = buf.get(..ret as usize)?;
    if data.len() < HEADER || data[..4] != TAG_MOUNT_POINT.to_le_bytes() {
        return None;
    }
    let at = |i: usize| u16::from_le_bytes([data[i], data[i + 1]]) as usize;
    let (off, len) = (at(8), at(10));
    let raw = data.get(HEADER + off..HEADER + off + len)?;
    let mut w: Vec<u16> = raw.as_chunks::<2>().0.iter().map(|c| u16::from_le_bytes(*c)).collect();
    if w.starts_with(&r"\??\".encode_utf16().collect::<Vec<_>>()) {
        w.drain(..4);
    }
    Some(OsString::from_wide(&w).into())
}

/// Removes the junction itself, never its target's contents.
pub fn remove_junction(p: &Path) -> Result<(), String> {
    if junction_target(p).is_none() {
        return Err("Bu bir bağlantı değil.".into());
    }
    std::fs::remove_dir(long_path(p)).map_err(|e| format!("Bağlantı kaldırılamadı: {e}"))
}

/// Deletes a folder tree. Junctions and symlinks inside are removed as links and not
/// entered (std opens every entry with its handle, so one swapped in midway isn't followed
/// either). A missing `root` counts as success.
pub fn remove_tree_no_follow(root: &Path) -> Result<(), String> {
    let p = long_path(root);
    let meta = match std::fs::symlink_metadata(&p) {
        Ok(m) => m,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(format!("Klasör okunamadı: {e}")),
    };
    let r = if meta.file_attributes() & ATTR_REPARSE != 0 { std::fs::remove_dir(&p) } else { std::fs::remove_dir_all(&p) };
    r.map_err(|e| format!("Klasör silinemedi: {e}"))
}

/// Where `p` really lives after every redirection, or None if it can't be opened. Inside
/// an MSIX container new files under AppData land in the package's private folder; this
/// exposes that.
pub fn final_path(p: &Path) -> Option<PathBuf> {
    let f = OpenOptions::new().access_mode(0).custom_flags(FILE_FLAG_BACKUP_SEMANTICS.0).open(long_path(p)).ok()?;
    let mut buf = vec![0u16; 32_768];
    // SAFETY: the handle is open for the call; the binding passes the buffer's length.
    let n = unsafe { GetFinalPathNameByHandleW(HANDLE(f.as_raw_handle()), &mut buf, FILE_NAME_NORMALIZED) } as usize;
    if n == 0 || n >= buf.len() {
        return None;
    }
    let w = &buf[..n];
    let unc: Vec<u16> = r"\\?\UNC\".encode_utf16().collect();
    let verbatim: Vec<u16> = r"\\?\".encode_utf16().collect();
    Some(if let Some(rest) = w.strip_prefix(unc.as_slice()) {
        let mut s = OsString::from(r"\\");
        s.push(OsString::from_wide(rest));
        s.into()
    } else {
        OsString::from_wide(w.strip_prefix(verbatim.as_slice()).unwrap_or(w)).into()
    })
}

/// Same volume rename (files or folders); `replace` overwrites an existing file.
fn move_path(from: &Path, to: &Path, replace: bool) -> io::Result<()> {
    let (f, t) = (wide(long_path(from)), wide(long_path(to)));
    let flags = if replace { MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH } else { MOVEFILE_WRITE_THROUGH };
    // SAFETY: both strings are null-terminated and outlive the call.
    unsafe { MoveFileExW(PCWSTR(f.as_ptr()), PCWSTR(t.as_ptr()), flags) }.map_err(io::Error::from)
}

/// Moves a folder on the same volume; `to` must not exist. All or nothing.
pub fn move_dir(from: &Path, to: &Path) -> io::Result<()> {
    if let Some(parent) = to.parent() {
        std::fs::create_dir_all(parent)?;
    }
    move_path(from, to, false)
}

/// Writes `text` to `file` atomically: a new temp file beside it, then a replace. The temp
/// name is unique, so it never meets Desktop's own "<file>.tmp" or another writer's.
pub fn write_file_atomic(file: &Path, text: &[u8]) -> Result<(), String> {
    let dir = file.parent().ok_or("Dosya yolu geçersiz")?;
    std::fs::create_dir_all(dir).map_err(|e| format!("Klasör oluşturulamadı: {e}"))?;
    let mut name = file.file_name().ok_or("Dosya yolu geçersiz")?.to_os_string();
    name.push(format!(".cp-{}.tmp", random_hex(8)));
    let tmp = dir.join(name);
    let write = || -> io::Result<()> {
        let mut f = OpenOptions::new().write(true).create_new(true).open(&tmp)?;
        f.write_all(text)?;
        f.sync_all()
    };
    if let Err(e) = write() {
        let _ = std::fs::remove_file(&tmp);
        return Err(format!("Dosya yazılamadı: {e}"));
    }
    // The replace fails while another process (Desktop, an antivirus scan) briefly holds the target.
    let mut attempt = 1;
    loop {
        match move_path(&tmp, file, true) {
            Ok(()) => return Ok(()),
            Err(e) if attempt < 5 && matches!(e.raw_os_error(), Some(5 | 32 | 33)) => {
                std::thread::sleep(Duration::from_millis(60 * attempt));
                attempt += 1;
            }
            Err(e) => {
                let _ = std::fs::remove_file(&tmp);
                return Err(format!("Dosya kaydedilemedi: {e}"));
            }
        }
    }
}

pub fn random_bytes<const N: usize>() -> [u8; N] {
    let mut b = [0u8; N];
    getrandom::fill(&mut b).expect("Windows rastgele sayı üretemedi");
    b
}

/// `n` random hex digits.
pub fn random_hex(n: usize) -> String {
    let b: [u8; 16] = random_bytes();
    b.iter().map(|x| format!("{x:02x}")).collect::<String>()[..n.min(32)].to_string()
}
