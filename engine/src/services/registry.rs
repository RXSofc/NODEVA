//! Service registry: the static catalogue of built-in services plus the
//! `Service` trait future modules implement to plug into the manager.
//!
//! All services share one process, one Tokio runtime and one TCP
//! listener; "starting"/"stopping" a service gates its route group and
//! releases its caches. Per-service RAM/CPU is therefore NOT measurable
//! and is reported as null with an explanatory note, never fabricated.

use super::lifecycle::ServiceStatus;

/// A pluggable NODEVA service module. Built-ins are route groups on the
/// shared listener; a future module (e.g. a sync or backup service)
/// implements this trait and registers a descriptor.
pub trait Service: Send + Sync {
    fn id(&self) -> &'static str;
    fn name(&self) -> &'static str;
    fn description(&self) -> &'static str;
    /// Called on start. Default: nothing to allocate (route gating only).
    fn on_start(&self) -> Result<(), String> {
        Ok(())
    }
    /// Called on stop: release caches/connections owned by the module.
    fn on_stop(&self) -> Result<(), String> {
        Ok(())
    }
    /// Coarse health for the dashboard: "ok" | "degraded" | "error".
    fn health(&self, status: ServiceStatus) -> &'static str {
        super::health::health_for(status)
    }
}

#[derive(Debug, Clone, Copy)]
pub struct ServiceDescriptor {
    pub id: &'static str,
    pub name: &'static str,
    pub description: &'static str,
}

macro_rules! builtin {
    ($struct_name:ident, $id:literal, $name:literal, $desc:literal) => {
        pub struct $struct_name;
        impl Service for $struct_name {
            fn id(&self) -> &'static str {
                $id
            }
            fn name(&self) -> &'static str {
                $name
            }
            fn description(&self) -> &'static str {
                $desc
            }
        }
    };
}

builtin!(
    FileServerService,
    "file_server",
    "File Server",
    "Browse, download, upload and manage files in shared roots (legacy /api/* and /api/v1/files)."
);
builtin!(
    WebsitesService,
    "websites",
    "Websites",
    "Host static websites from a folder or SAF tree at /sites/{slug}/."
);
builtin!(
    MediaService,
    "media",
    "Media Library",
    "Browse, search and stream audio/video from media roots with Range/seek."
);
builtin!(
    ApiService,
    "api",
    "REST API",
    "The /api/v1/* REST API. Stopping it keeps auth, health and service control reachable so it can be started again."
);
builtin!(
    CloudService,
    "cloud",
    "Personal Cloud",
    "Optional folder sync between shared roots with manifest baseline, dry-run plans and conflict policies."
);
builtin!(
    DashboardService,
    "dashboard",
    "Dashboard",
    "The embedded web admin UI at / and /assets/*."
);

/// All built-in services, in dashboard display order.
pub fn builtin_services() -> Vec<Box<dyn Service>> {
    vec![
        Box::new(FileServerService),
        Box::new(WebsitesService),
        Box::new(MediaService),
        Box::new(ApiService),
        Box::new(CloudService),
        Box::new(DashboardService),
    ]
}

pub fn descriptors() -> Vec<ServiceDescriptor> {
    builtin_services()
        .iter()
        .map(|s| ServiceDescriptor { id: s.id(), name: s.name(), description: s.description() })
        .collect()
}

pub fn is_known(id: &str) -> bool {
    descriptors().iter().any(|d| d.id == id)
}
