//! ServiceManager: runtime state for every registered service —
//! lifecycle status, enablement, real active-connection counters and
//! the bounded event log. Route groups consult `is_running` (via the
//! gate middleware in api.rs); start/stop flip status and record events.
//! Side effects that need AppState (cancelling transfers, clearing the
//! thumbnail cache) live in `AppState::service_action`.

use super::configuration::config_for;
use super::events::ServiceEvents;
use super::health::health_for;
use super::lifecycle::ServiceStatus;
use super::registry::{builtin_services, Service};
use crate::config::Config;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

struct ServiceState {
    module: Box<dyn Service>,
    enabled: bool,
    status: ServiceStatus,
    error: Option<String>,
    config: Value,
}

/// RAII active-connection counter guard. Held for the whole response
/// body lifetime by the gate middleware, so streaming downloads/media/
/// site files count until the last byte (or disconnect).
pub struct ConnectionGuard {
    counter: Arc<AtomicUsize>,
}

impl Drop for ConnectionGuard {
    fn drop(&mut self) {
        self.counter.fetch_sub(1, Ordering::Relaxed);
    }
}

pub struct ServiceManager {
    states: Mutex<HashMap<&'static str, ServiceState>>,
    order: Vec<&'static str>,
    counters: HashMap<&'static str, Arc<AtomicUsize>>,
    pub events: ServiceEvents,
}

impl ServiceManager {
    pub fn new(config: &Config) -> Arc<Self> {
        let mut states = HashMap::new();
        let mut counters = HashMap::new();
        let mut order = Vec::new();
        let events = ServiceEvents::default();
        for module in builtin_services() {
            let id = module.id();
            let enabled = config.service_enabled(id);
            let status =
                if enabled { ServiceStatus::Running } else { ServiceStatus::Disabled };
            events.record(
                id,
                status.as_str(),
                if enabled { "service running at startup" } else { "service disabled in config" },
            );
            order.push(id);
            counters.insert(id, Arc::new(AtomicUsize::new(0)));
            states.insert(
                id,
                ServiceState {
                    config: config_for(config, id),
                    module,
                    enabled,
                    status,
                    error: None,
                },
            );
        }
        Arc::new(Self { states: Mutex::new(states), order, counters, events })
    }

    pub fn is_known(&self, id: &str) -> bool {
        self.counters.contains_key(id)
    }

    pub fn status_of(&self, id: &str) -> Option<ServiceStatus> {
        self.states.lock().ok()?.get(id).map(|s| s.status)
    }

    pub fn is_running(&self, id: &str) -> bool {
        self.status_of(id).map(|s| s.is_running()).unwrap_or(false)
    }

    pub fn active_connections(&self, id: &str) -> usize {
        self.counters.get(id).map(|c| c.load(Ordering::Relaxed)).unwrap_or(0)
    }

    /// Take a connection slot if the service is running. `None` = the
    /// caller must answer 503 (service_disabled / service_stopped).
    /// The check-and-increment is not atomic with a concurrent stop:
    /// a request racing stop may complete; new requests after the stop
    /// lands are rejected. That is the documented semantics.
    pub fn acquire(&self, id: &str) -> Option<ConnectionGuard> {
        if !self.is_running(id) {
            return None;
        }
        let counter = self.counters.get(id)?.clone();
        counter.fetch_add(1, Ordering::Relaxed);
        Some(ConnectionGuard { counter })
    }

    /// Start (or re-enable) a service. Idempotent when already running.
    /// Returns the post-action snapshot, or an error message.
    pub fn start(&self, id: &str) -> Result<Value, String> {
        let mut states = self.states.lock().map_err(|_| "service lock poisoned")?;
        let state = states.get_mut(id).ok_or_else(|| format!("unknown service {id:?}"))?;
        if state.status.is_running() {
            state.enabled = true;
            return Ok(self.snapshot_locked(id, state));
        }
        if !state.status.can_transition_to(ServiceStatus::Starting) {
            return Err(format!("cannot start service {id} from {}", state.status.as_str()));
        }
        self.events.record(id, "starting", "start requested");
        match state.module.on_start() {
            Ok(()) => {
                state.status = ServiceStatus::Running;
                state.enabled = true;
                state.error = None;
                self.events.record(id, "running", "service started");
                Ok(self.snapshot_locked(id, state))
            }
            Err(e) => {
                state.status = ServiceStatus::Error;
                state.error = Some(e.clone());
                self.events.record(id, "error", e.clone());
                Err(e)
            }
        }
    }

    /// Stop a service: its routes answer 503 and new connections are
    /// rejected. Idempotent when disabled/stopped.
    pub fn stop(&self, id: &str) -> Result<Value, String> {
        let mut states = self.states.lock().map_err(|_| "service lock poisoned")?;
        let state = states.get_mut(id).ok_or_else(|| format!("unknown service {id:?}"))?;
        if matches!(state.status, ServiceStatus::Disabled | ServiceStatus::Stopped) {
            state.enabled = false;
            return Ok(self.snapshot_locked(id, state));
        }
        if !state.status.can_transition_to(ServiceStatus::Stopping) {
            return Err(format!("cannot stop service {id} from {}", state.status.as_str()));
        }
        self.events.record(id, "stopping", "stop requested");
        match state.module.on_stop() {
            Ok(()) => {
                state.status = ServiceStatus::Stopped;
                state.enabled = false;
                state.error = None;
                self.events.record(id, "stopped", "service stopped");
                Ok(self.snapshot_locked(id, state))
            }
            Err(e) => {
                state.status = ServiceStatus::Error;
                state.error = Some(e.clone());
                self.events.record(id, "error", e.clone());
                Err(e)
            }
        }
    }

    fn snapshot_locked(&self, id: &str, state: &ServiceState) -> Value {
        json!({
            "id": state.module.id(),
            "name": state.module.name(),
            "description": state.module.description(),
            "enabled": state.enabled,
            "status": state.status.as_str(),
            "health": health_for(state.status),
            "active_connections": self.active_connections(id),
            "error": state.error,
            "config": state.config,
            // Honest resource reporting: one shared process/listener, so
            // per-service RAM/CPU cannot be measured. Never fabricated.
            "resources": {
                "ram_bytes": null,
                "cpu_percent": null,
                "note": "shared process: per-service RAM/CPU is not measurable",
            },
        })
    }

    pub fn snapshot(&self, id: &str) -> Option<Value> {
        let states = self.states.lock().ok()?;
        let state = states.get(id)?;
        Some(self.snapshot_locked(id, state))
    }

    pub fn list(&self) -> Vec<Value> {
        self.order.iter().filter_map(|id| self.snapshot(id)).collect()
    }

    /// Ids of running services, registry order (diagnostics).
    pub fn running_ids(&self) -> Vec<&'static str> {
        self.order.iter().copied().filter(|id| self.is_running(id)).collect()
    }

    pub fn running_count(&self) -> usize {
        self.order.iter().filter(|id| self.is_running(id)).count()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn manager(json_cfg: &str) -> Arc<ServiceManager> {
        let config: Config = serde_json::from_str(json_cfg).unwrap();
        ServiceManager::new(&config)
    }

    #[test]
    fn initial_states_follow_config_and_legacy() {
        let m = manager(r#"{"root_dir":"/tmp/x","file_server_enabled":false}"#);
        assert_eq!(m.status_of("file_server"), Some(ServiceStatus::Disabled));
        assert_eq!(m.status_of("api"), Some(ServiceStatus::Running));
        assert_eq!(m.list().len(), 6);
        let snap = m.snapshot("media").unwrap();
        assert_eq!(snap["status"], "running");
        assert_eq!(snap["health"], "ok");
        assert!(snap["resources"]["ram_bytes"].is_null(), "no fabricated RAM");
        assert!(m.snapshot("nope").is_none());
    }

    #[test]
    fn start_stop_lifecycle_and_connection_counter() {
        let m = manager(r#"{"root_dir":"/tmp/x","services":{"media":{"enabled":false}}}"#);
        assert_eq!(m.status_of("media"), Some(ServiceStatus::Disabled));
        assert!(m.acquire("media").is_none(), "disabled rejects connections");
        let snap = m.start("media").unwrap();
        assert_eq!(snap["status"], "running");
        assert_eq!(snap["enabled"], true);
        {
            let _g1 = m.acquire("media").unwrap();
            let _g2 = m.acquire("media").unwrap();
            assert_eq!(m.active_connections("media"), 2);
            assert_eq!(m.snapshot("media").unwrap()["active_connections"], 2);
        }
        assert_eq!(m.active_connections("media"), 0, "guards release on drop");
        // Idempotent start, then stop, then acquire rejected, restart ok.
        assert_eq!(m.start("media").unwrap()["status"], "running");
        let snap = m.stop("media").unwrap();
        assert_eq!(snap["status"], "stopped");
        assert_eq!(snap["enabled"], false);
        assert_eq!(snap["health"], "disabled");
        assert!(m.acquire("media").is_none());
        assert_eq!(m.stop("media").unwrap()["status"], "stopped", "idempotent stop");
        assert_eq!(m.start("media").unwrap()["status"], "running", "restart after stop");
        assert!(m.start("bogus").is_err());
        assert!(m.stop("bogus").is_err());
        assert!(!m.events.recent_for("media", 10).is_empty());
    }
}
