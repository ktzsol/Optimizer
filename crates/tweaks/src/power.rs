//! Power plans, power setting values and hibernation for the real backend.

use std::os::windows::process::CommandExt;
use std::process::Command;

use windows::Win32::Foundation::{
    ERROR_FILE_NOT_FOUND, ERROR_NO_MORE_ITEMS, ERROR_SUCCESS, HLOCAL, LocalFree, WIN32_ERROR,
};
use windows::Win32::System::Power::{
    ACCESS_SCHEME, GetPwrCapabilities, PowerDeleteScheme, PowerEnumerate, PowerGetActiveScheme, PowerReadACValueIndex,
    PowerReadACDefaultIndex, PowerReadDCDefaultIndex, PowerReadDCValueIndex, PowerSetActiveScheme, PowerWriteACValueIndex,
    PowerWriteDCValueIndex, SYSTEM_POWER_CAPABILITIES,
};
use windows::core::GUID;

use crate::model::{PLAN_BALANCED, PLAN_HIGH, PLAN_SAVER, PowerCurrent, PowerLine};

const CREATE_NO_WINDOW: u32 = 0x0800_0000;

fn win_err(code: u32) -> String {
    windows::core::Error::from(WIN32_ERROR(code).to_hresult()).message()
}

fn check(code: u32) -> Result<(), String> {
    if code == ERROR_SUCCESS.0 { Ok(()) } else { Err(win_err(code)) }
}

pub fn active_scheme() -> Result<u128, String> {
    let mut guid: *mut GUID = std::ptr::null_mut();
    // SAFETY: the out-pointer is to a local; on success Windows returns a LocalAlloc'd GUID that
    // is read once and freed exactly once.
    unsafe {
        check(PowerGetActiveScheme(None, &mut guid).0)?;
        if guid.is_null() {
            return Err("Windows returned no active power plan".to_owned());
        }
        let value = (*guid).to_u128();
        let _ = LocalFree(Some(HLOCAL(guid.cast())));
        Ok(value)
    }
}

/// Every installed power plan, in the order Windows lists them.
pub fn schemes() -> Result<Vec<u128>, String> {
    let mut found = Vec::new();
    for index in 0.. {
        let mut buf = [0u8; 16];
        let mut size = 16u32;
        // SAFETY: `buf` is 16 bytes, the size of the GUID this call writes, and `size` says so.
        let code = unsafe { PowerEnumerate(None, None, None, ACCESS_SCHEME, index, Some(buf.as_mut_ptr()), &mut size).0 };
        if code == ERROR_NO_MORE_ITEMS.0 {
            break;
        }
        check(code)?;
        // SAFETY: a GUID is plain data and `buf` holds 16 initialised bytes.
        let guid = unsafe { std::ptr::read_unaligned(buf.as_ptr().cast::<GUID>()) };
        found.push(guid.to_u128());
    }
    Ok(found)
}

pub fn scheme_exists(scheme: u128) -> Result<bool, String> {
    Ok(schemes()?.contains(&scheme))
}

pub fn set_active_scheme(scheme: u128) -> Result<(), String> {
    let guid = GUID::from_u128(scheme);
    // SAFETY: `guid` outlives the call.
    check(unsafe { PowerSetActiveScheme(None, Some(&guid)) }.0)
}

pub fn delete_scheme(scheme: u128) -> Result<(), String> {
    let guid = GUID::from_u128(scheme);
    // SAFETY: `guid` outlives the call.
    let code = unsafe { PowerDeleteScheme(None, &guid) }.0;
    if code == ERROR_FILE_NOT_FOUND.0 { Ok(()) } else { check(code) }
}

pub fn read_power(scheme: u128, subgroup: u128, setting: u128, line: PowerLine) -> Result<PowerCurrent, String> {
    let (scheme, subgroup, setting) = (GUID::from_u128(scheme), GUID::from_u128(subgroup), GUID::from_u128(setting));
    let mut value = 0u32;
    // SAFETY: the GUIDs and the out-pointer are to locals that outlive the call.
    let code = unsafe {
        match line {
            PowerLine::Ac => PowerReadACValueIndex(None, Some(&scheme), Some(&subgroup), Some(&setting), &mut value).0,
            PowerLine::Dc => PowerReadDCValueIndex(None, Some(&scheme), Some(&subgroup), Some(&setting), &mut value),
        }
    };
    if code == ERROR_FILE_NOT_FOUND.0 {
        return Ok(PowerCurrent::NotPresent);
    }
    check(code)?;
    Ok(PowerCurrent::Value(value))
}

/// No-subgroup GUID and the "power plan type" (personality) setting: its index per AC/DC line is
/// 0 = Power saver, 1 = High performance, 2 = Balanced (PowerSettings\245d8541-…\0..2 on Windows).
const NO_SUBGROUP: u128 = 0xfea3413e_7e05_4911_9a71_700331f1c294;
const PERSONALITY: u128 = 0x245d8541_3943_4422_b025_13a784f679b7;

/// Windows' default for the setting in `scheme`, taken from the scheme's plan type (personality) for `line`.
/// `Ok(None)`: the plan has no known type, or Windows has no default for that type.
pub fn read_power_default(scheme: u128, subgroup: u128, setting: u128, line: PowerLine) -> Result<Option<u32>, String> {
    let personality = match read_power(scheme, NO_SUBGROUP, PERSONALITY, line)? {
        PowerCurrent::NotPresent if [PLAN_SAVER, PLAN_HIGH, PLAN_BALANCED].contains(&scheme) => scheme,
        PowerCurrent::NotPresent => return Ok(None),
        PowerCurrent::Value(0) => PLAN_SAVER,
        PowerCurrent::Value(1) => PLAN_HIGH,
        PowerCurrent::Value(2) => PLAN_BALANCED,
        PowerCurrent::Value(_) => return Ok(None),
    };
    let (personality, subgroup, setting) = (GUID::from_u128(personality), GUID::from_u128(subgroup), GUID::from_u128(setting));
    let mut value = 0u32;
    // SAFETY: the GUIDs and the out-pointer are to locals that outlive the call.
    let code = unsafe {
        match line {
            PowerLine::Ac => PowerReadACDefaultIndex(None, &personality, Some(&subgroup), &setting, &mut value),
            PowerLine::Dc => PowerReadDCDefaultIndex(None, &personality, Some(&subgroup), &setting, &mut value),
        }
    };
    if code == ERROR_SUCCESS.0 {
        Ok(Some(value))
    } else if code == ERROR_FILE_NOT_FOUND.0 {
        Ok(None)
    } else {
        Err(win_err(code))
    }
}

pub fn write_power(scheme: u128, subgroup: u128, setting: u128, line: PowerLine, value: u32) -> Result<(), String> {
    let (scheme_guid, subgroup, setting) = (GUID::from_u128(scheme), GUID::from_u128(subgroup), GUID::from_u128(setting));
    // SAFETY: the GUIDs outlive the call.
    let code = unsafe {
        match line {
            PowerLine::Ac => PowerWriteACValueIndex(None, &scheme_guid, Some(&subgroup), Some(&setting), value).0,
            PowerLine::Dc => PowerWriteDCValueIndex(None, &scheme_guid, Some(&subgroup), Some(&setting), value),
        }
    };
    check(code)?;
    // A value written to the active plan only takes effect once the plan is applied again.
    if active_scheme()? == scheme {
        set_active_scheme(scheme)?;
    }
    Ok(())
}

pub fn read_hibernation() -> Result<bool, String> {
    let mut caps = SYSTEM_POWER_CAPABILITIES::default();
    // SAFETY: the out-pointer is to a local of the type the call fills.
    if unsafe { GetPwrCapabilities(&mut caps) } { Ok(caps.HiberFilePresent) } else { Err("Couldn't read the power capabilities".to_owned()) }
}

/// Runs the system's own powercfg (absolute path, never a PATH lookup).
pub fn write_hibernation(on: bool) -> Result<(), String> {
    let root = std::env::var_os("SystemRoot").unwrap_or_else(|| "C:\\Windows".into());
    let exe = std::path::Path::new(&root).join("System32").join("powercfg.exe");
    let out = Command::new(exe)
        .args(["/hibernate", if on { "on" } else { "off" }])
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .map_err(|e| format!("Couldn't run powercfg: {e}"))?;
    if !out.status.success() {
        let text = format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
        let text = text.trim();
        return Err(if text.is_empty() {
            format!("powercfg exited with code {}", out.status.code().unwrap_or(-1))
        } else {
            text.to_owned()
        });
    }
    if read_hibernation()? == on { Ok(()) } else { Err("Windows didn't change hibernation".to_owned()) }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{Hive, RegCurrent};

    const PCIE: u128 = 0x501a4d13_42af_4429_9fd1_a8218c268e20;
    const ASPM: u128 = 0xee12f906_d277_404b_b6da_e5fa1a576df5;
    const USB: u128 = 0x2a737441_1930_4402_8d77_b2bebba308a3;
    const USB_SUSPEND: u128 = 0x48e6b7a6_50f5_4782_a5d4_53bb8f07e226;

    fn guid_text(g: u128) -> String {
        let s = format!("{g:032x}");
        format!("{}-{}-{}-{}-{}", &s[..8], &s[8..12], &s[12..16], &s[16..20], &s[20..])
    }

    /// The default Windows keeps in the registry for a plan type, read independently of the API under test.
    fn registry_default(personality: u128, subgroup: u128, setting: u128, line: PowerLine) -> u32 {
        let path = format!(
            r"SYSTEM\CurrentControlSet\Control\Power\PowerSettings\{}\{}\DefaultPowerSchemeValues\{}",
            guid_text(subgroup),
            guid_text(setting),
            guid_text(personality)
        );
        let name = match line {
            PowerLine::Ac => "ACSettingIndex",
            PowerLine::Dc => "DCSettingIndex",
        };
        match crate::reg::read(Hive::Hklm, &path, name).unwrap() {
            RegCurrent::Dword(v) => v,
            other => panic!("unexpected registry value at {path} / {name}: {other:?}"),
        }
    }

    #[test]
    fn reads_each_plan_types_windows_default() {
        let cases = [(PLAN_BALANCED, PCIE, ASPM, PowerLine::Dc), (PLAN_BALANCED, PCIE, ASPM, PowerLine::Ac), (PLAN_BALANCED, USB, USB_SUSPEND, PowerLine::Ac)];
        for (scheme, sub, setting, line) in cases {
            let expected = registry_default(scheme, sub, setting, line);
            assert_eq!(read_power_default(scheme, sub, setting, line), Ok(Some(expected)), "{scheme:x} {line:?}");
            eprintln!("default {scheme:x} {sub:x} {setting:x} {line:?} = {expected}");
        }
        if schemes().unwrap().contains(&PLAN_HIGH) {
            let expected = registry_default(PLAN_HIGH, PCIE, ASPM, PowerLine::Ac);
            assert_eq!(read_power_default(PLAN_HIGH, PCIE, ASPM, PowerLine::Ac), Ok(Some(expected)));
            eprintln!("default high ASPM Ac = {expected}");
        }
        let r = read_power_default(0x1234, PCIE, ASPM, PowerLine::Ac);
        assert!(!matches!(r, Ok(Some(_))), "{r:?}");
    }
}
