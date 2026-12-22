//! Carrying a conversation between computers: out to a file (`package`), and in from one.
//! A conversation that comes back after going on elsewhere continues in its place; one that
//! went on in both places comes in as a branch of its own, so nothing is ever replaced.
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use serde_json::json;

use super::contexts::{status_from, views};
use super::incoming::{beside, grown};
use super::io::{Code, Json, Res, TransferError, err, is_uuid, random_uuid};
use super::locks::Guard;
use super::ops::{Label, NO_ORG, OpSummary, TransferOps, TransferSnapshot, Write};
use super::package::{self, Package};
use super::recover::{encode_cwd, title_of};
use super::store::TransferStore;
use super::transcripts::{Role, Transcript};
use crate::core::fs_link::write_file_atomic;
use crate::core::text::clean;
use crate::core::time::now_ms;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Arrival {
    /// This computer doesn't have it.
    New,
    /// The one here is the same or further on.
    Known,
    /// The one here is an earlier state of it.
    Newer,
    /// Both went on separately.
    Split,
}

#[derive(Clone, Debug)]
pub struct Incoming {
    pub title: String,
    pub message_count: usize,
    pub last_ts: i64,
    /// Its project folder on the other computer.
    pub from_cwd: String,
    pub arrival: Arrival,
    /// Its project folder here, if that is settled already.
    pub cwd: Option<String>,
    /// Accounts whose list shows it.
    pub listed: Vec<String>,
}

#[derive(Debug)]
pub struct Arrived {
    pub arrival: Arrival,
    pub title: String,
    pub op: Option<OpSummary>,
}

/// What is known of a package before anything is written.
struct Plan {
    p: Package,
    t: Transcript,
    arrival: Arrival,
    /// The conversation here it continues, equals or split from.
    here: Option<(String, PathBuf, Arc<Transcript>)>,
    cwd: Option<String>,
}

/// Where Claude Code keeps the conversations of the project folder `cwd`.
pub fn project_folder(projects_root: &Path, cwd: &str) -> Res<PathBuf> {
    if !Path::new(cwd).is_absolute() || !Path::new(cwd).is_dir() {
        return err(Code::BadRequest, "Konuşmanın bu bilgisayardaki proje klasörü bulunamadı; bir klasör seç.");
    }
    let folder = encode_cwd(cwd);
    // Claude Code shortens longer ones in a way of its own.
    if folder.len() > 200 {
        return err(Code::BadRequest, "Bu klasörün yolu çok uzun; daha kısa bir yolda bir klasör seç.");
    }
    Ok(projects_root.join(folder))
}

/// Every message of `a` is in `b`.
fn within(a: &Transcript, b: &Transcript) -> bool {
    a.messages.iter().all(|m| b.uuids.contains_key(&m.uuid))
}

impl TransferOps {
    /// Saves a conversation to `dest`, as `read` would show it in full.
    pub fn export(&mut self, store: &TransferStore, id: &str, account: &str, record: &str, dest: &Path) -> Res<()> {
        let snap = self.snapshot(store);
        let (cli, title, cwd) = match snap.context(id) {
            Err(_) => (id.to_string(), String::new(), String::new()),
            Ok(ctx) => {
                let all = views(ctx, &mut self.transcripts);
                let st = status_from(&all);
                let key = if record.is_empty() { st.primary_keys.get(account).unwrap_or(&st.leader_key).as_str() } else { record };
                let Some(r) = ctx.record(key) else { return err(Code::NotFound, "Oturum bulunamadı; listeyi yenileyip tekrar dene.") };
                (r.cli_id().to_string(), clean(r.str("title"), 200), r.str("cwd").to_string())
            }
        };
        let (Some(t), Some(file)) = (self.transcripts.load(&cli), self.transcripts.path(&cli)) else {
            return err(Code::TranscriptMissing, "Konuşma dosyası bulunamadı ya da şu an okunamıyor.");
        };
        let title = if title.is_empty() { title_of(&t) } else { title };
        let cwd = if cwd.is_empty() { t.cwds.first().cloned().unwrap_or_default() } else { cwd };
        package::save(&cli, &title, &cwd, &file, dest).or_else(|e| err(Code::WriteFailed, format!("Dosya kaydedilemedi: {e}")))
    }

    /// The project folder a conversation file lies under. The file's folder has only a
    /// flattened form of the name, so it is matched against the folders known by name.
    fn project_of(&self, snap: &TransferSnapshot, file: &Path, t: &Transcript) -> Option<String> {
        let folder = file.parent()?.file_name()?.to_str()?;
        let known = snap.records().map(|r| r.str("cwd")).chain(t.cwds.iter().map(String::as_str));
        known.filter(|c| !c.is_empty()).find(|c| encode_cwd(c).eq_ignore_ascii_case(folder)).map(String::from)
    }

    /// `account`: whose project folder counts, if several have it listed.
    fn arrival(&mut self, snap: &TransferSnapshot, file: &Path, account: &str, whole: bool) -> Res<Plan> {
        let p = package::load(file, whole)?;
        let t = Transcript::parse(&p.transcript);
        if t.messages.is_empty() {
            return err(Code::UnknownFormat, "Bu dosyada okunabilir bir konuşma yok.");
        }
        let mut here = None;
        let mut arrival = Arrival::New;
        if let Some(path) = self.transcripts.path(&p.id) {
            // Unknown what would be lost.
            let Some(own) = self.transcripts.load(&p.id) else {
                return err(Code::TranscriptMissing, "Bu konuşma burada da var ama şu an okunamıyor; biraz sonra tekrar dene.");
            };
            arrival = if within(&t, &own) {
                Arrival::Known
            } else if within(&own, &t) {
                Arrival::Newer
            } else {
                Arrival::Split
            };
            here = Some((p.id.clone(), path, own));
        }
        if arrival == Arrival::Split {
            // The same file brought in before got an id of its own.
            let ids: Vec<(String, PathBuf)> = self.transcripts.ids().map(|(id, f)| (id.into(), f.into())).collect();
            for (id, path) in ids {
                if let Some(own) = self.transcripts.load(&id).filter(|own| within(&t, own)) {
                    (arrival, here) = (Arrival::Known, Some((id, path, own)));
                    break;
                }
            }
        }
        // Where the list says it goes on. The file found may be a copy that stayed behind.
        let exists = |c: &String| Path::new(c).is_dir();
        let cwd = here.as_ref().and_then(|(id, f, own)| {
            let mut listed: Vec<_> = snap.records().filter(|r| r.cli_id() == id).collect();
            listed.sort_by_key(|r| r.account_id != account);
            let there = listed.iter().map(|r| r.str("cwd").to_string()).filter(|c| !c.is_empty()).find(exists);
            there.or_else(|| self.project_of(snap, f, own).filter(exists))
        });
        Ok(Plan { p, t, arrival, here, cwd })
    }

    /// What importing `file` would bring. Writes nothing.
    pub fn inspect(&mut self, store: &TransferStore, file: &Path) -> Res<Incoming> {
        let snap = self.snapshot(store);
        let Plan { p, t, arrival, here, cwd } = self.arrival(&snap, file, "", false)?;
        let mut listed: Vec<String> = match &here {
            Some((id, ..)) => snap.records().filter(|r| r.cli_id() == id).map(|r| r.account_id.clone()).collect(),
            None => Vec::new(),
        };
        listed.dedup();
        let title = clean(&p.title, 200);
        Ok(Incoming {
            title: if title.is_empty() { title_of(&t) } else { title },
            message_count: t.prose().count(),
            last_ts: t.last_ts,
            from_cwd: clean(&p.cwd, 400),
            arrival,
            cwd,
            listed,
        })
    }

    /// Brings `file` in and lists it in `account`. `cwd`: its project folder here, used unless
    /// that is settled. `in_use`: conversations something is working on. `backups`: where the
    /// earlier state of a conversation that is continued is kept.
    #[allow(clippy::too_many_arguments)]
    pub fn import(&mut self, store: &mut TransferStore, label: Label, file: &Path, account: &str, cwd: &str, in_use: &HashSet<String>, backups: &Path, guard: &Guard) -> Res<Arrived> {
        let snap = self.snapshot(store);
        let target = snap.account(account)?;
        if !is_uuid(&target.id) || !is_uuid(&target.active_org_id) {
            return err(Code::NoOrg, NO_ORG);
        }
        guard(account)?;
        let Plan { p, t, arrival, here, cwd: settled } = self.arrival(&snap, file, account, true)?;
        let cwd = settled.unwrap_or_else(|| cwd.to_string());
        let folder = project_folder(&self.paths.projects_root, &cwd)?;
        let id = match (arrival, &here) {
            (Arrival::Known | Arrival::Newer, Some((id, ..))) => id.clone(),
            (Arrival::Split, _) => random_uuid(),
            _ => p.id.clone(),
        };
        let dest = folder.join(format!("{id}.jsonl"));
        let failed = |e: String| TransferError { code: Code::WriteFailed, msg: format!("Konuşma yazılamadı: {e}"), op: None };
        if arrival == Arrival::Known {
            if let Some((_, from, _)) = here.as_ref().filter(|_| !dest.exists()) {
                std::fs::read(from).map_err(|e| e.to_string()).and_then(|b| write_file_atomic(&dest, &b)).map_err(failed)?;
            }
        } else {
            let mut own = Vec::new();
            if let Some((_, from, _)) = here.as_ref().filter(|_| arrival == Arrival::Newer) {
                if in_use.contains(&id) {
                    return err(Code::BadRequest, "Bu konuşma şu an bir pencerede çalışıyor. O pencereyi kapatıp tekrar dene.");
                }
                own = std::fs::read(from).map_err(|e| failed(e.to_string()))?;
                if !within(&Transcript::parse(&own), &t) {
                    return err(Code::ChangedMeanwhile, "Konuşma bu sırada burada da ilerledi; hiçbir şey yazılmadı. Tekrar dene.");
                }
                // A copy in another folder may hold something this one doesn't.
                if let Ok(there) = std::fs::read(&dest) {
                    own = grown(&there, &own);
                }
                write_file_atomic(&backups.join(format!("{id}-{}.jsonl", now_ms())), &own).map_err(failed)?;
            }
            for (name, content) in &p.beside {
                let to = dest.with_extension("").join(name.replace('/', "\\"));
                let there = match std::fs::read(&to) {
                    Ok(b) => Some(b),
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
                    Err(_) => continue,
                };
                if let Some(b) = beside(name, there.as_deref(), content) {
                    write_file_atomic(&to, &b).map_err(failed)?;
                }
            }
            write_file_atomic(&dest, &grown(&own, &p.transcript)).map_err(failed)?;
        }

        let title = clean(&p.title, 200);
        let title = if title.is_empty() { title_of(&t) } else { title };
        let snap = self.snapshot(store);
        let op = match snap.records().find(|r| r.account_id == account && r.cli_id() == id) {
            Some(r) => self.catch_up(store, &snap, &r.key, &cwd, arrival == Arrival::Newer, format!("“{title}” {} hesabında dosyadan güncellendi", label(account)))?,
            None => {
                let t = self.transcripts.load(&id).unwrap_or_default();
                let rec = adopted_record(&id, &cwd, &title, &t.model, t.first_ts, t.last_ts);
                let desc = format!("“{title}” dosyadan {} hesabına eklendi", label(account));
                let (key, op) = self.create_record(store, snap.account(account)?, rec, "import", desc)?;
                // A branch joins the conversation it split from.
                if arrival == Arrival::Split && let Some(r) = snap.records().find(|r| r.known && r.chain().contains(&p.id.as_str())) {
                    store.add_link(&r.key, &key)?;
                }
                Some(op)
            }
        };
        Ok(Arrived { arrival, title, op })
    }

    /// Lets a record show its conversation to the end, unless that would leave out something
    /// it shows now; takes it out of the archive, and to `cwd` if its folder is gone. `ask`:
    /// for permission again, now that it holds text from elsewhere.
    fn catch_up(&mut self, store: &mut TransferStore, snap: &TransferSnapshot, key: &str, cwd: &str, ask: bool, desc: String) -> Res<Option<OpSummary>> {
        let Some(ctx) = snap.contexts.iter().find(|c| c.record(key).is_some()) else { return Ok(None) };
        let all = views(ctx, &mut self.transcripts);
        let Some((v, t)) = all.iter().find(|v| v.r.key == key).and_then(|v| Some((v, v.t.as_ref()?))) else { return Ok(None) };
        let mut rec = v.r.data.as_deref().cloned().unwrap_or(Json::Null);
        let before = rec.clone();
        // An answer of thinking alone can't be continued from.
        let last = t.messages.iter().rev().find(|m| m.role == Role::Assistant && (m.tools > 0 || !m.text.is_empty()));
        let answer = v.r.str("lastAssistantUuid");
        if let (Some(tip), Some(last)) = (v.tip, last)
            && (!v.shows(&last.uuid) || !answer.is_empty() && answer != last.uuid.as_ref())
            && let along = t.branch(t.messages.last().map_or(last.at, |m| m.at)).collect::<HashSet<u32>>()
            && along.contains(&last.at)
            && along.contains(&tip)
        {
            rec["lastAssistantUuid"] = last.uuid.as_ref().into();
            rec["lastAssistantCliSessionId"] = v.r.cli_id().into();
            rec["lastActivityAt"] = t.last_ts.max(v.r.num("lastActivityAt") as i64).into();
        }
        if ask {
            rec["permissionMode"] = "default".into();
            rec["alwaysAllowedReasons"] = json!([]);
            rec["sessionPermissionUpdates"] = json!([]);
        }
        if v.r.field("isArchived") == Some(&Json::Bool(true)) {
            rec["isArchived"] = false.into();
        }
        if !Path::new(v.r.str("cwd")).is_dir() {
            rec["cwd"] = cwd.into();
            rec["originCwd"] = cwd.into();
        }
        if rec == before || !rec.is_object() {
            return Ok(None);
        }
        let w = Write { file: v.r.file.clone(), text: Some(rec.to_string()), expect: v.r.hash.clone() };
        self.commit(store, "import", desc, vec![w]).map(Some)
    }
}

/// The minimal record Desktop itself makes for conversations started elsewhere, with asking
/// for permission as its default.
pub fn adopted_record(id: &str, cwd: &str, title: &str, model: &str, first_ts: i64, last_ts: i64) -> Json {
    json!({
        "sessionId": "",
        "cliSessionId": id,
        "cwd": cwd,
        "originCwd": cwd,
        "lastFocusedAt": now_ms(),
        "createdAt": first_ts,
        "lastActivityAt": last_ts,
        "model": model,
        "isArchived": false,
        "title": title,
        "permissionMode": "default",
        "chromePermissionMode": "ask",
        "alwaysAllowedReasons": [],
        "sessionPermissionUpdates": [],
        "adoptedFromOtherSurface": true,
        "fromCliTranscript": true,
    })
}
