//! Sessions whose project folder was moved or renamed. Desktop opens a session in its folder,
//! and Claude Code looks a conversation up by it, so both need to learn the new place.
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use super::carry::project_folder;
use super::io::{Code, Json, Res, TransferError, err};
use super::recover::on_local_drive;
use super::locks::Guard;
use super::ops::{RefreshResult, TransferOps, TransferSnapshot, Write};
use super::store::TransferStore;
use crate::core::fs_link::{is_reparse_point, write_file_atomic};

#[derive(Clone, Debug, PartialEq)]
pub struct Moved {
    pub folder: String,
    pub titles: Vec<String>,
    /// Accounts with a session there.
    pub accounts: Vec<String>,
    /// A folder of that name next to the user's other projects.
    pub guess: Option<String>,
}

/// Certainly gone; not merely on a drive that isn't plugged in, or unreadable.
fn gone(folder: &str) -> bool {
    let p = Path::new(folder);
    on_local_drive(folder)
        && p.ancestors().last().is_some_and(Path::is_dir)
        && std::fs::metadata(p).is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound)
}

fn same(a: &str, b: &str) -> bool {
    a.trim_end_matches('\\').to_lowercase() == b.trim_end_matches('\\').to_lowercase()
}

/// Copies what isn't there yet, or is shorter there (these files only grow).
fn copy_missing(from: &Path, to: &Path) -> Result<(), String> {
    if is_reparse_point(from) {
        return Ok(());
    }
    if from.is_dir() {
        for e in std::fs::read_dir(from).map_err(|e| e.to_string())?.flatten() {
            copy_missing(&e.path(), &to.join(e.file_name()))?;
        }
        return Ok(());
    }
    let len = |p: &Path| std::fs::metadata(p).map(|m| m.len()).ok();
    if len(to).is_some_and(|n| len(from).is_some_and(|m| n >= m)) {
        return Ok(());
    }
    write_file_atomic(to, &std::fs::read(from).map_err(|e| e.to_string())?)
}

/// Folders of listed sessions that are gone.
pub fn moved(snap: &TransferSnapshot) -> Vec<Moved> {
    let mut here: BTreeSet<PathBuf> = BTreeSet::new();
    let mut out: Vec<Moved> = Vec::new();
    let mut seen: Vec<(String, bool)> = Vec::new();
    for r in snap.records().filter(|r| r.known && !r.str("cwd").is_empty()) {
        let cwd = r.str("cwd");
        let missing = seen.iter().find(|s| same(&s.0, cwd)).map(|s| s.1).unwrap_or_else(|| {
            seen.push((cwd.into(), gone(cwd)));
            seen[seen.len() - 1].1
        });
        if !missing {
            here.extend(Path::new(cwd).parent().map(Path::to_path_buf));
            continue;
        }
        let i = out.iter().position(|m| same(&m.folder, cwd)).unwrap_or_else(|| {
            out.push(Moved { folder: cwd.into(), titles: Vec::new(), accounts: Vec::new(), guess: None });
            out.len() - 1
        });
        let title = crate::core::text::clean(r.str("title"), 200);
        if !out[i].titles.contains(&title) {
            out[i].titles.push(title);
        }
        if !out[i].accounts.contains(&r.account_id) {
            out[i].accounts.push(r.account_id.clone());
        }
    }
    for m in &mut out {
        let Some(name) = Path::new(&m.folder).file_name() else { continue };
        let mut found = here.iter().map(|p| p.join(name)).filter(|p| p.is_dir());
        // Two of them: only the user can tell.
        m.guess = found.next().filter(|_| found.next().is_none()).map(|p| p.to_string_lossy().into_owned());
    }
    out.sort_by(|a, b| a.folder.cmp(&b.folder));
    out
}

impl TransferOps {
    /// Lets the sessions of `accounts` in `old` go on in `new`. The conversations are copied
    /// to where Claude Code will look for them; the old copies stay.
    pub fn resettle(&mut self, store: &mut TransferStore, old: &str, new: &str, accounts: &[String], guard: &Guard) -> Res<RefreshResult> {
        let dest = project_folder(&self.paths.projects_root, new)?;
        let snap = self.snapshot(store);
        let mut out = RefreshResult::default();
        let (mut writes, mut ids) = (Vec::new(), BTreeSet::new());
        for r in snap.records().filter(|r| r.known && accounts.contains(&r.account_id) && same(r.str("cwd"), old)) {
            match guard(&r.account_id) {
                Ok(()) => {}
                Err(e) if e.code == Code::DesktopLocked => {
                    if !out.locked.contains(&r.account_id) {
                        out.locked.push(r.account_id.clone());
                    }
                    continue;
                }
                Err(e) => return Err(e),
            }
            let mut rec = r.data.as_deref().cloned().unwrap_or(Json::Null);
            let Some(o) = rec.as_object_mut() else { continue };
            o.insert("cwd".into(), new.into());
            if r.str("originCwd").is_empty() || same(r.str("originCwd"), old) {
                o.insert("originCwd".into(), new.into());
            }
            // What Desktop noted about the old place.
            for f in ["folderPlace", "gitAnchorsFolderRealpath"] {
                o.shift_remove(f);
            }
            ids.extend(r.chain().into_iter().map(String::from));
            writes.push(Write { file: r.file.clone(), text: Some(rec.to_string()), expect: r.hash.clone() });
        }
        for id in &ids {
            let Some(from) = self.transcripts.path(id) else { continue };
            let to = dest.join(format!("{id}.jsonl"));
            let beside = from.with_extension("");
            let copy = if beside.is_dir() { copy_missing(&beside, &to.with_extension("")) } else { Ok(()) };
            copy.and_then(|_| copy_missing(&from, &to))
                .map_err(|e| TransferError { code: Code::WriteFailed, msg: format!("Konuşma yeni klasörüne kopyalanamadı: {e}"), op: None })?;
        }
        out.changed = writes.len();
        if !writes.is_empty() {
            let desc = format!("{} oturumun proje klasörü {new} yapıldı", writes.len());
            out.op = Some(self.commit(store, "folder", desc, writes)?);
        } else if out.locked.is_empty() {
            return err(Code::NotFound, "Bu klasördeki oturumlar bulunamadı; listeyi yenileyip tekrar dene.");
        }
        Ok(out)
    }
}
