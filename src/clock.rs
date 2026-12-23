// SPDX-License-Identifier: AGPL-3.0-or-later
//! The writer's header inputs from outside the data: the compilation date, the header mask
//! and the producer text.

use std::time::{SystemTime, UNIX_EPOCH};

fn leap(y: i64) -> bool {
    (y % 4 == 0 && y % 100 != 0) || y % 400 == 0
}

fn days_in(y: i64, m: i64) -> i64 {
    match m {
        2 if leap(y) => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    }
}

/// A compilation date `YYYYMMDDHHMMSS`: 14 digits, a real calendar time.
pub fn check_date(d: &str) -> Result<(), String> {
    let bad = || {
        Err(format!(
            "--date must be YYYYMMDDHHMMSS (14 digits), got {d:?}"
        ))
    };
    if d.len() != 14 || !d.bytes().all(|c| c.is_ascii_digit()) {
        return bad();
    }
    let f = |a: usize, b: usize| d[a..b].parse::<i64>().unwrap_or(-1);
    let (y, m, day, h, mi, s) = (f(0, 4), f(4, 6), f(6, 8), f(8, 10), f(10, 12), f(12, 14));
    if y < 1 || !(1..=12).contains(&m) || day < 1 || day > days_in(y, m) || h > 23 || mi > 59 {
        return Err(format!("--date {d:?} is no calendar time"));
    }
    // seconds 60 and 61 are accepted, as the reference's time parser does
    if s > 61 {
        return Err(format!("--date {d:?} is no calendar time"));
    }
    Ok(())
}

/// The current UTC time as `YYYYMMDDHHMMSS`.
pub fn now_utc() -> String {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs()) as i64;
    let (days, rem) = (secs.div_euclid(86_400), secs.rem_euclid(86_400));
    // civil date from days since 1970-01-01 (proleptic Gregorian)
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!(
        "{year:04}{month:02}{day:02}{:02}{:02}{:02}",
        rem / 3600,
        rem / 60 % 60,
        rem % 60
    )
}

/// The `--producer` text: Latin-1, at most 255 bytes, no NUL.
pub fn check_producer(text: &str) -> Result<(), String> {
    if text.chars().any(|c| c as u32 > 0xff) {
        return Err(format!("--producer must be Latin-1 text, got {text:?}"));
    }
    if text.chars().count() > 255 || text.contains('\0') {
        return Err(format!(
            "--producer must be at most 255 bytes without NUL, got {text:?}"
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dates() {
        assert!(check_date("20260101000000").is_ok());
        assert!(check_date("20240229235959").is_ok());
        assert!(check_date("20250229000000").is_err());
        assert!(check_date("2026010100000").is_err());
        assert!(check_date("20261301000000").is_err());
        assert_eq!(now_utc().len(), 14);
        assert!(check_date(&now_utc()).is_ok());
    }

    #[test]
    fn producers() {
        assert!(check_producer("enc2nvx").is_ok());
        assert!(check_producer("caf\u{e9}").is_ok());
        assert!(check_producer("\u{20ac}").is_err());
        assert!(check_producer(&"x".repeat(256)).is_err());
    }
}
