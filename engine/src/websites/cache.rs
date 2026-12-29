//! Conditional-request caching for hosted sites: strong ETag from
//! (size, modified), Last-Modified / If-Modified-Since, and
//! Cache-Control policy. No gzip: flate2 is not in the dependency tree
//! and adding a compression stack for a LAN static host was judged not
//! worth the size/CPU; conditional caching + Range cover the win.

/// Strong ETag: `"<size-hex>-<modified-unix-hex>"`.
pub fn etag_for(size: u64, modified_unix: i64) -> String {
    format!("\"{size:x}-{:x}\"", modified_unix.max(0))
}

/// If-None-Match evaluation (weak comparison per RFC 9110 for GET/HEAD).
pub fn if_none_match_matches(header: &str, etag: &str) -> bool {
    header.split(',').any(|candidate| {
        let c = candidate.trim();
        c == "*" || c.strip_prefix("W/").unwrap_or(c) == etag
    })
}

/// Cache-Control: HTML always revalidates (so site updates show up);
/// other assets get a modest max-age, private unless the site is public.
pub fn cache_control_for(name: &str, public: bool) -> &'static str {
    let lower = name.to_ascii_lowercase();
    if lower.ends_with(".html") || lower.ends_with(".htm") {
        "no-cache"
    } else if public {
        "public, max-age=3600"
    } else {
        "private, max-age=3600"
    }
}

// --- IMF-fixdate formatting/parsing without a date crate ---

const DAYS: [&str; 7] = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];
const MONTHS: [&str; 12] = [
    "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
];

/// Days since epoch -> (year, month 1-12, day 1-31), civil-from-days
/// algorithm (Howard Hinnant), valid for the full i64 range we meet.
fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64; // [0, 146096]
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365; // [0, 399]
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100); // [0, 365]
    let mp = (5 * doy + 2) / 153; // [0, 11]
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32; // [1, 31]
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32; // [1, 12]
    (if m <= 2 { y + 1 } else { y }, m, d)
}

fn days_from_civil(y: i64, m: u32, d: u32) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = (y - era * 400) as u64;
    let mp = if m > 2 { m - 3 } else { m + 9 } as u64;
    let doy = (153 * mp + 2) / 5 + d as u64 - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe as i64 - 719_468
}

/// Format unix seconds as IMF-fixdate, e.g. `Sun, 06 Nov 1994 08:49:37 GMT`.
pub fn http_date(unix: i64) -> String {
    let days = unix.div_euclid(86_400);
    let secs = unix.rem_euclid(86_400);
    let (year, month, day) = civil_from_days(days);
    // 1970-01-01 was a Thursday (index 4 with Sun=0).
    let weekday = DAYS[(days + 4).rem_euclid(7) as usize];
    format!(
        "{weekday}, {day:02} {} {year:04} {:02}:{:02}:{:02} GMT",
        MONTHS[(month - 1) as usize],
        secs / 3600,
        (secs % 3600) / 60,
        secs % 60
    )
}

/// Parse an IMF-fixdate (the only format recipients must accept for
/// If-Modified-Since). Returns unix seconds; `None` on anything else,
/// which callers treat as "header absent" per RFC.
pub fn parse_http_date(s: &str) -> Option<i64> {
    // "Sun, 06 Nov 1994 08:49:37 GMT"
    let rest = s.trim().split_once(", ")?.1;
    let mut parts = rest.split_whitespace();
    let day: u32 = parts.next()?.parse().ok()?;
    let month_name = parts.next()?;
    let month = MONTHS.iter().position(|m| *m == month_name)? as u32 + 1;
    let year: i64 = parts.next()?.parse().ok()?;
    let time = parts.next()?;
    if parts.next() != Some("GMT") {
        return None;
    }
    let mut t = time.split(':');
    let hh: i64 = t.next()?.parse().ok()?;
    let mm: i64 = t.next()?.parse().ok()?;
    let ss: i64 = t.next()?.parse().ok()?;
    if !(1..=31).contains(&day) || hh > 23 || mm > 59 || ss > 60 {
        return None;
    }
    Some(days_from_civil(year, month, day) * 86_400 + hh * 3600 + mm * 60 + ss)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn etag_and_conditional_match() {
        let etag = etag_for(1024, 1_700_000_000);
        assert!(if_none_match_matches(&etag, &etag));
        assert!(if_none_match_matches(&format!("W/{etag}"), &etag), "weak comparison");
        assert!(if_none_match_matches("*", &etag));
        assert!(if_none_match_matches(&format!("\"other\", {etag}"), &etag));
        assert!(!if_none_match_matches("\"other\"", &etag));
        assert_ne!(etag_for(1024, 1_700_000_001), etag, "mtime changes etag");
        assert_ne!(etag_for(1025, 1_700_000_000), etag, "size changes etag");
    }

    #[test]
    fn http_date_roundtrip() {
        // RFC 9110 example.
        assert_eq!(http_date(784_111_777), "Sun, 06 Nov 1994 08:49:37 GMT");
        assert_eq!(parse_http_date("Sun, 06 Nov 1994 08:49:37 GMT"), Some(784_111_777));
        assert_eq!(http_date(0), "Thu, 01 Jan 1970 00:00:00 GMT");
        for ts in [0, 1, 86_400, 1_700_000_000, 1_893_456_000, 4_102_444_800] {
            assert_eq!(parse_http_date(&http_date(ts)), Some(ts), "roundtrip {ts}");
        }
        assert_eq!(parse_http_date("garbage"), None);
        assert_eq!(parse_http_date("Sun, 06 Nov 1994 08:49:37 PST"), None);
    }

    #[test]
    fn cache_policy() {
        assert_eq!(cache_control_for("index.html", true), "no-cache");
        assert_eq!(cache_control_for("app.js", true), "public, max-age=3600");
        assert_eq!(cache_control_for("app.js", false), "private, max-age=3600");
    }
}
