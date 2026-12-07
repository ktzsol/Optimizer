//! Curated cleanup: a fixed catalog of regenerable locations, analysed (dry run) into a plan the
//! user approves, then executed by a handle-relative walker. See `exec` for the safety model.

pub(crate) mod catalog;
mod exec;
pub(crate) mod guard;
pub(crate) mod nt;
mod precheck;
mod recycle;
mod service;
mod volcache;

pub use service::{CleanupContext, CleanupService};
