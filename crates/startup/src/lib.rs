//! Auto-start entry enumeration, trust scoring and toggling (Windows).

pub mod account;
pub mod allowlist;
pub mod com;
pub mod command;
pub mod identity;
pub mod profile;
pub mod raw;
pub mod scan;
pub mod service;
pub mod services;
pub mod sources;
pub mod svc;
pub mod toggle;
pub(crate) mod wmi;

pub use service::StartupService;
