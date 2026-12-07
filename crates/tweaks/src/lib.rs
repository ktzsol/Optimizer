//! Reversible Windows tweaks: a compiled-in catalog, read-only state detection, a baseline
//! table so every change can be undone to the exact prior value, and single-use plans.

pub mod backend;
pub mod catalog;
pub mod detect;
pub mod engine;
pub mod explorer;
pub mod model;
pub mod reboot;
pub mod restore;
#[cfg(windows)]
pub mod security_status;
pub mod service;
pub mod system;

mod appx;
mod audio;
mod dism;
#[cfg(windows)]
mod display;
mod display_mode;
#[cfg(windows)]
mod dns;
#[cfg(all(test, windows))]
mod elevated_tests;
mod live;
mod nic;
#[cfg(windows)]
mod power;
#[cfg(windows)]
mod user_rights;
mod startup_profile;
#[cfg(windows)]
mod reg;
pub mod reglist;
mod regfile;
#[cfg(windows)]
mod spi;
#[cfg(windows)]
mod svc;
#[cfg(windows)]
mod task;
#[cfg(windows)]
mod wmi;
#[cfg(windows)]
mod mmagent;

pub use backend::{Backend, RealBackend};
pub use service::{TweakProgress, TweaksContext, TweaksService};
pub use startup_profile::register_startup_service;

/// Current driver settings of the wired adapters that the Ethernet tweaks change. Read-only.
/// Empty on a platform without them.
pub fn ethernet_settings() -> Result<core_types::EthernetSettings, String> {
    #[cfg(windows)]
    {
        nic::ethernet_settings().map(|adapters| core_types::EthernetSettings { adapters })
    }
    #[cfg(not(windows))]
    {
        Ok(core_types::EthernetSettings { adapters: Vec::new() })
    }
}
