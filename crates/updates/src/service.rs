//! Owns the cached hardware inventory.

use std::sync::atomic::AtomicBool;
#[cfg(windows)]
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};

#[cfg(windows)]
use core_types::lock;
use core_types::{AppError, HardwareInventory};

pub struct UpdatesService {
    #[cfg_attr(not(windows), allow(dead_code))]
    inventory: Mutex<Option<Arc<HardwareInventory>>>,
    #[cfg_attr(not(windows), allow(dead_code))]
    inventory_busy: Mutex<()>,
    /// True while an inventory worker thread is alive (a timed-out worker keeps running).
    #[cfg_attr(not(windows), allow(dead_code))]
    inventory_worker: Arc<AtomicBool>,
}

impl Default for UpdatesService {
    fn default() -> Self {
        Self::new()
    }
}

impl UpdatesService {
    pub fn new() -> Self {
        Self {
            inventory: Mutex::new(None),
            inventory_busy: Mutex::new(()),
            inventory_worker: Arc::new(AtomicBool::new(false)),
        }
    }

    /// Hardware inventory, cached after the first read. `refresh` forces a new read.
    #[cfg(windows)]
    pub fn inventory(&self, refresh: bool) -> Result<HardwareInventory, AppError> {
        use std::sync::mpsc;
        use std::time::Duration;

        if !refresh && let Some(cached) = lock(&self.inventory).as_ref() {
            return Ok((**cached).clone());
        }
        let _busy = lock(&self.inventory_busy);
        // Another caller may have filled the cache while this one waited.
        if !refresh && let Some(cached) = lock(&self.inventory).as_ref() {
            return Ok((**cached).clone());
        }

        // A worker that outlived its 120 s wait is still running; don't pile another on top of it.
        if self.inventory_worker.swap(true, Ordering::AcqRel) {
            return Err(AppError::Os("Hardware inventory timed out (WMI did not respond).".to_owned()));
        }
        /// Clears the running flag when the worker exits, however it exits.
        struct Running(Arc<AtomicBool>);
        impl Drop for Running {
            fn drop(&mut self) {
                self.0.store(false, Ordering::Release);
            }
        }
        let running = Running(Arc::clone(&self.inventory_worker));
        let (tx, rx) = mpsc::channel();
        if let Err(e) = std::thread::Builder::new().name("updates-inventory".to_owned()).spawn(move || {
            let _running = running;
            let _ = tx.send(crate::inventory::collect());
        }) {
            // The closure (and its guard) is dropped on failure, which clears the flag.
            return Err(AppError::Internal(format!("couldn't start the inventory thread: {e}")));
        }

        match rx.recv_timeout(Duration::from_secs(120)) {
            Ok(inv) => {
                let inv = Arc::new(inv);
                *lock(&self.inventory) = Some(Arc::clone(&inv));
                Ok((*inv).clone())
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {
                Err(AppError::Os("Hardware inventory timed out (WMI did not respond).".to_owned()))
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                Err(AppError::Internal("the hardware inventory stopped unexpectedly".to_owned()))
            }
        }
    }

    #[cfg(not(windows))]
    pub fn inventory(&self, _refresh: bool) -> Result<HardwareInventory, AppError> {
        Err(AppError::Internal("unsupported".to_owned()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(windows)]
    #[test]
    fn live_inventory_has_drivers() {
        let inv = UpdatesService::new().inventory(false).unwrap();
        println!("warnings: {:?}", inv.warnings);
        println!("drivers: {}", inv.drivers.len());
        assert!(inv.collected_at > 0);
        assert!(!inv.drivers.is_empty(), "no drivers; warnings: {:?}", inv.warnings);
        assert!(inv.drivers.iter().all(|d| d.device_name.is_some()));
    }
}
