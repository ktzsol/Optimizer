//! Hardware/driver inventory (WMI), a read-only Windows Update search and vendor update hints
//! (a latest-driver lookup for NVIDIA, official-page links for everything else). Nothing is
//! ever downloaded, installed or hidden.

#[cfg(windows)]
mod com;
#[cfg_attr(not(windows), allow(dead_code))]
mod driver_score;
#[cfg(windows)]
mod inventory;
mod parse;
mod provider;
mod service;
#[cfg(windows)]
pub mod specs;
#[cfg(windows)]
mod shell;
mod vendor;
#[cfg(windows)]
mod wmi;
#[cfg(windows)]
mod wua;

pub use provider::{CheckOutput, ProviderError, UpdateProvider};
pub use service::UpdatesService;
#[cfg(windows)]
pub use specs::pawnio_setup;
#[cfg(windows)]
pub use shell::{open_url, open_windows_update_settings};
pub use vendor::{Fetch, NetFetch};
#[cfg(windows)]
pub use wua::WindowsUpdateProvider;
