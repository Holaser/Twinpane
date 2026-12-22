mod common;
use claude_profiller::core::process_monitor::CodeSession;
use claude_profiller::core::time::{now_ms, parse_iso_ms};
use claude_profiller::core::transfer::limits::*;
use common::*;
use std::io::Write;

const SID: &str = "eeeeeeee-0000-4000-8000-000000000005";
const AT: i64 = 1_794_100_000_000; // the refusal
const RESET: i64 = AT + 3 * 3_600_000;
const DAY: i64 = 86_400_000;

/// A refusal line as Claude Code writes it.
fn refusal(sid: &str, iso: &str, resets_s: i64, kind: &str) -> String {
    format!(
        r#"{{"type":"assistant","uuid":"u1","timestamp":"{iso}","message":{{"content":[{{"type":"text","text":"You've hit your limit"}}]}},"apiError":"usage_limit_reached","quotaLimits":{{"status":"rejected","resetsAt":{resets_s},"rateLimitType":"{kind}"}},"error":"rate_limit","sessionId":"{sid}"}}"#
    ) + "\n"
}
fn answer(sid: &str, iso: &str, model: &str) -> String {
    format!(r#"{{"type":"assistant","uuid":"a1","timestamp":"{iso}","message":{{"model":"{model}","content":[{{"type":"text","text":"ok"}}]}},"sessionId":"{sid}"}}"#) + "\n"
}
fn sref(acc: &str, last: i64, created: i64) -> SessionRef {
    SessionRef { account_id: acc.into(), cli_ids: vec![SID.into()], last_activity_ms: last as f64, file_created_ms: created as f64 }
}
fn other(acc: &str, id: &str, last: i64) -> SessionRef {
    SessionRef { cli_ids: vec![id.into()], ..sref(acc, last, 0) }
}
fn refused(limit: &str, at: i64, resets_ms: i64) -> LimitEvent {
    LimitEvent { session_id: SID.into(), at_ms: at, kind: EventKind::Refusal { limit: limit.into(), resets_ms } }
}
fn answered(id: &str, at: i64) -> LimitEvent {
    LimitEvent { session_id: id.into(), at_ms: at, kind: EventKind::Answer }
}

#[test]
fn refusal_lines_are_read_quoted_ones_are_not() {
    let quoted = r#"{"type":"user","uuid":"u2","timestamp":"2026-11-09T00:42:00Z","sessionId":"x","message":{"content":[{"type":"tool_result","content":"\"quotaLimits\":{\"status\":\"rejected\",\"rateLimitType\":\"five_hour\",\"resetsAt\":1}"}]}}"#;
    let allowed = r#"{"type":"assistant","uuid":"u3","timestamp":"2026-11-09T00:43:00Z","sessionId":"y","quotaLimits":{"status":"allowed","resetsAt":5,"rateLimitType":"five_hour"}}"#;
    let text = format!("{quoted}\n{}{allowed}\nnot json\n", refusal(SID, "2026-11-09T00:41:55.680Z", 1_794_189_600, "seven_day"));
    let at_ms = parse_iso_ms("2026-11-09T00:41:55.680Z");
    assert_eq!(parse_limit_events(text.as_bytes()), [refused("seven_day", at_ms, 1_794_189_600_000)]);
}

#[test]
fn a_refusal_belongs_to_the_account_that_was_working_then() {
    let ev = [refused("five_hour", AT, RESET)];
    let who = |refs: &[SessionRef], now| attribute_limits(&ev, &[], refs, now).into_keys().collect::<Vec<_>>();
    assert_eq!(who(&[sref("A", AT + 10, AT - 1_000_000)], AT + 1000), ["A"]);
    // A copy transferred in afterwards, with the same copied times, is skipped.
    assert_eq!(who(&[sref("B", AT + 10, AT + 600_000), sref("A", AT + 10, AT - 1_000_000)], AT + 1000), ["A"]);
    // Both existed: the one active right after the refusal.
    assert_eq!(who(&[sref("B", AT + 3_600_000, 0), sref("A", AT + 5, 0)], AT + 1000), ["A"]);
    // An unknown session or a passed reset shows nothing.
    assert!(who(&[other("A", "other", AT)], AT).is_empty());
    assert!(who(&[sref("A", AT, 0)], RESET + 1).is_empty());
}

#[test]
fn a_live_sighting_beats_the_record_guess() {
    let refs: Vec<_> = ["Main", "Ege", "Kendi"].map(|a| sref(a, AT - 10_000_000, AT - 20_000_000)).into();
    let s = |id: &str, a: &str, from, to| Sighting { session_id: id.into(), account_id: a.into(), from_ms: from, to_ms: to };
    let seen = [
        s(SID, "Kendi", AT - 9_000_000, AT - 8_000_000),
        s(SID, "Ege", AT - 5_000_000, AT + 1_000_000),
        s("other", "Main", AT - 5_000_000, AT + 1_000_000),
    ];
    let m = attribute_limits(&[refused("seven_day", AT, RESET)], &seen, &refs, AT + 1000);
    assert_eq!(m.keys().collect::<Vec<_>>(), ["Ege"]);
}

#[test]
fn sightings_are_saved_and_read_back() {
    let t = TempDir::new();
    let live = [CodeSession { session_id: SID.into(), data_dir: "".into(), account_id: "A".into(), started_ms: AT }];
    let mut log = SightingLog::open(t.at("oturumlar.json"));
    log.observe(&live, AT + 1000);
    log.observe(&live, AT + 2000); // same process: extended, not duplicated
    assert_eq!((log.all().len(), log.all()[0].to_ms), (1, AT + 2000));
    let mut again = SightingLog::open(t.at("oturumlar.json"));
    assert_eq!(again.all()[0].account_id, "A");
    again.observe(&[], AT + 30 * DAY); // older than any limit window: dropped
    assert!(again.all().is_empty());
}

#[test]
fn only_the_latest_real_answer_per_conversation_is_kept() {
    let text = [
        answer(SID, "2026-11-09T01:00:00Z", "claude-opus-5-5"),
        answer(SID, "2026-11-09T03:00:00Z", "claude-opus-5-5"),
        answer(SID, "2026-11-09T04:00:00Z", "<synthetic>"),
        answer("other", "2026-11-09T02:00:00Z", "claude-opus-5-5"),
    ]
    .concat();
    let ev = parse_limit_events(text.as_bytes());
    assert_eq!(ev, [answered(SID, parse_iso_ms("2026-11-09T03:00:00Z")), answered("other", parse_iso_ms("2026-11-09T02:00:00Z"))]);
}

#[test]
fn an_answer_after_the_refusal_means_the_limit_was_lifted() {
    let refs = [sref("A", AT + 10, 0), other("B", "other", AT), other("A", "mine", AT + 5_000_000)];
    let r = refused("seven_day", AT, RESET);
    assert!(attribute_limits(&[r.clone(), answered("mine", AT + 4_000_000)], &[], &refs, AT + 5_000_000).is_empty());
    // An answer before the refusal, or in another account, changes nothing.
    assert!(attribute_limits(&[r.clone(), answered(SID, AT - 1000)], &[], &refs, AT + 1000).contains_key("A"));
    assert!(attribute_limits(&[r, answered("other", AT + 4_000_000)], &[], &refs, AT + 5_000_000).contains_key("A"));
}

#[test]
fn one_entry_per_type_the_latest_reset_wins() {
    let ev = [refused("seven_day", AT, RESET + DAY), refused("five_hour", AT, RESET), refused("five_hour", AT + 60_000, RESET + 3_600_000)];
    let l = |k: &str, r| AccountLimit { limit: k.into(), resets_ms: r };
    assert_eq!(attribute_limits(&ev, &[], &[sref("A", AT + 60_000, 0)], AT + 1000)["A"], [l("five_hour", RESET + 3_600_000), l("seven_day", RESET + DAY)]);
}

#[test]
fn description_names_the_limit_and_the_reopening_time() {
    let d = |k: &str, r| describe_limit(&AccountLimit { limit: k.into(), resets_ms: r }, AT);
    assert!(d("five_hour", RESET).starts_with("5 saatlik limit dolu · açılış "));
    assert!(d("seven_day", AT + 3 * DAY).starts_with("Haftalık limit dolu"));
    assert!(d("seven_day", AT + DAY).contains("yarın"));
}

#[test]
fn scanner_reads_appended_lines_only_and_skips_old_files() {
    let t = TempDir::new();
    let f = t.at("proj\\a.jsonl");
    let now = now_ms();
    write_text(&f, refusal(SID, "2026-11-09T00:41:55Z", 1_794_189_600, "five_hour") + r#"{"type":"user","uuid":"x"}"#); // last line incomplete
    let mut sc = LimitScanner::default();
    assert_eq!(sc.scan(&t.0, now).len(), 1);
    let more = format!("\n{}", refusal(SID, "2026-11-09T01:00:00Z", 1_794_190_000, "seven_day"));
    std::fs::File::options().append(true).open(&f).unwrap().write_all(more.as_bytes()).unwrap();
    let ev = sc.scan(&t.0, now);
    assert!(ev.len() == 2 && matches!(&ev[1].kind, EventKind::Refusal { limit, .. } if limit == "seven_day"));
    // A file untouched for longer than any limit window is not read at all.
    assert!(sc.scan(&t.0, now + 30 * DAY).is_empty());
}

#[test]
fn a_refusal_that_came_with_a_file_from_another_computer_is_nobodys_here() {
    assert!(attribute_limits(&[refused("five_hour", AT, RESET)], &[], &[sref("B", AT, AT + 1_800_000)], AT + 1_900_000).is_empty());
}
