//! Discord snowflake ids, which encode their creation time.
//!
//! Ordering and date ranges come from the id rather than the export's
//! timestamp strings, so the planner needs no date parser and two exports of
//! the same message always sort identically.

/// Milliseconds from the Unix epoch to the Discord epoch (2015-01-01T00:00:00Z).
pub const DISCORD_EPOCH_MS: u64 = 1_420_070_400_000;

/// Unix milliseconds encoded in a snowflake, or `None` if it is not a number.
pub fn unix_ms(id: &str) -> Option<u64> {
    let raw: u64 = id.parse().ok()?;
    Some((raw >> 22) + DISCORD_EPOCH_MS)
}

/// `YYYY-MM-DD` (UTC) for a Unix millisecond timestamp.
///
/// Civil-from-days (Howard Hinnant's algorithm), so the report can print dates
/// without a calendar dependency.
pub fn utc_date(unix_ms: u64) -> String {
    let days = (unix_ms / 86_400_000) as i64;
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!("{year:04}-{month:02}-{day:02}")
}

/// `YYYY-MM-DDTHH:MM:SS.mmmZ` (UTC) for a Unix millisecond timestamp: how a
/// reader that has only milliseconds (Matrix) fills the model's time strings.
pub fn utc_iso(unix_ms: u64) -> String {
    let in_day = unix_ms % 86_400_000;
    let (h, m, s, ms) = (in_day / 3_600_000, in_day / 60_000 % 60, in_day / 1000 % 60, in_day % 1000);
    format!("{}T{h:02}:{m:02}:{s:02}.{ms:03}Z", utc_date(unix_ms))
}

/// Unix milliseconds for an RFC 3339 time (`2021-03-05T10:02:00.123+00:00`,
/// `…Z`, with or without fractions), as Discord exports and [`utc_iso`] write
/// them. `None` for anything else.
pub fn parse_iso_ms(s: &str) -> Option<u64> {
    let b = s.as_bytes();
    let num = |from: usize, len: usize| -> Option<i64> {
        let part = s.get(from..from + len)?;
        if !part.bytes().all(|c| c.is_ascii_digit()) {
            return None;
        }
        part.parse().ok()
    };
    if b.len() < 19 || b[4] != b'-' || b[7] != b'-' || !matches!(b[10], b'T' | b't' | b' ') || b[13] != b':' || b[16] != b':'
    {
        return None;
    }
    let (y, mo, d) = (num(0, 4)?, num(5, 2)?, num(8, 2)?);
    let (h, mi, sec) = (num(11, 2)?, num(14, 2)?, num(17, 2)?);
    if !(1..=12).contains(&mo) || !(1..=31).contains(&d) || h > 23 || mi > 59 || sec > 60 {
        return None;
    }
    let mut i = 19;
    let mut millis = 0i64;
    if b.get(i) == Some(&b'.') {
        i += 1;
        let start = i;
        while b.get(i).is_some_and(u8::is_ascii_digit) {
            i += 1;
        }
        let frac = &s[start..i];
        if frac.is_empty() {
            return None;
        }
        millis = format!("{:0<3}", &frac[..frac.len().min(3)]).parse().ok()?;
    }
    let offset_min = match b.get(i) {
        Some(b'Z' | b'z') if i + 1 == b.len() => 0,
        Some(sign @ (b'+' | b'-')) if b.len() == i + 6 && b[i + 3] == b':' => {
            let off = num(i + 1, 2)? * 60 + num(i + 4, 2)?;
            if *sign == b'+' {
                off
            } else {
                -off
            }
        }
        _ => return None,
    };
    // Days-from-civil (Howard Hinnant), the inverse of `utc_date`.
    let (yy, mm) = if mo <= 2 { (y - 1, mo + 9) } else { (y, mo - 3) };
    let era = yy.div_euclid(400);
    let yoe = yy - era * 400;
    let doy = (153 * mm + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    let ms = ((days * 24 + h) * 60 + mi - offset_min) * 60_000 + sec * 1000 + millis;
    u64::try_from(ms).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn iso_times_round_trip() {
        for ms in [0, 1_462_015_105_796, 1_709_208_000_000, 1_764_000_060_123] {
            assert_eq!(parse_iso_ms(&utc_iso(ms)), Some(ms), "{}", utc_iso(ms));
        }
        assert_eq!(utc_iso(1_462_015_105_796), "2016-04-30T11:18:25.796Z");
        assert_eq!(parse_iso_ms("2016-04-30T13:18:25.796+02:00"), Some(1_462_015_105_796));
        assert_eq!(parse_iso_ms("2016-04-30T11:18:25Z"), Some(1_462_015_105_000));
        assert_eq!(parse_iso_ms("2016-04-30T11:18:25.7965+00:00"), Some(1_462_015_105_796));
        assert_eq!(parse_iso_ms("2016-04-30"), None);
        assert_eq!(parse_iso_ms("2016-13-30T11:18:25Z"), None);
        assert_eq!(parse_iso_ms("2016-04-30T11:18:25"), None);
    }

    #[test]
    fn decodes_a_known_snowflake() {
        // Discord's documented example: 175928847299117063 → 2016-04-30T11:18:25.796Z.
        let ms = unix_ms("175928847299117063").unwrap();
        assert_eq!(ms, 1_462_015_105_796);
        assert_eq!(utc_date(ms), "2016-04-30");
    }

    #[test]
    fn rejects_a_non_numeric_id() {
        assert_eq!(unix_ms("not-a-snowflake"), None);
    }

    #[test]
    fn formats_epoch_and_leap_day() {
        assert_eq!(utc_date(0), "1970-01-01");
        // 2024-02-29T12:00:00Z
        assert_eq!(utc_date(1_709_208_000_000), "2024-02-29");
    }
}
