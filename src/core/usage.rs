//! How full an account's limits are, as Desktop last noted it: every window keeps
//! `plan-usage-history.json` in its data folder, with a percentage per limit and moment.
//! Desktop only writes it while the window is open, so an old note may be out of date.
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};

use serde::Deserialize;

const HOUR: i64 = 3_600_000;
pub const FIVE_HOURS: i64 = 5 * HOUR;
const WEEK: i64 = 7 * 24 * HOUR;
/// Newer than this, a note is taken as it is.
const FRESH: i64 = HOUR / 2;

#[derive(Clone, Debug, PartialEq)]
pub struct Usage {
    /// When Desktop noted it.
    pub at_ms: i64,
    /// Percent; None = unknown, or that limit has started over since.
    pub five_hour: Option<f32>,
    pub week: Option<f32>,
}

/// account id -> its newest note
pub type UsageMap = BTreeMap<String, Usage>;

#[derive(Deserialize)]
struct File {
    samples: Vec<Sample>,
}
#[derive(Deserialize)]
struct Sample {
    t: i64,
    #[serde(default)]
    org: String,
    u: Percent,
}
#[derive(Deserialize)]
struct Percent {
    fh: Option<f32>,
    sd: Option<f32>,
}

/// The last value, unless its limit must have started over by now. A limit runs for `span`
/// from its first use and only fills up meanwhile, so it began at the latest with the first
/// of the rising values that lead to the last one.
fn still_valid(notes: &[(i64, f32)], span: i64, now: i64) -> Option<f32> {
    let &(last, value) = notes.last()?;
    let (mut start, mut above) = (last, value);
    for &(t, v) in notes.iter().rev() {
        if t <= last - span || v > above || v <= 0.0 {
            break;
        }
        (start, above) = (t, v);
    }
    (now - last < FRESH || now - start < span).then_some(value)
}

/// `since`: when this window's present account signed in, as far as known; earlier notes are
/// another account's.
pub fn parse_usage(bytes: &[u8], since: i64, now: i64) -> Option<Usage> {
    let mut all = serde_json::from_slice::<File>(bytes).ok()?.samples;
    all.retain(|s| s.t >= since);
    all.sort_by_key(|s| s.t);
    let (at_ms, org) = all.last().map(|s| (s.t, s.org.clone()))?;
    let read = |of: fn(&Percent) -> Option<f32>, span| {
        let notes: Vec<_> = all.iter().filter(|s| s.org == org).filter_map(|s| Some((s.t, of(&s.u)?))).collect();
        still_valid(&notes, span, now)
    };
    let u = Usage { at_ms, five_hour: read(|u| u.fh, FIVE_HOURS), week: read(|u| u.sd, WEEK) };
    (u.five_hour.is_some() || u.week.is_some()).then_some(u)
}

/// From here on a limit is close.
pub const NEARLY_FULL: f32 = 80.0;

/// A limit that has just become close or full.
#[derive(Clone, Debug, PartialEq)]
pub struct Alert {
    pub account: String,
    /// Else the weekly one.
    pub five_hour: bool,
    pub percent: f32,
}

/// Tells of each step once. What is already so at the start is on the screen, not news.
#[derive(Default)]
pub struct Alerts(HashMap<(String, bool), u8>);

impl Alerts {
    /// `full`: whether that limit of that account is known to be full.
    pub fn check(&mut self, usage: &UsageMap, full: impl Fn(&str, bool) -> bool) -> Vec<Alert> {
        let mut out = Vec::new();
        for (account, u) in usage {
            for (five_hour, value) in [(true, u.five_hour), (false, u.week)] {
                let percent = if full(account, five_hour) { 100.0 } else { value.unwrap_or(0.0) };
                let step = (percent >= NEARLY_FULL) as u8 + (percent >= 100.0) as u8;
                let before = self.0.insert((account.clone(), five_hour), step);
                if before.is_some_and(|b| step > b) {
                    out.push(Alert { account: account.clone(), five_hour, percent });
                }
            }
        }
        out
    }
}

#[derive(Default)]
pub struct UsageReader {
    /// Per window: its account, and since when (0 = already when first seen).
    accounts: HashMap<PathBuf, (String, i64)>,
}

impl UsageReader {
    /// `windows`: data folder and signed-in account ("" = none). An account used in two
    /// windows gets the newer note.
    pub fn read<'a>(&mut self, windows: impl Iterator<Item = (&'a Path, &'a str)>, now: i64) -> UsageMap {
        let mut out = UsageMap::new();
        for (dir, account) in windows {
            let known = self.accounts.entry(dir.into()).or_insert_with(|| (account.into(), 0));
            if known.0 != account {
                *known = (account.into(), now);
            }
            if account.is_empty() {
                continue;
            }
            let Some(u) = std::fs::read(dir.join("plan-usage-history.json")).ok().and_then(|b| parse_usage(&b, known.1, now)) else { continue };
            if out.get(account).is_none_or(|o| u.at_ms > o.at_ms) {
                out.insert(account.into(), u);
            }
        }
        out
    }
}
