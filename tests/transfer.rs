//! Transfer scenarios: the earlier versions' tests, then the ones for "B's additions can't
//! be brought back to A".
mod common;
use claude_profiller::core::time::now_ms;
use claude_profiller::core::transfer::contexts::{Status, group_contexts};
use claude_profiller::core::transfer::io::{Code, parse_json, random_uuid, stat_file};
use claude_profiller::core::transfer::locks::{OpenWindow, account_lock, guard};
use claude_profiller::core::transfer::ops::{Mode, Route, is_side_session, merge_from_leader};
use claude_profiller::core::transfer::sessions::{Record, SessionScanner, active_org_id, is_known_record};
use claude_profiller::core::transfer::store::{Op, TransferStore, import_legacy};
use claude_profiller::core::transfer::transcripts::Transcript;
use common::*;
use std::collections::BTreeMap;
use std::io::Write;

struct Forked {
    base: String,
    fork: String,
    a: Rec,
    b: Rec,
}

/// A shared history, then account B continued into its own newer conversation file.
fn forked(fx: &mut Fixture, diverge_a: bool) -> Forked {
    let (base, fork) = (random_uuid(), random_uuid());
    let shared = vec![msg("user", "merhaba", 1000), msg("assistant", "selam", 2000)];
    let mut a = shared.clone();
    if diverge_a {
        a.push(msg("user", "A tarafında yazıldı", 2500));
    }
    fx.transcript(&base, &a);
    let mut b = shared;
    b.extend([msg("user", "B devam", 3000), msg("assistant", "tamam", 4000)]);
    fx.transcript(&fork, &b);
    let ra = fx.record(A, ORG_1, json!({"cliSessionId": base, "priorCliSessionIds": [], "lastActivityAt": 2000, "remoteMcpServersConfig": [{"name": "A-conn"}]}));
    let rb = fx.record(B, ORG_1, json!({"cliSessionId": fork, "priorCliSessionIds": [base], "lastActivityAt": 4000, "completedTurns": 2, "lastAssistantUuid": b[3].uuid}));
    Forked { base, fork, a: ra, b: rb }
}

#[test]
fn known_records_have_the_fields_this_tool_relies_on() {
    let u = random_uuid();
    let ok = |j: Json| is_known_record(Some(&j));
    assert!(ok(json!({"sessionId": "local_1", "cliSessionId": u, "cwd": "C:\\x"})));
    assert!(!ok(json!({"sessionId": "x", "cliSessionId": u, "cwd": "C:\\x"})));
    assert!(!ok(json!({"sessionId": "local_1", "cliSessionId": "nope", "cwd": "C:\\x"})));
    assert!(!ok(json!({"sessionId": "local_1", "cliSessionId": u, "cwd": "C:\\x", "priorCliSessionIds": "x"})));
    assert!(!ok(json!({"sessionId": "local_1", "cwd": "C:\\x"})));
    // After /clear: no current conversation, but a past one.
    assert!(ok(json!({"sessionId": "local_1", "cwd": "C:\\x", "priorCliSessionIds": [u]})));
    assert!(!is_known_record(None));
}

#[test]
fn active_org_is_the_one_desktop_touched_last_ignoring_own_writes() {
    let mut fx = Fixture::new();
    fx.other_file(A, ORG_1, "scheduled-tasks.json");
    let r = fx.record(A, ORG_2, json!({"cliSessionId": random_uuid()}));
    let mut sc = SessionScanner::default();
    let accs = sc.scan(&fx.paths.sessions_root, &BTreeMap::new());
    assert_eq!(active_org_id(&accs[0], ""), ORG_2);
    let own = BTreeMap::from([(r.file.to_string_lossy().into_owned(), stat_file(&r.file).unwrap().mtime_ms)]);
    let accs = sc.scan(&fx.paths.sessions_root, &own);
    assert_eq!(active_org_id(&accs[0], ""), ORG_1);
    assert_eq!(active_org_id(&accs[0], ORG_2), ORG_2);
}

#[test]
fn records_sharing_a_transcript_id_form_one_context() {
    let mut fx = Fixture::new();
    let f = forked(&mut fx, false);
    let other = fx.record(A, ORG_1, json!({"cliSessionId": random_uuid()}));
    let snap = fx.snapshot();
    assert_eq!(snap.contexts.len(), 2);
    let ctx = snap.context(&f.base).unwrap();
    assert_eq!(ctx.records.len(), 2);
    assert_eq!(ctx.record(&f.b.key).unwrap().chain(), [&f.base, &f.fork]);
    assert!(snap.contexts.iter().any(|c| c.records[0].key == other.key));
}

#[test]
fn explicit_links_join_records_with_no_shared_id() {
    let r = |key: &str, at: i64| Record {
        key: key.into(),
        known: true,
        data: Some(json!({"cliSessionId": random_uuid(), "lastActivityAt": at}).into()),
        ..Default::default()
    };
    let recs = [r("a", 1), r("b", 2)];
    assert_eq!(group_contexts(recs.iter(), &[]).len(), 2);
    assert_eq!(group_contexts(recs.iter(), &[("a".into(), "b".into())]).len(), 1);
}

#[test]
fn newest_transcript_leads_and_a_copy_with_own_messages_is_diverged() {
    let mut fx = Fixture::new();
    let f = forked(&mut fx, false);
    let st = fx.status(&f.base);
    assert_eq!(st.leader_key, f.b.key);
    assert_eq!(status_of(&st, &f.b.key), Status::Current);
    assert_eq!(status_of(&st, &f.a.key), Status::Behind);
    assert_eq!(rec(&st, &f.a.key).behind_count, 2);

    let mut fx = Fixture::new();
    let f = forked(&mut fx, true);
    let st = fx.status(&f.base);
    assert_eq!(status_of(&st, &f.a.key), Status::Diverged);
    assert_eq!(rec(&st, &f.a.key).extra_count, 1);
}

#[test]
fn refresh_points_the_behind_copy_at_the_leader_and_keeps_its_own_fields() {
    let mut fx = Fixture::new();
    let f = forked(&mut fx, false);
    assert_eq!(fx.refresh(&f.base).unwrap().changed, 1);
    let after = read(&f.a.file);
    assert_eq!(after["cliSessionId"], f.fork);
    assert_eq!(after["priorCliSessionIds"], json!([f.base]));
    assert_eq!(after["completedTurns"], 2);
    assert_eq!(after["lastAssistantUuid"], f.b.rec["lastAssistantUuid"]);
    assert_eq!(after["sessionId"], f.a.rec["sessionId"]);
    assert_eq!(after["remoteMcpServersConfig"], json!([{"name": "A-conn"}]));
    assert!(fx.status(&f.base).records.iter().all(|r| r.status == Status::Current));
    assert_eq!(fx.refresh(&f.base).unwrap().changed, 0);
}

#[test]
fn refresh_refuses_to_hide_diverged_messages_unless_confirmed() {
    let mut fx = Fixture::new();
    let f = forked(&mut fx, true);
    let before = raw(&f.a.file);
    assert_eq!(code(fx.refresh(&f.base)), Some(Code::Diverged));
    assert_eq!(raw(&f.a.file), before);
    let shown = fx.status(&f.base);
    fx.refresh_with(&f.base, Some(&shown), &open).unwrap();
    assert_eq!(read(&f.a.file)["cliSessionId"], f.fork);
}

#[test]
fn merge_drops_transcript_fields_the_leader_lacks_and_keeps_field_order() {
    let t = parse_json(br#"{"sessionId":"local_t","cliSessionId":"old","rewindEdges":[1],"keep":1}"#).unwrap();
    let out = merge_from_leader(&t, &json!({"cliSessionId": "new"}));
    assert_eq!(out.to_string(), r#"{"sessionId":"local_t","cliSessionId":"new","keep":1}"#);
}

#[test]
fn send_copies_into_the_targets_active_org_with_its_connectors() {
    let mut fx = Fixture::new();
    let base = random_uuid();
    fx.transcript(&base, &[msg("user", "x", 1000)]);
    let src = fx.record(
        A,
        ORG_1,
        json!({"cliSessionId": base, "remoteMcpServersConfig": [{"name": "A-conn"}], "isArchived": true,
            "bridgeSessionIds": ["s"], "connectorKeyHolders": {}, "remoteControlUserEnabled": true, "forkedFromSessionId": "local_x"}),
    );
    fx.record(B, ORG_2, json!({"cliSessionId": random_uuid(), "remoteMcpServersConfig": [{"name": "B-conn"}]}));
    fx.other_file(B, ORG_1, "scheduled-tasks.json"); // B is now using ORG_1

    let res = fx.send(&base, A, B).unwrap();
    assert_eq!(res.mode, Mode::Copy);
    assert!(res.record_key.starts_with(&format!("{B}/{ORG_1}/")));
    let copy = read(&fx.file_of(&res.record_key));
    assert_eq!(copy["cliSessionId"], base);
    assert_ne!(copy["sessionId"], src.rec["sessionId"]);
    assert_eq!(copy["isArchived"], false);
    assert_eq!(copy["remoteMcpServersConfig"], json!([{"name": "B-conn"}]));
    for f in ["bridgeSessionIds", "connectorKeyHolders", "remoteControlUserEnabled", "forkedFromSessionId"] {
        assert!(copy.get(f).is_none(), "{f} belongs to account A");
    }

    let snap = fx.snapshot();
    assert_eq!(snap.accounts.iter().find(|a| a.id == B).unwrap().active_org_id, ORG_1); // our own write didn't flip it
    assert_eq!(fx.send(&base, A, B).unwrap().mode, Mode::Same);
}

#[test]
fn a_side_session_arrives_as_an_ordinary_session() {
    let mut fx = Fixture::new();
    let id = random_uuid();
    fx.transcript(&id, &[msg("user", "btw", 1000)]);
    let src = fx.record(A, ORG_1, json!({"cliSessionId": id, "spawnedFrom": {"sideSession": true, "sessionId": "local_p"}}));
    fx.record(B, ORG_1, json!({"cliSessionId": random_uuid()}));
    let snap = fx.snapshot();
    assert!(snap.records().any(|r| r.key == src.key && is_side_session(r)));
    let res = fx.send(&id, A, B).unwrap();
    assert!(read(&fx.file_of(&res.record_key)).get("spawnedFrom").is_none());
}

#[test]
fn guard_blocks_the_write_before_anything_lands() {
    let mut fx = Fixture::new();
    let f = forked(&mut fx, false);
    let before = raw(&f.a.file);
    let r = fx.refresh_with(&f.base, None, &lock(A)).unwrap();
    assert!(r.op.is_none() && r.locked == [A]);
    assert_eq!(raw(&f.a.file), before);
    assert!(fx.last_op().is_none());
    let before = raw(&f.b.file);
    let shown = fx.preview(&f.base, A, B).unwrap();
    assert_eq!(code(fx.send_with(&f.base, A, B, &shown, &lock(B))), Some(Code::DesktopLocked));
    assert_eq!(raw(&f.b.file), before);
    assert!(fx.last_op().is_none());
}

#[test]
fn undo_restores_a_refresh_and_removes_a_sent_copy() {
    let mut fx = Fixture::new();
    let f = forked(&mut fx, false);
    let before = raw(&f.a.file);
    fx.refresh(&f.base).unwrap();
    fx.undo().unwrap();
    assert_eq!(raw(&f.a.file), before);

    let lone = random_uuid();
    fx.transcript(&lone, &[msg("user", "yalnız", 1000)]);
    fx.record(A, ORG_1, json!({"cliSessionId": lone}));
    let res = fx.send(&lone, A, B).unwrap();
    let file = fx.file_of(&res.record_key);
    assert!(file.exists());
    assert_eq!(fx.store.links().len(), 1);
    fx.undo().unwrap();
    assert!(!file.exists());
    assert!(fx.store.links().is_empty());
    assert_eq!(code(fx.undo()), Some(Code::Nothing));
}

#[test]
fn undo_stops_if_desktop_changed_the_file_afterwards() {
    let mut fx = Fixture::new();
    let f = forked(&mut fx, false);
    fx.refresh(&f.base).unwrap();
    let mut changed = read(&f.a.file);
    changed["title"] = "Desktop değiştirdi".into();
    write_text(&f.a.file, changed.to_string());
    let e = fx.undo().unwrap_err();
    assert_eq!(e.code, Code::UndoConflict);
    fx.undo_with(&e.op.unwrap().0, true, &open).unwrap();
    assert_eq!(read(&f.a.file)["cliSessionId"], f.base);
}

#[test]
fn send_copies_the_chosen_source_accounts_version_not_the_newest() {
    let mut fx = Fixture::new();
    let f = forked(&mut fx, false);
    fx.record(C, ORG_1, json!({"cliSessionId": random_uuid()}));
    let res = fx.send(&f.base, A, C).unwrap();
    assert_eq!(res.mode, Mode::Copy);
    assert_eq!(read(&fx.file_of(&res.record_key))["cliSessionId"], f.base);
}

#[test]
fn send_refuses_a_source_without_a_transcript_or_a_same_account_route() {
    let mut fx = Fixture::new();
    let id = random_uuid();
    fx.record(A, ORG_1, json!({"cliSessionId": id}));
    fx.record(B, ORG_1, json!({"cliSessionId": random_uuid()}));
    assert_eq!(code(fx.send(&id, A, B)), Some(Code::TranscriptMissing));
    assert_eq!(code(fx.send(&id, A, A)), Some(Code::BadRequest));
    assert_eq!(code(fx.send(&id, B, A)), Some(Code::NotFound));
    assert!(fx.last_op().is_none());
}

#[test]
fn preview_tells_modes_apart_and_warns_before_hiding_newer_messages() {
    let mut fx = Fixture::new();
    let f = forked(&mut fx, false);
    fx.record(C, ORG_1, json!({"cliSessionId": random_uuid()}));
    assert_eq!(fx.preview(&f.base, A, C).unwrap().mode, Mode::Copy);
    let up = fx.preview(&f.base, B, A).unwrap();
    assert_eq!((up.mode, up.target_newer, up.lost_count, up.new_count), (Mode::Overwrite, false, 0, 2));
    let down = fx.preview(&f.base, A, B).unwrap();
    assert_eq!((down.mode, down.target_newer, down.lost_count), (Mode::Overwrite, true, 2));
}

#[test]
fn an_old_version_can_be_written_over_a_newer_one_and_undone() {
    let mut fx = Fixture::new();
    let f = forked(&mut fx, false);
    let before = raw(&f.b.file);
    // Not without the user having seen how much that hides.
    assert_eq!(code(fx.send(&f.base, A, B)), Some(Code::Diverged));
    let shown = fx.preview(&f.base, A, B).unwrap();
    let mut fewer = shown.clone();
    fewer.hidden.pop();
    assert_eq!(code(fx.send_with(&f.base, A, B, &fewer, &open)), Some(Code::Diverged));
    assert_eq!(raw(&f.b.file), before);
    assert_eq!(fx.send_with(&f.base, A, B, &shown, &open).unwrap().mode, Mode::Overwrite);
    let after = read(&f.b.file);
    assert_eq!(after["cliSessionId"], f.base);
    assert_eq!(after["sessionId"], f.b.rec["sessionId"]);
    assert_eq!(fx.send(&f.base, A, B).unwrap().mode, Mode::Same);
    fx.undo().unwrap();
    assert_eq!(raw(&f.b.file), before);
}

#[test]
fn a_write_is_cancelled_when_desktop_changed_the_record_meanwhile() {
    let mut fx = Fixture::new();
    let f = forked(&mut fx, false);
    let mut desktop = f.a.rec.clone();
    desktop["title"] = "Desktop yazdı".into();
    let desktop = desktop.to_string();
    // The guard runs between the snapshot and the write: simulate Desktop writing then.
    let g = |id: &str| {
        if id == A {
            write_text(&f.a.file, &desktop);
        }
        Ok(())
    };
    assert_eq!(code(fx.refresh_with(&f.base, None, &g)), Some(Code::ChangedMeanwhile));
    assert_eq!(raw(&f.a.file), desktop);
    assert!(fx.last_op().is_none());
    assert_eq!(fx.refresh(&f.base).unwrap().changed, 1);
}

#[test]
fn sync_points_every_stale_account_at_the_newest_copy() {
    let mut fx = Fixture::new();
    let f = forked(&mut fx, false);
    let c = fx.record(C, ORG_1, json!({"cliSessionId": f.base, "lastActivityAt": 2000}));
    assert_eq!(fx.refresh(&f.base).unwrap().changed, 2);
    assert_eq!(read(&f.a.file)["cliSessionId"], f.fork);
    assert_eq!(read(&c.file)["cliSessionId"], f.fork);
}

#[test]
fn sync_updates_the_free_accounts_and_reports_the_open_one() {
    let mut fx = Fixture::new();
    let f = forked(&mut fx, false);
    let c = fx.record(C, ORG_1, json!({"cliSessionId": f.base, "lastActivityAt": 2000}));
    let r = fx.refresh_with(&f.base, None, &lock(A)).unwrap();
    assert_eq!((r.changed, r.locked), (1, vec![A.to_string()]));
    assert_eq!(read(&c.file)["cliSessionId"], f.fork);
    assert_eq!(read(&f.a.file)["cliSessionId"], f.base);
}

#[test]
fn only_an_accounts_primary_copy_is_synced() {
    let mut fx = Fixture::new();
    let f = forked(&mut fx, false);
    let own = random_uuid();
    fx.transcript(&own, &[msg("user", "A dalı", 500)]);
    let old = fx.record(A, ORG_1, json!({"cliSessionId": own, "priorCliSessionIds": [f.base], "lastActivityAt": 500}));
    let st = fx.status(&f.base);
    assert_eq!(status_of(&st, &old.key), Status::Sibling);
    assert_eq!(status_of(&st, &f.a.key), Status::Behind);
    assert_eq!(st.of_account(A).unwrap().status, Status::Behind);
    assert_eq!(fx.refresh(&f.base).unwrap().changed, 1);
    assert_eq!(read(&f.a.file)["cliSessionId"], f.fork);
    assert_eq!(read(&old.file)["cliSessionId"], own);
}

#[test]
fn another_session_in_the_leaders_own_account_is_never_synced() {
    let mut fx = Fixture::new();
    let f = forked(&mut fx, false);
    let b2 = fx.record(B, ORG_1, json!({"cliSessionId": f.base, "priorCliSessionIds": []}));
    let st = fx.status(&f.base);
    assert_eq!(st.leader_key, f.b.key);
    assert_eq!(status_of(&st, &b2.key), Status::Sibling);
    assert_eq!(st.of_account(B).unwrap().status, Status::Current);
    fx.refresh(&f.base).unwrap();
    assert_eq!(read(&b2.file)["cliSessionId"], f.base);
}

#[test]
fn undo_goes_newest_first_and_refuses_a_stale_op_id() {
    let mut fx = Fixture::new();
    let f = forked(&mut fx, false);
    fx.record(C, ORG_1, json!({"cliSessionId": random_uuid()}));
    let first = fx.send(&f.base, A, C).unwrap().op.unwrap();
    let second = fx.send(&f.base, B, A).unwrap().op.unwrap();
    assert_ne!(first.id, second.id);
    assert_eq!(code(fx.undo_with(&first.id, false, &open)), Some(Code::StaleUndo));
    fx.undo_with(&second.id, false, &open).unwrap();
    fx.undo_with(&first.id, false, &open).unwrap();
    assert!(fx.last_op().is_none());
}

#[test]
fn undo_blocked_by_an_open_window_says_what_to_do() {
    let mut fx = Fixture::new();
    let f = forked(&mut fx, false);
    fx.refresh(&f.base).unwrap();
    let e = fx.undo_with("", false, &lock(A)).unwrap_err();
    assert_eq!(e.code, Code::DesktopLocked);
    assert!(e.msg.contains("kapat"));
    assert!(fx.last_op().is_some());
}

// --- "I add to it in B and can't update A" ---

/// A's conversation transferred to B, then continued in B: Desktop appends to the very same
/// conversation file and updates only B's record.
fn continued_in_b(fx: &mut Fixture) -> (String, Rec, Rec) {
    let id = random_uuid();
    let mut m = vec![msg("user", "merhaba", 1000), msg("assistant", "selam", 2000)];
    fx.transcript(&id, &m);
    let a = fx.record(A, ORG_1, json!({"cliSessionId": id, "lastActivityAt": 2000, "lastAssistantUuid": m[1].uuid, "completedTurns": 1}));
    fx.record(B, ORG_1, json!({"cliSessionId": random_uuid()}));
    let key = fx.send(&id, A, B).unwrap().record_key;
    let b_file = fx.file_of(&key);
    m.extend([msg("user", "B'de eklendi", 3000), msg("assistant", "tamam", 4000)]);
    fx.transcript(&id, &m);
    let mut rb = read(&b_file);
    rb["lastActivityAt"] = 4000.into();
    rb["lastAssistantUuid"] = m[3].uuid.clone().into();
    rb["completedTurns"] = 2.into();
    write_text(&b_file, rb.to_string());
    fx.touch(&b_file);
    (id, a, Rec { key, file: b_file, rec: rb })
}

#[test]
fn additions_in_the_same_file_make_the_other_account_behind() {
    let mut fx = Fixture::new();
    let (id, a, b) = continued_in_b(&mut fx);
    let st = fx.status(&id);
    assert_eq!(st.leader_key, b.key);
    assert_eq!(status_of(&st, &a.key), Status::Behind);
    assert_eq!((rec(&st, &a.key).behind_count, rec(&st, &a.key).extra_count), (2, 0));

    let p = fx.preview(&id, B, A).unwrap();
    assert_eq!((p.mode, p.lost_count, p.new_count), (Mode::Overwrite, 0, 2));
    assert_eq!(fx.send(&id, B, A).unwrap().mode, Mode::Overwrite);
    let after = read(&a.file);
    assert_eq!(after["lastAssistantUuid"], b.rec["lastAssistantUuid"]);
    assert_eq!(after["completedTurns"], 2);
    assert_eq!(after["lastActivityAt"], 4000);
    assert!(fx.status(&id).records.iter().all(|r| r.status == Status::Current));
    fx.undo().unwrap();
    assert_eq!(status_of(&fx.status(&id), &a.key), Status::Behind);
}

#[test]
fn sync_brings_same_file_additions_back_too() {
    let mut fx = Fixture::new();
    let (id, a, b) = continued_in_b(&mut fx);
    assert_eq!(fx.refresh(&id).unwrap().changed, 1);
    assert_eq!(read(&a.file)["lastAssistantUuid"], b.rec["lastAssistantUuid"]);
}

#[test]
fn sending_the_older_state_of_the_same_file_changes_nothing() {
    let mut fx = Fixture::new();
    let (id, _, b) = continued_in_b(&mut fx);
    let before = raw(&b.file);
    let ops = fx.store.list_ops(10).len();
    assert_eq!(fx.send(&id, A, B).unwrap().mode, Mode::TargetAhead);
    assert_eq!(raw(&b.file), before);
    assert_eq!(fx.store.list_ops(10).len(), ops);
}

#[test]
fn bookkeeping_lines_alone_do_not_make_a_copy_behind() {
    let mut fx = Fixture::new();
    let id = random_uuid();
    let m = msg("assistant", "selam", 2000);
    fx.transcript(&id, &[msg("user", "merhaba", 1000), m.clone(), msg("system", "süre", 2100), msg("attachment", "x", 2200)]);
    fx.record(A, ORG_1, json!({"cliSessionId": id, "lastActivityAt": 2000, "lastAssistantUuid": m.uuid}));
    fx.record(B, ORG_1, json!({"cliSessionId": id, "lastActivityAt": 9000, "lastAssistantUuid": m.uuid}));
    assert!(fx.status(&id).records.iter().all(|r| r.status == Status::Current));
}

#[test]
fn a_new_context_made_in_b_reaches_a_and_its_later_additions_too() {
    let mut fx = Fixture::new();
    fx.record(A, ORG_1, json!({"cliSessionId": random_uuid()}));
    let id = random_uuid();
    let mut m = vec![msg("user", "B'de yeni", 1000), msg("assistant", "olur", 2000)];
    fx.transcript(&id, &m);
    let b = fx.record(B, ORG_1, json!({"cliSessionId": id, "lastActivityAt": 2000, "lastAssistantUuid": m[1].uuid}));
    let r = fx.send(&id, B, A).unwrap();
    assert_eq!(r.mode, Mode::Copy);
    m.extend([msg("user", "devam", 3000), msg("assistant", "peki", 4000)]);
    fx.transcript(&id, &m);
    let mut rb = b.rec.clone();
    rb["lastActivityAt"] = 4000.into();
    rb["lastAssistantUuid"] = m[3].uuid.clone().into();
    write_text(&b.file, rb.to_string());
    assert_eq!(fx.send(&id, B, A).unwrap().mode, Mode::Overwrite);
    assert_eq!(read(&fx.file_of(&r.record_key))["lastAssistantUuid"], m[3].uuid);
}

#[test]
fn messages_the_account_itself_left_behind_do_not_count_as_diverged() {
    // B rewound one message (new file without it); A still holds the old file.
    let mut fx = Fixture::new();
    let (old, new) = (random_uuid(), random_uuid());
    let shared = vec![msg("user", "bir", 1000), msg("assistant", "iki", 2000)];
    let mut o = shared.clone();
    o.push(msg("user", "vazgeçilen", 3000));
    fx.transcript(&old, &o);
    let mut n = shared;
    n.push(msg("user", "yerine yazılan", 5000));
    fx.transcript(&new, &n);
    let a = fx.record(A, ORG_1, json!({"cliSessionId": old, "lastActivityAt": 3000}));
    let b = fx.record(B, ORG_1, json!({"cliSessionId": new, "priorCliSessionIds": [old], "priorCliSessionLeftAt": {&old: 4000}, "lastActivityAt": 5000}));
    assert_eq!(status_of(&fx.status(&old), &a.key), Status::Behind);
    // Written after B left that file: A's own work.
    o.push(msg("user", "A'nın kendi mesajı", 4500));
    fx.transcript(&old, &o);
    let st = fx.status(&old);
    assert_eq!((st.leader_key.as_str(), status_of(&st, &a.key), rec(&st, &a.key).extra_count), (b.key.as_str(), Status::Diverged, 1));
}

#[test]
fn a_cleared_copy_is_left_alone_by_sync_but_can_be_sent_to() {
    let mut fx = Fixture::new();
    let f = forked(&mut fx, false);
    let mut cleared = f.a.rec.clone();
    cleared.as_object_mut().unwrap().shift_remove("cliSessionId");
    cleared["priorCliSessionIds"] = json!([f.base]);
    write_text(&f.a.file, cleared.to_string());
    let st = fx.status(&f.base);
    assert_eq!(status_of(&st, &f.a.key), Status::Cleared);
    assert_eq!(fx.refresh(&f.base).unwrap().changed, 0);
    assert_eq!(code(fx.send(&f.base, A, B)), Some(Code::TranscriptMissing));
    assert_eq!(fx.send(&f.base, B, A).unwrap().mode, Mode::Overwrite);
    assert_eq!(read(&f.a.file)["cliSessionId"], f.fork);
}

#[test]
fn a_conversation_that_moved_to_another_folder_takes_its_folder_along() {
    let mut fx = Fixture::new();
    let f = forked(&mut fx, false);
    let mut b = f.b.rec.clone();
    b["cwd"] = "D:\\yeni".into();
    write_text(&f.b.file, b.to_string());
    fx.refresh(&f.base).unwrap();
    assert_eq!(read(&f.a.file)["cwd"], "D:\\yeni");
}

// --- conversations no account lists ---

#[test]
fn an_unlisted_conversation_is_found_and_can_be_put_back() {
    let mut fx = Fixture::new();
    let f = forked(&mut fx, false);
    let lost = random_uuid();
    fx.transcript(&lost, &[msg("user", "kaydı olmayan konuşma", 6000), msg("assistant", "evet", 7000)]);
    // Only an older stretch of a listed conversation: nothing to recover.
    let part = random_uuid();
    let lines = raw(&fx.transcript_file(&f.fork));
    write_text(&fx.transcript_file(&part), lines.lines().take(2).map(|l| format!("{l}\n")).collect::<String>());
    // An older stretch of the unlisted one itself: shown once, as the longer one.
    let earlier = random_uuid();
    write_text(&fx.transcript_file(&earlier), raw(&fx.transcript_file(&lost)).lines().next().unwrap());
    // Not from Desktop.
    let cli = random_uuid();
    write_text(&fx.transcript_file(&cli), json!({"uuid": "x", "type": "user", "entrypoint": "cli", "message": {"content": "a"}}).to_string());

    let snap = fx.snapshot();
    let o = fx.ops.orphans(&snap);
    assert_eq!(o.len(), 1);
    assert_eq!((o[0].id.as_str(), o[0].title.as_str(), o[0].cwd.as_str(), o[0].message_count), (lost.as_str(), "kaydı olmayan konuşma", "C:\\proje", 2));

    assert_eq!(code(fx.ops.recover(&mut fx.store, &label, &lost, B, &lock(B))), Some(Code::DesktopLocked));
    fx.ops.recover(&mut fx.store, &label, &lost, B, &open).unwrap();
    let snap = fx.snapshot();
    let r = snap.records().find(|r| r.cli_id() == lost).unwrap();
    assert!(r.known && r.account_id == B);
    assert_eq!((r.str("permissionMode"), r.str("chromePermissionMode")), ("default", "ask"));
    assert!(fx.ops.orphans(&snap).is_empty());
    assert_eq!(code(fx.ops.recover(&mut fx.store, &label, &lost, B, &open)), Some(Code::NotFound));
    fx.undo().unwrap();
    let snap = fx.snapshot();
    assert_eq!(fx.ops.orphans(&snap).len(), 1);
}

#[test]
fn an_untitled_lost_conversation_is_called_by_its_first_words() {
    let mut fx = Fixture::new();
    fx.record(A, ORG_1, json!({"cliSessionId": random_uuid()}));
    fx.transcript(&random_uuid(), &[msg("user", "<pasted_content id=\"9d41\">\n\nSipariş ekranı\n</pasted_content>", 6000)]);
    let snap = fx.snapshot();
    assert_eq!(fx.ops.orphans(&snap)[0].title, "Sipariş ekranı");
}

#[test]
fn a_lost_branch_joins_the_context_it_grew_from() {
    let mut fx = Fixture::new();
    let f = forked(&mut fx, false);
    let lost = random_uuid();
    let more = json!({"uuid": random_uuid(), "type": "user", "timestamp": iso(9000), "entrypoint": "claude-desktop", "cwd": "C:\\proje", "message": {"content": "kayıp dal"}});
    write_text(&fx.transcript_file(&lost), format!("{}{more}\n", raw(&fx.transcript_file(&f.fork))));
    fx.record(C, ORG_1, json!({"cliSessionId": random_uuid()}));
    fx.ops.recover(&mut fx.store, &label, &lost, C, &open).unwrap();
    let snap = fx.snapshot();
    assert_eq!(snap.context(&f.base).unwrap().records.len(), 3);
    assert_eq!(status_of(&fx.status(&f.base), &f.b.key), Status::Behind);
}

#[test]
fn lost_conversations_can_be_thrown_away_but_nothing_else() {
    let mut fx = Fixture::new();
    let f = forked(&mut fx, false);
    let (lost, busy, earlier) = (random_uuid(), random_uuid(), random_uuid());
    fx.transcript(&lost, &[msg("user", "silinecek", 6000), msg("assistant", "evet", 7000)]);
    fx.transcript(&busy, &[msg("user", "açık duran", 6000)]);
    write_text(&fx.transcript_file(&earlier), raw(&fx.transcript_file(&lost)).lines().next().unwrap());
    let beside = fx.transcript_file(&lost).with_extension("");
    write_text(&beside.join("subagents").join("a.jsonl"), "{}");
    // The same conversation, also under the folder it moved from.
    let copy = fx.paths.projects_root.join("D--eski").join(format!("{lost}.jsonl"));
    write_text(&copy, raw(&fx.transcript_file(&lost)));

    let trashed = std::cell::RefCell::new(Vec::new());
    let trash = |p: &[std::path::PathBuf]| {
        trashed.borrow_mut().extend_from_slice(p);
        Ok(())
    };
    let in_use = std::collections::HashSet::from([busy.clone()]);
    // A listed conversation asked for by mistake stays.
    let ids = [lost.clone(), busy.clone(), f.fork.clone(), f.base.clone()];
    let r = fx.ops.discard(&fx.store, &ids, &in_use, &trash).unwrap();
    assert_eq!((r.deleted, r.in_use), (1, 1));
    let mut want = vec![fx.transcript_file(&lost), fx.transcript_file(&earlier), beside, copy];
    want.sort();
    trashed.borrow_mut().sort();
    assert_eq!(*trashed.borrow(), want);

    // A stretch in use keeps the whole conversation.
    let r = fx.ops.discard(&fx.store, std::slice::from_ref(&lost), &[earlier].into(), &trash).unwrap();
    assert_eq!((r.deleted, r.in_use), (0, 1));
    assert_eq!(code(fx.ops.discard(&fx.store, &[lost], &in_use, &|_| Err("olmadı".into()))), Some(Code::WriteFailed));
}

#[test]
fn nothing_is_thrown_away_while_a_list_is_unreadable_or_absent() {
    let mut fx = Fixture::new();
    let lost = random_uuid();
    fx.transcript(&lost, &[msg("user", "kayıp mı?", 6000)]);
    let trash = |_: &[std::path::PathBuf]| -> Result<(), String> { panic!("silinmemeliydi") };
    let ids = [lost];
    assert_eq!(code(fx.ops.discard(&fx.store, &ids, &Default::default(), &trash)), Some(Code::UnknownFormat));
    fx.record(A, ORG_1, json!({"cliSessionId": random_uuid()}));
    let broken = fx.record(B, ORG_1, json!({"cliSessionId": random_uuid()}));
    write_text(&broken.file, "{yarım");
    assert_eq!(code(fx.ops.discard(&fx.store, &ids, &Default::default(), &trash)), Some(Code::UnknownFormat));
}

// --- names ---

#[test]
fn a_new_name_is_written_as_desktop_writes_it_in_every_account() {
    let mut fx = Fixture::new();
    let f = forked(&mut fx, false);
    let mut a = f.a.rec.clone();
    a["previousTitles"] = json!(["yeni AD", "test", "Eski"]);
    a["titleRenamedRemotely"] = true.into();
    write_text(&f.a.file, a.to_string());
    let both = [A.to_string(), B.to_string()];
    let before = now_ms();
    let r = fx.ops.rename(&mut fx.store, &f.base, "", "  Yeni\nad ", &both, &open).unwrap();
    assert_eq!((r.changed, r.locked.len()), (2, 0));
    let (na, nb) = (read(&f.a.file), read(&f.b.file));
    for n in [&na, &nb] {
        assert_eq!((n["title"].as_str(), n["titleSource"].as_str()), (Some("Yeni ad"), Some("user")));
        assert!(n["titleSetAtMs"].as_i64().unwrap() >= before);
    }
    assert_eq!(na["previousTitles"], json!(["Test", "Eski"]));
    assert!(na.get("titleRenamedRemotely").is_none());
    // Nothing else changed.
    assert_eq!((&nb["cliSessionId"], &nb["lastActivityAt"]), (&f.b.rec["cliSessionId"], &f.b.rec["lastActivityAt"]));
    assert!(fx.ops.rename(&mut fx.store, &f.base, "", "Yeni ad", &both, &open).unwrap().op.is_none());
    fx.undo().unwrap();
    assert_eq!((read(&f.a.file), read(&f.b.file)["title"].as_str()), (a, Some("Test")));
    assert_eq!(code(fx.ops.rename(&mut fx.store, &f.base, "", " \u{200B} ", &both, &open)), Some(Code::BadRequest));
}

#[test]
fn an_open_accounts_name_waits_and_only_the_asked_ones_change() {
    let mut fx = Fixture::new();
    let f = forked(&mut fx, false);
    let both = [A.to_string(), B.to_string()];
    let r = fx.ops.rename(&mut fx.store, &f.base, "", "Ad", &both, &lock(B)).unwrap();
    assert_eq!((r.changed, r.locked), (1, vec![B.to_string()]));
    // Later only for the one that waited; A may have been renamed in Desktop since.
    let mut a = read(&f.a.file);
    a["title"] = "Desktop'ta verilen".into();
    write_text(&f.a.file, a.to_string());
    fx.ops.rename(&mut fx.store, &f.base, "", "Ad", &both[1..], &open).unwrap();
    assert_eq!((read(&f.a.file)["title"].as_str(), read(&f.b.file)["title"].as_str()), (Some("Desktop'ta verilen"), Some("Ad")));
}

#[test]
fn one_conversation_of_a_context_can_be_named_on_its_own() {
    let mut fx = Fixture::new();
    let f = forked(&mut fx, false);
    let all = [A.to_string(), B.to_string()];
    fx.ops.rename(&mut fx.store, &f.base, &f.a.key, "Dal", &all, &open).unwrap();
    assert_eq!((read(&f.a.file)["title"].as_str(), read(&f.b.file)["title"].as_str()), (Some("Dal"), Some("Test")));
}

// --- reading ---

#[test]
fn a_conversation_reads_as_what_the_user_wrote_and_the_last_answer_to_it() {
    let mut fx = Fixture::new();
    let id = random_uuid();
    let pasted = "<system-reminder>\ngizli\n</system-reminder>\n<pasted_content id=\"9d41\">\nSipariş ekranı\n\n\n\n  bozuk\n</pasted_content id=\"9d41\">";
    fx.transcript(&id, &[
        msg("user", pasted, 1000),
        msg("assistant", "bakıyorum", 2000),
        msg("user", "<task-notification>x</task-notification>", 3000),
        msg("assistant", "düzelttim", 4000),
        msg("user", &"ş".repeat(5000), 5000),
        msg("user", "[Request interrupted by user]", 6000),
    ]);
    let c = fx.ops.snapshot(&fx.store);
    assert_eq!(fx.ops.orphans(&c)[0].title, "Sipariş ekranı");
    let c = fx.ops.read(&fx.store, &id, "", "", None).unwrap();
    let texts: Vec<_> = c.entries.iter().map(|e| e.text.as_str()).collect();
    assert_eq!(texts[..2], ["Sipariş ekranı\n\n  bozuk", "düzelttim"]);
    assert_eq!((texts.len(), texts[2].chars().count(), c.gaps.len()), (3, 1501, 0));
    assert_eq!(code(fx.ops.read(&fx.store, &random_uuid(), "", "", None)), Some(Code::TranscriptMissing));
}

#[test]
fn a_long_conversation_shows_its_beginning_and_its_end() {
    let mut fx = Fixture::new();
    let id = random_uuid();
    let all: Vec<_> = (0..50).map(|i| msg("user", &format!("m{i}"), 1000 + i)).collect();
    fx.transcript(&id, &all);
    let c = fx.ops.read(&fx.store, &id, "", "", None).unwrap();
    assert_eq!((c.entries.len(), c.gaps), (40, vec![(30, 10)]));
    assert_eq!((c.entries[29].text.as_str(), c.entries[30].text.as_str(), c.entries[39].text.as_str()), ("m29", "m40", "m49"));
}

#[test]
fn each_account_reads_its_own_state_of_a_conversation() {
    let mut fx = Fixture::new();
    let f = forked(&mut fx, true);
    let mut last = |account: &str, record: &str| fx.ops.read(&fx.store, &f.base, account, record, None).unwrap().entries.last().unwrap().text.clone();
    assert_eq!(last(A, ""), "A tarafında yazıldı");
    assert_eq!((last(B, ""), last("", "")), ("tamam".into(), "tamam".into()));
    assert_eq!(last("", &f.a.key), "A tarafında yazıldı");
}

// --- store ---

#[test]
fn a_damaged_state_file_is_kept_aside_not_silently_reset() {
    let t = TempDir::new();
    write_text(&t.at("state.json"), r#"{"accountNames": {"x": "ad""#);
    assert!(TransferStore::open(&t.0).warning.is_some());
    let aside = std::fs::read_dir(&t.0).unwrap().flatten().filter(|e| e.file_name().to_string_lossy().starts_with("state.json.corrupt-")).count();
    assert_eq!(aside, 1);
    write_text(&t.at("state.json"), r#"{"links": 5}"#);
    assert!(TransferStore::open(&t.0).warning.is_some());
}

#[test]
fn only_the_newest_100_backups_are_kept() {
    let t = TempDir::new();
    let s = TransferStore::open(&t.0);
    for i in 0..105 {
        s.save_op(&Op { id: format!("{}-refresh", 1_700_000_000_000i64 + i), kind: "refresh".into(), ..Default::default() }).unwrap();
    }
    assert_eq!(std::fs::read_dir(t.at("backups")).unwrap().count(), 100);
    assert!(!t.at("backups\\1700000000004-refresh.json").exists());
    assert_eq!(s.last_op(|_| true).unwrap().id, "1700000000104-refresh");
    assert_eq!(s.list_ops(20).len(), 20);
}

#[test]
fn written_mtimes_are_recorded_and_forgotten() {
    let t = TempDir::new();
    let mut s = TransferStore::open(&t.0);
    s.mark_written(vec![("a".into(), Some(1.0)), ("b".into(), Some(2.5))]).unwrap();
    s.mark_written(vec![("a".into(), None)]).unwrap();
    assert_eq!(*TransferStore::open(&t.0).written(), BTreeMap::from([("b".to_string(), 2.5)]));
}

#[test]
fn the_node_tools_data_is_imported_once_names_handed_over() {
    let t = TempDir::new();
    write_text(&t.at("old\\state.json"), r#"{"accountNames":{"acc":"İş"},"links":[["a","b"]],"written":{}}"#);
    write_text(&t.at("old\\backups\\1-send.json"), r#"{"id":"1-send","type":"send","desc":"d","createdAt":1,"undone":false,"entries":[{"file":"C:\\\\x","before":null,"afterHash":null}]}"#);
    assert!(import_legacy(&t.at("old"), &t.at("new")));
    assert!(!import_legacy(&t.at("old"), &t.at("new")));
    let mut s = TransferStore::open(&t.at("new"));
    assert_eq!(s.links().len(), 1);
    assert_eq!(s.last_op(|_| true).unwrap().id, "1-send");
    assert_eq!(s.take_legacy_names()["acc"], "İş");
}

#[test]
fn a_backup_naming_files_outside_the_session_list_is_never_applied() {
    let mut fx = Fixture::new();
    let victim = fx.t.at("önemli.txt");
    write_text(&victim, "dokunma");
    let root = fx.paths.sessions_root.clone();
    let inside = |s: &str| root.join(A).join(ORG_1).join(s);
    let bad = [victim.clone(), inside("..\\..\\..\\önemli.txt"), inside("local_1.json:x"), inside("notes.json"), root.join("local_1.json")];
    for (i, file) in bad.iter().enumerate() {
        let id = format!("{}-send", 1_700_000_000_000i64 + i as i64);
        let op = json!({"id": id, "type": "send", "desc": "d", "createdAt": 1, "undone": false, "entries": [{"file": file, "before": "ele geçirildi", "afterHash": null}]});
        write_text(&fx.t.at(&format!("data\\backups\\{id}.json")), op.to_string());
        assert_eq!(code(fx.undo_with("", true, &open)), Some(Code::Nothing), "{}", file.display());
    }
    assert_eq!(raw(&victim), "dokunma");
}

// --- locks ---

#[test]
fn open_windows_lock_their_accounts_and_an_unknown_one_locks_everything() {
    let w = |n: &str, a: &str| OpenWindow { name: n.into(), account_id: a.into() };
    assert!(account_lock(&[], A).is_none());
    assert!(account_lock(&[w("Ana pencere", A)], A).is_some());
    assert!(account_lock(&[w("Ana pencere", A)], B).is_none());
    assert!(account_lock(&[w("İş", B), w("Ana pencere", A)], B).is_some());
    assert!(account_lock(&[w("Yeni", "")], C).is_some());
    assert_eq!(code(guard(vec![w("Ana pencere", A)])(A)), Some(Code::DesktopLocked));
}

// --- transcripts ---

#[test]
fn transcript_parsing_reads_prose_tools_and_timestamps() {
    let text = concat!(
        r#"{"uuid":"u1","type":"user","timestamp":"2026-11-07T18:05:05.900Z","message":{"content":"  merhaba  "}}"#, "\n",
        r#"{"uuid":"u2","type":"assistant","timestamp":"2026-11-07T21:05:06.000+03:00","message":{"content":[{"type":"thinking","thinking":"x"},{"type":"tool_use","name":"Bash"},{"type":"text","text":"tamam"}]}}"#, "\n",
        "bozuk satır\n",
        r#"{"type":"cost-state"}"#, "\n",
        // Half an emoji, as JSON.stringify writes it, and a field of an unexpected type.
        r#"{"uuid":"u3","type":"user","cwd":5,"message":{"content":"yarım \ud83d"}}"#, "\n",
    );
    let t = Transcript::parse(text.as_bytes());
    assert_eq!((t.uuids.len(), t.messages.len()), (3, 3));
    assert_eq!(&*t.messages[0].text, "merhaba");
    assert_eq!((&*t.messages[1].text, t.messages[1].tools), ("tamam", 1));
    assert_eq!(&*t.messages[2].text, "yarım \u{fffd}");
    assert_eq!(t.messages[0].ts, 1_794_074_705_900);
    assert_eq!(t.last_ts, 1_794_074_706_000);
}

#[test]
fn a_growing_or_replaced_transcript_is_read_correctly() {
    let mut fx = Fixture::new();
    let id = random_uuid();
    let m: Vec<_> = (0..5).map(|i| msg("user", &format!("m{i}"), 1000 + i)).collect();
    let texts = |fx: &mut Fixture| {
        fx.ops.snapshot(&fx.store);
        let mut r = claude_profiller::core::transfer::transcripts::TranscriptReader::default();
        r.index(&fx.paths.projects_root);
        r.load(&id).unwrap().messages.len()
    };
    let mut r = claude_profiller::core::transfer::transcripts::TranscriptReader::default();
    fx.transcript(&id, &m[..2]);
    r.index(&fx.paths.projects_root);
    assert_eq!(r.load(&id).unwrap().messages.len(), 2);
    // Appended, the last line still incomplete.
    let f = fx.transcript_file(&id);
    let line = json!({"uuid": "n1", "type": "user", "message": {"content": "yeni"}}).to_string();
    std::fs::File::options().append(true).open(&f).unwrap().write_all(&line.as_bytes()[..20]).unwrap();
    assert_eq!(r.load(&id).unwrap().messages.len(), 2);
    std::fs::File::options().append(true).open(&f).unwrap().write_all(format!("{}\n", &line[20..]).as_bytes()).unwrap();
    assert_eq!(r.load(&id).unwrap().messages.len(), 3);
    // Rewritten with other content, larger than before.
    fx.transcript(&id, &m);
    assert_eq!(r.load(&id).unwrap().messages.len(), 5);
    assert_eq!(texts(&mut fx), 5);
}

// --- found in review ---

fn at(id: &str, last: &Msg) -> Json {
    json!({"cliSessionId": id, "lastActivityAt": last.ts, "lastAssistantUuid": last.uuid})
}

/// Both accounts went on from message 2 in the same file: B with 3-4, then A with 5-6.
fn two_branches(fx: &mut Fixture) -> (String, Rec, Rec, Vec<Msg>) {
    let id = random_uuid();
    let mut m = vec![msg("user", "1", 1000), msg("assistant", "2", 2000), msg("user", "B3", 3000), msg("assistant", "B4", 4000)];
    m.push(msg("user", "A5", 5000).after(&m[1]));
    m.push(msg("assistant", "A6", 6000));
    fx.transcript(&id, &m);
    let (a, b) = (fx.record(A, ORG_1, at(&id, &m[5])), fx.record(B, ORG_1, at(&id, &m[3])));
    (id, a, b, m)
}

#[test]
fn two_branches_in_one_file_are_told_apart() {
    let mut fx = Fixture::new();
    let (id, a, b, m) = two_branches(&mut fx);
    let st = fx.status(&id);
    assert_eq!((st.leader_key.as_str(), status_of(&st, &b.key), rec(&st, &b.key).extra_count), (a.key.as_str(), Status::Diverged, 2));
    // Nothing is hidden unasked, and either direction works once confirmed.
    assert_eq!(code(fx.refresh(&id)), Some(Code::Diverged));
    let shown = fx.preview(&id, B, A).unwrap();
    assert_eq!((shown.mode, shown.lost_count, shown.new_count), (Mode::Overwrite, 2, 2));
    assert_eq!(fx.send_with(&id, B, A, &shown, &open).unwrap().mode, Mode::Overwrite);
    assert_eq!(read(&a.file)["lastAssistantUuid"], m[3].uuid);
    assert_eq!(fx.send(&id, B, A).unwrap().mode, Mode::Same);
}

#[test]
fn a_confirmed_sync_never_turns_around() {
    let mut fx = Fixture::new();
    let id = random_uuid();
    let mut m = vec![msg("user", "1", 1000), msg("assistant", "2", 2000), msg("user", "A3", 2500), msg("assistant", "A4", 2600)];
    m.push(msg("user", "B5", 3000).after(&m[1]));
    m.push(msg("assistant", "B6", 4000));
    fx.transcript(&id, &m);
    let (a, b) = (fx.record(A, ORG_1, at(&id, &m[3])), fx.record(B, ORG_1, at(&id, &m[5])));
    let shown = fx.status(&id);
    assert_eq!(shown.leader_key, b.key);
    // Before it is carried out, A goes on and becomes the newest.
    m.push(msg("user", "A7", 5000).after(&m[3]));
    m.push(msg("assistant", "A8", 6000));
    fx.transcript(&id, &m);
    let mut ra = a.rec.clone();
    (ra["lastActivityAt"], ra["lastAssistantUuid"]) = (6000.into(), m[7].uuid.clone().into());
    write_text(&a.file, ra.to_string());
    fx.touch(&a.file);
    let before = (raw(&a.file), raw(&b.file));
    assert_eq!(code(fx.refresh_with(&id, Some(&shown), &open)), Some(Code::Diverged));
    assert_eq!((raw(&a.file), raw(&b.file)), before);
}

#[test]
fn a_new_topic_after_clear_does_not_silently_replace_the_old_conversation() {
    let mut fx = Fixture::new();
    let (old, new) = (random_uuid(), random_uuid());
    let m: Vec<Msg> = (0..50).map(|i| msg(if i % 2 == 0 { "user" } else { "assistant" }, "x", 1000 + i)).collect();
    fx.transcript(&old, &m);
    fx.transcript(&new, &[msg("user", "başka konu", 9000), msg("assistant", "olur", 9001)]);
    let a = fx.record(A, ORG_1, at(&old, &m[49]));
    fx.record(B, ORG_1, json!({"cliSessionId": new, "priorCliSessionIds": [old], "priorCliSessionLeftAt": {&old: 8000}, "lastActivityAt": 9001}));
    let st = fx.status(&old);
    // B left it behind itself, so A is merely behind; but A stops showing it: ask first.
    assert_eq!((status_of(&st, &a.key), rec(&st, &a.key).extra_count, rec(&st, &a.key).left_count), (Status::Behind, 0, 50));
    assert_eq!(code(fx.refresh(&old)), Some(Code::Diverged));
    let p = fx.preview(&old, B, A).unwrap();
    assert_eq!((p.lost_count, p.left_count), (0, 50));
    fx.refresh_with(&old, Some(&st), &open).unwrap();
    assert_eq!(read(&a.file)["cliSessionId"], new);
}

#[test]
fn a_prompt_without_an_answer_can_be_brought_over() {
    let mut fx = Fixture::new();
    let id = random_uuid();
    let m = [msg("user", "1", 1000), msg("assistant", "2", 2000), msg("user", "yanıtsız", 3000)];
    fx.transcript(&id, &m);
    let a = fx.record(A, ORG_1, at(&id, &m[1]));
    let mut rb = at(&id, &m[1]);
    rb["lastActivityAt"] = 3000.into();
    fx.record(B, ORG_1, rb);
    let st = fx.status(&id);
    assert_eq!((status_of(&st, &a.key), rec(&st, &a.key).behind_count), (Status::Behind, 1));
    assert_eq!(fx.send(&id, B, A).unwrap().mode, Mode::Overwrite);
    assert!(fx.status(&id).records.iter().all(|r| r.status == Status::Current));
}

#[test]
fn a_later_activity_time_alone_does_not_hide_that_a_copy_is_behind() {
    let mut fx = Fixture::new();
    let (id, a, _) = continued_in_b(&mut fx);
    let mut ra = read(&a.file);
    ra["lastActivityAt"] = 9000.into(); // opened there again, nothing written
    write_text(&a.file, ra.to_string());
    fx.touch(&a.file);
    assert_eq!(status_of(&fx.status(&id), &a.key), Status::Behind);
}

#[test]
fn a_note_line_does_not_make_an_old_copy_the_newest() {
    let mut fx = Fixture::new();
    let (base, fork) = (random_uuid(), random_uuid());
    let s = vec![msg("user", "1", 1000), msg("assistant", "2", 2000)];
    let mut a = s.clone();
    a.push(msg("attachment", "x", 9000));
    fx.transcript(&base, &a);
    let mut b = s;
    b.extend([msg("user", "B3", 3000), msg("assistant", "B4", 4000)]);
    fx.transcript(&fork, &b);
    fx.record(A, ORG_1, json!({"cliSessionId": base, "lastActivityAt": 2000}));
    let rb = fx.record(B, ORG_1, json!({"cliSessionId": fork, "priorCliSessionIds": [base], "lastActivityAt": 4000}));
    assert_eq!(fx.status(&base).leader_key, rb.key);
}

#[test]
fn an_unreadable_conversation_stops_the_write() {
    use std::os::windows::fs::OpenOptionsExt;
    let mut fx = Fixture::new();
    let f = forked(&mut fx, true);
    let before = raw(&f.a.file);
    let held = std::fs::File::options().read(true).share_mode(0).open(fx.transcript_file(&f.base)).unwrap();
    assert_eq!(status_of(&fx.status(&f.base), &f.a.key), Status::Unknown);
    assert_eq!(code(fx.refresh(&f.base)), Some(Code::LeaderUnreadable));
    assert_eq!(code(fx.send(&f.base, B, A)), Some(Code::TranscriptMissing));
    drop(held);
    assert_eq!(raw(&f.a.file), before);
}

#[test]
fn an_update_lands_where_desktop_shows_it() {
    let mut fx = Fixture::new();
    let (id, a, _) = continued_in_b(&mut fx);
    let mut ra = read(&a.file);
    ra["isArchived"] = true.into();
    write_text(&a.file, ra.to_string());
    fx.touch(&a.file);
    fx.send(&id, B, A).unwrap();
    assert_eq!(read(&a.file)["isArchived"], false);
    fx.undo().unwrap();
    // The account now uses another organisation: the old folder isn't listed any more.
    fx.record(A, ORG_2, json!({"cliSessionId": random_uuid()}));
    let r = fx.send(&id, B, A).unwrap();
    assert!(r.mode == Mode::Copy && r.record_key.contains(ORG_2));
}

#[test]
fn a_fork_is_sent_on_its_own_and_replaces_nothing() {
    let mut fx = Fixture::new();
    let (base, f1, f2) = (random_uuid(), random_uuid(), random_uuid());
    let s = vec![msg("user", "1", 1000), msg("assistant", "2", 1500)];
    fx.transcript(&base, &s);
    for (id, text, ts) in [(&f1, "dal 1", 3000), (&f2, "dal 2", 4000)] {
        let mut m = s.clone();
        m.push(msg("user", text, ts));
        fx.transcript(id, &m);
    }
    let a = fx.record(A, ORG_1, at(&base, &s[1]));
    let b1 = fx.record(B, ORG_1, json!({"cliSessionId": f1, "priorCliSessionIds": [base], "lastActivityAt": 3000}));
    fx.record(B, ORG_1, json!({"cliSessionId": f2, "priorCliSessionIds": [base], "lastActivityAt": 4000}));
    let st = fx.status(&base);
    assert_eq!((status_of(&st, &b1.key), rec(&st, &b1.key).extra_count), (Status::Sibling, 1));
    let before = raw(&a.file);
    let to_a = Route { record: b1.key.clone(), ..route(&base, B, A) };
    let r = fx.ops.send(&mut fx.store, &label, &to_a, &[], &open).unwrap();
    assert_eq!(r.mode, Mode::Copy);
    assert_eq!(read(&fx.file_of(&r.record_key))["cliSessionId"], f1);
    assert_eq!(raw(&a.file), before);
    // Sent again: the same copy, not another one.
    assert_eq!(fx.ops.send(&mut fx.store, &label, &to_a, &[], &open).unwrap().mode, Mode::Same);
}

#[test]
fn a_forced_undo_keeps_what_it_replaces() {
    let mut fx = Fixture::new();
    let (id, a, _) = continued_in_b(&mut fx);
    fx.send(&id, B, A).unwrap();
    let mut later = read(&a.file);
    later["title"] = "Desktop'ın sonraki hâli".into();
    write_text(&a.file, later.to_string());
    fx.undo_with("", true, &open).unwrap();
    let kept = fx.store.list_ops(1).remove(0);
    assert_eq!((kept.kind.as_str(), kept.undone), ("undo", true));
    assert_eq!(kept.entries[0].before.as_deref(), Some(later.to_string().as_str()));
}

#[test]
fn a_state_file_that_cannot_be_read_is_never_replaced() {
    use std::os::windows::fs::OpenOptionsExt;
    let mut fx = Fixture::new();
    let (id, a, _) = continued_in_b(&mut fx);
    let state = fx.t.at("data").join("state.json");
    let (before, record) = (raw(&state), raw(&a.file));
    let held = std::fs::File::options().read(true).share_mode(0).open(&state).unwrap();
    fx.store = TransferStore::open(&fx.t.at("data"));
    drop(held);
    assert!(fx.store.warning.is_some());
    assert_eq!(code(fx.send(&id, B, A)), Some(Code::WriteFailed));
    assert_eq!((raw(&state), raw(&a.file)), (before, record));
}

#[test]
fn a_sync_can_be_finished_account_by_account() {
    let mut fx = Fixture::new();
    let (id, a, b) = continued_in_b(&mut fx);
    let c = fx.record(C, ORG_1, a.rec.clone());
    let shown = fx.status(&id);
    let r = fx.refresh_with(&id, Some(&shown), &lock(C)).unwrap();
    assert!(r.changed == 1 && r.locked == [C]);
    assert_eq!(fx.refresh_with(&id, Some(&shown), &open).unwrap().changed, 1);
    assert_eq!(read(&c.file)["lastAssistantUuid"], b.rec["lastAssistantUuid"]);
}

#[test]
fn planted_backups_cannot_push_out_real_ones() {
    let t = TempDir::new();
    let old = t.at("eski");
    write_text(&old.join("state.json"), "{}");
    let backup = |id: &str, entries: Json| write_text(&old.join("backups").join(format!("{id}.json")), json!({"id": id, "entries": entries}).to_string());
    let entry = json!([{"file": "C:\\x", "before": null, "afterHash": null}]);
    backup("1000-send", entry.clone());
    backup("2000-send", json!([]));
    for i in 0..100 {
        backup(&format!("99999999999999{i:03}-send"), entry.clone());
    }
    assert!(import_legacy(&old, &t.at("yeni")));
    let s = TransferStore::open(&t.at("yeni"));
    assert_eq!(s.list_ops(200).iter().map(|o| o.id.as_str()).collect::<Vec<_>>(), ["1000-send"]);
}
