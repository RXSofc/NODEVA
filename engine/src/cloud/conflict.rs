//! Pending conflicts: recorded when policy is `ask` (or `newest`
//! cannot decide, or names collide). The file is skipped, never
//! silently overwritten, and the conflict stays pending across
//! restarts until resolved via the API.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PendingConflict {
    pub id: String,
    pub pair_id: String,
    pub path: String,
    /// both_modified | both_added | delete_vs_modify | case_collision | newest_ambiguous
    pub reason: String,
    pub a_size: Option<u64>,
    pub b_size: Option<u64>,
    pub a_mtime: Option<i64>,
    pub b_mtime: Option<i64>,
    pub a_hash: Option<String>,
    pub b_hash: Option<String>,
    pub detected_at: i64,
}

/// `name (conflict YYYYMMDD-HHMMSS).ext`, extension preserved.
/// Timestamp is UTC (engine has no timezone database; documented).
pub fn conflict_copy_name(rel: &str, unix_secs: i64) -> String {
    let (dir, name) = super::backend::split_rel(rel);
    let (stem, ext) = match name.rsplit_once('.') {
        Some((s, e)) if !s.is_empty() && !e.is_empty() => (s.to_string(), format!(".{e}")),
        _ => (name.clone(), String::new()),
    };
    let stamp = format_utc(unix_secs);
    let file = format!("{stem} (conflict {stamp}){ext}");
    if dir.is_empty() { file } else { format!("{dir}/{file}") }
}

/// Civil-from-days conversion (Howard Hinnant's algorithm), UTC.
pub fn format_utc(unix_secs: i64) -> String {
    let days = unix_secs.div_euclid(86_400);
    let secs = unix_secs.rem_euclid(86_400);
    let (hh, mm, ss) = (secs / 3600, (secs % 3600) / 60, secs % 60);
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = if m <= 2 { y + 1 } else { y };
    format!("{year:04}{m:02}{d:02}-{hh:02}{mm:02}{ss:02}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn conflict_name_preserves_extension_and_dir() {
        // 2026-12-28 15:41:36 UTC = 1798472496? verify via known epoch:
        // 1970-01-01 00:00:00 UTC = 0; 2000-01-01 = 946684800.
        assert_eq!(format_utc(0), "19700101-000000");
        assert_eq!(format_utc(946_684_800), "20000101-000000");
        assert_eq!(
            conflict_copy_name("docs/report.pdf", 946_684_800),
            "docs/report (conflict 20000101-000000).pdf"
        );
        assert_eq!(
            conflict_copy_name("README", 946_684_800),
            "README (conflict 20000101-000000)"
        );
        assert_eq!(
            conflict_copy_name(".hidden", 946_684_800),
            ".hidden (conflict 20000101-000000)"
        );
    }
}
