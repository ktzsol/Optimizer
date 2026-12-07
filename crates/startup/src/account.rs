//! Detects "over-the-shoulder" elevation, where an administrator account other than the
//! signed-in user approved the UAC prompt, and resolves account SIDs.
//!
//! In that case `HKCU` and the per-user Startup folder belong to the *administrator*, not
//! the person using the PC, so editing user-scope entries would change the wrong account.

use windows::Win32::Foundation::{CloseHandle, HANDLE, HLOCAL, LocalFree};
use windows::Win32::Security::Authorization::ConvertStringSidToSidW;
use windows::Win32::Security::{
    EqualSid, GetLengthSid, GetTokenInformation, LookupAccountNameW, PSID, SID_NAME_USE, TOKEN_QUERY, TOKEN_USER,
    TokenUser,
};
use windows::Win32::System::RemoteDesktop::{
    ProcessIdToSessionId, WTS_CURRENT_SERVER_HANDLE, WTS_INFO_CLASS, WTSDomainName, WTSFreeMemory,
    WTSQuerySessionInformationW, WTSUserName,
};
use windows::Win32::System::Threading::{GetCurrentProcess, GetCurrentProcessId, OpenProcessToken};
use windows::core::{PCWSTR, PWSTR};

/// A security identifier copied out of the OS (self-contained bytes).
pub type SidBytes = Vec<u8>;

/// One WTS string for this process's session, if it can be determined.
fn session_string(class: WTS_INFO_CLASS) -> Option<String> {
    // SAFETY: out-pointers are to locals; the WTS buffer is freed exactly once below.
    unsafe {
        let mut session = 0u32;
        ProcessIdToSessionId(GetCurrentProcessId(), &mut session).ok()?;

        let mut buffer = PWSTR::null();
        let mut bytes = 0u32;
        WTSQuerySessionInformationW(Some(WTS_CURRENT_SERVER_HANDLE), session, class, &mut buffer, &mut bytes).ok()?;
        let name = (!buffer.is_null()).then(|| buffer.to_string().ok()).flatten();
        WTSFreeMemory(buffer.0.cast());
        name.filter(|n| !n.is_empty())
    }
}

/// Name of the user signed in to this process's session, if it can be determined.
fn session_user() -> Option<String> {
    session_string(WTSUserName)
}

/// Copies the SID `psid` points at.
///
/// # Safety
/// `psid` must point at a valid SID.
unsafe fn copy_sid(psid: PSID) -> SidBytes {
    // SAFETY: per the contract, the SID is valid for `GetLengthSid` bytes.
    unsafe {
        let len = GetLengthSid(psid) as usize;
        std::slice::from_raw_parts(psid.0.cast::<u8>(), len).to_vec()
    }
}

/// The SID of the account this process runs as.
pub fn current_user_sid() -> Option<SidBytes> {
    // SAFETY: out-pointers are to locals; the token handle is closed once; the buffer is
    // u64-aligned and sized by the first call.
    unsafe {
        let mut token = HANDLE::default();
        OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token).ok()?;
        let mut needed = 0u32;
        let _ = GetTokenInformation(token, TokenUser, None, 0, &mut needed);
        let mut buffer = vec![0u64; (needed as usize).div_ceil(8).max(1)];
        let size = u32::try_from(buffer.len() * 8).unwrap_or(u32::MAX);
        let queried = GetTokenInformation(token, TokenUser, Some(buffer.as_mut_ptr().cast()), size, &mut needed);
        let _ = CloseHandle(token);
        queried.ok()?;
        let user = &*buffer.as_ptr().cast::<TOKEN_USER>();
        Some(copy_sid(user.User.Sid))
    }
}

/// Resolves an account to its SID. Accepts `DOMAIN\name`, a bare name, or a SID string (`S-1-...`).
pub fn sid_of_account(account: &str) -> Option<SidBytes> {
    let account = account.trim();
    if account.is_empty() {
        return None;
    }
    let wide: Vec<u16> = account.encode_utf16().chain([0]).collect();
    // SAFETY: `wide` is NUL-terminated; buffers are sized by the first call and outlive the second.
    unsafe {
        if account.get(..4).is_some_and(|p| p.eq_ignore_ascii_case("S-1-")) {
            let mut psid = PSID::default();
            ConvertStringSidToSidW(PCWSTR(wide.as_ptr()), &mut psid).ok()?;
            let sid = copy_sid(psid);
            let _ = LocalFree(Some(HLOCAL(psid.0)));
            return Some(sid);
        }
        let (mut sid_len, mut dom_len) = (0u32, 0u32);
        let mut kind = SID_NAME_USE::default();
        let _ = LookupAccountNameW(
            PCWSTR::null(),
            PCWSTR(wide.as_ptr()),
            None,
            &mut sid_len,
            None,
            &mut dom_len,
            &mut kind,
        );
        if sid_len == 0 {
            return None;
        }
        let mut sid = vec![0u8; sid_len as usize];
        let mut domain = vec![0u16; dom_len.max(1) as usize];
        LookupAccountNameW(
            PCWSTR::null(),
            PCWSTR(wide.as_ptr()),
            Some(PSID(sid.as_mut_ptr().cast())),
            &mut sid_len,
            Some(PWSTR(domain.as_mut_ptr())),
            &mut dom_len,
            &mut kind,
        )
        .ok()?;
        sid.truncate(sid_len as usize);
        Some(sid)
    }
}

/// True when two SIDs are the same account.
pub fn sids_equal(a: &[u8], b: &[u8]) -> bool {
    if a.is_empty() || b.is_empty() {
        return false;
    }
    // SAFETY: both slices are complete SIDs copied from the OS by this module.
    unsafe { EqualSid(PSID(a.as_ptr().cast_mut().cast()), PSID(b.as_ptr().cast_mut().cast())).is_ok() }
}

/// True when this process runs as a different account than the signed-in user.
///
/// Compares SIDs (the session user resolved through `DOMAIN\user`) so display-name quirks can't
/// matter; falls back to comparing names when a SID can't be obtained, and to `false` when even
/// the names are unknown (we can't tell, so we don't block).
pub fn elevated_as_different_account() -> bool {
    let Some(user) = session_user() else { return false };
    let qualified = match session_string(WTSDomainName) {
        Some(domain) => format!("{domain}\\{user}"),
        None => user.clone(),
    };
    if let (Some(session_sid), Some(process_sid)) = (sid_of_account(&qualified), current_user_sid()) {
        return !sids_equal(&session_sid, &process_sid);
    }
    match std::env::var("USERNAME").ok() {
        Some(process) => !user.eq_ignore_ascii_case(&process),
        None => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn this_session_is_not_a_different_account() {
        // Tests run as the signed-in user in their own session.
        let user = session_user();
        assert!(user.is_some(), "session user should be resolvable");
        assert!(!elevated_as_different_account());
    }

    #[test]
    fn process_sid_resolves_and_matches_itself() {
        let me = current_user_sid().expect("token user");
        assert!(sids_equal(&me, &me.clone()));
        // The well-known SYSTEM SID string resolves and differs from this (non-SYSTEM) user.
        let system = sid_of_account("S-1-5-18").expect("system sid");
        assert!(!sids_equal(&me, &system));
        // Resolving this session's account by name gives the process SID.
        let user = session_user().unwrap();
        let qualified = format!("{}\\{user}", session_string(WTSDomainName).unwrap_or_default());
        let by_name = sid_of_account(&qualified).or_else(|| sid_of_account(&user)).expect("account lookup");
        assert!(sids_equal(&me, &by_name));
    }
}
