//! A conversation as one file, to carry to another computer: gzip of a JSON header line,
//! then the contents of the files it names, in order. Whoever made the file, its names and
//! sizes are checked before anything is believed.
use std::fs::File;
use std::io::{BufRead, BufReader, Read, Write};
use std::path::Path;

use flate2::Compression;
use flate2::read::GzDecoder;
use flate2::write::GzEncoder;
use serde::{Deserialize, Serialize};

use super::io::{Code, Res, err, is_uuid};
use crate::core::fs_link::{is_reparse_point, random_hex};

pub const EXTENSION: &str = "twinpane";
const FORMAT: &str = "twinpane-konusma";
const MAX_HEADER: u64 = 8 << 20;
const MAX_FILES: usize = 20_000;
const MAX_TOTAL: u64 = 1 << 29;

#[derive(Clone, Debug, Serialize, Deserialize)]
struct Part {
    path: String,
    size: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct Header {
    format: String,
    version: u32,
    id: String,
    title: String,
    /// Where it ran on the computer it comes from.
    cwd: String,
    /// The conversation itself first ("<id>.jsonl"), then what Claude Code keeps beside it.
    files: Vec<Part>,
}

pub struct Package {
    pub id: String,
    pub title: String,
    pub cwd: String,
    pub transcript: Vec<u8>,
    /// (path under the conversation's own folder, content)
    pub beside: Vec<(String, Vec<u8>)>,
}

fn list(dir: &Path, prefix: &str, out: &mut Vec<Part>) {
    for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let (path, Some(name)) = (e.path(), e.file_name().to_str().map(String::from)) else { continue };
        let Ok(m) = std::fs::symlink_metadata(&path) else { continue };
        if is_reparse_point(&path) {
            continue;
        }
        let name = format!("{prefix}/{name}");
        if m.is_dir() {
            list(&path, &name, out);
        } else {
            out.push(Part { path: name, size: m.len() });
        }
    }
}

/// Writes the conversation in `transcript` and the folder beside it to `dest`.
pub fn save(id: &str, title: &str, cwd: &str, transcript: &Path, dest: &Path) -> std::io::Result<()> {
    let mut text = std::fs::read(transcript)?;
    // It may be growing right now: whole lines only.
    text.truncate(text.iter().rposition(|b| *b == b'\n').map_or(text.len(), |i| i + 1));
    let folder = transcript.with_extension("");
    let mut files = vec![Part { path: format!("{id}.jsonl"), size: text.len() as u64 }];
    list(&folder, id, &mut files);
    let total: u64 = files.iter().map(|f| f.size).sum();
    if files.len() > MAX_FILES || total > MAX_TOTAL {
        return Err(std::io::Error::other("konuşma bir dosyaya sığmayacak kadar büyük"));
    }
    let header = Header { format: FORMAT.into(), version: 1, id: id.into(), title: title.into(), cwd: cwd.into(), files };
    let tmp = dest.with_extension(format!("{}.tmp", random_hex(8)));
    let write = || -> std::io::Result<()> {
        let mut z = GzEncoder::new(File::create_new(&tmp)?, Compression::default());
        serde_json::to_writer(&mut z, &header)?;
        z.write_all(b"\n")?;
        z.write_all(&text)?;
        for f in &header.files[1..] {
            let n = std::io::copy(&mut File::open(folder.with_file_name(&f.path))?.take(f.size), &mut z)?;
            if n != f.size {
                return Err(std::io::Error::other("konuşma bu sırada değişti; tekrar dene"));
            }
        }
        z.finish()?.sync_all()?;
        std::fs::rename(&tmp, dest)
    };
    write().inspect_err(|_| {
        let _ = std::fs::remove_file(&tmp);
    })
}

/// An ordinary file name on Windows: nothing that leads elsewhere or names a device.
fn plain(name: &str) -> bool {
    let stem = name.split('.').next().unwrap_or("").trim_end().to_ascii_uppercase();
    let device = matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$")
        || ["COM", "LPT"].iter().any(|d| stem.strip_prefix(d).is_some_and(|n| n.chars().count() == 1));
    !name.is_empty() && name.len() <= 255 && !name.ends_with(['.', ' ']) && !device && !name.chars().any(|c| c.is_control() || r#"\/:*?"<>|"#.contains(c))
}

/// `whole`: also what lies beside the conversation, else only the conversation itself.
pub fn load(file: &Path, whole: bool) -> Res<Package> {
    let bad = || err(Code::UnknownFormat, "Bu dosya bir Twinpane oturum dosyası değil ya da bozulmuş.");
    let f = match File::open(file) {
        Ok(f) => f,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return err(Code::NotFound, "Oturum dosyası yerinde yok; taşındıysa yeniden seç."),
        Err(e) => return err(Code::NotFound, format!("Oturum dosyası açılamadı: {e}")),
    };
    let mut z = BufReader::new(GzDecoder::new(BufReader::new(f)));
    let mut line = Vec::new();
    if z.by_ref().take(MAX_HEADER).read_until(b'\n', &mut line).is_err() {
        return bad();
    }
    let Ok(h) = serde_json::from_slice::<Header>(&line) else { return bad() };
    if h.format != FORMAT {
        return bad();
    }
    if h.version != 1 {
        return err(Code::UnknownFormat, "Bu dosya Twinpane'in daha yeni bir sürümüyle yapılmış; önce programı güncelle.");
    }
    let total = h.files.iter().try_fold(0u64, |n, f| n.checked_add(f.size));
    let named = |p: &Part| p.path.strip_prefix(&h.id).and_then(|s| s.strip_prefix('/')).is_some_and(|s| s.split('/').all(plain));
    let [first, rest @ ..] = h.files.as_slice() else { return bad() };
    if !is_uuid(&h.id) || first.path != format!("{}.jsonl", h.id) || !rest.iter().all(named) || h.files.len() > MAX_FILES || total.is_none_or(|t| t > MAX_TOTAL) {
        return bad();
    }
    let mut read = |size: u64| -> Option<Vec<u8>> {
        let mut b = Vec::new();
        z.by_ref().take(size).read_to_end(&mut b).ok()?;
        (b.len() as u64 == size).then_some(b)
    };
    let Some(transcript) = read(first.size) else { return bad() };
    let mut beside = Vec::new();
    for f in rest.iter().take(if whole { MAX_FILES } else { 0 }) {
        let Some(b) = read(f.size) else { return bad() };
        beside.push((f.path[h.id.len() + 1..].to_string(), b));
    }
    if whole {
        // Reading to the very end also checks the checksum.
        let mut more = [0];
        if !matches!(z.read(&mut more), Ok(0)) {
            return bad();
        }
    }
    Ok(Package { id: h.id, title: h.title, cwd: h.cwd, transcript, beside })
}
