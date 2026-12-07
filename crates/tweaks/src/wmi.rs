//! Crate-private copy of `updates/src/wmi.rs`; it now diverges: this copy also reads integer arrays (`Val::List`).
//! Minimal WMI client: connect to a namespace, run WQL queries with a deadline and call static methods.
//! `CoInitializeSecurity` is never called here; the process default security is used.

use std::time::{Duration, Instant};

use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, CoCreateInstance, CoSetProxyBlanket, EOAC_NONE, RPC_C_AUTHN_LEVEL_CALL,
    RPC_C_IMP_LEVEL_IMPERSONATE,
};
use windows::Win32::System::Com::SAFEARRAY;
use windows::Win32::System::Ole::{SafeArrayGetElement, SafeArrayGetLBound, SafeArrayGetUBound};
use windows::Win32::System::Variant::{VARIANT, VT_ARRAY, VT_BOOL, VT_BSTR, VT_I2, VT_I4, VT_UI1, VT_UI2, VT_UI4, VT_UNKNOWN};
use windows::Win32::System::Wmi::{
    IWbemClassObject, IWbemContext, IWbemLocator, IWbemServices, WBEM_FLAG_FORWARD_ONLY, WBEM_FLAG_RETURN_IMMEDIATELY,
    WBEM_GENERIC_FLAG_TYPE, WBEM_S_TIMEDOUT, WbemLocator,
};
use windows::core::{BSTR, Interface, PCWSTR};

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
    /// A uint32[] / sint32[] property.
    List(Vec<u32>),
    Null,
}

impl Val {
    /// Trimmed text; empty -> `None`.
    pub(crate) fn string(self) -> Option<String> {
        let s = match self {
            Val::Str(s) => s,
            Val::Int(i) => i.to_string(),
            Val::Bool(_) | Val::List(_) | Val::Null => return None,
        };
        let t = s.trim();
        (!t.is_empty()).then(|| t.to_owned())
    }

    pub(crate) fn u32(self) -> Option<u32> {
        match self {
            Val::Int(i) => u32::try_from(i).ok(),
            Val::Str(s) => s.trim().parse().ok(),
            Val::Bool(_) | Val::List(_) | Val::Null => None,
        }
    }

    pub(crate) fn bool(self) -> Option<bool> {
        match self {
            Val::Bool(b) => Some(b),
            Val::Int(i) => Some(i != 0),
            Val::Str(_) | Val::List(_) | Val::Null => None,
        }
    }

    /// Elements of an integer array property; anything else is empty.
    pub(crate) fn list(self) -> Vec<u32> {
        match self {
            Val::List(l) => l,
            _ => Vec::new(),
        }
    }
}

pub(crate) struct Wmi {
    svc: IWbemServices,
}

impl Wmi {
    /// Connects to a namespace such as `ROOT\CIMV2`. The calling thread must hold a `ComGuard`.
    pub(crate) fn connect(namespace: &str) -> windows::core::Result<Wmi> {
        // RPC_C_AUTHN_WINNT: NTLM/Negotiate authentication service.
        const AUTHN_WINNT: u32 = 10;
        // RPC_C_AUTHZ_NONE: no authorization service.
        const AUTHZ_NONE: u32 = 0;

        // SAFETY: COM is initialised by the caller's guard; every pointer passed is a valid
        // reference or null where the API allows it.
        unsafe {
            let locator: IWbemLocator = CoCreateInstance(&WbemLocator, None, CLSCTX_INPROC_SERVER)?;
            let empty = BSTR::new();
            let svc = locator.ConnectServer(&BSTR::from(namespace), &empty, &empty, &empty, 0, &empty, None)?;
            CoSetProxyBlanket(
                &svc,
                AUTHN_WINNT,
                AUTHZ_NONE,
                PCWSTR::null(),
                RPC_C_AUTHN_LEVEL_CALL,
                RPC_C_IMP_LEVEL_IMPERSONATE,
                None,
                EOAC_NONE,
            )?;
            Ok(Wmi { svc })
        }
    }

    /// Runs a WQL query and returns each row's `props` in order. Never waits past `deadline`.
    pub(crate) fn query(&self, wql: &str, props: &[&str], deadline: Instant) -> Result<Vec<Vec<Val>>, String> {
        let flags = WBEM_GENERIC_FLAG_TYPE(WBEM_FLAG_FORWARD_ONLY.0 | WBEM_FLAG_RETURN_IMMEDIATELY.0);
        // SAFETY: both BSTRs outlive the call; a null context is allowed.
        let enumerator = unsafe { self.svc.ExecQuery(&BSTR::from("WQL"), &BSTR::from(wql), flags, None) }
            .map_err(|e| format!("{:?}", e.code()))?;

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

/// Elements of a one-dimensional 32-bit integer SAFEARRAY (bit pattern kept); anything else is empty.
fn read_i32_array(psa: *mut SAFEARRAY) -> Vec<u32> {
    if psa.is_null() {
        return Vec::new();
    }
    // SAFETY: `psa` is a live one-dimensional SAFEARRAY owned by the VARIANT the caller still
    // holds; indices stay within the bounds the array reports and each element is written to a
    // valid 4-byte local.
    unsafe {
        let (Ok(lo), Ok(hi)) = (SafeArrayGetLBound(psa, 1), SafeArrayGetUBound(psa, 1)) else {
            return Vec::new();
        };
        if hi < lo || i64::from(hi) - i64::from(lo) >= 1024 {
            return Vec::new();
        }
        let mut out = Vec::new();
        for i in lo..=hi {
            let mut el = 0i32;
            if SafeArrayGetElement(psa, &i, (&mut el as *mut i32).cast()).is_ok() {
                out.push(el as u32);
            }
        }
        out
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
            t if t.0 == VT_ARRAY.0 | VT_I4.0 || t.0 == VT_ARRAY.0 | VT_UI4.0 => Val::List(read_i32_array(data.parray)),
            // Nulls and everything else: not needed here.
            _ => Val::Null,
        }
    }
}

impl Wmi {
    /// Calls a static method of `class` with boolean arguments and returns its `ReturnValue`.
    /// Arguments left out of `args` stay unset, which the provider treats as "leave alone".
    /// Failures arrive as the ExecMethod HRESULT; a call with no out-parameters object counts as success (0).
    pub(crate) fn call_static(&self, class: &str, method: &str, args: &[(&str, bool)]) -> Result<i32, String> {
        Ok(self.exec_static(class, method, args)?.map_or(0, |out| return_value(&out)))
    }

    /// Calls a static method that has no inputs and returns an embedded object in the out parameter
    /// `out_name`; reads `props` from that object in order. Returns the method's `ReturnValue` too.
    pub(crate) fn call_static_out_object(
        &self,
        class: &str,
        method: &str,
        out_name: &str,
        props: &[&str],
    ) -> Result<(i32, Vec<Val>), String> {
        let out = self.exec_static(class, method, &[])?.ok_or_else(|| "Windows returned no result".to_owned())?;
        let code = return_value(&out);
        let name = wide(out_name);
        let mut v = VARIANT::default();
        // SAFETY: `name` is NUL-terminated and `v` is a valid VARIANT that is cleared on drop.
        unsafe { out.Get(PCWSTR::from_raw(name.as_ptr()), 0, &mut v, None, None) }.map_err(|e| format!("{:?}", e.code()))?;
        // SAFETY: `vt` selects which union member is valid, and only that member is read.
        let object: IWbemClassObject = unsafe {
            let inner = &v.Anonymous.Anonymous;
            if inner.vt != VT_UNKNOWN {
                return Err("Windows returned no result object".to_owned());
            }
            let unknown = (*inner.Anonymous.punkVal).as_ref().ok_or_else(|| "Windows returned no result object".to_owned())?;
            unknown.cast::<IWbemClassObject>().map_err(|e| format!("{:?}", e.code()))?
        };
        Ok((code, props.iter().map(|p| read_prop(&object, &wide(p))).collect()))
    }

    /// Executes a static method. Failures arrive as the ExecMethod HRESULT; `None` means the method succeeded
    /// without returning an out-parameters object (void-style providers such as PS_MMAgent Enable/Disable).
    fn exec_static(&self, class: &str, method: &str, args: &[(&str, bool)]) -> Result<Option<IWbemClassObject>, String> {
        let fail = |e: windows::core::Error| format!("{:?}", e.code());
        let class_name = BSTR::from(class);
        let mut class_object: Option<IWbemClassObject> = None;
        // SAFETY: the BSTR and out pointer are valid for the call; a null context is allowed.
        unsafe { self.svc.GetObject(&class_name, WBEM_GENERIC_FLAG_TYPE(0), None::<&IWbemContext>, Some(&mut class_object), None) }
            .map_err(fail)?;
        let class_object = class_object.ok_or_else(|| "Windows returned no class".to_owned())?;
        let method_name = wide(method);
        let (mut in_signature, mut out_signature): (Option<IWbemClassObject>, Option<IWbemClassObject>) = (None, None);
        // SAFETY: `method_name` is NUL-terminated; both out pointers are valid locals.
        unsafe { class_object.GetMethod(PCWSTR::from_raw(method_name.as_ptr()), 0, &mut in_signature, &mut out_signature) }
            .map_err(fail)?;
        let params = match in_signature {
            Some(signature) => {
                // SAFETY: plain COM calls on live objects; every name is NUL-terminated.
                let instance = unsafe { signature.SpawnInstance(0) }.map_err(fail)?;
                for (name, value) in args {
                    let name = wide(name);
                    // SAFETY: `name` is NUL-terminated and the VARIANT is a valid VT_BOOL.
                    unsafe { instance.Put(PCWSTR::from_raw(name.as_ptr()), 0, &VARIANT::from(*value), 0) }.map_err(fail)?;
                }
                Some(instance)
            }
            None => None,
        };
        let mut out: Option<IWbemClassObject> = None;
        // SAFETY: both BSTRs outlive the call; `params` and `out` are valid for it.
        unsafe {
            self.svc.ExecMethod(
                &class_name,
                &BSTR::from(method),
                WBEM_GENERIC_FLAG_TYPE(0),
                None::<&IWbemContext>,
                params.as_ref(),
                Some(&mut out),
                None,
            )
        }
        .map_err(fail)?;
        Ok(out)
    }
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// The method's `ReturnValue`. A void-style provider (such as PS_MMAgent) leaves it VT_NULL on success and
/// reports failures through the call's HRESULT, so null is 0; -1 when it holds something unreadable.
fn return_value(out: &IWbemClassObject) -> i32 {
    match read_prop(out, &wide("ReturnValue")) {
        Val::Int(i) => i32::try_from(i).unwrap_or(-1),
        Val::Null => 0,
        _ => -1,
    }
}
