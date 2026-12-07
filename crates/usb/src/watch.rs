//! Plug/unplug notifications. Registers for PnP device-interface arrival/removal of USB devices, hubs
//! and host controllers, and turns bursts of them into one debounced callback.

use std::ffi::c_void;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use windows::Win32::Devices::DeviceAndDriverInstallation as cm;
use windows::Win32::Devices::Usb as u;
use windows::core::GUID;

pub(crate) const DEBOUNCE: Duration = Duration::from_millis(300);
/// A single burst never delays the callback longer than this, so a chatty bus can't starve updates.
const BURST_CAP: Duration = Duration::from_secs(2);

/// Blocks on `rx`; after a signal keeps draining until `quiet` passes with no signal (a burst is
/// capped at 2 s), calls `on_change` once, and repeats. Returns when all senders are dropped
/// (a change still pending at that moment is delivered first).
pub(crate) fn debounce_loop(rx: Receiver<()>, quiet: Duration, on_change: impl Fn()) {
    debounce_with_cap(&rx, quiet, BURST_CAP, on_change);
}

fn debounce_with_cap(rx: &Receiver<()>, quiet: Duration, cap: Duration, on_change: impl Fn()) {
    while rx.recv().is_ok() {
        let start = Instant::now();
        let mut disconnected = false;
        loop {
            let left = cap.saturating_sub(start.elapsed());
            if left.is_zero() {
                break;
            }
            match rx.recv_timeout(quiet.min(left)) {
                Ok(()) => {}
                Err(RecvTimeoutError::Timeout) => break,
                Err(RecvTimeoutError::Disconnected) => {
                    disconnected = true;
                    break;
                }
            }
        }
        on_change();
        if disconnected {
            return;
        }
    }
}

/// Raw registrations. Only ever touched in `Drop` (handles) or read by the callback (sender).
struct Raw {
    handles: Vec<cm::HCMNOTIFICATION>,
    sender: *mut Sender<()>,
}

// SAFETY: the notification handles are only used in `Watcher::drop`, and `sender` is only read
// through a shared reference by the callback (`Sender` is `Sync`) and freed in `drop` after every
// registration has been unregistered, so no thread can race the free.
unsafe impl Send for Raw {}
unsafe impl Sync for Raw {}

impl Raw {
    /// Unregisters every handle. `CM_Unregister_Notification` waits for in-flight callbacks, so once
    /// this returns no callback can touch the context.
    fn unregister(&mut self) {
        for h in self.handles.drain(..) {
            // SAFETY: `h` came from a successful `CM_Register_Notification` and is unregistered once.
            unsafe {
                let _ = cm::CM_Unregister_Notification(h);
            }
        }
    }
}

/// Owns the PnP registrations and the debounce thread; dropping it unregisters and stops the thread.
pub struct Watcher {
    raw: Raw,
    thread: Option<JoinHandle<()>>,
}

impl Drop for Watcher {
    fn drop(&mut self) {
        // SAFETY ordering: (1) unregister first - this waits for running callbacks, so afterwards
        // nothing can use the context pointer; (2) only then free the Box<Sender>, which closes the
        // channel and ends the thread; (3) join the thread (never from itself).
        self.raw.unregister();
        if !self.raw.sender.is_null() {
            // SAFETY: created by Box::into_raw in `watch`, freed exactly once, after unregistration.
            drop(unsafe { Box::from_raw(self.raw.sender) });
            self.raw.sender = std::ptr::null_mut();
        }
        if let Some(t) = self.thread.take()
            && t.thread().id() != std::thread::current().id()
        {
            let _ = t.join();
        }
    }
}

/// Runs inside the PnP manager's thread: must stay trivial, never block, panic, or unregister.
unsafe extern "system" fn callback(
    _hnotify: cm::HCMNOTIFICATION,
    context: *const c_void,
    action: cm::CM_NOTIFY_ACTION,
    _event: *const cm::CM_NOTIFY_EVENT_DATA,
    _size: u32,
) -> u32 {
    if (action == cm::CM_NOTIFY_ACTION_DEVICEINTERFACEARRIVAL || action == cm::CM_NOTIFY_ACTION_DEVICEINTERFACEREMOVAL)
        && !context.is_null()
    {
        // SAFETY: `context` is the Box<Sender> from `watch`, alive until all registrations are gone.
        let sender = unsafe { &*context.cast::<Sender<()>>() };
        let _ = sender.send(());
    }
    0
}

fn register(guid: GUID, context: *const c_void) -> Result<cm::HCMNOTIFICATION, u32> {
    // The filter holds a union: zero everything, then set what we use.
    let mut filter = cm::CM_NOTIFY_FILTER {
        cbSize: size_of::<cm::CM_NOTIFY_FILTER>() as u32,
        FilterType: cm::CM_NOTIFY_FILTER_TYPE_DEVICEINTERFACE,
        ..Default::default()
    };
    filter.u.DeviceInterface = cm::CM_NOTIFY_FILTER_0_0 { ClassGuid: guid };
    let mut handle = cm::HCMNOTIFICATION::default();
    // SAFETY: `filter` is valid for the call (the API copies it); `context` outlives the registration.
    let rc = unsafe { cm::CM_Register_Notification(&raw const filter, Some(context), Some(callback), &raw mut handle) };
    if rc == cm::CR_SUCCESS { Ok(handle) } else { Err(rc.0) }
}

/// Calls `on_change` (on a dedicated thread) once per burst of USB arrivals/removals, after `DEBOUNCE` of quiet.
pub fn watch(on_change: impl Fn() + Send + 'static) -> Result<Watcher, String> {
    let (tx, rx) = mpsc::channel::<()>();
    let sender = Box::into_raw(Box::new(tx));
    let mut raw = Raw { handles: Vec::new(), sender };
    let context = sender.cast_const().cast::<c_void>();

    // The device registration is required; hubs and host controllers are best effort.
    match register(u::GUID_DEVINTERFACE_USB_DEVICE, context) {
        Ok(h) => raw.handles.push(h),
        Err(code) => {
            // SAFETY: nothing registered, so nothing else holds the pointer.
            drop(unsafe { Box::from_raw(sender) });
            return Err(format!("CM_Register_Notification failed (CONFIGRET {code})"));
        }
    }
    for guid in [u::GUID_DEVINTERFACE_USB_HUB, u::GUID_DEVINTERFACE_USB_HOST_CONTROLLER] {
        if let Ok(h) = register(guid, context) {
            raw.handles.push(h);
        }
    }

    let spawned = std::thread::Builder::new().name("usb-watch".into()).spawn(move || {
        debounce_loop(rx, DEBOUNCE, || {
            let _ = catch_unwind(AssertUnwindSafe(&on_change));
        });
    });
    match spawned {
        Ok(thread) => Ok(Watcher { raw, thread: Some(thread) }),
        Err(e) => {
            raw.unregister();
            // SAFETY: unregistered above; freed once.
            drop(unsafe { Box::from_raw(sender) });
            Err(format!("could not start the USB watch thread: {e}"))
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::*;

    fn counter() -> (Arc<AtomicUsize>, impl Fn() + Send + 'static) {
        let n = Arc::new(AtomicUsize::new(0));
        let n2 = Arc::clone(&n);
        (n, move || {
            n2.fetch_add(1, Ordering::SeqCst);
        })
    }

    #[test]
    fn burst_collapses_to_one_call() {
        let (n, f) = counter();
        let (tx, rx) = mpsc::channel();
        let h = std::thread::spawn(move || debounce_loop(rx, Duration::from_millis(50), f));
        for _ in 0..20 {
            tx.send(()).unwrap();
        }
        drop(tx);
        h.join().unwrap();
        assert_eq!(n.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn separated_bursts_call_twice() {
        let (n, f) = counter();
        let (tx, rx) = mpsc::channel();
        let h = std::thread::spawn(move || debounce_loop(rx, Duration::from_millis(40), f));
        tx.send(()).unwrap();
        std::thread::sleep(Duration::from_millis(250));
        tx.send(()).unwrap();
        tx.send(()).unwrap();
        drop(tx);
        h.join().unwrap();
        assert_eq!(n.load(Ordering::SeqCst), 2);
    }

    #[test]
    fn continuous_signalling_is_capped() {
        let (n, f) = counter();
        let (tx, rx) = mpsc::channel();
        let h = std::thread::spawn(move || debounce_with_cap(&rx, Duration::from_millis(50), Duration::from_millis(100), f));
        let start = Instant::now();
        while start.elapsed() < Duration::from_millis(300) {
            tx.send(()).unwrap();
            std::thread::sleep(Duration::from_millis(10));
        }
        // Signals never paused for `quiet`, yet the cap forced calls while still sending.
        assert!(n.load(Ordering::SeqCst) >= 1, "cap did not fire");
        drop(tx);
        h.join().unwrap();
    }

    #[test]
    fn dropping_the_sender_ends_the_loop() {
        let (n, f) = counter();
        let (tx, rx) = mpsc::channel::<()>();
        let h = std::thread::spawn(move || debounce_loop(rx, Duration::from_millis(50), f));
        drop(tx);
        h.join().unwrap();
        assert_eq!(n.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn watch_registers_and_drops() {
        let start = Instant::now();
        let w = watch(|| {}).expect("registration works");
        drop(w);
        assert!(start.elapsed() < Duration::from_secs(5), "drop hung");
    }
}
