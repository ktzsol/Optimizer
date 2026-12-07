//! Windows optional features and capabilities through `dismapi.dll` (never `dism.exe`).
//!
//! The `windows` crate has no DISM bindings, so the few functions needed are declared by hand
//! and loaded from System32 only. Reads of optional features fall back to WMI when the process
//! isn't elevated; everything else needs administrator rights.

use crate::model::{CapabilityCurrent, FeatureCurrent};

/// HRESULTs that mean the call worked (some of them ask for a restart or a session reload).
#[cfg_attr(not(windows), allow(dead_code))]
pub(crate) fn hresult_ok(hr: i32) -> bool {
    hr == 0 || hr == 1 || hr == 0x8007_0BC2_u32 as i32 || hr == 3010
}

/// `DismPackageFeatureState` of an optional feature (0 NotPresent, 1 UninstallPending, 2 Staged,
/// 3 Removed, 4 Installed, 5 InstallPending, 6 Superseded, 7 PartiallyInstalled; dismapi.h).
/// Pending states read as what they become.
#[cfg_attr(not(windows), allow(dead_code))]
pub(crate) fn feature_from_dism(state: u32) -> Result<FeatureCurrent, String> {
    match state {
        4 | 5 => Ok(FeatureCurrent::Enabled),
        0..=3 => Ok(FeatureCurrent::Disabled),
        n => Err(format!("unexpected feature state {n}")),
    }
}

/// `Win32_OptionalFeature.InstallState`: 1 enabled, 2 disabled, 3 absent.
#[cfg_attr(not(windows), allow(dead_code))]
pub(crate) fn feature_from_wmi(install_state: u32) -> Result<FeatureCurrent, String> {
    match install_state {
        1 => Ok(FeatureCurrent::Enabled),
        2 | 3 => Ok(FeatureCurrent::Disabled),
        n => Err(format!("unexpected feature state {n}")),
    }
}

/// Finds the capability whose identity starts with `name` (the text before the first '~').
/// `Ok(None)` when there is none. Installed wins; otherwise the last not-installed identity.
#[cfg_attr(not(windows), allow(dead_code))]
pub(crate) fn pick_capability<'a>(
    list: &'a [(String, u32)],
    name: &str,
) -> Result<Option<(&'a str, CapabilityCurrent)>, String> {
    let matches: Vec<&(String, u32)> =
        list.iter().filter(|(id, _)| id.split('~').next().unwrap_or("").eq_ignore_ascii_case(name)).collect();
    if matches.is_empty() {
        return Ok(None);
    }
    if let Some((id, _)) = matches.iter().find(|(_, s)| matches!(s, 4 | 5)) {
        return Ok(Some((id.as_str(), CapabilityCurrent::Installed)));
    }
    if let Some((id, _)) = matches.iter().rev().find(|(_, s)| matches!(s, 0..=3)) {
        return Ok(Some((id.as_str(), CapabilityCurrent::NotInstalled)));
    }
    Err(format!("unexpected capability state {}", matches[0].1))
}

#[cfg(not(windows))]
mod imp {
    use super::*;

    const UNSUPPORTED: &str = "not supported on this platform";

    pub fn read_feature(_: &str) -> Result<FeatureCurrent, String> {
        Err(UNSUPPORTED.to_owned())
    }
    pub fn write_feature(_: &str, _: bool) -> Result<(), String> {
        Err(UNSUPPORTED.to_owned())
    }
    pub fn read_capability(_: &str) -> Result<CapabilityCurrent, String> {
        Err(UNSUPPORTED.to_owned())
    }
    pub fn write_capability(_: &str, _: bool) -> Result<(), String> {
        Err(UNSUPPORTED.to_owned())
    }
}

#[cfg(not(windows))]
pub use imp::{read_capability, read_feature, write_capability, write_feature};

#[cfg(windows)]
mod win {
    use std::collections::HashMap;
    use std::ffi::c_void;
    use std::sync::{Mutex, MutexGuard, OnceLock};
    use std::time::{Duration, Instant};

    use windows::Win32::Foundation::HMODULE;
    use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx};
    use windows::Win32::System::LibraryLoader::{GetProcAddress, LOAD_LIBRARY_SEARCH_SYSTEM32, LoadLibraryExW};
    use windows::Win32::UI::Shell::IsUserAnAdmin;
    use windows::core::{PCSTR, PCWSTR, w};

    use super::*;

    const ELEVATION_REQUIRED: i32 = 0x8007_02E4_u32 as i32;
    const NEEDS_ADMIN_RW: &str = "Run Optimizer as administrator to check or change this.";
    const NEEDS_ADMIN_R: &str = "Run Optimizer as administrator to check this.";
    const TTL: Duration = Duration::from_secs(15);

    type Hr = i32;
    type Session = u32;
    type Progress = Option<unsafe extern "system" fn(u32, u32, *mut c_void)>;

    #[repr(C, packed(1))]
    #[derive(Clone, Copy)]
    struct DismFeature {
        feature_name: PCWSTR,
        state: i32,
    }

    #[repr(C, packed(1))]
    #[derive(Clone, Copy)]
    struct DismCapability {
        name: PCWSTR,
        state: i32,
    }

    #[repr(C, packed(1))]
    #[derive(Clone, Copy)]
    struct DismString {
        value: PCWSTR,
    }

    struct Api {
        initialize: unsafe extern "system" fn(i32, PCWSTR, PCWSTR) -> Hr,
        shutdown: unsafe extern "system" fn() -> Hr,
        open_session: unsafe extern "system" fn(PCWSTR, PCWSTR, PCWSTR, *mut Session) -> Hr,
        close_session: unsafe extern "system" fn(Session) -> Hr,
        get_features: unsafe extern "system" fn(Session, PCWSTR, i32, *mut *mut DismFeature, *mut u32) -> Hr,
        enable_feature: unsafe extern "system" fn(
            Session,
            PCWSTR,
            PCWSTR,
            i32,
            i32,
            *const PCWSTR,
            u32,
            i32,
            *mut c_void,
            Progress,
            *mut c_void,
        ) -> Hr,
        disable_feature:
            unsafe extern "system" fn(Session, PCWSTR, PCWSTR, i32, *mut c_void, Progress, *mut c_void) -> Hr,
        get_capabilities: unsafe extern "system" fn(Session, *mut *mut DismCapability, *mut u32) -> Hr,
        add_capability:
            unsafe extern "system" fn(Session, PCWSTR, i32, *const PCWSTR, u32, *mut c_void, Progress, *mut c_void) -> Hr,
        remove_capability: unsafe extern "system" fn(Session, PCWSTR, *mut c_void, Progress, *mut c_void) -> Hr,
        delete: unsafe extern "system" fn(*const c_void) -> Hr,
        last_error_message: unsafe extern "system" fn(*mut *mut DismString) -> Hr,
    }

    static API: OnceLock<Result<Api, String>> = OnceLock::new();
    static DISM_LOCK: Mutex<()> = Mutex::new(());

    type FeatureMap = HashMap<String, Result<FeatureCurrent, String>>;

    struct Cache {
        features: Option<(Instant, FeatureMap)>,
        capabilities: Option<(Instant, Vec<(String, u32)>)>,
    }

    static CACHE: Mutex<Cache> = Mutex::new(Cache { features: None, capabilities: None });

    fn cache() -> MutexGuard<'static, Cache> {
        CACHE.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub(crate) fn clear_cache() {
        let mut c = cache();
        c.features = None;
        c.capabilities = None;
    }

    fn api() -> Result<&'static Api, String> {
        API.get_or_init(load).as_ref().map_err(Clone::clone)
    }

    /// Reinterprets an export as the function pointer type `F` (same size, checked).
    ///
    /// # Safety
    /// `F` must be the `extern "system"` prototype of the export.
    unsafe fn cast<F: Copy>(p: unsafe extern "system" fn() -> isize) -> F {
        assert_eq!(std::mem::size_of::<F>(), std::mem::size_of_val(&p));
        // SAFETY: both are plain function pointers of equal size (asserted above).
        unsafe { std::mem::transmute_copy::<_, F>(&p) }
    }

    fn load() -> Result<Api, String> {
        // SAFETY: loads a fixed DLL name from System32 only; the module is never freed.
        let module: HMODULE = unsafe { LoadLibraryExW(w!("dismapi.dll"), None, LOAD_LIBRARY_SEARCH_SYSTEM32) }
            .map_err(|e| format!("Couldn't load the Windows servicing library: {}", e.message()))?;
        macro_rules! sym {
            ($name:literal) => {{
                // SAFETY: the export has the prototype declared in the matching `Api` field.
                let p = unsafe { GetProcAddress(module, PCSTR(concat!($name, "\0").as_ptr())) }
                    .ok_or_else(|| format!("dismapi.dll has no {}", $name))?;
                unsafe { cast(p) }
            }};
        }
        Ok(Api {
            initialize: sym!("DismInitialize"),
            shutdown: sym!("DismShutdown"),
            open_session: sym!("DismOpenSession"),
            close_session: sym!("DismCloseSession"),
            get_features: sym!("DismGetFeatures"),
            enable_feature: sym!("DismEnableFeature"),
            disable_feature: sym!("DismDisableFeature"),
            get_capabilities: sym!("DismGetCapabilities"),
            add_capability: sym!("DismAddCapability"),
            remove_capability: sym!("DismRemoveCapability"),
            delete: sym!("DismDelete"),
            last_error_message: sym!("DismGetLastErrorMessage"),
        })
    }

    fn describe(api: &Api, hr: Hr) -> String {
        let mut msg: *mut DismString = std::ptr::null_mut();
        let mut text = String::new();
        // SAFETY: the out-pointer is a local; a returned string is copied and freed once.
        unsafe {
            if (api.last_error_message)(&mut msg) >= 0 && !msg.is_null() {
                let value = std::ptr::read_unaligned(msg).value;
                if !value.is_null() {
                    text = value.to_string().unwrap_or_default();
                }
                (api.delete)(msg.cast());
            }
        }
        let text = text.trim();
        if text.is_empty() {
            format!("DISM error 0x{:08X}", hr as u32)
        } else {
            format!("DISM error 0x{:08X}: {text}", hr as u32)
        }
    }

    fn check(api: &Api, hr: Hr) -> Result<(), String> {
        if hresult_ok(hr) { Ok(()) } else { Err(describe(api, hr)) }
    }

    /// Frees a DISM-allocated structure exactly once.
    struct Owned<'a>(&'a Api, *const c_void);

    impl Drop for Owned<'_> {
        fn drop(&mut self) {
            if !self.1.is_null() {
                // SAFETY: the pointer came from a DISM call that hands ownership to the caller.
                unsafe { (self.0.delete)(self.1) };
            }
        }
    }

    struct Initialized<'a>(&'a Api);

    impl Drop for Initialized<'_> {
        fn drop(&mut self) {
            // SAFETY: paired with a successful DismInitialize.
            unsafe { (self.0.shutdown)() };
        }
    }

    struct Open<'a>(&'a Api, Session);

    impl Drop for Open<'_> {
        fn drop(&mut self) {
            // SAFETY: paired with a successful DismOpenSession.
            unsafe { (self.0.close_session)(self.1) };
        }
    }

    /// Runs `f` inside one DISM session on the running Windows. Serialised process-wide.
    fn with_session<T>(elevated_message: &str, f: impl FnOnce(&Api, Session) -> Result<T, String>) -> Result<T, String> {
        let api = api()?;
        let _lock = DISM_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        // SAFETY: null log and scratch paths select the defaults.
        let hr = unsafe { (api.initialize)(0, PCWSTR::null(), PCWSTR::null()) };
        if hr == ELEVATION_REQUIRED {
            return Err(elevated_message.to_owned());
        }
        check(api, hr)?;
        let _init = Initialized(api);
        let mut session: Session = 0;
        // SAFETY: the out-pointer is a local; the image path is the documented online-image constant.
        let hr = unsafe {
            (api.open_session)(
                w!("DISM_{53BFAE52-B167-4E2F-A258-0A37B57FF845}"),
                PCWSTR::null(),
                PCWSTR::null(),
                &mut session,
            )
        };
        if hr == ELEVATION_REQUIRED {
            return Err(elevated_message.to_owned());
        }
        check(api, hr)?;
        let _open = Open(api, session);
        f(api, session)
    }

    fn name_of(p: PCWSTR) -> String {
        if p.is_null() {
            return String::new();
        }
        // SAFETY: DISM returns NUL-terminated wide strings that stay valid until DismDelete.
        unsafe { p.to_string() }.unwrap_or_default()
    }

    fn enum_features(api: &Api, session: Session) -> Result<Vec<(String, u32)>, String> {
        let mut base: *mut DismFeature = std::ptr::null_mut();
        let mut count = 0u32;
        // SAFETY: out-pointers are locals; the returned array is freed once by `Owned`.
        let hr = unsafe { (api.get_features)(session, PCWSTR::null(), 0, &mut base, &mut count) };
        let _free = Owned(api, base.cast());
        check(api, hr)?;
        let mut out = Vec::new();
        if base.is_null() {
            return Ok(out);
        }
        for i in 0..count as usize {
            // SAFETY: `base` points at `count` packed entries; each is copied out unaligned.
            let item = unsafe { std::ptr::read_unaligned(base.add(i)) };
            let (name, state) = (item.feature_name, item.state);
            out.push((name_of(name), state as u32));
        }
        Ok(out)
    }

    fn enum_capabilities(api: &Api, session: Session) -> Result<Vec<(String, u32)>, String> {
        let mut base: *mut DismCapability = std::ptr::null_mut();
        let mut count = 0u32;
        // SAFETY: out-pointers are locals; the returned array is freed once by `Owned`.
        let hr = unsafe { (api.get_capabilities)(session, &mut base, &mut count) };
        let _free = Owned(api, base.cast());
        check(api, hr)?;
        let mut out = Vec::new();
        if base.is_null() {
            return Ok(out);
        }
        for i in 0..count as usize {
            // SAFETY: `base` points at `count` packed entries; each is copied out unaligned.
            let item = unsafe { std::ptr::read_unaligned(base.add(i)) };
            let (name, state) = (item.name, item.state);
            out.push((name_of(name), state as u32));
        }
        Ok(out)
    }

    /// Every optional feature through DISM (needs administrator rights), keyed by lowercase name.
    pub(crate) fn fill_features_dism() -> Result<FeatureMap, String> {
        with_session(NEEDS_ADMIN_RW, |api, session| {
            Ok(enum_features(api, session)?
                .into_iter()
                .map(|(name, state)| (name.to_lowercase(), feature_from_dism(state)))
                .collect())
        })
    }

    /// Every optional feature through WMI (no administrator rights needed), keyed by lowercase name.
    pub(crate) fn fill_features_wmi() -> Result<FeatureMap, String> {
        use windows::Win32::System::Com::{
            CLSCTX_INPROC_SERVER, CoCreateInstance, CoSetProxyBlanket, EOAC_NONE, RPC_C_AUTHN_LEVEL_CALL,
            RPC_C_IMP_LEVEL_IMPERSONATE,
        };
        use windows::Win32::System::Rpc::{RPC_C_AUTHN_WINNT, RPC_C_AUTHZ_NONE};
        use windows::Win32::System::Variant::VARIANT;
        use windows::Win32::System::Wmi::{
            IWbemClassObject, IWbemContext, IWbemLocator, WBEM_FLAG_FORWARD_ONLY, WBEM_FLAG_RETURN_IMMEDIATELY,
            WBEM_INFINITE, WbemLocator,
        };
        use windows::core::BSTR;

        let fail = |e: windows::core::Error| e.message();
        // RPC_E_CHANGED_MODE (this thread already joined an apartment) is fine: COM is usable.
        // SAFETY: plain COM initialisation; the thread keeps it until it exits.
        let _ = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
        let mut map = FeatureMap::new();
        // SAFETY: standard WMI client calls; interfaces are smart pointers released on drop and
        // every BSTR/VARIANT outlives the call that uses it.
        unsafe {
            let locator: IWbemLocator = CoCreateInstance(&WbemLocator, None, CLSCTX_INPROC_SERVER).map_err(fail)?;
            let services = locator
                .ConnectServer(
                    &BSTR::from(r"ROOT\CIMV2"),
                    &BSTR::new(),
                    &BSTR::new(),
                    &BSTR::new(),
                    0,
                    &BSTR::new(),
                    None::<&IWbemContext>,
                )
                .map_err(fail)?;
            CoSetProxyBlanket(
                &services,
                RPC_C_AUTHN_WINNT,
                RPC_C_AUTHZ_NONE,
                PCWSTR::null(),
                RPC_C_AUTHN_LEVEL_CALL,
                RPC_C_IMP_LEVEL_IMPERSONATE,
                None,
                EOAC_NONE,
            )
            .map_err(fail)?;
            let rows = services
                .ExecQuery(
                    &BSTR::from("WQL"),
                    &BSTR::from("SELECT Name, InstallState FROM Win32_OptionalFeature"),
                    WBEM_FLAG_FORWARD_ONLY | WBEM_FLAG_RETURN_IMMEDIATELY,
                    None::<&IWbemContext>,
                )
                .map_err(fail)?;
            loop {
                let mut row: [Option<IWbemClassObject>; 1] = [None];
                let mut returned = 0u32;
                rows.Next(WBEM_INFINITE, &mut row, &mut returned).ok().map_err(fail)?;
                let Some(row) = row[0].take().filter(|_| returned > 0) else { break };
                let mut name = VARIANT::default();
                row.Get(w!("Name"), 0, &mut name, None, None).map_err(fail)?;
                let mut state = VARIANT::default();
                row.Get(w!("InstallState"), 0, &mut state, None, None).map_err(fail)?;
                let Ok(name) = BSTR::try_from(&name) else { continue };
                let value = match u32::try_from(&state) {
                    Ok(n) => feature_from_wmi(n),
                    Err(e) => Err(e.message()),
                };
                map.insert(name.to_string().to_lowercase(), value);
            }
        }
        Ok(map)
    }

    /// Every capability identity with its raw DISM state (needs administrator rights).
    pub(crate) fn list_capabilities() -> Result<Vec<(String, u32)>, String> {
        with_session(NEEDS_ADMIN_R, enum_capabilities)
    }

    pub fn read_feature(name: &str) -> Result<FeatureCurrent, String> {
        let mut c = cache();
        let fresh = c.features.as_ref().is_some_and(|(at, _)| at.elapsed() < TTL);
        if !fresh {
            // SAFETY: the plain Win32 call has no preconditions.
            let elevated = unsafe { IsUserAnAdmin() }.as_bool();
            let map = if elevated { fill_features_dism()? } else { fill_features_wmi()? };
            c.features = Some((Instant::now(), map));
        }
        match c.features.as_ref().and_then(|(_, m)| m.get(&name.to_lowercase())) {
            None => Ok(FeatureCurrent::Missing),
            Some(r) => r.clone(),
        }
    }

    pub fn read_capability(name: &str) -> Result<CapabilityCurrent, String> {
        // SAFETY: the plain Win32 call has no preconditions.
        if !unsafe { IsUserAnAdmin() }.as_bool() {
            return Err(NEEDS_ADMIN_R.to_owned());
        }
        let mut c = cache();
        let fresh = c.capabilities.as_ref().is_some_and(|(at, _)| at.elapsed() < TTL);
        if !fresh {
            c.capabilities = Some((Instant::now(), list_capabilities()?));
        }
        let list = c.capabilities.as_ref().map(|(_, l)| l.as_slice()).unwrap_or_default();
        Ok(pick_capability(list, name)?.map_or(CapabilityCurrent::Missing, |(_, state)| state))
    }

    pub fn write_feature(name: &str, enabled: bool) -> Result<(), String> {
        let name_w = core_types::wide(name);
        let result = with_session(NEEDS_ADMIN_RW, |api, session| {
            let feature = PCWSTR(name_w.as_ptr());
            // SAFETY: `feature` outlives the call; the optional arguments are null/zero, so there
            // are no source paths, no cancel event and no progress callback.
            let hr = unsafe {
                if enabled {
                    (api.enable_feature)(
                        session,
                        feature,
                        PCWSTR::null(),
                        0,
                        0,
                        std::ptr::null(),
                        0,
                        0,
                        std::ptr::null_mut(),
                        None,
                        std::ptr::null_mut(),
                    )
                } else {
                    (api.disable_feature)(
                        session,
                        feature,
                        PCWSTR::null(),
                        0,
                        std::ptr::null_mut(),
                        None,
                        std::ptr::null_mut(),
                    )
                }
            };
            check(api, hr)
        });
        clear_cache();
        result
    }

    pub fn write_capability(name: &str, installed: bool) -> Result<(), String> {
        let result = with_session(NEEDS_ADMIN_RW, |api, session| {
            let list = enum_capabilities(api, session)?;
            let Some((identity, state)) = pick_capability(&list, name)? else {
                return Err("This capability isn't available on this PC.".to_owned());
            };
            if installed == (state == CapabilityCurrent::Installed) {
                return Ok(());
            }
            let identity_w = core_types::wide(identity);
            let identity = PCWSTR(identity_w.as_ptr());
            // SAFETY: `identity` outlives the call; the optional arguments are null/zero.
            let hr = unsafe {
                if installed {
                    (api.add_capability)(
                        session,
                        identity,
                        0,
                        std::ptr::null(),
                        0,
                        std::ptr::null_mut(),
                        None,
                        std::ptr::null_mut(),
                    )
                } else {
                    (api.remove_capability)(session, identity, std::ptr::null_mut(), None, std::ptr::null_mut())
                }
            };
            check(api, hr)
        });
        clear_cache();
        result
    }
}

#[cfg(windows)]
pub use win::{read_capability, read_feature, write_capability, write_feature};
#[cfg(windows)]
#[allow(unused_imports)]
pub(crate) use win::{clear_cache, fill_features_dism, fill_features_wmi, list_capabilities};

#[cfg(test)]
mod tests {
    use super::*;

    fn list(items: &[(&str, u32)]) -> Vec<(String, u32)> {
        items.iter().map(|(n, s)| ((*n).to_owned(), *s)).collect()
    }

    #[test]
    fn dism_feature_states_map_to_enabled_or_disabled() {
        for n in 0..=3 {
            assert_eq!(feature_from_dism(n), Ok(FeatureCurrent::Disabled));
        }
        assert_eq!(feature_from_dism(4), Ok(FeatureCurrent::Enabled));
        assert_eq!(feature_from_dism(5), Ok(FeatureCurrent::Enabled));
        assert!(feature_from_dism(6).is_err());
    }

    #[test]
    fn wmi_feature_states_map_to_enabled_or_disabled() {
        assert_eq!(feature_from_wmi(1), Ok(FeatureCurrent::Enabled));
        assert_eq!(feature_from_wmi(2), Ok(FeatureCurrent::Disabled));
        assert_eq!(feature_from_wmi(3), Ok(FeatureCurrent::Disabled));
        assert!(feature_from_wmi(0).is_err());
    }

    #[test]
    fn capabilities_are_matched_by_name_before_the_tilde() {
        let none = list(&[("Other.Thing~~~~0.0.1.0", 4)]);
        assert_eq!(pick_capability(&none, "MathRecognizer"), Ok(None));

        let installed = list(&[("Media.WindowsMediaPlayer~~~~0.0.12.0", 4)]);
        assert_eq!(
            pick_capability(&installed, "Media.WindowsMediaPlayer"),
            Ok(Some(("Media.WindowsMediaPlayer~~~~0.0.12.0", CapabilityCurrent::Installed)))
        );

        let old_new = list(&[("Foo~~~~0.0.1.0", 6), ("Foo~~~~0.0.2.0", 3)]);
        assert_eq!(pick_capability(&old_new, "foo"), Ok(Some(("Foo~~~~0.0.2.0", CapabilityCurrent::NotInstalled))));

        let prefix_only = list(&[("MathRecognizerX~~~~", 4)]);
        assert_eq!(pick_capability(&prefix_only, "MathRecognizer"), Ok(None));

        let odd = list(&[("Foo~~~~0.0.1.0", 7)]);
        assert!(pick_capability(&odd, "Foo").is_err());
    }

    #[test]
    fn hresults_that_mean_success() {
        for hr in [0, 1, 3010, 0x8007_0BC2_u32 as i32] {
            assert!(hresult_ok(hr), "{hr:#x}");
        }
        assert!(!hresult_ok(0x800F_080C_u32 as i32));
    }
}
