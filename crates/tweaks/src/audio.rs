//! Audio effect switches on every endpoint: "Audio enhancements" on outputs and "Voice focus" on
//! microphones. The pure rules live here; registry and Service Control Manager access is in `sys`.
//!
//! A microphone's own "Audio enhancements" toggle is never touched: Equalizer APO and Wave Link
//! microphone chains depend on it. Every write path comes from [`target`].
//!
//! Registry keys are opened, never created, with one exception: the Voice Clarity `User` subkey under an
//! existing effect key. It is created when Voice focus is switched off on a microphone that has none, and
//! is left in place on Undo (an empty `User` key reads the same as a missing one).

use crate::model::{AudioEffect, AudioTarget, RegCurrent};

pub(crate) const AUDIO_ROOT: &str = r"SOFTWARE\Microsoft\Windows\CurrentVersion\MMDevices\Audio";
/// PKEY_AudioEndpoint_Disable_SysFx, under a render endpoint's FxProperties.
pub(crate) const DISABLE_SYSFX: &str = "{1da5d803-d492-4edd-8c23-e0c0ffee7f0e},5";
/// The Voice Clarity effect's key under a capture endpoint's FxProperties.
pub(crate) const VOICE_FOCUS_EFFECT: &str = "{ec58d46d-db28-4fd3-bfc2-051c5a3738fc}";
pub(crate) const VOICE_FOCUS_VALUE: &str = "{72a32b7b-67c9-4765-9b37-f8b7e779b809},1";

/// Where an effect lives. Only these (flow, sub, value) triples are ever written.
pub(crate) struct Target {
    /// "Render" or "Capture".
    pub flow: &'static str,
    /// Relative to the endpoint key.
    pub sub: &'static str,
    pub value: &'static str,
}

pub(crate) fn target(effect: AudioEffect) -> Target {
    match effect {
        AudioEffect::OutputEnhancements => Target { flow: "Render", sub: "FxProperties", value: DISABLE_SYSFX },
        AudioEffect::VoiceFocus => {
            Target { flow: "Capture", sub: r"FxProperties\{ec58d46d-db28-4fd3-bfc2-051c5a3738fc}\User", value: VOICE_FOCUS_VALUE }
        }
    }
}

/// What is stored for `t` on an endpoint.
#[cfg_attr(not(windows), allow(dead_code))]
pub(crate) fn stored(effect: AudioEffect, t: AudioTarget) -> RegCurrent {
    match (effect, t) {
        (_, AudioTarget::WindowsDefault) => RegCurrent::Absent,
        (AudioEffect::OutputEnhancements, AudioTarget::Off) => RegCurrent::Dword(1),
        (AudioEffect::VoiceFocus, AudioTarget::Off) => RegCurrent::Dword(0),
    }
}

/// Whether the effect is off for a stored value; `None` for a value Windows doesn't use.
pub(crate) fn is_off(effect: AudioEffect, v: &RegCurrent) -> Option<bool> {
    match (effect, v) {
        (AudioEffect::OutputEnhancements, RegCurrent::Dword(1)) => Some(true),
        (AudioEffect::OutputEnhancements, RegCurrent::Absent | RegCurrent::Dword(0)) => Some(false),
        (AudioEffect::VoiceFocus, RegCurrent::Dword(0)) => Some(true),
        (AudioEffect::VoiceFocus, RegCurrent::Absent | RegCurrent::Dword(_)) => Some(false),
        _ => None,
    }
}

/// Whether a stored value can be written back: only "not set" and a number can.
pub(crate) fn restorable(value: &RegCurrent) -> bool {
    matches!(value, RegCurrent::Absent | RegCurrent::Dword(_))
}

/// Exactly a braced `8-4-4-4-12` hex GUID and nothing else.
pub(crate) fn valid_endpoint_guid(s: &str) -> bool {
    let Some(inner) = s.strip_prefix('{').and_then(|r| r.strip_suffix('}')) else { return false };
    let parts: Vec<&str> = inner.split('-').collect();
    parts.len() == 5 && parts.iter().zip([8usize, 4, 4, 4, 12]).all(|(p, n)| p.len() == n && p.bytes().all(|b| b.is_ascii_hexdigit()))
}

/// The registry key (under HKLM) that holds the effect's value; `None` for a GUID that isn't one.
pub(crate) fn endpoint_path(effect: AudioEffect, guid: &str) -> Option<String> {
    if !valid_endpoint_guid(guid) {
        return None;
    }
    let t = target(effect);
    Some(format!(r"{AUDIO_ROOT}\{}\{guid}\{}", t.flow, t.sub))
}

#[cfg(windows)]
pub(crate) use sys::{read, restart_audio_service, write_all, write_saved};

#[cfg(windows)]
mod sys {
    use std::io::ErrorKind;
    use std::time::Duration;

    use windows::Win32::Foundation::ERROR_DEPENDENT_SERVICES_RUNNING;
    use windows::Win32::System::Services::{
        ControlService, SERVICE_CONTROL_STOP, SERVICE_QUERY_STATUS, SERVICE_RUNNING, SERVICE_START, SERVICE_STATUS, SERVICE_STOP,
        SERVICE_STOPPED,
    };
    use windows::core::HRESULT;
    use winreg::RegKey;
    use winreg::enums::{HKEY_LOCAL_MACHINE, KEY_READ, KEY_SET_VALUE, KEY_WOW64_64KEY};

    use super::{AUDIO_ROOT, VOICE_FOCUS_EFFECT, endpoint_path, is_off, restorable, stored, target};
    use crate::model::{AudioEffect, AudioEndpoint, AudioTarget, RegCurrent};
    use crate::svc;

    const AUDIO_TIMEOUT: Duration = Duration::from_secs(20);
    const NAME_KEY: &str = "{a45c254e-df1c-4efd-8020-67d146a850e0},2";
    const DEVICE_KEY: &str = "{b3f8fa53-0004-438e-9003-51a46e139bfc},6";
    const MAX_NAME: usize = 256;

    fn open_read(path: &str) -> Result<RegKey, std::io::Error> {
        RegKey::predef(HKEY_LOCAL_MACHINE).open_subkey_with_flags(path, KEY_READ | KEY_WOW64_64KEY)
    }

    fn clean(s: &str) -> String {
        s.chars().filter(|c| !c.is_control()).take(MAX_NAME).collect()
    }

    fn decode_sz(bytes: &[u8]) -> Option<String> {
        if !bytes.len().is_multiple_of(2) {
            return None;
        }
        let units: Vec<u16> = bytes.as_chunks::<2>().0.iter().map(|&c| u16::from_le_bytes(c)).collect();
        let end = units.iter().rposition(|&u| u != 0).map_or(0, |i| i + 1);
        String::from_utf16(&units[..end]).ok()
    }

    fn read_value(key: &RegKey, name: &str) -> Result<RegCurrent, String> {
        let value = match key.get_raw_value(name) {
            Ok(v) => v,
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(RegCurrent::Absent),
            Err(e) => return Err(e.to_string()),
        };
        let vtype = value.vtype as u32;
        let bytes = value.bytes.into_owned();
        Ok(match vtype {
            4 if bytes.len() == 4 => RegCurrent::Dword(u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]])),
            1 => match decode_sz(&bytes) {
                Some(text) => RegCurrent::Sz(text),
                None => RegCurrent::Raw { vtype, bytes },
            },
            _ => RegCurrent::Raw { vtype, bytes },
        })
    }

    /// "Headphones (Arctis Nova Elite)", whichever part exists, or the GUID.
    fn endpoint_name(flow_root: &str, guid: &str) -> String {
        let Ok(props) = open_read(&format!(r"{flow_root}\{guid}\Properties")) else { return guid.to_owned() };
        let text = |name: &str| props.get_value::<String, _>(name).ok().map(|s| clean(&s)).filter(|s| !s.trim().is_empty());
        match (text(NAME_KEY), text(DEVICE_KEY)) {
            (Some(a), Some(b)) => clean(&format!("{a} ({b})")),
            (Some(a), None) | (None, Some(a)) => a,
            (None, None) => guid.to_owned(),
        }
    }

    pub(crate) fn read(effect: AudioEffect) -> Result<Vec<AudioEndpoint>, String> {
        let t = target(effect);
        let flow_root = format!(r"{AUDIO_ROOT}\{}", t.flow);
        let flow = match open_read(&flow_root) {
            Ok(k) => k,
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(Vec::new()),
            Err(e) => return Err(e.to_string()),
        };
        let mut list = Vec::new();
        for guid in flow.enum_keys().flatten() {
            let Some(path) = endpoint_path(effect, &guid) else { continue };
            let value = match effect {
                AudioEffect::OutputEnhancements => {
                    let Ok(key) = open_read(&path) else { continue };
                    read_value(&key, t.value)?
                }
                AudioEffect::VoiceFocus => {
                    // Only microphones with the Voice Clarity effect count. A missing \User key reads as unset.
                    if open_read(&format!(r"{flow_root}\{guid}\FxProperties\{VOICE_FOCUS_EFFECT}")).is_err() {
                        continue;
                    }
                    match open_read(&path) {
                        Ok(key) => read_value(&key, t.value)?,
                        Err(_) => RegCurrent::Absent,
                    }
                }
            };
            // A value we can't write back (text, binary, ...) is never touched: skip the endpoint.
            if !restorable(&value) {
                continue;
            }
            list.push(AudioEndpoint { name: endpoint_name(&flow_root, &guid), guid, value });
        }
        list.sort_by(|a, b| a.name.cmp(&b.name).then_with(|| a.guid.cmp(&b.guid)));
        Ok(list)
    }

    /// Writes one endpoint's effect value. Opens an existing key for value writes. The only key ever
    /// created is the Voice Clarity `User` subkey, under an effect key that already exists (a microphone
    /// that never had Voice focus switched has none). Deleting a value that has no key is a no-op.
    fn write_one(effect: AudioEffect, guid: &str, value: &RegCurrent) -> Result<(), String> {
        let path = endpoint_path(effect, guid).ok_or("not an audio endpoint id")?;
        let name = target(effect).value;
        let hklm = RegKey::predef(HKEY_LOCAL_MACHINE);
        let key = match value {
            RegCurrent::Absent => match hklm.open_subkey_with_flags(&path, KEY_SET_VALUE | KEY_WOW64_64KEY) {
                Ok(k) => k,
                // No key, so no value to delete.
                Err(e) if e.kind() == ErrorKind::NotFound => return Ok(()),
                Err(e) => return Err(e.to_string()),
            },
            RegCurrent::Dword(_) if effect == AudioEffect::VoiceFocus => {
                let parent = format!(r"{AUDIO_ROOT}\Capture\{guid}\FxProperties\{VOICE_FOCUS_EFFECT}");
                if open_read(&parent).is_err() {
                    return Err("Voice focus isn't available on this microphone".to_owned());
                }
                // Creates only the `User` leaf; an existing one is opened.
                let (k, _) = hklm.create_subkey_with_flags(&path, KEY_SET_VALUE | KEY_WOW64_64KEY).map_err(|e| e.to_string())?;
                k
            }
            _ => hklm.open_subkey_with_flags(&path, KEY_SET_VALUE | KEY_WOW64_64KEY).map_err(|e| e.to_string())?,
        };
        match value {
            RegCurrent::Absent => match key.delete_value(name) {
                Ok(()) => Ok(()),
                Err(e) if e.kind() == ErrorKind::NotFound => Ok(()),
                Err(e) => Err(e.to_string()),
            },
            RegCurrent::Dword(n) => key.set_value(name, n).map_err(|e| e.to_string()),
            _ => Err("unexpected value type".to_owned()),
        }
    }

    fn joined(failures: Vec<String>) -> Result<(), String> {
        if failures.is_empty() { Ok(()) } else { Err(failures.join("; ")) }
    }

    pub(crate) fn write_all(effect: AudioEffect, goal: AudioTarget) -> Result<(), String> {
        let want = stored(effect, goal);
        let mut failures = Vec::new();
        for ep in read(effect)? {
            let done = match goal {
                AudioTarget::Off => ep.value == want,
                AudioTarget::WindowsDefault => is_off(effect, &ep.value) == Some(false),
            };
            if done {
                continue;
            }
            if let Err(e) = write_one(effect, &ep.guid, &want) {
                failures.push(format!("{}: {e}", ep.name));
            }
        }
        joined(failures)
    }

    pub(crate) fn write_saved(effect: AudioEffect, list: &[AudioEndpoint]) -> Result<(), String> {
        let mut failures = Vec::new();
        for ep in list {
            let Some(path) = endpoint_path(effect, &ep.guid) else { continue };
            // An endpoint whose key is gone is skipped silently.
            if open_read(&path).is_err_and(|e| e.kind() == ErrorKind::NotFound) {
                continue;
            }
            if let Err(e) = write_one(effect, &ep.guid, &ep.value) {
                failures.push(format!("{}: {e}", ep.name));
            }
        }
        joined(failures)
    }

    /// Restarts Windows Audio (Audiosrv) when it is running. Never stops services that depend on it.
    pub(crate) fn restart_audio_service() -> Result<(), String> {
        let service = svc::open_existing("Audiosrv", SERVICE_STOP | SERVICE_START | SERVICE_QUERY_STATUS)?;
        if svc::state(&service)? != SERVICE_RUNNING.0 {
            return Ok(());
        }
        let mut status = SERVICE_STATUS::default();
        // SAFETY: `service` is a live handle with SERVICE_STOP and `status` is a local struct.
        match unsafe { ControlService(service.0, SERVICE_CONTROL_STOP, &mut status) } {
            Ok(()) => {}
            Err(e) if e.code() == HRESULT::from_win32(ERROR_DEPENDENT_SERVICES_RUNNING.0) => {
                return Err("other services depend on Windows Audio, so it was left running".to_owned());
            }
            Err(e) => return Err(svc::describe(&e)),
        }
        if !svc::wait_for(&service, SERVICE_STOPPED.0, AUDIO_TIMEOUT)? {
            return Err("Windows Audio didn't stop in time".to_owned());
        }
        let Err(first_error) = svc::start_once(&service, AUDIO_TIMEOUT) else { return Ok(()) };
        std::thread::sleep(Duration::from_secs(1));
        match svc::start_once(&service, AUDIO_TIMEOUT) {
            Ok(()) => Ok(()),
            Err(e) => Err(format!(
                "Windows Audio stopped but didn't start again ({first_error}; then {e}); sound is off until you restart Windows"
            )),
        }
    }

    #[cfg(test)]
    mod tests {
        use super::super::valid_endpoint_guid;
        use super::*;

        #[test]
        fn reading_outputs_works_without_elevation() {
            let list = read(AudioEffect::OutputEnhancements).expect("outputs can be listed");
            for e in &list {
                assert!(valid_endpoint_guid(&e.guid));
                assert!(!e.name.is_empty());
            }
            eprintln!("smoke: {} output endpoints", list.len());
        }

        #[test]
        fn reading_microphones_works_without_elevation() {
            let list = read(AudioEffect::VoiceFocus).expect("microphones can be listed");
            eprintln!("smoke: {} microphones with Voice focus", list.len());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn output_enhancements_live_on_render_endpoints_only() {
        let t = target(AudioEffect::OutputEnhancements);
        assert_eq!((t.flow, t.sub, t.value), ("Render", "FxProperties", DISABLE_SYSFX));
    }

    #[test]
    fn voice_focus_never_uses_the_enhancements_value() {
        let t = target(AudioEffect::VoiceFocus);
        assert_eq!(t.flow, "Capture");
        assert_eq!(t.value, VOICE_FOCUS_VALUE);
        assert_ne!(t.value, DISABLE_SYSFX);
        assert!(t.sub.contains(VOICE_FOCUS_EFFECT) && t.sub.ends_with(r"\User"));
    }

    #[test]
    fn stored_and_is_off_agree() {
        use AudioEffect::{OutputEnhancements as O, VoiceFocus as V};
        assert_eq!(stored(O, AudioTarget::Off), RegCurrent::Dword(1));
        assert_eq!(stored(V, AudioTarget::Off), RegCurrent::Dword(0));
        assert_eq!(stored(O, AudioTarget::WindowsDefault), RegCurrent::Absent);
        assert_eq!(stored(V, AudioTarget::WindowsDefault), RegCurrent::Absent);
        assert_eq!(is_off(O, &RegCurrent::Dword(1)), Some(true));
        assert_eq!(is_off(O, &RegCurrent::Dword(0)), Some(false));
        assert_eq!(is_off(O, &RegCurrent::Absent), Some(false));
        assert_eq!(is_off(O, &RegCurrent::Dword(7)), None);
        assert_eq!(is_off(O, &RegCurrent::Sz("1".into())), None);
        assert_eq!(is_off(V, &RegCurrent::Dword(0)), Some(true));
        assert_eq!(is_off(V, &RegCurrent::Dword(1)), Some(false));
        assert_eq!(is_off(V, &RegCurrent::Dword(5)), Some(false));
        assert_eq!(is_off(V, &RegCurrent::Absent), Some(false));
        assert_eq!(is_off(V, &RegCurrent::Raw { vtype: 3, bytes: vec![0] }), None);
    }

    #[test]
    fn only_absent_and_numbers_are_restorable() {
        assert!(restorable(&RegCurrent::Absent) && restorable(&RegCurrent::Dword(3)));
        assert!(!restorable(&RegCurrent::Sz("1".into())));
        assert!(!restorable(&RegCurrent::Raw { vtype: 3, bytes: vec![0] }));
    }

    #[test]
    fn endpoint_guids_are_strict() {
        assert!(valid_endpoint_guid("{0a1b2c3d-0000-4abc-8def-0123456789AB}"));
        for bad in [
            "",
            "{..}",
            r"{x}\..",
            "0a1b2c3d-0000-4abc-8def-0123456789ab",
            "{0a1b2c3d-0000-4abc-8def-0123456789ab}x",
            "{0a1b2c3d-0000-4abc-8def-0123456789ab",
            "{0a1b2c3d-0000-4abc-8def-0123456789ag}",
        ] {
            assert!(!valid_endpoint_guid(bad), "{bad}");
        }
    }

    #[test]
    fn endpoint_paths_are_built_only_for_valid_guids() {
        let g = "{0a1b2c3d-0000-4abc-8def-0123456789ab}";
        assert_eq!(endpoint_path(AudioEffect::OutputEnhancements, r"..\x"), None);
        assert_eq!(endpoint_path(AudioEffect::VoiceFocus, ""), None);
        assert_eq!(endpoint_path(AudioEffect::OutputEnhancements, g).unwrap(), format!(r"{AUDIO_ROOT}\Render\{g}\FxProperties"));
        let v = endpoint_path(AudioEffect::VoiceFocus, g).unwrap();
        assert!(v.starts_with(&format!(r"{AUDIO_ROOT}\Capture\{g}\FxProperties\{VOICE_FOCUS_EFFECT}")) && v.ends_with(r"\User"));
    }
}
