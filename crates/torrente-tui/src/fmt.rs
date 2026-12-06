//! Human-readable sizes, rates and durations.

use crate::i18n::I18n;

pub fn bytes(n: u64) -> String {
    const UNITS: [&str; 6] = ["B", "KiB", "MiB", "GiB", "TiB", "PiB"];
    let mut v = n as f64;
    let mut u = 0;
    while v >= 1024.0 && u < UNITS.len() - 1 {
        v /= 1024.0;
        u += 1;
    }
    if u == 0 {
        format!("{n} B")
    } else if v >= 100.0 {
        format!("{v:.0} {}", UNITS[u])
    } else {
        format!("{v:.1} {}", UNITS[u])
    }
}

pub fn rate(n: u64) -> String {
    if n == 0 {
        "—".into()
    } else {
        format!("{}/s", bytes(n))
    }
}

pub fn limit(n: u64, i: &I18n) -> String {
    if n == 0 {
        i.t("status.unlimited").into()
    } else {
        rate(n)
    }
}

/// Round-trip time: milliseconds below one second, seconds with one decimal above.
pub fn latency(ms: u64) -> String {
    if ms < 1000 {
        format!("{ms} ms")
    } else {
        format!("{:.1} s", ms as f64 / 1000.0)
    }
}

pub fn duration(secs: u64, i: &I18n) -> String {
    let (d, h, m, s) = (secs / 86400, secs / 3600 % 24, secs / 60 % 60, secs % 60);
    if d > 0 {
        format!("{d}{} {h}{}", i.t("time.d"), i.t("time.h"))
    } else if h > 0 {
        format!("{h}{} {m}{}", i.t("time.h"), i.t("time.m"))
    } else if m > 0 {
        format!("{m}{} {s}{}", i.t("time.m"), i.t("time.s"))
    } else {
        format!("{s}{}", i.t("time.s"))
    }
}

pub fn eta(secs: Option<u64>, i: &I18n) -> String {
    match secs {
        Some(s) if s < 365 * 86400 => duration(s, i),
        Some(_) => "∞".into(),
        None => "—".into(),
    }
}

/// Unix time → "YYYY-MM-DD HH:MM" (UTC, no time-zone database needed).
pub fn date(ts: u64) -> String {
    let days = (ts / 86400) as i64;
    let rem = ts % 86400;
    // Civil-from-days (Howard Hinnant's algorithm).
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if m <= 2 { y + 1 } else { y };
    format!(
        "{y:04}-{m:02}-{d:02} {:02}:{:02} UTC",
        rem / 3600,
        rem / 60 % 60
    )
}

/// Truncates to `width` characters, adding an ellipsis.
pub fn ellipsis(s: &str, width: usize) -> String {
    if s.chars().count() <= width {
        s.to_owned()
    } else if width == 0 {
        String::new()
    } else {
        let mut out: String = s.chars().take(width - 1).collect();
        out.push('…');
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats() {
        assert_eq!(bytes(512), "512 B");
        assert_eq!(bytes(1536), "1.5 KiB");
        assert_eq!(bytes(700 * 1024 * 1024), "700 MiB");
        assert_eq!(rate(0), "—");
        let i = I18n::new("en");
        assert_eq!(duration(3725, &i), "1h 2m");
        assert_eq!(eta(None, &i), "—");
        assert_eq!(date(0), "1970-01-01 00:00 UTC");
        assert_eq!(date(1_765_000_000), "2025-12-06 05:46 UTC");
        assert_eq!(ellipsis("abcdef", 4), "abc…");
    }
}
