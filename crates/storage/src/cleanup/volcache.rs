//! Disk Cleanup handlers (`IEmptyVolumeCache2`) shipped with Windows. They own the files they
//! clean, so we never touch those files ourselves.
//!
//! Safety model: the handler DLL is loaded by absolute path from the System32 directory
//! (`GetSystemDirectoryW`) with `LOAD_LIBRARY_SEARCH_SYSTEM32`, and its class factory is asked
//! directly through `DllGetClassObject`. No `CoCreateInstance` and no registry CLSID lookup is
//! involved, so a per-user COM registration can't redirect us. Modules are never unloaded.
//! Everything runs on a dedicated STA thread; the caller waits with a timeout and detaches the
//! thread if the handler hangs.

// The COM method names below are Microsoft's (emptyvc.h), so the generated code is not snake case.
#![allow(non_snake_case, clippy::too_many_arguments)]

use std::ffi::c_void;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{E_ABORT, HMODULE, S_OK};
use windows::Win32::System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx, CoTaskMemFree, CoUninitialize, IClassFactory};
use windows::Win32::System::LibraryLoader::{GetProcAddress, LOAD_LIBRARY_SEARCH_SYSTEM32, LoadLibraryExW};
use windows::Win32::System::Registry::{HKEY, HKEY_LOCAL_MACHINE, KEY_READ, KEY_WOW64_64KEY, RegCloseKey, RegOpenKeyExW};
use windows::core::{GUID, HRESULT, HSTRING, IUnknown, Interface, PCSTR, PCWSTR, PWSTR};
use windows_core::{IUnknown_Vtbl, implement, interface};

use super::catalog::{Env, HandlerSpec};

/// Declared for completeness; deliberately never passed.
#[allow(dead_code)]
pub const EVCF_OUTOFDISKSPACE: u32 = 0x0040;
#[allow(dead_code)]
pub const EVCF_SETTINGSMODE: u32 = 0x0020;
pub const EVCF_USERCONSENTOBTAINED: u32 = 0x0080;

const SPACE_TIMEOUT: Duration = Duration::from_secs(120);
const PURGE_TIMEOUT: Duration = Duration::from_secs(15 * 60);
const CANCEL_POLL: Duration = Duration::from_millis(200);

const S_FALSE: i32 = 1;

// Vtable order is taken from emptyvc.h (Windows SDK 10.0.26100.0).

#[interface("6E793361-73C6-11D0-8469-00AA00442901")]
unsafe trait IEmptyVolumeCacheCallBack: IUnknown {
    unsafe fn ScanProgress(&self, space_used: u64, flags: u32, status: PCWSTR) -> HRESULT;
    unsafe fn PurgeProgress(&self, space_freed: u64, space_to_free: u64, flags: u32, status: PCWSTR) -> HRESULT;
}

#[interface("8FCE5227-04DA-11d1-A004-00805F8ABE06")]
unsafe trait IEmptyVolumeCache: IUnknown {
    unsafe fn Initialize(
        &self,
        reg_key: HKEY,
        volume: PCWSTR,
        display_name: *mut PWSTR,
        description: *mut PWSTR,
        flags: *mut u32,
    ) -> HRESULT;
    unsafe fn GetSpaceUsed(&self, space_used: *mut u64, callback: *mut c_void) -> HRESULT;
    unsafe fn Purge(&self, space_to_free: u64, callback: *mut c_void) -> HRESULT;
    unsafe fn ShowProperties(&self, hwnd: *mut c_void) -> HRESULT;
    unsafe fn Deactivate(&self, flags: *mut u32) -> HRESULT;
}

#[interface("02b7e3ba-4db3-11d2-b2d9-00c04f8eec8c")]
unsafe trait IEmptyVolumeCache2: IEmptyVolumeCache {
    unsafe fn InitializeEx(
        &self,
        reg_key: HKEY,
        volume: PCWSTR,
        key_name: PCWSTR,
        display_name: *mut PWSTR,
        description: *mut PWSTR,
        button_text: *mut PWSTR,
        flags: *mut u32,
    ) -> HRESULT;
}

/// Reports progress; aborts the handler when asked to cancel.
#[implement(IEmptyVolumeCacheCallBack)]
struct Callback {
    cancel: Arc<AtomicBool>,
    last_freed: Arc<AtomicU64>,
}

impl IEmptyVolumeCacheCallBack_Impl for Callback_Impl {
    unsafe fn ScanProgress(&self, _space_used: u64, _flags: u32, _status: PCWSTR) -> HRESULT {
        if self.cancel.load(Ordering::Relaxed) { E_ABORT } else { S_OK }
    }

    unsafe fn PurgeProgress(&self, space_freed: u64, _space_to_free: u64, _flags: u32, _status: PCWSTR) -> HRESULT {
        self.last_freed.store(space_freed, Ordering::Relaxed);
        if self.cancel.load(Ordering::Relaxed) { E_ABORT } else { S_OK }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HandlerOutcome {
    pub bytes_before: u64,
    pub bytes_after: u64,
}

pub trait VolumeCaches: Send + Sync {
    /// Space the handler would free on the system volume.
    fn space_used(&self, spec: &'static HandlerSpec, env: &Env, cancel: &AtomicBool) -> Result<u64, String>;
    /// Runs the handler's purge. The handler is asked how much it holds first, and if that is more
    /// than `max_bytes` the purge is refused (`Err`) before `Purge` is ever called.
    fn purge(
        &self,
        spec: &'static HandlerSpec,
        env: &Env,
        cancel: &AtomicBool,
        max_bytes: u64,
    ) -> Result<HandlerOutcome, String>;
}

pub struct SystemVolumeCaches;

/// `"C:\"` for the system drive, from the first three characters of the Windows folder.
pub fn volume_root(env: &Env) -> Result<String, String> {
    let root: String = env.system_root.to_string_lossy().chars().take(3).collect();
    let b = root.as_bytes();
    if b.len() == 3 && b[0].is_ascii_alphabetic() && b[1] == b':' && b[2] == b'\\' {
        Ok(root)
    } else {
        Err("the system drive could not be determined".to_owned())
    }
}

fn hr_err(step: &str, hr: HRESULT) -> String {
    if hr == E_ABORT { "cancelled".to_owned() } else { format!("{step} failed: 0x{:08X}", hr.0 as u32) }
}

fn check(step: &str, hr: HRESULT) -> Result<(), String> {
    if hr.is_err() { Err(hr_err(step, hr)) } else { Ok(()) }
}

/// Closes a registry key on drop.
struct KeyGuard(HKEY);

impl Drop for KeyGuard {
    fn drop(&mut self) {
        // SAFETY: opened by `open_handler_key`, closed exactly once.
        unsafe {
            let _ = RegCloseKey(self.0);
        }
    }
}

fn open_handler_key(spec: &HandlerSpec) -> Result<KeyGuard, String> {
    let path = format!(r"SOFTWARE\Microsoft\Windows\CurrentVersion\Explorer\VolumeCaches\{}", spec.key_name);
    let mut key = HKEY::default();
    // SAFETY: `key` is a valid out pointer.
    let code = unsafe { RegOpenKeyExW(HKEY_LOCAL_MACHINE, &HSTRING::from(path), None, KEY_READ | KEY_WOW64_64KEY, &mut key) };
    if code.is_err() {
        return Err(format!("opening the handler's registry key failed: 0x{:08X}", code.0));
    }
    Ok(KeyGuard(key))
}

type DllGetClassObject = unsafe extern "system" fn(*const GUID, *const GUID, *mut *mut c_void) -> HRESULT;

fn create_handler(spec: &HandlerSpec, env: &Env) -> Result<IEmptyVolumeCache, String> {
    let dll = env.system32.join(spec.dll);
    if !dll.is_absolute() {
        return Err("the System32 folder is not an absolute path".to_owned());
    }
    // SAFETY: absolute path built from GetSystemDirectoryW; the module is never freed, so the
    // function pointer and every object it creates stay valid for the life of the process.
    unsafe {
        let module: HMODULE = LoadLibraryExW(&HSTRING::from(dll.as_os_str()), None, LOAD_LIBRARY_SEARCH_SYSTEM32)
            .map_err(|e| format!("loading {} failed: {e}", spec.dll))?;
        let proc = GetProcAddress(module, PCSTR(c"DllGetClassObject".as_ptr().cast()))
            .ok_or_else(|| format!("{} has no DllGetClassObject", spec.dll))?;
        let get_class_object: DllGetClassObject = std::mem::transmute(proc);
        let mut factory_ptr: *mut c_void = std::ptr::null_mut();
        check("DllGetClassObject", get_class_object(&spec.clsid, &IClassFactory::IID, &mut factory_ptr))?;
        if factory_ptr.is_null() {
            return Err("DllGetClassObject returned nothing".to_owned());
        }
        let factory = IClassFactory::from_raw(factory_ptr);
        factory.CreateInstance(None::<&IUnknown>).map_err(|e| format!("CreateInstance failed: {e}"))
    }
}

fn free_string(s: PWSTR) {
    if !s.is_null() {
        // SAFETY: handlers allocate these with CoTaskMemAlloc.
        unsafe { CoTaskMemFree(Some(s.0.cast_const().cast())) };
    }
}

/// One initialised handler instance. `Deactivate` runs on drop when initialisation succeeded.
struct Session {
    handler: IEmptyVolumeCache,
    _key: KeyGuard,
    active: bool,
    /// Initialisation returned S_FALSE: nothing to clean.
    nothing: bool,
}

impl Session {
    fn start(spec: &HandlerSpec, env: &Env, in_flags: u32) -> Result<Self, String> {
        let volume = HSTRING::from(volume_root(env)?);
        let key_name = HSTRING::from(spec.key_name);
        let key = open_handler_key(spec)?;
        let handler = create_handler(spec, env)?;
        // Prefer InitializeEx; handlers that only implement the base interface use Initialize.
        let handler2 = handler.cast::<IEmptyVolumeCache2>().ok();
        let (mut display, mut description, mut button) = (PWSTR::null(), PWSTR::null(), PWSTR::null());
        let mut flags = in_flags;
        // SAFETY: all out pointers are valid; the key and strings outlive the call.
        let (step, hr) = unsafe {
            match &handler2 {
                Some(h2) => (
                    "InitializeEx",
                    h2.InitializeEx(
                        key.0,
                        PCWSTR(volume.as_ptr()),
                        PCWSTR(key_name.as_ptr()),
                        &mut display,
                        &mut description,
                        &mut button,
                        &mut flags,
                    ),
                ),
                None => (
                    "Initialize",
                    handler.Initialize(key.0, PCWSTR(volume.as_ptr()), &mut display, &mut description, &mut flags),
                ),
            }
        };
        free_string(display);
        free_string(description);
        free_string(button);
        check(step, hr)?;
        Ok(Self { handler, _key: key, active: true, nothing: hr.0 == S_FALSE })
    }

    fn space_used(&self, callback: &IEmptyVolumeCacheCallBack) -> Result<u64, String> {
        let mut bytes = 0u64;
        // SAFETY: valid out pointer and callback for the duration of the call.
        let hr = unsafe { self.handler.GetSpaceUsed(&mut bytes, callback.as_raw()) };
        check("GetSpaceUsed", hr)?;
        Ok(bytes)
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        if self.active {
            let mut flags = 0u32;
            // SAFETY: the handler was initialised; its result is irrelevant at this point.
            unsafe {
                let _ = self.handler.Deactivate(&mut flags);
            }
        }
    }
}

fn callback(cancel: &Arc<AtomicBool>, last_freed: &Arc<AtomicU64>) -> IEmptyVolumeCacheCallBack {
    Callback { cancel: Arc::clone(cancel), last_freed: Arc::clone(last_freed) }.into()
}

fn measure(spec: &HandlerSpec, env: &Env, cancel: &Arc<AtomicBool>) -> Result<u64, String> {
    let session = Session::start(spec, env, 0)?;
    if session.nothing {
        return Ok(0);
    }
    session.space_used(&callback(cancel, &Arc::new(AtomicU64::new(0))))
}

fn purge_now(spec: &HandlerSpec, env: &Env, cancel: &Arc<AtomicBool>, max_bytes: u64) -> Result<HandlerOutcome, String> {
    let last_freed = Arc::new(AtomicU64::new(0));
    let cb = callback(cancel, &last_freed);
    let bytes_before = {
        let session = Session::start(spec, env, EVCF_USERCONSENTOBTAINED)?;
        if session.nothing {
            return Ok(HandlerOutcome { bytes_before: 0, bytes_after: 0 });
        }
        let before = session.space_used(&cb)?;
        if before > max_bytes {
            return Err("it holds more than when you analyzed it; analyze again".to_owned());
        }
        // SAFETY: valid callback for the duration of the call.
        check("Purge", unsafe { session.handler.Purge(before, cb.as_raw()) })?;
        before
    };
    // A fresh instance reports what is left; if that fails, trust the handler's own progress.
    let bytes_after = measure(spec, env, cancel)
        .unwrap_or_else(|_| bytes_before.saturating_sub(last_freed.load(Ordering::Relaxed)))
        .min(bytes_before);
    Ok(HandlerOutcome { bytes_before, bytes_after })
}

/// Runs `f` on a fresh STA thread and waits for it, polling `cancel`. On timeout the worker is told
/// to abort and the thread is detached (never joined).
fn on_sta<T: Send + 'static>(
    timeout: Duration,
    cancel: &AtomicBool,
    f: impl FnOnce(Arc<AtomicBool>) -> Result<T, String> + Send + 'static,
) -> Result<T, String> {
    let worker_cancel = Arc::new(AtomicBool::new(cancel.load(Ordering::Relaxed)));
    let (tx, rx) = std::sync::mpsc::channel();
    let flag = Arc::clone(&worker_cancel);
    std::thread::Builder::new()
        .name("volume-cache".to_owned())
        .spawn(move || {
            // SAFETY: init/uninit are paired on this thread, and every COM object created by `f`
            // is dropped before `f` returns.
            let initialized = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) }.is_ok();
            let result = f(flag);
            if initialized {
                // SAFETY: matches the successful CoInitializeEx above.
                unsafe { CoUninitialize() };
            }
            let _ = tx.send(result);
        })
        .map_err(|e| e.to_string())?;

    let deadline = Instant::now() + timeout;
    loop {
        let wait = deadline.saturating_duration_since(Instant::now()).min(CANCEL_POLL);
        match rx.recv_timeout(wait) {
            Ok(result) => return result,
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
                return Err("the cleanup handler stopped unexpectedly".to_owned());
            }
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
                if cancel.load(Ordering::Relaxed) {
                    worker_cancel.store(true, Ordering::Relaxed);
                }
                if Instant::now() >= deadline {
                    worker_cancel.store(true, Ordering::Relaxed);
                    return Err("timed out".to_owned());
                }
            }
        }
    }
}

impl VolumeCaches for SystemVolumeCaches {
    fn space_used(&self, spec: &'static HandlerSpec, env: &Env, cancel: &AtomicBool) -> Result<u64, String> {
        let env = env.clone();
        on_sta(SPACE_TIMEOUT, cancel, move |flag| measure(spec, &env, &flag))
    }

    fn purge(
        &self,
        spec: &'static HandlerSpec,
        env: &Env,
        cancel: &AtomicBool,
        max_bytes: u64,
    ) -> Result<HandlerOutcome, String> {
        let env = env.clone();
        on_sta(PURGE_TIMEOUT, cancel, move |flag| purge_now(spec, &env, &flag, max_bytes))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn env_with(system_root: &str) -> Env {
        let p = PathBuf::from(system_root);
        Env {
            profile: p.clone(),
            local_app_data: p.clone(),
            program_data: p.clone(),
            system_root: p.clone(),
            system32: p.join("System32"),
            program_files: vec![],
            user_data: vec![],
            redirected: false,
        }
    }

    #[test]
    fn volume_root_is_the_drive_root_with_a_backslash() {
        assert_eq!(volume_root(&env_with(r"C:\Windows")).unwrap(), r"C:\");
        assert_eq!(volume_root(&env_with(r"d:\WINNT")).unwrap(), r"d:\");
        assert!(volume_root(&env_with(r"\\server\share")).is_err());
        assert!(volume_root(&env_with("C")).is_err());
    }

    #[test]
    fn a_hung_worker_times_out_and_is_detached() {
        let never = AtomicBool::new(false);
        let started = Instant::now();
        let r: Result<(), String> = on_sta(Duration::from_millis(300), &never, |_| {
            std::thread::sleep(Duration::from_secs(3));
            Ok(())
        });
        assert_eq!(r, Err("timed out".to_owned()));
        assert!(started.elapsed() < Duration::from_secs(2));
    }

    #[test]
    fn hresult_mapping() {
        assert_eq!(hr_err("Purge", E_ABORT), "cancelled");
        assert_eq!(hr_err("Purge", HRESULT(0x8007_0005_u32 as i32)), "Purge failed: 0x80070005");
    }

    #[test]
    #[ignore = "touches the real thumbnail handler"]
    fn live_thumbnail_space_used() {
        let env = Env::from_system().unwrap();
        let spec = &super::super::catalog::THUMBS;
        let never = AtomicBool::new(false);
        let bytes = SystemVolumeCaches.space_used(spec, &env, &never).unwrap();
        println!("thumbnail cache space_used = {bytes} bytes");
    }

    #[test]
    #[ignore = "touches the real Delivery Optimization handler"]
    fn live_delivery_optimization_space_used() {
        let env = Env::from_system().unwrap();
        let spec = &super::super::catalog::DOSVC;
        let never = AtomicBool::new(false);
        let r = SystemVolumeCaches.space_used(spec, &env, &never);
        println!("delivery optimization space_used = {r:?}");
        assert!(r.is_ok());
    }
}
