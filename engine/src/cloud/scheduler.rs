//! In-engine interval scheduler.
//!
//! Honest scope: this only runs while the server process (Android
//! foreground service) is alive, ticking once a minute — no aggressive
//! polling. Waking a dead process on a schedule is Android
//! WorkManager's job and belongs to the UI layer (next phase); the
//! engine exposes the same start API for it to call.
//!
//! Automatic change detection fallback: SAF provider change
//! notifications are not reliable across providers, so NODEVA does
//! not pretend to watch folders. Detection is scheduled scan or
//! manual sync (dry-run shows exactly what would happen).

use super::{NetworkRequirement, SyncPair};

pub const TICK_SECS: u64 = 60;

/// Is a pair due for a scheduled run at `now`?
pub fn is_due(pair: &SyncPair, now: i64, network_state: &str) -> bool {
    if !pair.enabled {
        return false;
    }
    let Some(interval) = pair.schedule.interval_secs() else {
        return false; // manual
    };
    if !network_eligible(pair.network_requirement, network_state) {
        return false;
    }
    match pair.last_sync_at {
        None => true,
        Some(last) => now.saturating_sub(last) >= interval,
    }
}

/// The engine cannot see the radio; Android supplies `network_state`
/// in config (`wifi` | `unmetered` | `metered` | `offline` |
/// `unknown`). Unknown never satisfies wifi_only/unmetered — the
/// scheduler waits rather than guessing. `local_only` pairs sync two
/// roots on this device and need no network at all.
pub fn network_eligible(req: NetworkRequirement, network_state: &str) -> bool {
    match req {
        NetworkRequirement::LocalOnly => true,
        NetworkRequirement::Any => network_state != "offline",
        NetworkRequirement::Unmetered => matches!(network_state, "wifi" | "unmetered"),
        NetworkRequirement::WifiOnly => network_state == "wifi",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cloud::{Direction, Schedule};

    fn pair(schedule: Schedule, last: Option<i64>) -> SyncPair {
        SyncPair {
            id: "p1".into(),
            name: "P".into(),
            source_root_id: "a".into(),
            dest_root_id: "b".into(),
            direction: Direction::TwoWay,
            enabled: true,
            conflict_policy: Default::default(),
            deletion_policy: Default::default(),
            network_requirement: NetworkRequirement::LocalOnly,
            schedule,
            last_sync_at: last,
            last_status: "ok".into(),
        }
    }

    #[test]
    fn due_logic() {
        assert!(!is_due(&pair(Schedule::Manual, None), 1_000_000, "wifi"));
        assert!(is_due(&pair(Schedule::Every30m, None), 1_000_000, "unknown"), "never run + local_only");
        assert!(!is_due(&pair(Schedule::Every30m, Some(1_000_000)), 1_000_100, "wifi"));
        assert!(is_due(&pair(Schedule::Every30m, Some(1_000_000)), 1_000_000 + 1800, "wifi"));
        let mut disabled = pair(Schedule::Daily, None);
        disabled.enabled = false;
        assert!(!is_due(&disabled, 1_000_000, "wifi"));
    }

    #[test]
    fn network_requirements() {
        assert!(network_eligible(NetworkRequirement::LocalOnly, "offline"));
        assert!(!network_eligible(NetworkRequirement::Any, "offline"));
        assert!(network_eligible(NetworkRequirement::Any, "metered"));
        assert!(!network_eligible(NetworkRequirement::WifiOnly, "unknown"));
        assert!(!network_eligible(NetworkRequirement::WifiOnly, "unmetered"));
        assert!(network_eligible(NetworkRequirement::WifiOnly, "wifi"));
        assert!(network_eligible(NetworkRequirement::Unmetered, "wifi"));
        assert!(!network_eligible(NetworkRequirement::Unmetered, "metered"));
    }
}
