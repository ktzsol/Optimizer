//! Minimal read-only WMI client: connect to a namespace and run WQL queries with a deadline.
//! `CoInitializeSecurity` is never called here; the process default security is used.

use std::time::{Duration, Instant};

use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, CoCreateInstance, CoSetProxyBlanket, EOAC_NONE, RPC_C_AUTHN_LEVEL_CALL,
    RPC_C_IMP_LEVEL_IMPERSONATE,
};
use windows::Win32::System::Ole::{SafeArrayAccessData, SafeArrayGetLBound, SafeArrayGetUBound, SafeArrayUnaccessData};
use windows::Win32::System::Variant::{VARENUM, VARIANT, VT_ARRAY, VT_BOOL, VT_BSTR, VT_I2, VT_I4, VT_UI1, VT_UI2, VT_UI4};
use windows::Win32::System::Wmi::{
    IWbemClassObject, IWbemLocator, IWbemServices, WBEM_FLAG_FORWARD_ONLY, WBEM_FLAG_RETURN_IMMEDIATELY,
    WBEM_GENERIC_FLAG_TYPE, WBEM_S_TIMEDOUT, WbemLocator,
};
use windows::core::{BSTR, PCWSTR};

/// Hard cap on rows read from one query.
const MAX_ROWS: usize = 2000;
/// Longest single wait inside `IEnumWbemClassObject::Next`, so the deadline is honoured.
const NEXT_SLICE_MS: u64 = 2000;

/// A WMI property value, reduced to what the inventory needs.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Val {
    Str(String),
    Int(i64),
    Bool(bool),
    /// A byte array (`VT_ARRAY | VT_UI1`); every accessor except `bytes` returns `None` for it.
    Bytes(Vec<u8>),
    Null,
}

impl Val {
    /// Trimmed text; empty -> `None`.
    pub(crate) fn string(self) -> Option<String> {
        let s = match self {
            Val::Str(s) => s,
            Val::Int(i) => i.to_string(),
            Val::Bool(_) | Val::Bytes(_) | Val::Null => return None,
        };
        let t = s.trim();
        (!t.is_empty()).then(|| t.to_owned())
    }

    pub(crate) fn u32(self) -> Option<u32> {
        match self {
            Val::Int(i) => u32::try_from(i).ok(),
            Val::Str(s) => s.trim().parse().ok(),
            Val::Bool(_) | Val::Bytes(_) | Val::Null => None,
        }
    }

    pub(crate) fn u64(self) -> Option<u64> {
        match self {
            Val::Int(i) => u64::try_from(i).ok(),
            Val::Str(s) => s.trim().parse().ok(),
            Val::Bool(_) | Val::Bytes(_) | Val::Null => None,
        }
    }

    pub(crate) fn bool(self) -> Option<bool> {
        match self {
            Val::Bool(b) => Some(b),
            Val::Int(i) => Some(i != 0),
            Val::Str(_) | Val::Bytes(_) | Val::Null => None,
        }
    }
}

impl Val {
    /// The bytes of a `VT_ARRAY | VT_UI1` property.
    pub(crate) fn bytes(self) -> Option<Vec<u8>> {
        match self {
            Val::Bytes(b) => Some(b),
            Val::Str(_) | Val::Int(_) | Val::Bool(_) | Val::Null => None,
        }
    }
}

/// Cell `i` of a query row; missing -> `Null`.
pub(crate) fn cell(row: &[Val], i: usize) -> Val {
    row.get(i).cloned().unwrap_or(Val::Null)
}

pub(crate) struct Wmi {
    svc: IWbemServices,
}

impl Wmi {
    /// Connects to a namespace such as `ROOT\CIMV2`. The calling thread must hold a `ComGuard`.
    pub(crate) fn connect(namespace: &str) -> windows::core::Result<Wmi> {
        // SAFETY: COM is initialised by the caller's guard; every pointer passed is a valid
        // reference or null where the API allows it.
        unsafe {
            let locator: IWbemLocator = CoCreateInstance(&WbemLocator, None, CLSCTX_INPROC_SERVER)?;
            let empty = BSTR::new();
            let svc = locator.ConnectServer(&BSTR::from(namespace), &empty, &empty, &empty, 0, &empty, None)?;
            set_blanket(&svc)?;
            Ok(Wmi { svc })
        }
    }

    /// Runs a WQL query and returns each row's `props` in order. Never waits past `deadline`.
    pub(crate) fn query(&self, wql: &str, props: &[&str], deadline: Instant) -> Result<Vec<Vec<Val>>, String> {
        let flags = WBEM_GENERIC_FLAG_TYPE(WBEM_FLAG_FORWARD_ONLY.0 | WBEM_FLAG_RETURN_IMMEDIATELY.0);
        // SAFETY: both BSTRs outlive the call; a null context is allowed.
        let enumerator = unsafe { self.svc.ExecQuery(&BSTR::from("WQL"), &BSTR::from(wql), flags, None) }
            .map_err(|e| format!("{:?}", e.code()))?;
        // The enumerator is a separate proxy and should get the same security settings as `svc`. Best
        // effort: an in-process object answers E_NOINTERFACE, and the query still works without it.
        // SAFETY: `enumerator` is a live COM object.
        let _ = unsafe { set_blanket(&enumerator) };

        let names: Vec<Vec<u16>> = props.iter().map(|p| p.encode_utf16().chain(std::iter::once(0)).collect()).collect();
        let mut rows = Vec::new();
        while rows.len() < MAX_ROWS {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return Err("timed out".to_owned());
            }
            let slice = remaining.min(Duration::from_millis(NEXT_SLICE_MS)).as_millis().max(1) as i32;
            let mut objects: [Option<IWbemClassObject>; 1] = [None];
            let mut returned = 0u32;
            // SAFETY: `objects` and `returned` are valid for the duration of the call.
            let hr = unsafe { enumerator.Next(slice, &mut objects, &mut returned) };
            if hr.is_err() {
                return Err(format!("{hr:?}"));
            }
            let Some(object) = objects[0].take().filter(|_| returned > 0) else {
                if hr.0 == WBEM_S_TIMEDOUT.0 {
                    continue; // the deadline check at the top of the loop ends it
                }
                break; // WBEM_S_FALSE or another success without an object: end of results
            };
            rows.push(names.iter().map(|n| read_prop(&object, n)).collect());
        }
        Ok(rows)
    }
}

/// Applies the NTLM/call-level/impersonate proxy security used for every WMI proxy here.
///
/// # Safety
/// `proxy` must be a live COM proxy and COM must be initialised on this thread.
unsafe fn set_blanket<T>(proxy: &T) -> windows::core::Result<()>
where
    for<'a> &'a T: windows::core::Param<windows::core::IUnknown>,
{
    // RPC_C_AUTHN_WINNT: NTLM/Negotiate authentication service.
    const AUTHN_WINNT: u32 = 10;
    // RPC_C_AUTHZ_NONE: no authorization service.
    const AUTHZ_NONE: u32 = 0;
    // SAFETY: per the function contract.
    unsafe {
        CoSetProxyBlanket(
            proxy,
            AUTHN_WINNT,
            AUTHZ_NONE,
            PCWSTR::null(),
            RPC_C_AUTHN_LEVEL_CALL,
            RPC_C_IMP_LEVEL_IMPERSONATE,
            None,
            EOAC_NONE,
        )
    }
}

/// Reads one property; any failure or unsupported type yields `Null`.
fn read_prop(object: &IWbemClassObject, name: &[u16]) -> Val {
    let mut v = VARIANT::default();
    // SAFETY: `name` is NUL-terminated and `v` is a valid, zeroed VARIANT that is cleared on drop.
    let got = unsafe { object.Get(PCWSTR::from_raw(name.as_ptr()), 0, &mut v, None, None) };
    if got.is_err() {
        return Val::Null;
    }
    // SAFETY: `vt` selects which union member is valid, and each arm reads only that member.
    unsafe {
        let inner = &v.Anonymous.Anonymous;
        let data = &inner.Anonymous;
        match inner.vt {
            VT_BSTR => Val::Str(String::from_utf16_lossy(&data.bstrVal)),
            VT_I4 => Val::Int(i64::from(data.lVal)),
            VT_UI4 => Val::Int(i64::from(data.ulVal)),
            VT_I2 => Val::Int(i64::from(data.iVal)),
            VT_UI2 => Val::Int(i64::from(data.uiVal)),
            VT_UI1 => Val::Int(i64::from(data.bVal)),
            VT_BOOL => Val::Bool(data.boolVal.0 != 0),
            t if t == VARENUM(VT_ARRAY.0 | VT_UI1.0) => read_byte_array(data.parray).map_or(Val::Null, Val::Bytes),
            // Other arrays, nulls and everything else: not needed by the inventory.
            _ => Val::Null,
        }
    }
}

/// Copies a one-dimensional `SAFEARRAY` of bytes.
///
/// # Safety
/// `psa` must be null or a live one-dimensional array of `VT_UI1` elements.
unsafe fn read_byte_array(psa: *mut windows::Win32::System::Com::SAFEARRAY) -> Option<Vec<u8>> {
    if psa.is_null() {
        return None;
    }
    // SAFETY: per the function contract; the array is unlocked again before returning.
    unsafe {
        let lower = SafeArrayGetLBound(psa, 1).ok()?;
        let upper = SafeArrayGetUBound(psa, 1).ok()?;
        let len = usize::try_from(i64::from(upper) - i64::from(lower) + 1).ok()?;
        let mut data: *mut std::ffi::c_void = std::ptr::null_mut();
        SafeArrayAccessData(psa, &mut data).ok()?;
        let out = (!data.is_null()).then(|| std::slice::from_raw_parts(data.cast::<u8>(), len).to_vec());
        let _ = SafeArrayUnaccessData(psa);
        out
    }
}

#[cfg(test)]
mod tests {
    use super::{Val, cell};

    #[test]
    fn cell_is_null_out_of_range() {
        assert_eq!(cell(&[Val::Int(1)], 0), Val::Int(1));
        assert_eq!(cell(&[Val::Int(1)], 3), Val::Null);
    }

    #[test]
    fn bytes_only_through_bytes() {
        let v = Val::Bytes(vec![1, 2, 3]);
        assert_eq!(v.clone().string(), None);
        assert_eq!(v.clone().u32(), None);
        assert_eq!(v.clone().u64(), None);
        assert_eq!(v.clone().bool(), None);
        assert_eq!(v.bytes(), Some(vec![1, 2, 3]));
        assert_eq!(Val::Int(1).bytes(), None);
    }

    #[test]
    fn val_u64() {
        assert_eq!(Val::Str(" 512110190592 ".into()).u64(), Some(512_110_190_592));
        assert_eq!(Val::Int(5).u64(), Some(5));
        assert_eq!(Val::Int(-1).u64(), None);
        assert_eq!(Val::Str("x".into()).u64(), None);
        assert_eq!(Val::Null.u64(), None);
    }
}
