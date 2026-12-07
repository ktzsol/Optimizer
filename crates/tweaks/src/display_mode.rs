//! "Highest refresh rate" for every eligible external monitor.
//!
//! The pure helpers pick the rate and decide eligibility and are tested everywhere; the Windows part reads the
//! display configuration and changes the rate through `ChangeDisplaySettingsExW` (the current mode of each
//! monitor with only `dmDisplayFrequency` replaced, so resolution, depth, orientation, position and scaling stay).
#![cfg_attr(not(windows), allow(dead_code))]

/// One display mode of a monitor, as far as the rate choice needs it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ModeKey {
    pub width: u32,
    pub height: u32,
    pub bpp: u32,
    pub hz: u32,
    /// `Some` only when the mode reports `DM_DISPLAYORIENTATION`.
    pub orientation: Option<u32>,
    /// `Some` only when the mode reports `DM_DISPLAYFIXEDOUTPUT`.
    pub fixed_output: Option<u32>,
    pub interlaced: bool,
}

/// Not in windows-rs 0.62: the path uses Windows' "Dynamic" refresh rate, which GDI can't restore.
#[cfg(windows)]
const DISPLAYCONFIG_PATH_BOOST_REFRESH_RATE: u32 = 0x10;

/// Whether `m` could be a mode of the same monitor state as `current` (an unknown side never excludes).
fn same_shape(current: &ModeKey, m: &ModeKey) -> bool {
    m.width == current.width
        && m.height == current.height
        && m.bpp == current.bpp
        && !m.interlaced
        && m.hz > 1
        && match (current.orientation, m.orientation) {
            (Some(a), Some(b)) => a == b,
            _ => true,
        }
        && match (current.fixed_output, m.fixed_output) {
            (Some(a), Some(b)) => a == b,
            _ => true,
        }
}

/// Highest hz among `modes` matching `current` on width/height/bpp, non-interlaced, hz > 1;
/// orientation (and fixed output) are compared only when both sides are known.
pub(crate) fn best_hz(current: &ModeKey, modes: &[ModeKey]) -> Option<u32> {
    modes.iter().filter(|m| same_shape(current, m)).map(|m| m.hz).max()
}

/// The listed rate to use for a wanted rate: an exact match first, else the closest listed rate within 1 Hz.
pub(crate) fn listed_hz(current: &ModeKey, modes: &[ModeKey], want: u32) -> Option<u32> {
    let listed = modes.iter().filter(|m| same_shape(current, m)).map(|m| m.hz);
    if listed.clone().any(|h| h == want) {
        return Some(want);
    }
    listed.filter(|h| h.abs_diff(want) <= 1).min_by_key(|h| (h.abs_diff(want), *h))
}

/// An external physical monitor: HD15 (0), DVI (4), HDMI (5), DisplayPort external (10), UDI external (12),
/// DisplayPort over USB tunnel (18). Everything else (internal panels, LVDS, eDP, Miracast, indirect, unknown) is not.
pub(crate) fn external_output(tech: i32) -> bool {
    matches!(tech, 0 | 4 | 5 | 10 | 12 | 18)
}

#[cfg(windows)]
mod sys {
    use std::mem::size_of;

    use windows::Win32::Devices::Display::{
        DISPLAYCONFIG_DEVICE_INFO_GET_SOURCE_NAME, DISPLAYCONFIG_DEVICE_INFO_GET_TARGET_NAME, DISPLAYCONFIG_DEVICE_INFO_HEADER,
        DISPLAYCONFIG_SOURCE_DEVICE_NAME, DISPLAYCONFIG_TARGET_DEVICE_NAME, DisplayConfigGetDeviceInfo, QDC_ONLY_ACTIVE_PATHS,
        QDC_VIRTUAL_REFRESH_RATE_AWARE,
    };
    use windows::Win32::Foundation::LUID;
    use windows::Win32::Graphics::Gdi::{
        CDS_NORESET, CDS_TEST, CDS_TYPE, CDS_UPDATEREGISTRY, ChangeDisplaySettingsExW, DEVMODEW, DISP_CHANGE_SUCCESSFUL, DM_DISPLAYFIXEDOUTPUT,
        DM_DISPLAYFREQUENCY, DM_DISPLAYORIENTATION, DM_INTERLACED, ENUM_CURRENT_SETTINGS, ENUM_DISPLAY_SETTINGS_FLAGS, ENUM_DISPLAY_SETTINGS_MODE,
        ENUM_REGISTRY_SETTINGS, EnumDisplaySettingsExW,
    };
    use windows::Win32::UI::WindowsAndMessaging::{GetSystemMetrics, SM_REMOTESESSION};
    use windows::core::PCWSTR;

    use super::{DISPLAYCONFIG_PATH_BOOST_REFRESH_RATE, ModeKey, best_hz, external_output, listed_hz};
    use crate::display::{active_paths, target_key};
    use crate::model::{DisplayMode, DisplaySaved, hz_match, same_monitor};

    /// Most mode indexes walked per monitor.
    const MAX_MODES: u32 = 4096;

    /// An eligible monitor with what the writes need.
    struct Found {
        /// The GDI device name (`\\.\DISPLAYn`), null-terminated.
        gdi: Vec<u16>,
        info: DisplayMode,
        /// Its current DEVMODE: position, orientation and scaling travel with it.
        dm: DEVMODEW,
        cur: ModeKey,
        modes: Vec<ModeKey>,
    }

    fn text(buf: &[u16]) -> String {
        let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
        String::from_utf16_lossy(&buf[..len])
    }

    fn mode_key(dm: &DEVMODEW) -> ModeKey {
        // SAFETY: every variant of these unions is plain integers, and the struct was filled by the driver or zeroed.
        let (orientation, fixed, flags) =
            unsafe { (dm.Anonymous1.Anonymous2.dmDisplayOrientation.0, dm.Anonymous1.Anonymous2.dmDisplayFixedOutput.0, dm.Anonymous2.dmDisplayFlags) };
        ModeKey {
            width: dm.dmPelsWidth,
            height: dm.dmPelsHeight,
            bpp: dm.dmBitsPerPel,
            hz: dm.dmDisplayFrequency,
            orientation: (dm.dmFields.0 & DM_DISPLAYORIENTATION.0 != 0).then_some(orientation),
            fixed_output: (dm.dmFields.0 & DM_DISPLAYFIXEDOUTPUT.0 != 0).then_some(fixed),
            interlaced: flags & DM_INTERLACED.0 != 0,
        }
    }

    fn enum_settings(gdi: &[u16], index: ENUM_DISPLAY_SETTINGS_MODE) -> Option<DEVMODEW> {
        let mut dm = DEVMODEW { dmSize: size_of::<DEVMODEW>() as u16, ..Default::default() };
        // SAFETY: `gdi` is null-terminated and `dm` has dmSize set; both outlive the call.
        let ok = unsafe { EnumDisplaySettingsExW(PCWSTR(gdi.as_ptr()), index, &mut dm, ENUM_DISPLAY_SETTINGS_FLAGS(0)) };
        ok.as_bool().then_some(dm)
    }

    fn source_gdi_name(adapter: LUID, id: u32) -> Option<Vec<u16>> {
        let mut name = DISPLAYCONFIG_SOURCE_DEVICE_NAME {
            header: DISPLAYCONFIG_DEVICE_INFO_HEADER {
                r#type: DISPLAYCONFIG_DEVICE_INFO_GET_SOURCE_NAME,
                size: size_of::<DISPLAYCONFIG_SOURCE_DEVICE_NAME>() as u32,
                adapterId: adapter,
                id,
            },
            ..Default::default()
        };
        // SAFETY: `name` starts with a header whose size is the whole struct, and outlives the call.
        if unsafe { DisplayConfigGetDeviceInfo(&mut name.header) } != 0 {
            return None;
        }
        let mut gdi: Vec<u16> = name.viewGdiDeviceName.iter().copied().take_while(|&c| c != 0).collect();
        if gdi.is_empty() {
            return None;
        }
        gdi.push(0);
        Some(gdi)
    }

    /// `(technology, friendly name)` of a target.
    fn target_info(adapter: LUID, id: u32) -> Option<(i32, String)> {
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
            return None;
        }
        Some((name.outputTechnology.0, text(&name.monitorFriendlyDeviceName)))
    }

    fn same_luid(a: LUID, b: LUID) -> bool {
        a.LowPart == b.LowPart && a.HighPart == b.HighPart
    }

    /// Every eligible external monitor, sorted by key. A monitor that can't be read is skipped.
    fn find() -> Vec<Found> {
        // SAFETY: no arguments besides the metric index.
        if unsafe { GetSystemMetrics(SM_REMOTESESSION) } != 0 {
            return Vec::new();
        }
        // The refresh-rate-aware flag is Windows 11 only; without it Windows 10 has no Dynamic refresh to detect.
        let mut paths = active_paths(QDC_ONLY_ACTIVE_PATHS | QDC_VIRTUAL_REFRESH_RATE_AWARE);
        if paths.is_empty() {
            paths = active_paths(QDC_ONLY_ACTIVE_PATHS);
        }
        let on_source = |p: &windows::Win32::Devices::Display::DISPLAYCONFIG_PATH_INFO| {
            paths.iter().filter(|o| same_luid(o.sourceInfo.adapterId, p.sourceInfo.adapterId) && o.sourceInfo.id == p.sourceInfo.id).count()
        };
        let mut out: Vec<Found> = Vec::new();
        for path in &paths {
            // A source with several targets is mirrored or cloned.
            if on_source(path) != 1 || path.flags & DISPLAYCONFIG_PATH_BOOST_REFRESH_RATE != 0 {
                continue;
            }
            let (adapter, id) = (path.targetInfo.adapterId, path.targetInfo.id);
            let Some((tech, friendly)) = target_info(adapter, id) else { continue };
            if !external_output(tech) {
                continue;
            }
            let Some(gdi) = source_gdi_name(path.sourceInfo.adapterId, path.sourceInfo.id) else { continue };
            if out.iter().any(|f| f.gdi == gdi) {
                continue;
            }
            let Some(dm) = enum_settings(&gdi, ENUM_CURRENT_SETTINGS) else { continue };
            let cur = mode_key(&dm);
            if cur.hz <= 1 {
                continue;
            }
            let modes: Vec<ModeKey> = (0..MAX_MODES).map_while(|i| enum_settings(&gdi, ENUM_DISPLAY_SETTINGS_MODE(i))).map(|m| mode_key(&m)).collect();
            let Some(best) = best_hz(&cur, &modes) else { continue };
            let gdi_name = text(&gdi);
            let name = if friendly.is_empty() { gdi_name } else { friendly };
            let info = DisplayMode {
                key: target_key(adapter, id),
                name,
                width: cur.width,
                height: cur.height,
                bpp: cur.bpp,
                hz: cur.hz,
                // A custom mode above every listed rate is never "upgraded" downward.
                max_hz: best.max(cur.hz),
            };
            out.push(Found { gdi, info, dm, cur, modes });
        }
        out.sort_by(|a, b| a.info.key.cmp(&b.info.key));
        out
    }

    pub(crate) fn read() -> Result<Vec<DisplayMode>, String> {
        Ok(find().into_iter().map(|f| f.info).collect())
    }

    /// Tests, then changes the rate for one monitor. `persist`: stores it in the registry without applying (the
    /// caller applies once afterwards); otherwise applies it dynamically, not stored. `Err` = "<name>: <code>".
    fn stage(f: &Found, hz: u32, persist: bool) -> Result<(), String> {
        let mut dm = f.dm;
        dm.dmDisplayFrequency = hz;
        dm.dmFields |= DM_DISPLAYFREQUENCY;
        let flags: &[_] = if persist { &[CDS_TEST, CDS_UPDATEREGISTRY | CDS_NORESET] } else { &[CDS_TEST, CDS_TYPE(0)] };
        for &flags in flags {
            // SAFETY: `gdi` is null-terminated and `dm` is a complete DEVMODE; both outlive the call.
            let rc = unsafe { ChangeDisplaySettingsExW(PCWSTR(f.gdi.as_ptr()), Some(&dm), None, flags, None) };
            if rc != DISP_CHANGE_SUCCESSFUL {
                return Err(format!("{}: {}", f.info.name, rc.0));
            }
        }
        Ok(())
    }

    /// Changes every `(monitor, rate)` pair. `persist`: stores them all, then applies them together.
    fn apply(wanted: Vec<(&Found, u32)>, mut errors: Vec<String>, persist: bool) -> Result<(), String> {
        let mut staged = false;
        for (f, hz) in wanted {
            match stage(f, hz, persist) {
                Ok(()) => staged = true,
                Err(e) => errors.push(e),
            }
        }
        if staged && persist {
            // SAFETY: the null device and mode apply the settings stored above to every display.
            let rc = unsafe { ChangeDisplaySettingsExW(PCWSTR::null(), None, None, CDS_TYPE(0), None) };
            if rc != DISP_CHANGE_SUCCESSFUL {
                errors.push(format!("applying the refresh rate: {}", rc.0));
            }
        }
        if errors.is_empty() { Ok(()) } else { Err(errors.join("; ")) }
    }

    /// Applies the highest rate dynamically; the registry keeps the old rate until `persist`.
    pub(crate) fn write_max() -> Result<(), String> {
        let found = find();
        let wanted = found.iter().filter(|f| f.info.hz + 1 < f.info.max_hz).map(|f| (f, f.info.max_hz)).collect();
        apply(wanted, Vec::new(), false)
    }

    /// Writes the current mode of every monitor whose current rate differs from its registry rate to the registry.
    pub(crate) fn persist() -> Result<(), String> {
        let found = find();
        let wanted = found
            .iter()
            .filter(|f| enum_settings(&f.gdi, ENUM_REGISTRY_SETTINGS).is_some_and(|r| !hz_match(r.dmDisplayFrequency, f.info.hz)))
            .map(|f| (f, f.info.hz))
            .collect();
        apply(wanted, Vec::new(), true)
    }

    /// Returns every monitor whose current rate differs from its registry rate to the registry mode.
    pub(crate) fn reset_to_registry() -> Result<(), String> {
        let mut errors = Vec::new();
        for f in find() {
            let Some(reg) = enum_settings(&f.gdi, ENUM_REGISTRY_SETTINGS) else { continue };
            if hz_match(reg.dmDisplayFrequency, f.info.hz) {
                continue;
            }
            // SAFETY: `gdi` is null-terminated and outlives the call; no DEVMODE means the registry mode.
            let rc = unsafe { ChangeDisplaySettingsExW(PCWSTR(f.gdi.as_ptr()), None, None, CDS_TYPE(0), None) };
            if rc != DISP_CHANGE_SUCCESSFUL {
                errors.push(format!("{}: {}", f.info.name, rc.0));
            }
        }
        if errors.is_empty() { Ok(()) } else { Err(errors.join("; ")) }
    }

    pub(crate) fn write_saved(list: &[DisplaySaved]) -> Result<(), String> {
        if list.is_empty() {
            return Ok(());
        }
        let found = find();
        let mut wanted = Vec::new();
        let mut errors = Vec::new();
        for saved in list {
            // A monitor that is gone, or whose resolution changed, is skipped silently.
            let Some(f) = found.iter().find(|f| same_monitor(&f.info, saved)) else { continue };
            if hz_match(f.info.hz, saved.hz) {
                continue;
            }
            match listed_hz(&f.cur, &f.modes, saved.hz) {
                Some(hz) => wanted.push((f, hz)),
                None => errors.push(format!("{}: {} Hz isn't offered", f.info.name, saved.hz)),
            }
        }
        apply(wanted, errors, true)
    }
}

#[cfg(windows)]
pub(crate) use sys::{persist, read, reset_to_registry, write_max, write_saved};

#[cfg(test)]
mod tests {
    use super::*;

    fn m(width: u32, height: u32, hz: u32) -> ModeKey {
        ModeKey { width, height, bpp: 32, hz, orientation: None, fixed_output: None, interlaced: false }
    }

    #[test]
    fn best_hz_picks_the_highest_matching_rate() {
        let cur = m(1920, 1080, 60);
        assert_eq!(best_hz(&cur, &[m(1920, 1080, 60), m(1920, 1080, 144), m(1920, 1080, 120)]), Some(144));
    }

    #[test]
    fn best_hz_ignores_other_shapes_interlaced_and_placeholder_rates() {
        let cur = m(1920, 1080, 60);
        let mut other_bpp = m(1920, 1080, 240);
        other_bpp.bpp = 16;
        let mut interlaced = m(1920, 1080, 200);
        interlaced.interlaced = true;
        let modes = [m(2560, 1440, 165), m(1920, 1200, 165), other_bpp, interlaced, m(1920, 1080, 0), m(1920, 1080, 1), m(1920, 1080, 75)];
        assert_eq!(best_hz(&cur, &modes), Some(75));
        assert_eq!(best_hz(&cur, &modes[..6]), None, "nothing usable matches");
        assert_eq!(best_hz(&cur, &[]), None);
    }

    #[test]
    fn best_hz_compares_orientation_only_when_both_sides_know_it() {
        let mut cur = m(1920, 1080, 60);
        let mut rotated = m(1920, 1080, 144);
        rotated.orientation = Some(1);
        let mut upright = m(1920, 1080, 100);
        upright.orientation = Some(0);
        // The current mode has no orientation: a listed one doesn't exclude.
        assert_eq!(best_hz(&cur, &[rotated, upright]), Some(144));
        // Both known: only the same orientation counts.
        cur.orientation = Some(0);
        assert_eq!(best_hz(&cur, &[rotated, upright]), Some(100));
        // A listed mode without it doesn't exclude either.
        assert_eq!(best_hz(&cur, &[m(1920, 1080, 120), rotated]), Some(120));
        // Same for the fixed-output field.
        cur.orientation = None;
        cur.fixed_output = Some(0);
        let mut stretched = m(1920, 1080, 90);
        stretched.fixed_output = Some(1);
        assert_eq!(best_hz(&cur, &[stretched]), None);
        stretched.fixed_output = None;
        assert_eq!(best_hz(&cur, &[stretched]), Some(90));
    }

    #[test]
    fn listed_hz_prefers_exact_then_the_closest_within_one() {
        let cur = m(1920, 1080, 60);
        let modes = [m(1920, 1080, 60), m(1920, 1080, 120), m(1920, 1080, 144), m(2560, 1440, 59)];
        assert_eq!(listed_hz(&cur, &modes, 120), Some(120));
        assert_eq!(listed_hz(&cur, &modes, 119), Some(120), "119.88 Hz rounds to 119");
        assert_eq!(listed_hz(&cur, &modes, 145), Some(144));
        assert_eq!(listed_hz(&cur, &modes, 143), Some(144));
        let two = [m(1920, 1080, 60), m(1920, 1080, 62)];
        assert_eq!(listed_hz(&cur, &two, 61), Some(60), "equally close: the lower one");
        assert_eq!(listed_hz(&cur, &modes, 100), None);
        assert_eq!(listed_hz(&cur, &modes, 122), None, "beyond one Hz");
        assert_eq!(listed_hz(&cur, &modes, 59), Some(60), "the 59 Hz mode belongs to another resolution");
    }

    #[test]
    fn external_output_allow_and_deny_tables() {
        for tech in [0, 4, 5, 10, 12, 18] {
            assert!(external_output(tech), "{tech}");
        }
        for tech in [-1, 1, 2, 3, 6, 8, 9, 11, 13, 14, 15, 16, 17, i32::MIN] {
            assert!(!external_output(tech), "{tech}");
        }
    }

    #[cfg(windows)]
    #[test]
    fn real_display_mode_read() {
        // Read-only: never call write_max / write_saved against the real displays in a test.
        let list = read().expect("reading the display modes");
        for d in &list {
            assert!(d.hz > 1 && d.hz <= d.max_hz, "{d:?}");
        }
    }
}
