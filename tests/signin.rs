//! Which window a claude:// link goes to.
mod common;
use claude_profiller::core::signin::{Window, is_google_answer, is_link, window_for_google};
use common::*;

const START: &str = "[info] [Auth] Using system browser for: /login/app-google-auth";

fn window(t: &TempDir, name: &str, log: &str, signed_in: bool) -> Window {
    let dir = t.at(name);
    write_text(&dir.join("logs\\main.log"), log);
    Window { logs: dir.join("logs"), data_dir: (name != "ana").then_some(dir), signed_in }
}

#[test]
fn only_a_link_that_stays_one_argument_is_passed_on() {
    for ok in ["claude://login/google-auth?code=a%22b&hop_nonce=x", "Claude://code?folder=C:\\Projeler\\İş dosyaları", "claude://x"] {
        assert!(is_link(ok), "{ok}");
    }
    for bad in ["", "https://claude.ai", "claude:", "claude://x\" --user-data-dir=\"C:\\y", "claude://x\n", "claude://x\\", "çlaude://"] {
        assert!(!is_link(bad), "{bad}");
    }
    assert!(!is_link(&format!("claude://{}", "a".repeat(20_000))));
    assert!(is_google_answer("claude://login/google-auth?code=1"));
    assert!(!is_google_answer("claude://login/google-authx") && !is_google_answer("claude://code?x=claude://login/google-auth?"));
}

#[test]
fn a_google_answer_goes_to_the_window_that_asked_last() {
    let t = TempDir::new();
    let line = |time: &str| format!("2026-12-22 {time} {START}\n2026-12-22 23:59:59 [info] başka\n");
    let main = window(&t, "ana", &line("10:00:00"), true);
    let a = window(&t, "a", &line("12:00:00"), true);
    let b = window(&t, "b", "2026-12-22 13:00:00 [info] başka\n", false);
    assert_eq!(window_for_google(&[main, a, b]), Some(t.at("a").as_path()));

    let main = window(&t, "ana", &line("14:00:00"), true);
    let a = window(&t, "a", &line("12:00:00"), false);
    assert_eq!(window_for_google(&[a, main]), None, "asked for in the main window");
}

#[test]
fn the_question_is_found_in_a_log_that_was_just_started_anew() {
    let t = TempDir::new();
    let a = window(&t, "a", "2026-12-22 12:01:00 [info] yeni günlük\n", true);
    write_text(&t.at("a\\logs\\main1.log"), format!("2026-12-22 12:00:00 {START}\n"));
    assert_eq!(window_for_google(&[window(&t, "ana", "", true), a]), Some(t.at("a").as_path()));
}

#[test]
fn without_a_trace_in_the_logs_only_a_sole_signed_out_window_gets_it() {
    let t = TempDir::new();
    let w = |name: &str, signed_in| window(&t, name, "", signed_in);
    assert_eq!(window_for_google(&[w("ana", true), w("a", true), w("b", false)]), Some(t.at("b").as_path()));
    assert_eq!(window_for_google(&[w("ana", true), w("a", false), w("b", false)]), None);
    assert_eq!(window_for_google(&[]), None);
}
