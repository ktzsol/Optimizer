//! Process monitoring for the Optimizer app.
//!
//! - [`scoring`]: pure, OS-free suspicion scoring (unit-testable with synthetic facts).
//! - `signature`: Authenticode verification (Windows only).
//! - `monitor`: background sampler that produces [`core_types::ProcessInfo`] snapshots.

#[cfg_attr(not(windows), allow(dead_code))]
mod cpu_clock;
#[cfg_attr(not(windows), allow(dead_code))]
mod gpu_kmt;
#[cfg_attr(not(windows), allow(dead_code))]
mod gpu_load;
#[cfg(windows)]
mod nvml;
pub mod scoring;
#[cfg(windows)]
pub mod signature;
#[cfg(windows)]
pub mod monitor;

#[cfg(windows)]
pub use monitor::ProcessMonitor;
