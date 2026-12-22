//! Throwaway folders and a fake Desktop + Claude Code data layout. Nothing here touches
//! real files.
#![allow(dead_code)]
use std::path::{Path, PathBuf};
use std::time::{Duration, UNIX_EPOCH};

pub use serde_json::{Value as Json, json};

use claude_profiller::core::fs_link::{random_hex, remove_tree_no_follow};
use claude_profiller::core::time::now_ms;
use claude_profiller::core::transfer::contexts::{ContextStatus, RecordStatus, Status};
use claude_profiller::core::transfer::io::{Code, Res, err, random_uuid};
use claude_profiller::core::transfer::ops::{OpSummary, Preview, RefreshResult, Route, SendResult, TransferOps, TransferPaths, TransferSnapshot};
use claude_profiller::core::transfer::store::TransferStore;

pub struct TempDir(pub PathBuf);
impl TempDir {
    pub fn new() -> Self {
        let p = std::env::temp_dir().join(format!("cptest-{} ç", random_hex(12)));
        std::fs::create_dir_all(&p).unwrap();
        TempDir(p)
    }
    pub fn at(&self, sub: &str) -> PathBuf {
        self.0.join(sub)
    }
}
impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = remove_tree_no_follow(&self.0);
    }
}

pub fn write_text(p: &Path, text: impl AsRef<[u8]>) {
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(p, text).unwrap();
}

pub const A: &str = "aaaaaaaa-0000-4000-8000-000000000001";
pub const B: &str = "bbbbbbbb-0000-4000-8000-000000000002";
pub const C: &str = "cccccccc-0000-4000-8000-000000000003";
pub const ORG_1: &str = "11111111-0000-4000-8000-000000000001";
pub const ORG_2: &str = "22222222-0000-4000-8000-000000000002";

pub fn iso(ms: i64) -> String {
    // The tests stay within the first minutes of 1970 or use an offset-free day count.
    let (s, ms) = (ms.div_euclid(1000), ms.rem_euclid(1000));
    assert!((0..86_400).contains(&s), "test times stay on 1970-01-01");
    format!("1970-01-01T{:02}:{:02}:{:02}.{ms:03}Z", s / 3600, s / 60 % 60, s % 60)
}

#[derive(Clone)]
pub struct Msg {
    pub uuid: String,
    pub kind: &'static str,
    pub text: String,
    pub ts: i64,
    /// parentUuid; None = simply the next line.
    pub parent: Option<String>,
}
pub fn msg(kind: &'static str, text: &str, ts: i64) -> Msg {
    Msg { uuid: random_uuid(), kind, text: text.into(), ts, parent: None }
}
impl Msg {
    pub fn after(mut self, m: &Msg) -> Msg {
        self.parent = Some(m.uuid.clone());
        self
    }
}

pub fn route(ctx: &str, from: &str, to: &str) -> Route {
    Route { context: ctx.into(), from: from.into(), to: to.into(), record: String::new() }
}

#[derive(Clone)]
pub struct Rec {
    pub key: String,
    pub file: PathBuf,
    pub rec: Json,
}

pub struct Fixture {
    pub t: TempDir,
    pub paths: TransferPaths,
    pub store: TransferStore,
    pub ops: TransferOps,
    clock: i64,
}

pub fn label(id: &str) -> String {
    format!("Hesap {}", &id[..8])
}
pub fn open(_: &str) -> Res<()> {
    Ok(())
}
pub fn lock(locked: &'static str) -> impl Fn(&str) -> Res<()> {
    move |id| if id == locked { err(Code::DesktopLocked, "Desktop bu hesapla açık") } else { Ok(()) }
}

impl Fixture {
    pub fn new() -> Self {
        let t = TempDir::new();
        let paths = TransferPaths { sessions_root: t.at("sessions"), projects_root: t.at("projects") };
        std::fs::create_dir_all(&paths.sessions_root).unwrap();
        std::fs::create_dir_all(paths.projects_root.join("C--proje")).unwrap();
        let store = TransferStore::open(&t.at("data"));
        Fixture { ops: TransferOps::new(paths.clone()), paths, store, t, clock: now_ms() - 3_600_000 }
    }

    /// Distinct, increasing mtimes so "most recent" is deterministic.
    pub fn touch(&mut self, file: &Path) {
        self.clock += 1000;
        let t = UNIX_EPOCH + Duration::from_millis(self.clock as u64);
        std::fs::File::options().write(true).open(file).unwrap().set_modified(t).unwrap();
    }

    pub fn record(&mut self, acc: &str, org: &str, data: Json) -> Rec {
        let mut rec = json!({"sessionId": format!("local_{}", random_uuid()), "cwd": "C:\\proje", "title": "Test", "createdAt": 1, "lastActivityAt": 1});
        for (k, v) in data.as_object().unwrap() {
            rec[k] = v.clone();
        }
        let name = format!("{}.json", rec["sessionId"].as_str().unwrap());
        let file = self.paths.sessions_root.join(acc).join(org).join(&name);
        write_text(&file, rec.to_string());
        self.touch(&file);
        Rec { key: format!("{acc}/{org}/{name}"), file, rec }
    }

    pub fn other_file(&mut self, acc: &str, org: &str, name: &str) {
        let file = self.paths.sessions_root.join(acc).join(org).join(name);
        write_text(&file, "{}");
        self.touch(&file);
    }

    pub fn transcript_file(&self, id: &str) -> PathBuf {
        self.paths.projects_root.join("C--proje").join(format!("{id}.jsonl"))
    }

    pub fn transcript(&mut self, id: &str, messages: &[Msg]) {
        let lines: String = messages
            .iter()
            .map(|m| {
                let line = json!({"uuid": m.uuid, "parentUuid": m.parent, "type": m.kind, "timestamp": iso(m.ts), "sessionId": id, "cwd": "C:\\proje",
                    "entrypoint": "claude-desktop", "message": {"role": m.kind, "content": m.text}});
                format!("{line}\n")
            })
            .collect();
        write_text(&self.transcript_file(id), lines);
        let f = self.transcript_file(id);
        self.touch(&f);
    }

    pub fn snapshot(&mut self) -> TransferSnapshot {
        self.ops.snapshot(&self.store)
    }
    pub fn status(&mut self, ctx: &str) -> ContextStatus {
        let s = self.snapshot();
        self.ops.status(s.context(ctx).unwrap())
    }
    pub fn preview(&mut self, ctx: &str, from: &str, to: &str) -> Res<Preview> {
        self.ops.preview(&self.store, &route(ctx, from, to))
    }
    pub fn send(&mut self, ctx: &str, from: &str, to: &str) -> Res<SendResult> {
        self.ops.send(&mut self.store, &label, &route(ctx, from, to), &[], &open)
    }
    /// As the app does it: with the preview the user confirmed.
    pub fn send_with(&mut self, ctx: &str, from: &str, to: &str, shown: &Preview, guard: &dyn Fn(&str) -> Res<()>) -> Res<SendResult> {
        self.ops.send(&mut self.store, &label, &route(ctx, from, to), &shown.hidden, guard)
    }
    pub fn refresh(&mut self, ctx: &str) -> Res<RefreshResult> {
        self.ops.refresh(&mut self.store, &label, ctx, None, &open)
    }
    pub fn refresh_with(&mut self, ctx: &str, shown: Option<&ContextStatus>, guard: &dyn Fn(&str) -> Res<()>) -> Res<RefreshResult> {
        self.ops.refresh(&mut self.store, &label, ctx, shown, guard)
    }
    pub fn undo(&mut self) -> Res<OpSummary> {
        self.undo_with("", false, &open)
    }
    pub fn undo_with(&mut self, id: &str, force: bool, guard: &dyn Fn(&str) -> Res<()>) -> Res<OpSummary> {
        self.ops.undo(&mut self.store, &label, id, force, guard)
    }
    pub fn last_op(&self) -> Option<OpSummary> {
        self.ops.last_op(&self.store)
    }
    pub fn file_of(&self, key: &str) -> PathBuf {
        key.split('/').fold(self.paths.sessions_root.clone(), |p, s| p.join(s))
    }
}

pub fn read(file: &Path) -> Json {
    serde_json::from_slice(&std::fs::read(file).unwrap()).unwrap()
}
pub fn raw(file: &Path) -> String {
    std::fs::read_to_string(file).unwrap()
}
pub fn code<T>(r: Res<T>) -> Option<Code> {
    r.err().map(|e| e.code)
}
pub fn rec<'a>(st: &'a ContextStatus, key: &str) -> &'a RecordStatus {
    st.get(key).expect("record not in status")
}
pub fn status_of(st: &ContextStatus, key: &str) -> Status {
    rec(st, key).status
}
