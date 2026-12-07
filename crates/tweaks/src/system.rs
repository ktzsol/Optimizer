//! Facts about the machine, and the change notification sent after tweaks are written.

use core_types::DeviceManagement;

#[cfg(windows)]
pub fn os_build() -> u32 {
    use winreg::RegKey;
    use winreg::enums::{HKEY_LOCAL_MACHINE, KEY_READ, KEY_WOW64_64KEY};

    RegKey::predef(HKEY_LOCAL_MACHINE)
        .open_subkey_with_flags(r"SOFTWARE\Microsoft\Windows NT\CurrentVersion", KEY_READ | KEY_WOW64_64KEY)
        .ok()
        .and_then(|key| key.get_value::<String, _>("CurrentBuildNumber").ok())
        .and_then(|build| build.trim().parse().ok())
        .unwrap_or(0)
}

#[cfg(windows)]
pub fn device_management() -> DeviceManagement {
    DeviceManagement { domain_joined: domain_joined(), mdm_enrolled: mdm_enrolled() }
}

#[cfg(windows)]
fn domain_joined() -> bool {
    use windows::Win32::NetworkManagement::NetManagement::{
        NETSETUP_JOIN_STATUS, NetApiBufferFree, NetGetJoinInformation, NetSetupDomainName,
    };
    use windows::core::{PCWSTR, PWSTR};

    let mut name = PWSTR::null();
    let mut status = NETSETUP_JOIN_STATUS(0);
    // SAFETY: out-pointers are to locals; a returned buffer is freed exactly once below.
    unsafe {
        let result = NetGetJoinInformation(PCWSTR::null(), &mut name, &mut status);
        if !name.is_null() {
            let _ = NetApiBufferFree(Some(name.0.cast_const().cast()));
        }
        result == 0 && status == NetSetupDomainName
    }
}

#[cfg(windows)]
fn mdm_enrolled() -> bool {
    use windows::Win32::Management::MobileDeviceManagementRegistration::IsDeviceRegisteredWithManagement;
    use windows::core::BOOL;

    let mut registered = BOOL(0);
    // SAFETY: the out-pointer is to a local; the optional UPN buffer is omitted.
    let result = unsafe { IsDeviceRegisteredWithManagement(&mut registered, None) };
    result.is_ok() && registered.as_bool()
}

/// Tells running programs that settings changed. Best effort: every failure is ignored.
#[cfg(windows)]
pub fn broadcast_changes(policy: bool) {
    use windows::Win32::Foundation::{LPARAM, WPARAM};
    use windows::Win32::UI::Shell::{SHCNE_ASSOCCHANGED, SHCNF_IDLIST, SHChangeNotify};
    use windows::Win32::UI::WindowsAndMessaging::{
        HWND_BROADCAST, SMTO_ABORTIFHUNG, SMTO_NORMAL, SendMessageTimeoutW, WM_SETTINGCHANGE,
    };

    let policy_text: Vec<u16> = "Policy".encode_utf16().chain(std::iter::once(0)).collect();
    let theme_text: Vec<u16> = "ImmersiveColorSet".encode_utf16().chain(std::iter::once(0)).collect();
    // SAFETY: the strings outlive the synchronous broadcasts; all other arguments are plain values.
    unsafe {
        // Apps re-read the transparency and colour settings when they see this.
        let _ = SendMessageTimeoutW(
            HWND_BROADCAST,
            WM_SETTINGCHANGE,
            WPARAM(0),
            LPARAM(theme_text.as_ptr() as isize),
            SMTO_ABORTIFHUNG | SMTO_NORMAL,
            1000,
            None,
        );
        if policy {
            let _ = SendMessageTimeoutW(
                HWND_BROADCAST,
                WM_SETTINGCHANGE,
                WPARAM(0),
                LPARAM(policy_text.as_ptr() as isize),
                SMTO_ABORTIFHUNG | SMTO_NORMAL,
                1000,
                None,
            );
        }
        let _ = SendMessageTimeoutW(
            HWND_BROADCAST,
            WM_SETTINGCHANGE,
            WPARAM(0),
            LPARAM(0),
            SMTO_ABORTIFHUNG | SMTO_NORMAL,
            1000,
            None,
        );
        SHChangeNotify(SHCNE_ASSOCCHANGED, SHCNF_IDLIST, None, None);
    }
}

#[cfg(not(windows))]
pub fn os_build() -> u32 {
    0
}

#[cfg(not(windows))]
pub fn device_management() -> DeviceManagement {
    DeviceManagement::default()
}

#[cfg(not(windows))]
pub fn broadcast_changes(_policy: bool) {}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(windows)]
    #[test]
    fn this_machine_has_a_windows_10_or_later_build() {
        assert!(os_build() >= 10240, "build {}", os_build());
        // The result depends on the machine, so it is exercised but not asserted.
        let _ = device_management();
    }
}
