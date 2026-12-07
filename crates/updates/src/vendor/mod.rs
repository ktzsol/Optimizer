//! Vendor update hints: a real latest-driver lookup for NVIDIA GPUs and fixed official-page
//! links for everything else. All network access goes through [`Fetch`].

use std::time::Duration;

pub mod links;
pub mod nvidia;

/// Source of vendor web data. The production implementation is [`NetFetch`]; tests substitute fixtures.
pub trait Fetch: Send + Sync {
    fn get(&self, url: &str) -> Result<Vec<u8>, net::NetError>;
}

/// Allow-listed HTTPS GET via the `net` crate.
pub struct NetFetch;

impl Fetch for NetFetch {
    fn get(&self, url: &str) -> Result<Vec<u8>, net::NetError> {
        net::get(&net::Request { url, max_bytes: 2 * 1024 * 1024, timeout: Duration::from_secs(10), headers: &[] })
    }
}
