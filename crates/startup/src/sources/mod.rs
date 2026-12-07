//! Enumeration of each auto-start location. Every source returns raw entries and reports
//! non-fatal read failures as warnings rather than aborting the scan.

pub mod folders;
pub mod packaged;
pub mod persistence;
pub mod registry;
pub mod tasks;
