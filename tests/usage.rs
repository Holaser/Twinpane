//! The percentages Desktop notes about each account's limits.
mod common;
use claude_profiller::core::usage::{UsageReader, parse_usage};
use common::*;

const H: i64 = 3_600_000;
const T: i64 = 1_797_000_000_000;

/// (hours after T, five-hour %, weekly %)
fn notes(list: &[(f64, f32, f32)]) -> String {
    let s: Vec<Json> = list.iter().map(|(h, f, w)| json!({"t": T + (h * H as f64) as i64, "org": ORG_1, "u": {"fh": f, "sd": w}})).collect();
    json!({"version": 2, "samples": s}).to_string()
}
fn at(text: &str, hours: f64) -> Option<(Option<f32>, Option<f32>)> {
    parse_usage(text.as_bytes(), 0, T + (hours * H as f64) as i64).map(|u| (u.five_hour, u.week))
}

#[test]
fn the_newest_note_counts() {
    let n = notes(&[(0.0, 10.0, 50.0), (1.0, 47.0, 52.0)]);
    assert_eq!(at(&n, 1.2), Some((Some(47.0), Some(52.0))));
}

#[test]
fn a_limit_that_has_started_over_since_is_not_shown_as_still_full() {
    // In use since T at the latest: open again at T+5 h, though noted full only at T+4 h.
    let n = notes(&[(-1.0, 90.0, 40.0), (0.0, 5.0, 41.0), (4.0, 100.0, 60.0)]);
    assert_eq!(at(&n, 4.9), Some((Some(100.0), Some(60.0))));
    assert_eq!(at(&n, 5.1), Some((None, Some(60.0))));
    assert_eq!(at(&n, 24.0 * 8.0), None);
    // Just noted: right, whatever the earlier ones suggest.
    let n = notes(&[(0.0, 5.0, 1.0), (4.9, 30.0, 2.0)]);
    assert_eq!(at(&n, 5.1), Some((Some(30.0), Some(2.0))));
}

#[test]
fn anything_unexpected_shows_nothing() {
    for t in ["", "{}", r#"{"samples": []}"#, r#"{"samples": [{"t": 1, "u": 5}]}"#] {
        assert_eq!(at(t, 0.0), None);
    }
    assert_eq!(at(&json!({"samples": [{"t": T, "u": {"fh": 3}}]}).to_string(), 0.1), Some((Some(3.0), None)));
}

#[test]
fn another_accounts_notes_in_the_same_window_are_not_taken_over() {
    let t = TempDir::new();
    let (a, b) = (t.at("a"), t.at("b"));
    write_text(&a.join("plan-usage-history.json"), notes(&[(0.0, 47.0, 52.0)]));
    write_text(&b.join("plan-usage-history.json"), notes(&[(0.1, 48.0, 52.0)]));
    let mut r = UsageReader::default();
    // One account in two windows: the newer note.
    let m = r.read([(a.as_path(), A), (b.as_path(), A)].into_iter(), T + H / 2);
    assert_eq!(m[A].five_hour, Some(48.0));
    // The window changes to another account; nothing is known of that one yet.
    assert!(r.read([(a.as_path(), B), (b.as_path(), "")].into_iter(), T + H).is_empty());
    write_text(&a.join("plan-usage-history.json"), notes(&[(0.0, 47.0, 52.0), (1.5, 3.0, 9.0)]));
    assert_eq!(r.read([(a.as_path(), B)].into_iter(), T + 2 * H)[B].week, Some(9.0));
}

#[test]
fn each_step_of_a_limit_is_told_once() {
    use claude_profiller::core::usage::{Alerts, Usage, UsageMap};
    let mut a = Alerts::default();
    let mut step = |five: Option<f32>, week: f32, full: bool| {
        let m = UsageMap::from([("x".to_string(), Usage { at_ms: 1, five_hour: five, week: Some(week) })]);
        a.check(&m, |_, five| five && full).into_iter().map(|a| (a.five_hour, a.percent)).collect::<Vec<_>>()
    };
    assert_eq!(step(Some(50.0), 85.0, false), [], "as it was at the start");
    assert_eq!(step(Some(81.0), 86.0, false), [(true, 81.0)]);
    assert_eq!(step(Some(90.0), 86.0, false), []);
    assert_eq!(step(Some(97.0), 86.0, true), [(true, 100.0)]);
    assert_eq!(step(Some(100.0), 86.0, true), []);
    assert_eq!(step(None, 86.0, false), [], "started over");
    assert_eq!(step(Some(82.0), 100.0, false), [(true, 82.0), (false, 100.0)]);
}

#[test]
fn the_tray_icon_shows_the_level_along_its_bottom() {
    let mut p = vec![9u8; 16 * 16 * 4];
    claude_profiller::platform::tray::draw_level(&mut p, 16, 50.0);
    let at = |x: usize, y: usize| &p[(y * 16 + x) * 4..][..4];
    assert_eq!(at(0, 11), [9; 4]);
    assert_eq!((at(7, 15)[3], at(8, 15)[3]), (255, 255));
    assert_ne!(at(7, 15), at(8, 15));
    assert_eq!(at(0, 12), at(15, 15), "a line between the logo and the level");
}
