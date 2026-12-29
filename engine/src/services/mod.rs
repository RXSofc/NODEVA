//! Phase 3 service layer: registry, lifecycle, manager, configuration,
//! health and events for the five built-in services (file_server,
//! websites, media, api, dashboard) sharing one listener/runtime.
//! HTTP handlers for `/api/v1/services*` live in api.rs next to the
//! other route groups; this module is transport-independent.

pub mod configuration;
pub mod events;
pub mod health;
pub mod lifecycle;
pub mod manager;
pub mod registry;

pub use lifecycle::ServiceStatus;
pub use manager::{ConnectionGuard, ServiceManager};
pub use registry::Service;
