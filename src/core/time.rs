//! Unix-millisecond time, ISO 8601 parsing and local calendar fields.
use std::time::{SystemTime, UNIX_EPOCH};

use windows::Win32::Foundation::{FILETIME, SYSTEMTIME};
use windows::Win32::System::Time::{FileTimeToSystemTime, SystemTimeToTzSpecificLocalTime};

const EPOCH_100NS: i64 = 116_444_736_000_000_000; // 1601 → 1970

pub fn now_ms() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_millis() as i64)
}

/// FILETIME ticks → unix ms, fractional like Node's mtimeMs. The rounding matches the C++
/// version, whose saved values are compared with these.
pub fn filetime_ms(ticks: u64) -> f64 {
    (ticks as f64 - EPOCH_100NS as f64) / 10_000.0
}

pub fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d - 1;
    era * 146_097 + yoe * 365 + yoe / 4 - yoe / 100 + doy - 719_468
}

/// "2026-11-07T18:05:05.900Z", "+03:00" offsets → unix ms; 0 if unparseable.
pub fn parse_iso_ms(s: &str) -> i64 {
    parse_iso(s).unwrap_or(0)
}

fn parse_iso(s: &str) -> Option<i64> {
    let b = s.as_bytes();
    if b.len() < 19 || b[4] != b'-' || b[7] != b'-' || !matches!(b[10], b'T' | b' ') || b[13] != b':' || b[16] != b':' {
        return None;
    }
    let num = |r: std::ops::Range<usize>| -> Option<i64> {
        b[r].iter().try_fold(0i64, |a, c| c.is_ascii_digit().then(|| a * 10 + (c - b'0') as i64))
    };
    let (y, mo, d, h, mi, sec) = (num(0..4)?, num(5..7)?, num(8..10)?, num(11..13)?, num(14..16)?, num(17..19)?);
    if !(1..=12).contains(&mo) || !(1..=31).contains(&d) || h > 23 || mi > 59 || sec > 60 {
        return None;
    }
    let mut i = 19;
    let mut ms = 0;
    if b.get(i) == Some(&b'.') {
        i += 1;
        let mut unit = 100;
        while let Some(c) = b.get(i).filter(|c| c.is_ascii_digit()) {
            ms += (c - b'0') as i64 * unit;
            unit /= 10;
            i += 1;
        }
    }
    let mut out = (days_from_civil(y, mo, d) * 86_400 + h * 3600 + mi * 60 + sec) * 1000 + ms;
    // "Z", "+hh:mm" or "-hh:mm"; none = UTC.
    if let Some(sign @ (b'+' | b'-')) = b.get(i) {
        let oh = b.get(i + 1..i + 3).and_then(|_| num(i + 1..i + 3))?;
        let om = if b.get(i + 3) == Some(&b':') && b.len() >= i + 6 { num(i + 4..i + 6)? } else { 0 };
        let off = (oh * 60 + om) * 60_000;
        out += if *sign == b'+' { -off } else { off };
    }
    Some(out)
}

#[derive(Clone, Copy, Default, Debug)]
pub struct Local {
    pub year: i64,
    pub month: usize, // 1-12
    pub day: i64,
    pub weekday: usize, // 0 = Sunday
    pub hour: i64,
    pub minute: i64,
    pub second: i64,
}

impl Local {
    pub fn day_number(&self) -> i64 {
        days_from_civil(self.year, self.month as i64, self.day)
    }
}

/// Local calendar fields of a unix-ms moment.
pub fn local(ms: i64) -> Local {
    let ticks = (ms.max(0).saturating_mul(10_000)).saturating_add(EPOCH_100NS) as u64;
    let ft = FILETIME { dwLowDateTime: ticks as u32, dwHighDateTime: (ticks >> 32) as u32 };
    let (mut utc, mut loc) = (SYSTEMTIME::default(), SYSTEMTIME::default());
    // SAFETY: plain conversions between structs on our stack.
    unsafe {
        if FileTimeToSystemTime(&ft, &mut utc).is_err() || SystemTimeToTzSpecificLocalTime(None, &utc, &mut loc).is_err() {
            loc = utc;
        }
    }
    Local {
        year: loc.wYear as i64,
        month: (loc.wMonth as usize).clamp(1, 12),
        day: loc.wDay as i64,
        weekday: (loc.wDayOfWeek as usize).min(6),
        hour: loc.wHour as i64,
        minute: loc.wMinute as i64,
        second: loc.wSecond as i64,
    }
}

pub const MONTHS: [&str; 12] = ["Oca", "Şub", "Mar", "Nis", "May", "Haz", "Tem", "Ağu", "Eyl", "Eki", "Kas", "Ara"];
pub const DAYS: [&str; 7] = ["Pazar", "Pazartesi", "Salı", "Çarşamba", "Perşembe", "Cuma", "Cumartesi"];
