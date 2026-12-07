//! Windows user rights (LSA account rights) held directly by the account running the app.

use windows::Win32::Foundation::{ERROR_FILE_NOT_FOUND, NTSTATUS, WIN32_ERROR};
use windows::Win32::Security::Authentication::Identity::{
    LSA_HANDLE, LSA_OBJECT_ATTRIBUTES, LSA_UNICODE_STRING, LsaAddAccountRights, LsaClose, LsaEnumerateAccountRights,
    LsaFreeMemory, LsaNtStatusToWinError, LsaOpenPolicy, LsaRemoveAccountRights, POLICY_CREATE_ACCOUNT,
    POLICY_LOOKUP_NAMES,
};
use windows::Win32::Security::PSID;
use windows::core::PWSTR;

const STATUS_ACCESS_DENIED: i32 = 0xC000_0022_u32 as i32;
const STATUS_OBJECT_NAME_NOT_FOUND: i32 = 0xC000_0034_u32 as i32;
/// LSA limits a user right name to this many UTF-16 units.
const MAX_RIGHT_UNITS: usize = 32767;

fn win_err(action: &str, status: NTSTATUS) -> String {
    // SAFETY: plain value conversion, no pointers.
    let code = unsafe { LsaNtStatusToWinError(status) };
    format!("Couldn't {action}: {}", windows::core::Error::from(WIN32_ERROR(code).to_hresult()).message())
}

fn is_not_found(status: NTSTATUS) -> bool {
    // SAFETY: plain value conversion, no pointers.
    status.0 == STATUS_OBJECT_NAME_NOT_FOUND || unsafe { LsaNtStatusToWinError(status) } == ERROR_FILE_NOT_FOUND.0
}

/// An open LSA policy handle, closed on drop.
struct Policy(LSA_HANDLE);

impl Policy {
    fn open(access: u32) -> Result<Policy, NTSTATUS> {
        let mut handle = LSA_HANDLE::default();
        let attributes = LSA_OBJECT_ATTRIBUTES::default();
        // SAFETY: `attributes` is zero-initialised as LSA requires and, with the out-pointer, outlives the call.
        let status = unsafe { LsaOpenPolicy(None, &attributes, access, &mut handle) };
        if status.0 == 0 { Ok(Policy(handle)) } else { Err(status) }
    }
}

impl Drop for Policy {
    fn drop(&mut self) {
        // SAFETY: the handle came from a successful `LsaOpenPolicy` and is closed exactly once.
        let _ = unsafe { LsaClose(self.0) };
    }
}

/// Frees an array LSA allocated, on every exit path.
struct LsaMemory(*mut LSA_UNICODE_STRING);

impl Drop for LsaMemory {
    fn drop(&mut self) {
        // SAFETY: the pointer was returned by LSA and is freed exactly once.
        let _ = unsafe { LsaFreeMemory(Some(self.0.cast_const().cast())) };
    }
}

/// `w` is the UTF-16 name without a NUL; the caller keeps it alive while the result is used.
fn lsa_string(w: &mut [u16]) -> LSA_UNICODE_STRING {
    let bytes = u16::try_from(w.len() * 2).unwrap_or(u16::MAX);
    LSA_UNICODE_STRING { Length: bytes, MaximumLength: bytes, Buffer: PWSTR(w.as_mut_ptr()) }
}

fn wide_name(right: &str) -> Result<Vec<u16>, String> {
    let w: Vec<u16> = right.encode_utf16().collect();
    if w.is_empty() || w.len() > MAX_RIGHT_UNITS {
        return Err("That user right name isn't valid.".to_owned());
    }
    Ok(w)
}

fn ascii_lower(unit: u16) -> u16 {
    if (u16::from(b'A')..=u16::from(b'Z')).contains(&unit) { unit + 32 } else { unit }
}

fn account_sid() -> Result<Vec<u8>, String> {
    startup::account::current_user_sid().ok_or_else(|| "Couldn't read the current account's SID.".to_owned())
}

/// `Ok(Some(held))`; `Ok(None)` when LSA denies the read (not elevated).
pub fn read(right: &str) -> Result<Option<bool>, String> {
    let name = wide_name(right)?;
    let mut sid = account_sid()?;
    let policy = match Policy::open(POLICY_LOOKUP_NAMES as u32) {
        Ok(p) => p,
        Err(s) if s.0 == STATUS_ACCESS_DENIED => return Ok(None),
        Err(s) => return Err(win_err("open the local security policy", s)),
    };
    let mut rights: *mut LSA_UNICODE_STRING = std::ptr::null_mut();
    let mut count = 0u32;
    // SAFETY: `sid` outlives the call; the out-pointers are to locals.
    let status = unsafe { LsaEnumerateAccountRights(policy.0, PSID(sid.as_mut_ptr().cast()), &mut rights, &mut count) };
    if status.0 == STATUS_ACCESS_DENIED {
        return Ok(None);
    }
    if is_not_found(status) {
        return Ok(Some(false));
    }
    if status.0 != 0 {
        return Err(win_err("read the account's user rights", status));
    }
    let _free = LsaMemory(rights);
    if rights.is_null() {
        return Ok(Some(false));
    }
    // SAFETY: on success LSA returned `count` entries at `rights`, valid until `_free` drops.
    let entries = unsafe { std::slice::from_raw_parts(rights.cast_const(), count as usize) };
    let found = entries.iter().any(|e| {
        if e.Buffer.is_null() {
            return false;
        }
        let units = usize::from(e.Length) / 2;
        // SAFETY: LSA guarantees `Buffer` holds `Length` bytes of UTF-16.
        let slice = unsafe { std::slice::from_raw_parts(e.Buffer.0.cast_const(), units) };
        slice.len() == name.len()
            && slice.iter().zip(&name).all(|(a, b)| ascii_lower(*a) == ascii_lower(*b))
    });
    Ok(Some(found))
}

pub fn write(right: &str, on: bool) -> Result<(), String> {
    let mut name = wide_name(right)?;
    let mut sid = account_sid()?;
    {
        let policy = Policy::open((POLICY_LOOKUP_NAMES | POLICY_CREATE_ACCOUNT) as u32)
            .map_err(|s| win_err("open the local security policy", s))?;
        let s = lsa_string(&mut name);
        let psid = PSID(sid.as_mut_ptr().cast());
        // SAFETY: `sid` and `name` (behind `s`) outlive the call.
        let status = unsafe {
            if on {
                LsaAddAccountRights(policy.0, psid, &[s])
            } else {
                LsaRemoveAccountRights(policy.0, psid, false, Some(&[s]))
            }
        };
        if status.0 != 0 && !(!on && is_not_found(status)) {
            return Err(win_err(if on { "grant the user right" } else { "remove the user right" }, status));
        }
    }
    if read(right)? == Some(on) { Ok(()) } else { Err("The user right didn't change.".to_owned()) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn read_works_or_reports_unknown() {
        let r = read("SeLockMemoryPrivilege");
        eprintln!("{r:?}");
        assert!(r.is_ok());
    }
}
