//! "Automatically manage color for apps" (the DisplayConfig WCG state) on every eligible display.
//!
//! The advanced-color-info-2 and set-WCG-state requests aren't in the `windows` crate, so the
//! two packets are defined here.

use std::mem::size_of;

use windows::Win32::Devices::Display::{
    DISPLAYCONFIG_DEVICE_INFO_GET_TARGET_NAME, DISPLAYCONFIG_DEVICE_INFO_HEADER, DISPLAYCONFIG_DEVICE_INFO_TYPE,
    DISPLAYCONFIG_MODE_INFO, DISPLAYCONFIG_PATH_INFO, DISPLAYCONFIG_TARGET_DEVICE_NAME, DisplayConfigGetDeviceInfo, DisplayConfigSetDeviceInfo, GetDisplayConfigBufferSizes, QDC_ONLY_ACTIVE_PATHS, QUERY_DISPLAY_CONFIG_FLAGS, QueryDisplayConfig,
};
use windows::Win32::Foundation::{ERROR_INSUFFICIENT_BUFFER, ERROR_SUCCESS, LUID};

use crate::model::WcgCurrent;

const GET_ADVANCED_COLOR_INFO_2: DISPLAYCONFIG_DEVICE_INFO_TYPE = DISPLAYCONFIG_DEVICE_INFO_TYPE(15);
const SET_WCG_STATE: DISPLAYCONFIG_DEVICE_INFO_TYPE = DISPLAYCONFIG_DEVICE_INFO_TYPE(17);

const HDR_USER_ENABLED: u32 = 1 << 5;
const WCG_SUPPORTED: u32 = 1 << 6;
const WCG_USER_ENABLED: u32 = 1 << 7;
const MODE_HDR: i32 = 2;

#[repr(C)]
struct AdvancedColorInfo2 {
    header: DISPLAYCONFIG_DEVICE_INFO_HEADER,
    value: u32,
    color_encoding: i32,
    bits_per_color_channel: u32,
    active_color_mode: i32,
}

#[repr(C)]
struct SetWcgState {
    header: DISPLAYCONFIG_DEVICE_INFO_HEADER,
    /// Bit 0 = enableWcg.
    value: u32,
}

/// `Some(wide color user-enabled)` for a display that supports wide color and is neither in HDR
/// nor has HDR turned on; `None` for any other display, which is never touched.
pub(crate) fn eligible(bits: u32, active_mode: i32) -> Option<bool> {
    (bits & WCG_SUPPORTED != 0 && bits & HDR_USER_ENABLED == 0 && active_mode != MODE_HDR).then_some(bits & WCG_USER_ENABLED != 0)
}

struct Target {
    adapter: LUID,
    id: u32,
    enabled: bool,
    /// Stable across reboots and re-plugs: the monitor's device path (lower-case), else adapter + target id.
    key: String,
}

fn fallback_key(adapter: LUID, id: u32) -> String {
    format!("{:08x}{:08x}:{}", adapter.HighPart, adapter.LowPart, id)
}

pub(crate) fn target_key(adapter: LUID, id: u32) -> String {
    let mut name = DISPLAYCONFIG_TARGET_DEVICE_NAME {
        header: DISPLAYCONFIG_DEVICE_INFO_HEADER {
            r#type: DISPLAYCONFIG_DEVICE_INFO_GET_TARGET_NAME,
            size: size_of::<DISPLAYCONFIG_TARGET_DEVICE_NAME>() as u32,
            adapterId: adapter,
            id,
        },
        ..Default::default()
    };
    // SAFETY: `name` starts with a header whose size is the whole struct, and outlives the call.
    if unsafe { DisplayConfigGetDeviceInfo(&mut name.header) } != 0 {
        return fallback_key(adapter, id);
    }
    let path = &name.monitorDevicePath;
    let len = path.iter().position(|&c| c == 0).unwrap_or(path.len());
    let key = String::from_utf16_lossy(&path[..len]).to_lowercase();
    if key.is_empty() { fallback_key(adapter, id) } else { key }
}

pub(crate) fn active_paths(flags: QUERY_DISPLAY_CONFIG_FLAGS) -> Vec<DISPLAYCONFIG_PATH_INFO> {
    for _ in 0..2 {
        let (mut paths, mut modes) = (0u32, 0u32);
        // SAFETY: both counts are valid out pointers.
        if unsafe { GetDisplayConfigBufferSizes(flags, &mut paths, &mut modes) } != ERROR_SUCCESS {
            return Vec::new();
        }
        let mut path_buf = vec![DISPLAYCONFIG_PATH_INFO::default(); paths as usize];
        let mut mode_buf = vec![DISPLAYCONFIG_MODE_INFO::default(); modes as usize];
        // SAFETY: the buffers hold exactly the element counts passed in.
        let rc = unsafe {
            QueryDisplayConfig(flags, &mut paths, path_buf.as_mut_ptr(), &mut modes, mode_buf.as_mut_ptr(), None)
        };
        if rc == ERROR_SUCCESS {
            path_buf.truncate(paths as usize);
            return path_buf;
        }
        if rc != ERROR_INSUFFICIENT_BUFFER {
            break;
        }
    }
    Vec::new()
}

/// Every active, deduplicated display target that is eligible, with its current state.
fn eligible_targets() -> Vec<Target> {
    let mut out: Vec<Target> = Vec::new();
    for path in active_paths(QDC_ONLY_ACTIVE_PATHS) {
        let (adapter, id) = (path.targetInfo.adapterId, path.targetInfo.id);
        if out.iter().any(|t| t.adapter.LowPart == adapter.LowPart && t.adapter.HighPart == adapter.HighPart && t.id == id) {
            continue;
        }
        let mut info = AdvancedColorInfo2 {
            header: DISPLAYCONFIG_DEVICE_INFO_HEADER {
                r#type: GET_ADVANCED_COLOR_INFO_2,
                size: size_of::<AdvancedColorInfo2>() as u32,
                adapterId: adapter,
                id,
            },
            value: 0,
            color_encoding: 0,
            bits_per_color_channel: 0,
            active_color_mode: 0,
        };
        // SAFETY: `info` starts with a header whose size is the whole struct, and outlives the call.
        if unsafe { DisplayConfigGetDeviceInfo(&mut info.header) } != 0 {
            continue;
        }
        if let Some(enabled) = eligible(info.value, info.active_color_mode) {
            out.push(Target { adapter, id, enabled, key: target_key(adapter, id) });
        }
    }
    out
}

/// The overall state of the eligible displays, given each one's `(key, enabled)`.
fn summarize_wcg(targets: &[(String, bool)]) -> WcgCurrent {
    if targets.is_empty() {
        WcgCurrent::NoDisplay
    } else if targets.iter().all(|t| t.1) {
        WcgCurrent::On
    } else if targets.iter().all(|t| !t.1) {
        WcgCurrent::Off
    } else {
        let mut keys: Vec<String> = targets.iter().filter(|t| t.1).map(|t| t.0.clone()).collect();
        keys.sort();
        keys.dedup();
        WcgCurrent::Mixed(keys)
    }
}

pub(crate) fn read_wcg() -> WcgCurrent {
    let targets: Vec<(String, bool)> = eligible_targets().into_iter().map(|t| (t.key, t.enabled)).collect();
    summarize_wcg(&targets)
}

fn send_wcg(t: &Target, enable: bool) -> Result<(), String> {
    let packet = SetWcgState {
        header: DISPLAYCONFIG_DEVICE_INFO_HEADER {
            r#type: SET_WCG_STATE,
            size: size_of::<SetWcgState>() as u32,
            adapterId: t.adapter,
            id: t.id,
        },
        value: u32::from(enable),
    };
    // SAFETY: `packet` starts with a header whose size is the whole struct, and outlives the call.
    let rc = unsafe { DisplayConfigSetDeviceInfo(&packet.header) };
    if rc != 0 { Err(format!("display {}: Win32 error {rc}", t.id)) } else { Ok(()) }
}

pub(crate) fn write_wcg(enable: bool) -> Result<(), String> {
    let failures: Vec<String> =
        eligible_targets().iter().filter(|t| t.enabled != enable).filter_map(|t| send_wcg(t, enable).err()).collect();
    if failures.is_empty() { Ok(()) } else { Err(failures.join("; ")) }
}

/// Turns on the eligible displays whose key is in `on_keys` and off every other eligible display.
/// Keys that match no connected display are ignored.
pub(crate) fn write_wcg_displays(on_keys: &[String]) -> Result<(), String> {
    let failures: Vec<String> = eligible_targets()
        .iter()
        .filter_map(|t| {
            let wanted = on_keys.iter().any(|k| k.eq_ignore_ascii_case(&t.key));
            (t.enabled != wanted).then(|| send_wcg(t, wanted).err()).flatten()
        })
        .collect();
    if failures.is_empty() { Ok(()) } else { Err(failures.join("; ")) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn eligibility_follows_the_color_bits() {
        assert_eq!(eligible(WCG_SUPPORTED | WCG_USER_ENABLED, 0), Some(true));
        assert_eq!(eligible(WCG_SUPPORTED | WCG_USER_ENABLED, 1), Some(true));
        assert_eq!(eligible(WCG_SUPPORTED, 0), Some(false));
        assert_eq!(eligible(WCG_USER_ENABLED, 0), None, "wide color not supported");
        assert_eq!(eligible(WCG_SUPPORTED | HDR_USER_ENABLED, 0), None, "HDR turned on");
        assert_eq!(eligible(WCG_SUPPORTED | WCG_USER_ENABLED, MODE_HDR), None, "active in HDR");
    }

    #[test]
    fn summarize_covers_every_state() {
        let t = |k: &str, on: bool| (k.to_owned(), on);
        assert_eq!(summarize_wcg(&[]), WcgCurrent::NoDisplay);
        assert_eq!(summarize_wcg(&[t("a", true), t("b", true)]), WcgCurrent::On);
        assert_eq!(summarize_wcg(&[t("a", false), t("b", false)]), WcgCurrent::Off);
        assert_eq!(
            summarize_wcg(&[t("c", true), t("a", true), t("c", true), t("b", false)]),
            WcgCurrent::Mixed(vec!["a".to_owned(), "c".to_owned()])
        );
    }

    #[test]
    #[ignore = "reads the real displays of this PC (read-only)"]
    fn real_wcg_read() {
        eprintln!("wcg = {:?}", read_wcg());
    }
}
