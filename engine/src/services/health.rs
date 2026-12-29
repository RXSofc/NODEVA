//! Service health derivation. Health is a coarse, honest signal derived
//! from lifecycle status only — no invented metrics.

use super::lifecycle::ServiceStatus;

pub fn health_for(status: ServiceStatus) -> &'static str {
    match status {
        ServiceStatus::Running => "ok",
        ServiceStatus::Registered | ServiceStatus::Starting | ServiceStatus::Stopping => {
            "degraded"
        }
        ServiceStatus::Disabled | ServiceStatus::Stopped => "disabled",
        ServiceStatus::Error => "error",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn health_mapping() {
        assert_eq!(health_for(ServiceStatus::Running), "ok");
        assert_eq!(health_for(ServiceStatus::Disabled), "disabled");
        assert_eq!(health_for(ServiceStatus::Stopped), "disabled");
        assert_eq!(health_for(ServiceStatus::Error), "error");
    }
}
