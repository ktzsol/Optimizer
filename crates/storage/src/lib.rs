//! Drive listing and size scanning for the storage map (read-only), and the curated cleanup
//! (`cleanup`, the only part that deletes).

mod cleanup;
mod defrag;
mod drives;
mod fsenum;
mod recycle_item;
mod reveal;
mod service;
mod tree;
mod walker;

pub use cleanup::{CleanupContext, CleanupService};
pub use drives::list_drives;
pub use reveal::reveal as reveal_path;
pub use service::{RecycleContext, StorageService};
pub use tree::ScanTree;
pub use walker::{ScanControl, ScanError, ScanOptions, Scanner, WalkScanner};
