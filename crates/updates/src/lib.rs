//! Installed-driver inventory (WMI), hardware readings and opening links in the browser.
//! Nothing is ever downloaded, installed or hidden.

#[cfg(windows)]
mod com;
#[cfg_attr(not(windows), allow(dead_code))]
mod driver_score;
#[cfg(windows)]
mod inventory;
mod parse;
mod service;
#[cfg(windows)]
pub mod specs;
#[cfg(windows)]
mod shell;
#[cfg(windows)]
mod wmi;

pub use service::UpdatesService;
#[cfg(windows)]
pub use specs::pawnio_setup;
#[cfg(windows)]
pub use shell::open_url;
