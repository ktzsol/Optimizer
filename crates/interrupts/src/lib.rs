//! PCI devices, how each one signals interrupts, and reviewed per-device edits of the MSI and
//! priority registry hints. Changes are planned server-side, journaled, backed up and undoable.

pub mod backend;
pub mod classify;
pub mod devices;
pub mod regfile;
pub mod resources;
pub mod service;
pub mod settings;

#[cfg(test)]
mod plan_tests;

pub use backend::{RealBackend, SettingsBackend};
pub use service::{InterruptsContext, InterruptsService};
