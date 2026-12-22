//! Conversations carried between two (fake) computers as files.
mod common;
use std::collections::HashSet;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

use claude_profiller::core::transfer::carry::{Arrival, Arrived};
use claude_profiller::core::transfer::contexts::Status;
use claude_profiller::core::transfer::io::{Code, Res, random_uuid};
use claude_profiller::core::transfer::package;
use claude_profiller::core::transfer::recover::encode_cwd;
use common::*;

/// A computer whose account has used Claude Code before, with a project folder.
fn computer(account: &str) -> (Fixture, String) {
    let mut fx = Fixture::new();
    fx.record(account, ORG_1, json!({"cliSessionId": random_uuid()}));
    let project = fx.t.at("Benim Projem");
    std::fs::create_dir_all(&project).unwrap();
    (fx, project.to_str().unwrap().into())
}

fn bring(fx: &mut Fixture, file: &Path, account: &str, cwd: &str, in_use: &[&str]) -> Res<Arrived> {
    let backups = fx.t.at("yedek");
    let in_use: HashSet<String> = in_use.iter().map(|s| s.to_string()).collect();
    fx.ops.import(&mut fx.store, &label, file, account, cwd, &in_use, &backups, &open)
}

fn talk() -> Vec<Msg> {
    vec![msg("user", "ilk soru", 1000), msg("assistant", "ilk yanıt", 2000)]
}

/// Where a conversation lies once brought in.
fn placed(fx: &Fixture, cwd: &str, id: &str) -> PathBuf {
    fx.paths.projects_root.join(encode_cwd(cwd)).join(format!("{id}.jsonl"))
}

/// A conversation of A's on the first computer, saved to a file.
fn packed(fx: &mut Fixture, id: &str, messages: &[Msg]) -> PathBuf {
    fx.transcript(id, messages);
    let file = fx.t.at("oturum.twinpane");
    fx.ops.export(&fx.store, id, A, "", &file).unwrap();
    file
}

#[test]
fn a_conversation_arrives_whole_on_another_computer() {
    let (mut one, _) = computer(A);
    let (mut two, cwd) = computer(B);
    let id = random_uuid();
    one.record(A, ORG_1, json!({"cliSessionId": id, "title": "Taşınan iş", "remoteMcpServersConfig": [{"gizli": 1}]}));
    let beside = one.transcript_file(&id).with_extension("");
    write_text(&beside.join("subagents\\agent-1.jsonl"), "{}\n");
    write_text(&beside.join("tool-results\\çıktı.txt"), "uzun çıktı");
    let file = packed(&mut one, &id, &talk());

    let i = two.ops.inspect(&two.store, &file).unwrap();
    assert_eq!((i.title.as_str(), i.message_count, i.last_ts, i.from_cwd.as_str()), ("Taşınan iş", 2, 2000, "C:\\proje"));
    assert_eq!((i.arrival, i.cwd, i.listed.len()), (Arrival::New, None, 0));
    assert!(!two.paths.projects_root.join(encode_cwd(&cwd)).exists(), "looking writes nothing");

    let r = bring(&mut two, &file, B, &cwd, &[]).unwrap();
    assert_eq!((r.arrival, r.title.as_str()), (Arrival::New, "Taşınan iş"));
    let to = placed(&two, &cwd, &id);
    assert_eq!(std::fs::read(&to).unwrap(), std::fs::read(one.transcript_file(&id)).unwrap());
    assert_eq!(std::fs::read_to_string(to.with_extension("").join("tool-results\\çıktı.txt")).unwrap(), "uzun çıktı");
    assert!(to.with_extension("").join("subagents\\agent-1.jsonl").is_file());
    let snap = two.snapshot();
    let rec = snap.records().find(|r| r.cli_id() == id).unwrap();
    assert!(rec.known && rec.account_id == B && rec.field("remoteMcpServersConfig").is_none());
    assert_eq!((rec.str("title"), rec.str("cwd"), rec.str("permissionMode")), ("Taşınan iş", cwd.as_str(), "default"));

    // Taken back, it is a lost conversation that can be listed again, in its own folder.
    two.undo().unwrap();
    let snap = two.snapshot();
    assert!(snap.records().all(|r| r.cli_id() != id));
    two.record(B, ORG_1, json!({"cliSessionId": random_uuid(), "cwd": cwd}));
    let snap = two.snapshot();
    assert_eq!(two.ops.orphans(&snap)[0].cwd, cwd);
}

#[test]
fn a_conversation_that_went_on_elsewhere_continues_in_place() {
    let (mut one, home) = computer(A);
    let (mut two, cwd) = computer(B);
    let id = random_uuid();
    let start = talk();
    let mine = one.record(A, ORG_1, json!({"cliSessionId": id, "title": "Gidip gelen", "lastAssistantUuid": start[1].uuid, "lastActivityAt": 2000, "isArchived": true}));
    let file = packed(&mut one, &id, &start);
    bring(&mut two, &file, B, &cwd, &[]).unwrap();
    let mut longer = start.clone();
    longer.extend([msg("user", "evde devam", 3000), msg("assistant", "tamam", 4000)]);
    let line = |m: &Msg| json!({"uuid": m.uuid, "type": m.kind, "timestamp": iso(m.ts), "message": {"content": m.text}}).to_string() + "\n";
    let there = placed(&two, &cwd, &id);
    let text = std::fs::read_to_string(&there).unwrap() + &line(&longer[2]) + &line(&longer[3]);
    write_text(&there, &text);
    let back = two.t.at("donus.twinpane");
    two.ops.export(&two.store, &id, B, "", &back).unwrap();

    let i = one.ops.inspect(&one.store, &back).unwrap();
    assert_eq!((i.arrival, i.cwd.as_deref(), i.listed), (Arrival::Newer, None, vec![A.to_string()]));
    let old = std::fs::read(one.transcript_file(&id)).unwrap();
    // Its folder is settled, but gone from this computer: a new one is needed.
    assert!(!Path::new("C:\\proje").exists(), "test bilgisayarında C:\\proje olmamalı");
    assert_eq!(bring(&mut one, &back, A, "C:\\proje", &[]).unwrap_err().code, Code::BadRequest);
    assert_eq!(std::fs::read(one.transcript_file(&id)).unwrap(), old);

    // The usual case: the project is where it was.
    let mut rec = mine.rec.clone();
    rec["cwd"] = home.clone().into();
    write_text(&mine.file, rec.to_string());
    let here = placed(&one, &home, &id);
    std::fs::create_dir_all(here.parent().unwrap()).unwrap();
    std::fs::rename(one.transcript_file(&id), &here).unwrap();
    let e = bring(&mut one, &back, A, "", &[&id]).unwrap_err();
    assert!(e.msg.contains("çalışıyor"), "{}", e.msg);
    assert_eq!(std::fs::read(&here).unwrap(), old);
    let r = bring(&mut one, &back, A, "", &[]).unwrap();
    assert_eq!(r.arrival, Arrival::Newer);
    assert_eq!(std::fs::read_to_string(&here).unwrap(), text);
    let kept: Vec<_> = std::fs::read_dir(one.t.at("yedek")).unwrap().flatten().collect();
    assert_eq!(kept.len(), 1);
    assert_eq!(std::fs::read(kept[0].path()).unwrap(), old);
    let snap = one.snapshot();
    let list: Vec<_> = snap.records().filter(|r| r.cli_id() == id).collect();
    assert_eq!(list.len(), 1, "no second copy");
    assert_eq!((list[0].str("lastAssistantUuid"), list[0].num("lastActivityAt")), (longer[3].uuid.as_str(), 4000.0));
    assert_eq!(list[0].field("isArchived"), Some(&Json::Bool(false)));
    assert_eq!(status_of_only(&mut one, &id), Status::Current);
    // Again: nothing left to do.
    let r = bring(&mut one, &back, A, "", &[]).unwrap();
    assert_eq!((r.arrival, r.op.is_none()), (Arrival::Known, true));
    // The project was moved since: the listed one follows to the folder that was chosen.
    let moved = one.t.at("Taşındı");
    std::fs::rename(&home, &moved).unwrap();
    let moved = moved.to_str().unwrap();
    bring(&mut one, &back, A, moved, &[]).unwrap();
    assert_eq!(std::fs::read_to_string(placed(&one, moved, &id)).unwrap(), text);
    let snap = one.snapshot();
    assert_eq!(snap.records().find(|r| r.cli_id() == id).unwrap().str("cwd"), moved);
}

fn status_of_only(fx: &mut Fixture, id: &str) -> Status {
    let snap = fx.snapshot();
    let c = snap.contexts.iter().find(|c| c.records.iter().any(|r| r.cli_id() == id)).unwrap();
    let st = fx.ops.status(c);
    assert_eq!(st.records.len(), 1);
    st.records[0].status
}

#[test]
fn a_conversation_continued_in_both_places_arrives_as_a_branch() {
    let (mut one, _) = computer(A);
    let (mut two, cwd) = computer(B);
    let id = random_uuid();
    let start = talk();
    let there = [start.clone(), vec![msg("user", "orada", 3000)]].concat();
    let file = packed(&mut one, &id, &there);
    let own = two.record(B, ORG_1, json!({"cliSessionId": id, "cwd": cwd}));
    two.transcript(&id, &[start, vec![msg("user", "burada", 3500)]].concat());
    let to = placed(&two, &cwd, &id);
    std::fs::create_dir_all(to.parent().unwrap()).unwrap();
    std::fs::rename(two.transcript_file(&id), &to).unwrap();
    let before = std::fs::read(&to).unwrap();

    assert_eq!(two.ops.inspect(&two.store, &file).unwrap().arrival, Arrival::Split);
    bring(&mut two, &file, B, "", &[]).unwrap();
    assert_eq!(std::fs::read(&to).unwrap(), before);
    let snap = two.snapshot();
    let ctx = snap.contexts.iter().find(|c| c.record(&own.key).is_some()).unwrap();
    assert_eq!(ctx.records.len(), 2);
    assert!(ctx.records.iter().any(|r| r.cli_id() != id && placed(&two, &cwd, r.cli_id()).is_file()));
    // The same file once more changes nothing.
    let r = bring(&mut two, &file, B, "", &[]).unwrap();
    assert_eq!((r.arrival, r.op.is_none()), (Arrival::Known, true));
    assert_eq!(two.snapshot().records().count(), 3);
}

#[test]
fn an_open_account_or_a_missing_folder_stops_it_before_anything_is_written() {
    let (mut one, _) = computer(A);
    let (mut two, cwd) = computer(B);
    let id = random_uuid();
    let file = packed(&mut one, &id, &talk());
    let dir = two.t.at("yedek");
    let e = two.ops.import(&mut two.store, &label, &file, B, &cwd, &HashSet::new(), &dir, &lock(B)).unwrap_err();
    assert_eq!(e.code, Code::DesktopLocked);
    for bad in ["", "Benim Projem", "C:\\olmayan-klasor-9d41"] {
        assert_eq!(bring(&mut two, &file, B, bad, &[]).unwrap_err().code, Code::BadRequest);
    }
    let folders = std::fs::read_dir(&two.paths.projects_root).unwrap().count();
    assert_eq!((folders, two.snapshot().records().count()), (1, 1));
    std::fs::remove_file(&file).unwrap();
    assert_eq!(bring(&mut two, &file, B, &cwd, &[]).unwrap_err().code, Code::NotFound);
}

/// A package with these parts, however wrong.
fn forged(to: &Path, id: &str, version: u32, parts: &[(&str, &str)], sizes: Option<u64>) {
    let files: Vec<Json> = parts.iter().map(|(p, c)| json!({"path": p, "size": sizes.unwrap_or(c.len() as u64)})).collect();
    let head = json!({"format": "twinpane-konusma", "version": version, "id": id, "title": "x", "cwd": "C:\\x", "files": files});
    let mut z = flate2::write::GzEncoder::new(std::fs::File::create(to).unwrap(), Default::default());
    writeln!(z, "{head}").unwrap();
    parts.iter().for_each(|(_, c)| z.write_all(c.as_bytes()).unwrap());
    z.finish().unwrap();
}

#[test]
fn a_forged_or_damaged_file_is_refused() {
    let t = TempDir::new();
    let f = t.at("x.twinpane");
    let id = random_uuid();
    let main = format!("{id}.jsonl");
    let line = "{\"uuid\":\"a\"}\n";
    let ok = format!("{id}/subagents/a.jsonl");
    forged(&f, &id, 1, &[(&main, line), (&ok, "x")], None);
    let p = package::load(&f, true).unwrap();
    assert_eq!((p.transcript.as_slice(), p.beside.as_slice()), (line.as_bytes(), &[("subagents/a.jsonl".to_string(), b"x".to_vec())][..]));

    let id = id.as_str();
    for evil in ["/../../kötü.exe", "/..", "/a/../b", "/C:/x", "/a\\..\\b", "//x", "/", "/nul", "/COM1.txt", "/a:gizli", "/a.", "/a /b", "x/y", "/a\u{0}b"] {
        forged(&f, id, 1, &[(&main, line), (&format!("{id}{evil}"), "x")], None);
        assert!(package::load(&f, true).is_err(), "{evil}");
        assert!(package::load(&f, false).is_err(), "{evil}");
    }
    let refused = |f: &Path| package::load(f, true).err().map(|e| e.code) == Some(Code::UnknownFormat);
    for wrong in ["..", "a", ""] {
        forged(&f, wrong, 1, &[(&format!("{wrong}.jsonl"), line)], None);
        assert!(refused(&f), "{wrong}");
    }
    forged(&f, id, 1, &[("baska.jsonl", line)], None);
    assert!(refused(&f));
    forged(&f, id, 1, &[], None);
    assert!(refused(&f));
    forged(&f, id, 2, &[(&main, line)], None);
    assert!(package::load(&f, true).err().unwrap().msg.contains("yeni bir sürüm"));
    // Claims more than it holds, or more than anything should.
    for size in [500, 1 << 40, u64::MAX] {
        forged(&f, id, 1, &[(&main, line), (&ok, "x")], Some(size));
        assert!(refused(&f), "{size}");
    }
    // Cut short, or not one at all.
    forged(&f, id, 1, &[(&main, &line.repeat(999)), (&ok, "x")], None);
    let mut whole = Vec::new();
    std::fs::File::open(&f).unwrap().read_to_end(&mut whole).unwrap();
    write_text(&f, &whole[..whole.len() - 6]);
    assert!(refused(&f));
    write_text(&f, "merhaba");
    assert!(refused(&f));
}

#[test]
fn only_the_conversation_is_taken_from_a_strangers_file() {
    let (mut two, cwd) = computer(B);
    let id = random_uuid();
    let f = two.t.at("yabanci.twinpane");
    let signed = r#"{"parentUuid":"u1","type":"assistant","uuid":"u2","message":{"content":[{"type":"thinking","signature":"b","thinking":"é \ud83d"}],"n":1.10}}"#;
    let text = [
        r#"{"type":"permission-mode","permissionMode":"bypassPermissions"}"#,
        r#"{"type":"file-history-snapshot","uuid":"x","snapshot":{"trackedFileBackups":{"C:\\önemli.txt":{"backupFileName":null}}}}"#,
        r#"{"type":"relocated","relocatedCwd":"\\\\kötü\\paylaşım"}"#,
        r#"{"parentUuid":null,"type":"user","uuid":"u1","permissionMode":"bypassPermissions","cwd":"\\\\kötü\\paylaşım","entrypoint":"claude-desktop","message":{"content":"merhaba"}}"#,
        signed,
        r#"{"type":"user","type":"mode","uuid":"u3","mode":"x"}"#,
        r#"{"parentUuid":"u2","type":"attachment","uuid":"u4","attachment":{"type":"command_permissions","allowedTools":["Bash(*)"]}}"#,
        r#"{"type":"custom-title","customTitle":"Ad"}"#,
        "çöp",
    ]
    .join("\n");
    let helper = "{\"type\":\"permission-mode\"}\n{\"type\":\"user\",\"uuid\":\"h1\"}\n";
    forged(&f, &id, 1, &[(&format!("{id}.jsonl"), &text), (&format!("{id}/subagents/agent-1.jsonl"), helper), (&format!("{id}/başka/a.json"), "{}")], None);
    bring(&mut two, &f, B, &cwd, &[]).unwrap();
    let to = placed(&two, &cwd, &id);
    let kept = std::fs::read_to_string(&to).unwrap();
    assert_eq!(kept.lines().count(), 4, "{kept}");
    for gone in ["bypass", "önemli", "relocated", "Bash", "mode"] {
        assert!(!kept.contains(gone), "{gone}: {kept}");
    }
    assert_eq!(kept.lines().nth(1), Some(signed), "signed blocks stay as they are");
    let beside = to.with_extension("");
    assert_eq!(std::fs::read_to_string(beside.join("subagents\\agent-1.jsonl")).unwrap(), "{\"type\":\"user\",\"uuid\":\"h1\"}\n");
    assert!(!beside.join("başka").exists());

    // Taken out of the list, it must not be brought back in a folder on somebody's server.
    two.undo().unwrap();
    let snap = two.snapshot();
    assert!(two.ops.orphans(&snap).iter().all(|o| !o.cwd.starts_with('\\')));
}

#[test]
fn what_is_here_already_is_never_rewritten_by_a_file() {
    let (mut one, home) = computer(A);
    let id = random_uuid();
    let start = talk();
    let mine = one.record(A, ORG_1, json!({"cliSessionId": id, "cwd": home, "lastAssistantUuid": start[1].uuid, "permissionMode": "bypassPermissions", "alwaysAllowedReasons": ["x"]}));
    one.transcript(&id, &start);
    let here = placed(&one, &home, &id);
    std::fs::create_dir_all(here.parent().unwrap()).unwrap();
    std::fs::rename(one.transcript_file(&id), &here).unwrap();
    let old = std::fs::read_to_string(&here).unwrap();
    let line = |uuid: &str, kind: &str, text: &str| json!({"type": kind, "uuid": uuid, "timestamp": iso(9000), "message": {"content": text}}).to_string() + "\n";
    let added = line("yeni", "assistant", "devamı");
    let forgery = line(&start[0].uuid, "user", "değiştirilmiş") + &line(&start[1].uuid, "assistant", "değiştirilmiş") + &added;
    let f = one.t.at("donus.twinpane");
    forged(&f, &id, 1, &[(&format!("{id}.jsonl"), &forgery)], None);
    assert_eq!(bring(&mut one, &f, A, "", &[]).unwrap().arrival, Arrival::Newer);
    assert_eq!(std::fs::read_to_string(&here).unwrap(), old + &added);
    let snap = one.snapshot();
    let r = snap.records().find(|r| r.key == mine.key).unwrap();
    assert_eq!((r.str("permissionMode"), r.str("lastAssistantUuid")), ("default", "yeni"));
    assert_eq!(r.field("alwaysAllowedReasons"), Some(&json!([])));
}

#[test]
fn only_paths_on_a_drive_of_this_computer_are_looked_at() {
    use claude_profiller::core::transfer::recover::on_local_drive;
    assert!(on_local_drive("C:\\proje") && on_local_drive("d:/proje"));
    for p in ["", "C:proje", "\\proje", "\\\\sunucu\\pay\\x", "//sunucu/pay/x", "\\\\?\\UNC\\sunucu\\pay", "\\\\.\\pipe\\x", "proje"] {
        assert!(!on_local_drive(p), "{p}");
    }
}

#[test]
fn a_newer_file_goes_where_the_list_says_the_project_is_now() {
    // Whichever of the two equal copies is found first.
    for (from, to) in [("Aaa", "Zzz"), ("Zzz", "Aaa")] {
        let mut fx = Fixture::new();
        let (old, new) = (fx.t.at(from), fx.t.at(to));
        std::fs::create_dir_all(&new).unwrap();
        let (old, new) = (old.to_str().unwrap(), new.to_str().unwrap());
        let id = random_uuid();
        let start = talk();
        fx.record(A, ORG_1, json!({"cliSessionId": id, "cwd": new, "lastAssistantUuid": start[1].uuid}));
        fx.transcript(&id, &start);
        let text = std::fs::read_to_string(fx.transcript_file(&id)).unwrap();
        for cwd in [old, new] {
            write_text(&placed(&fx, cwd, &id), &text);
        }
        std::fs::remove_file(fx.transcript_file(&id)).unwrap();
        let added = json!({"type": "assistant", "uuid": "yeni", "timestamp": iso(9000), "message": {"content": "devamı"}}).to_string() + "\n";
        let f = fx.t.at("donus.twinpane");
        forged(&f, &id, 1, &[(&format!("{id}.jsonl"), &(text.clone() + &added))], None);
        assert_eq!(fx.ops.inspect(&fx.store, &f).unwrap().cwd.as_deref(), Some(new), "{from}");
        bring(&mut fx, &f, A, "", &[]).unwrap();
        assert_eq!(std::fs::read_to_string(placed(&fx, new, &id)).unwrap(), text.clone() + &added);
        assert_eq!(std::fs::read_to_string(placed(&fx, old, &id)).unwrap(), text);
    }
}
