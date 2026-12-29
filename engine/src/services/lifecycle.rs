//! Service lifecycle states (Phase 3 contract).
//!
//! `registered` exists for future modules that are known but not yet
//! configured; the five built-in services start as `running` (enabled in
//! config) or `disabled`. Start/stop are synchronous route-gating flips on
//! the shared listener, so `starting`/`stopping` are recorded as events
//! during the transition but never observed as a resting state.

use serde::Serialize;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum ServiceStatus {
    Registered,
    Disabled,
    Starting,
    Running,
    Stopping,
    Stopped,
    Error,
}

impl ServiceStatus {
    pub fn as_str(&self) -> &'static str {
        match self {
            ServiceStatus::Registered => "registered",
            ServiceStatus::Disabled => "disabled",
            ServiceStatus::Starting => "starting",
            ServiceStatus::Running => "running",
            ServiceStatus::Stopping => "stopping",
            ServiceStatus::Stopped => "stopped",
            ServiceStatus::Error => "error",
        }
    }

    pub fn is_running(&self) -> bool {
        matches!(self, ServiceStatus::Running)
    }

    /// Legal resting-state transitions. `start` is allowed from any
    /// non-running state (including `disabled`: starting re-enables at
    /// runtime; Android persistence decides the next restart). `stop`
    /// from `disabled`/`registered` is an idempotent no-op handled by
    /// the manager, not a transition.
    pub fn can_transition_to(&self, next: ServiceStatus) -> bool {
        use ServiceStatus::*;
        match (*self, next) {
            (Registered, Starting)
            | (Disabled, Starting)
            | (Stopped, Starting)
            | (Error, Starting)
            | (Starting, Running)
            | (Starting, Error)
            | (Running, Stopping)
            | (Stopping, Stopped)
            | (Stopping, Error) => true,
            (a, b) => a == b, // idempotent re-assert
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn status_strings_match_contract() {
        let all = [
            (ServiceStatus::Registered, "registered"),
            (ServiceStatus::Disabled, "disabled"),
            (ServiceStatus::Starting, "starting"),
            (ServiceStatus::Running, "running"),
            (ServiceStatus::Stopping, "stopping"),
            (ServiceStatus::Stopped, "stopped"),
            (ServiceStatus::Error, "error"),
        ];
        for (status, text) in all {
            assert_eq!(status.as_str(), text);
            assert_eq!(serde_json::to_string(&status).unwrap(), format!("\"{text}\""));
        }
    }

    #[test]
    fn transitions() {
        use ServiceStatus::*;
        assert!(Disabled.can_transition_to(Starting));
        assert!(Stopped.can_transition_to(Starting));
        assert!(Running.can_transition_to(Stopping));
        assert!(!Running.can_transition_to(Starting), "already running");
        assert!(!Disabled.can_transition_to(Running), "must pass through starting");
        assert!(Running.can_transition_to(Running), "idempotent");
    }
}
