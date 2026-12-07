//! Ethernet adapter driver properties ("advanced properties" and PnPCapabilities).
//!
//! The pure rules (what a setting means for one adapter's driver, how values compare) compile on every
//! target and are unit-tested. The Windows part enumerates present physical wired adapters through
//! SetupAPI and reads or writes only values under their existing `Class\{4d36e972-...}\NNNN` keys.

use crate::model::{NicParams, NicSet, NicValue, RegCurrent};

/// The network adapter device class.
#[cfg(any(windows, test))]
const CLASS_GUID: &str = "{4d36e972-e325-11ce-bfc1-08002be10318}";

/// Whether two values of one keyword are the same setting. A REG_SZ number equals the same REG_DWORD.
pub fn value_eq(a: &RegCurrent, b: &RegCurrent) -> bool {
    match (a, b) {
        (RegCurrent::Absent, RegCurrent::Absent) => true,
        (RegCurrent::Dword(x), RegCurrent::Dword(y)) => x == y,
        (RegCurrent::Sz(x), RegCurrent::Sz(y)) => x.trim() == y.trim(),
        (RegCurrent::Sz(s), RegCurrent::Dword(n)) | (RegCurrent::Dword(n), RegCurrent::Sz(s)) => parse_u32(s) == Some(*n),
        (RegCurrent::Raw { .. }, RegCurrent::Raw { .. }) => a == b,
        _ => false,
    }
}

fn parse_u32(s: &str) -> Option<u32> {
    let s = s.trim();
    if s.is_empty() || !s.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    s.parse().ok()
}

fn parse_i64(s: &str) -> Option<i64> {
    let s = s.trim();
    let digits = s.strip_prefix('-').unwrap_or(s);
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    s.parse().ok()
}

/// A number written the way the adapter's current value is written: DWORD stays DWORD, anything else is text.
fn encode(a: &NicValue, n: i128) -> Option<RegCurrent> {
    match a.value {
        RegCurrent::Dword(_) => u32::try_from(n).ok().map(RegCurrent::Dword),
        _ => Some(RegCurrent::Sz(n.to_string())),
    }
}

/// Like [`encode`], for a stored text taken from the driver (an enum entry or a default).
fn encode_text(a: &NicValue, text: &str) -> Option<RegCurrent> {
    match a.value {
        RegCurrent::Dword(_) => parse_u32(text).map(RegCurrent::Dword),
        _ => Some(RegCurrent::Sz(text.trim().to_owned())),
    }
}

fn step_of(step: i64) -> i128 {
    if step <= 0 { 1 } else { i128::from(step) }
}

/// The value `set` means for this adapter, or `None` when this adapter can't or shouldn't take it
/// (the driver doesn't allow it, the text of the entry says the opposite, or the current value
/// can't be saved and restored byte-exactly).
pub fn resolve(set: NicSet, a: &NicValue) -> Option<RegCurrent> {
    if matches!(a.value, RegCurrent::Raw { .. }) {
        return None;
    }
    match set {
        NicSet::Off | NicSet::On => {
            let on = set == NicSet::On;
            let v = if on { "1" } else { "0" };
            match &a.params {
                NicParams::Enum { values, .. } => {
                    let (_, text) = values.iter().find(|(stored, _)| stored.trim() == v)?;
                    let text = text.to_lowercase();
                    let text = text.trim();
                    let contradicts = if on {
                        text.contains("disable") || text == "off"
                    } else {
                        (text.contains("enable") && !text.contains("disable")) || text == "on"
                    };
                    if contradicts { None } else { encode_text(a, v) }
                }
                NicParams::Int { min, max, .. } => {
                    let n = i64::from(on);
                    if (*min..=*max).contains(&n) { encode(a, i128::from(n)) } else { None }
                }
                NicParams::Bits => None,
            }
        }
        NicSet::Max => match &a.params {
            NicParams::Int { min, max, step, .. } => {
                if max < min {
                    return None;
                }
                let (min, max, step) = (i128::from(*min), i128::from(*max), step_of(*step));
                encode(a, min + ((max - min) / step) * step)
            }
            NicParams::Enum { values, .. } => {
                let best = values.iter().filter_map(|(stored, _)| parse_i64(stored).map(|n| (n, stored))).max_by_key(|(n, _)| *n)?;
                encode_text(a, best.1)
            }
            NicParams::Bits => None,
        },
        NicSet::RssQueuesMax => match &a.params {
            NicParams::Enum { values, .. } => {
                let cores = i64::from(a.cores);
                let best = values
                    .iter()
                    .filter_map(|(stored, _)| parse_i64(stored).map(|n| (n, stored)))
                    .filter(|(n, _)| *n <= cores)
                    .max_by_key(|(n, _)| *n)?;
                encode_text(a, best.1)
            }
            NicParams::Int { min, max, step, .. } => {
                let (min, max, step) = (i128::from(*min), i128::from(*max), step_of(*step));
                let t = max.min(i128::from(a.cores));
                if t < min {
                    return None;
                }
                encode(a, min + ((t - min) / step) * step)
            }
            NicParams::Bits => None,
        },
        NicSet::OrBits(bits) => match (&a.params, &a.value) {
            (NicParams::Bits, RegCurrent::Absent) => Some(RegCurrent::Dword(bits)),
            (NicParams::Bits, RegCurrent::Dword(x)) => Some(RegCurrent::Dword(x | bits)),
            _ => None,
        },
        NicSet::DriverDefault => match &a.params {
            NicParams::Enum { default: Some(d), .. } | NicParams::Int { default: Some(d), .. } => encode_text(a, d),
            _ => Some(RegCurrent::Absent),
        },
        NicSet::Value { stored, text_has, reject_disabled, .. } => match &a.params {
            NicParams::Enum { values, .. } => {
                let (_, text) = values.iter().find(|(s, _)| s.trim() == stored)?;
                let text = text.to_lowercase();
                if text_has.is_some_and(|h| !text.contains(h)) || (reject_disabled && text.contains("disable")) {
                    return None;
                }
                encode_text(a, stored)
            }
            NicParams::Int { min, max, step, .. } => {
                let n = i128::from(parse_i64(stored)?);
                let (min, max) = (i128::from(*min), i128::from(*max));
                if n < min || n > max || (n - min) % step_of(*step) != 0 {
                    return None;
                }
                encode(a, n)
            }
            NicParams::Bits => None,
        },
    }
}

/// Parses what a driver declares under `Ndi\params\<keyword>`. `None` for a type this app doesn't handle.
pub fn parse_params(
    type_: &str,
    default: Option<&str>,
    min: Option<&str>,
    max: Option<&str>,
    step: Option<&str>,
    enum_values: Vec<(String, String)>,
) -> Option<NicParams> {
    let default = default.map(str::trim).filter(|d| !d.is_empty()).map(str::to_owned);
    match type_.trim().to_ascii_lowercase().as_str() {
        "enum" => (!enum_values.is_empty()).then_some(NicParams::Enum { values: enum_values, default }),
        "int" | "long" | "word" | "dword" => {
            let min = match min {
                Some(m) => parse_i64(m)?,
                None => 0,
            };
            let max = parse_i64(max?)?;
            let step = step.and_then(parse_i64).filter(|s| *s > 0).unwrap_or(1);
            Some(NicParams::Int { min, max, step, default })
        }
        _ => None,
    }
}

/// `"{4d36e972-e325-11ce-bfc1-08002be10318}\0007"` (GUID in any case) gives `"0007"`. Anything else gives `None`.
#[cfg(any(windows, test))]
pub fn valid_class_subkey(driver_prop: &str) -> Option<String> {
    let (guid, sub) = driver_prop.split_once('\\')?;
    (guid.eq_ignore_ascii_case(CLASS_GUID) && sub.len() == 4 && sub.bytes().all(|b| b.is_ascii_digit())).then(|| sub.to_owned())
}

/// Every keyword an `Op::Nic` in the catalog touches, in catalog order, without repeats.
/// The flag is true for a raw flags value (`NicSet::OrBits`, PnPCapabilities).
#[cfg(any(windows, test))]
pub(crate) fn status_keywords() -> Vec<(&'static str, bool)> {
    let mut out: Vec<(&'static str, bool)> = Vec::new();
    for tweak in crate::catalog::all() {
        for op in tweak.ops {
            let crate::model::Op::Nic { keyword, set } = op else { continue };
            let bits = matches!(set, NicSet::OrBits(_));
            match out.iter_mut().find(|(k, _)| k == keyword) {
                Some(entry) => entry.1 |= bits,
                None => out.push((keyword, bits)),
            }
        }
    }
    out
}

/// What to show for the current value of one setting, and whether it is the driver default.
#[cfg(any(windows, test))]
pub(crate) fn display_value(params: &NicParams, current: &RegCurrent) -> (String, bool) {
    const UNREADABLE: &str = "Unreadable value";
    if matches!(params, NicParams::Bits) {
        let x = match current {
            RegCurrent::Absent => 0,
            RegCurrent::Dword(n) => *n,
            RegCurrent::Sz(s) => match parse_u32(s) {
                Some(n) => n,
                None => return (UNREADABLE.to_owned(), false),
            },
            RegCurrent::Raw { .. } => return (UNREADABLE.to_owned(), false),
        };
        let text = if x & 0x08 != 0 { "Windows can't turn it off" } else { "Windows can turn it off to save power" };
        return (text.to_owned(), matches!(current, RegCurrent::Absent));
    }
    let default = match params {
        NicParams::Enum { default, .. } | NicParams::Int { default, .. } => default.as_deref().map(str::trim),
        NicParams::Bits => None,
    };
    let entry_text = |v: &str| match params {
        NicParams::Enum { values, .. } => values.iter().find(|(stored, _)| stored.trim() == v).map(|(_, text)| text.trim().to_owned()),
        _ => None,
    };
    let v = match current {
        RegCurrent::Sz(s) => s.trim().to_owned(),
        RegCurrent::Dword(n) => n.to_string(),
        RegCurrent::Raw { .. } => return (UNREADABLE.to_owned(), false),
        RegCurrent::Absent => {
            return match default {
                Some(d) => (entry_text(d).unwrap_or_else(|| d.to_owned()), true),
                None => ("Not set".to_owned(), true),
            };
        }
    };
    let shown = entry_text(&v).unwrap_or_else(|| v.clone());
    (shown, default == Some(v.as_str()))
}

/// Whether an adapter is among those to restart: an empty list means every eligible adapter.
#[cfg(any(windows, test))]
pub(crate) fn wanted_guid(guid: &str, wanted: &[String]) -> bool {
    wanted.is_empty() || wanted.iter().any(|w| w.eq_ignore_ascii_case(guid))
}

#[cfg(windows)]
pub(crate) use sys::{ethernet_settings, read, restart_adapters, write_all, write_saved};

#[cfg(windows)]
mod sys {
    use std::io::ErrorKind;

    use windows::Win32::Devices::DeviceAndDriverInstallation::{
        DI_NEEDREBOOT, DI_NEEDRESTART, DIF_PROPERTYCHANGE, DICS_FLAG_GLOBAL, DICS_PROPCHANGE, DIGCF_PRESENT, GUID_DEVCLASS_NET, HDEVINFO,
        SP_CLASSINSTALL_HEADER, SP_DEVINFO_DATA, SP_DEVINSTALL_PARAMS_W, SP_PROPCHANGE_PARAMS, SPDRP_DRIVER, SetupDiCallClassInstaller,
        SetupDiDestroyDeviceInfoList, SetupDiEnumDeviceInfo, SetupDiGetClassDevsW, SetupDiGetDeviceInstallParamsW,
        SetupDiGetDeviceInstanceIdW, SetupDiGetDeviceRegistryPropertyW, SetupDiSetClassInstallParamsW,
    };
    use windows::Win32::System::SystemInformation::{GetLogicalProcessorInformationEx, RelationProcessorCore, SYSTEM_LOGICAL_PROCESSOR_INFORMATION_EX};
    use windows::core::PCWSTR;
    use winreg::RegKey;
    use winreg::enums::{HKEY_LOCAL_MACHINE, KEY_READ, KEY_SET_VALUE, KEY_WOW64_64KEY};

    use super::{parse_params, resolve, valid_class_subkey, value_eq};
    use crate::model::{Hive, NicParams, NicSaved, NicSet, NicValue, RegCurrent};

    const CLASS_PATH: &str = r"SYSTEM\CurrentControlSet\Control\Class\{4d36e972-e325-11ce-bfc1-08002be10318}";
    const NCF_PHYSICAL: u32 = 0x4;
    const IF_TYPE_ETHERNET: u32 = 6;
    /// NdisPhysicalMedium802_3.
    const MEDIUM_802_3: u32 = 14;

    /// Destroys the device info list on every path.
    struct DevList(HDEVINFO);

    impl Drop for DevList {
        fn drop(&mut self) {
            // SAFETY: the handle came from a successful SetupDiGetClassDevsW and is destroyed exactly once.
            unsafe {
                let _ = SetupDiDestroyDeviceInfoList(self.0);
            }
        }
    }

    /// A present adapter that passed every eligibility check.
    struct Eligible {
        dev: SP_DEVINFO_DATA,
        guid: String,
        name: String,
        /// Read from the live driver property of the device, validated: the only source of a write path.
        subkey: String,
    }

    fn wide_to_string(buf: &[u16]) -> String {
        let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
        String::from_utf16_lossy(&buf[..end])
    }

    fn class_key(subkey: &str, flags: u32) -> Result<RegKey, std::io::Error> {
        RegKey::predef(HKEY_LOCAL_MACHINE).open_subkey_with_flags(format!(r"{CLASS_PATH}\{subkey}"), flags | KEY_WOW64_64KEY)
    }

    /// A DWORD or a decimal REG_SZ.
    fn number(key: &RegKey, name: &str) -> Option<u32> {
        if let Ok(n) = key.get_value::<u32, _>(name) {
            return Some(n);
        }
        key.get_value::<String, _>(name).ok().and_then(|s| s.trim().parse().ok())
    }

    fn braced_guid(s: &str) -> bool {
        let Some(inner) = s.strip_prefix('{').and_then(|r| r.strip_suffix('}')) else { return false };
        let parts: Vec<&str> = inner.split('-').collect();
        parts.len() == 5
            && parts.iter().zip([8usize, 4, 4, 4, 12]).all(|(p, n)| p.len() == n && p.bytes().all(|b| b.is_ascii_hexdigit()))
    }

    fn eligible(set: HDEVINFO, dev: SP_DEVINFO_DATA) -> Option<Eligible> {
        let mut id = [0u16; 512];
        // SAFETY: `set` is a live device info list, `dev` came from SetupDiEnumDeviceInfo, and the buffer is a local array.
        unsafe { SetupDiGetDeviceInstanceIdW(set, &dev, Some(&mut id[..]), None) }.ok()?;
        let id = wide_to_string(&id).to_ascii_uppercase();
        if id.starts_with(r"ROOT\") || id.starts_with(r"SWD\") {
            return None;
        }
        let mut raw = [0u8; 1024];
        // SAFETY: as above; the property buffer is a local array.
        unsafe { SetupDiGetDeviceRegistryPropertyW(set, &dev, SPDRP_DRIVER, None, Some(&mut raw[..]), None) }.ok()?;
        let units: Vec<u16> = raw.as_chunks::<2>().0.iter().map(|&c| u16::from_le_bytes(c)).collect();
        let subkey = valid_class_subkey(&wide_to_string(&units))?;
        let key = class_key(&subkey, KEY_READ).ok()?;
        if key.get_value::<u32, _>("Characteristics").ok()? & NCF_PHYSICAL == 0 {
            return None;
        }
        if number(&key, "*IfType")? != IF_TYPE_ETHERNET || number(&key, "*PhysicalMediaType")? != MEDIUM_802_3 {
            return None;
        }
        let guid = key.get_value::<String, _>("NetCfgInstanceId").ok()?.trim().to_ascii_uppercase();
        if !braced_guid(&guid) {
            return None;
        }
        let name = key.get_value::<String, _>("DriverDesc").ok().filter(|n| !n.trim().is_empty()).unwrap_or_else(|| guid.clone());
        Some(Eligible { dev, guid, name, subkey })
    }

    /// Every present physical wired adapter, sorted by name then guid.
    fn enumerate() -> Result<(DevList, Vec<Eligible>), String> {
        // SAFETY: the class GUID is a constant; no enumerator or parent window is passed.
        let set = unsafe { SetupDiGetClassDevsW(Some(&GUID_DEVCLASS_NET), PCWSTR::null(), None, DIGCF_PRESENT) }
            .map_err(|e| format!("Couldn't list the network adapters: {}", e.message()))?;
        let list = DevList(set);
        let mut out = Vec::new();
        let mut index = 0u32;
        loop {
            let mut dev = SP_DEVINFO_DATA { cbSize: size_of::<SP_DEVINFO_DATA>() as u32, ..Default::default() };
            // SAFETY: the list is live and `dev` has its size set.
            if unsafe { SetupDiEnumDeviceInfo(list.0, index, &mut dev) }.is_err() {
                break;
            }
            index += 1;
            if let Some(e) = eligible(list.0, dev) {
                out.push(e);
            }
        }
        out.sort_by(|a, b| a.name.cmp(&b.name).then_with(|| a.guid.cmp(&b.guid)));
        Ok((list, out))
    }

    fn check_keyword(keyword: &str) -> Result<(), String> {
        if keyword.is_empty() || keyword.contains(['\\', '/']) { Err("internal error: bad adapter setting name".to_owned()) } else { Ok(()) }
    }

    fn read_params(subkey: &str, keyword: &str) -> Option<NicParams> {
        let key = class_key(&format!(r"{subkey}\Ndi\params\{keyword}"), KEY_READ).ok()?;
        let text = |name: &str| key.get_value::<String, _>(name).ok();
        let type_ = text("type")?;
        let mut enum_values = Vec::new();
        if type_.trim().eq_ignore_ascii_case("enum")
            && let Ok(enum_key) = key.open_subkey_with_flags("enum", KEY_READ | KEY_WOW64_64KEY)
        {
            for (name, _) in enum_key.enum_values().flatten() {
                if let Ok(display) = enum_key.get_value::<String, _>(&name) {
                    enum_values.push((name, display));
                }
            }
        }
        parse_params(&type_, text("default").as_deref(), text("min").as_deref(), text("max").as_deref(), text("step").as_deref(), enum_values)
    }

    fn read_one(e: &Eligible, keyword: &str, set: NicSet, cores: u32) -> Option<NicValue> {
        let params = if matches!(set, NicSet::OrBits(_)) { NicParams::Bits } else { read_params(&e.subkey, keyword)? };
        let value = crate::reg::read(Hive::Hklm, &format!(r"{CLASS_PATH}\{}", e.subkey), keyword).ok()?;
        let a = NicValue { guid: e.guid.clone(), name: e.name.clone(), subkey: e.subkey.clone(), value, params, cores };
        resolve(set, &a).is_some().then_some(a)
    }

    /// Every present physical wired adapter whose driver offers `keyword` and allows `set`.
    pub(crate) fn read(keyword: &str, set: NicSet) -> Result<Vec<NicValue>, String> {
        check_keyword(keyword)?;
        let (_list, adapters) = enumerate()?;
        let cores = physical_cores();
        Ok(adapters.iter().filter_map(|e| read_one(e, keyword, set, cores)).collect())
    }

    /// The driver's own name for a setting (`ParamDesc`).
    fn param_desc(subkey: &str, keyword: &str) -> Option<String> {
        let key = class_key(&format!(r"{subkey}\Ndi\params\{keyword}"), KEY_READ).ok()?;
        key.get_value::<String, _>("ParamDesc").ok().map(|s| s.trim().to_owned()).filter(|s| !s.is_empty())
    }

    /// Every present physical wired adapter with the current value of each setting the catalog's NIC tweaks touch.
    /// Read-only. A setting the driver doesn't offer, or one that can't be read, is left out.
    pub(crate) fn ethernet_settings() -> Result<Vec<core_types::EthernetAdapterSettings>, String> {
        let (_list, adapters) = enumerate()?;
        let keywords = super::status_keywords();
        let mut out = Vec::new();
        for e in &adapters {
            let path = format!(r"{CLASS_PATH}\{}", e.subkey);
            let mut settings = Vec::new();
            for &(keyword, is_bits) in &keywords {
                if check_keyword(keyword).is_err() {
                    continue;
                }
                let (params, label) = if is_bits {
                    (NicParams::Bits, "Power management".to_owned())
                } else {
                    let Some(params) = read_params(&e.subkey, keyword) else { continue };
                    let label = param_desc(&e.subkey, keyword).unwrap_or_else(|| keyword.trim_start_matches('*').to_owned());
                    (params, label)
                };
                let Ok(current) = crate::reg::read(Hive::Hklm, &path, keyword) else { continue };
                let (value, is_default) = super::display_value(&params, &current);
                settings.push(core_types::EthernetSetting { keyword: keyword.to_owned(), label, value, is_default });
            }
            out.push(core_types::EthernetAdapterSettings { name: e.name.clone(), guid: e.guid.clone(), settings });
        }
        Ok(out)
    }

    /// Writes into an existing class key only; never creates one.
    fn write_value(subkey: &str, keyword: &str, value: &RegCurrent) -> Result<(), String> {
        if subkey.len() != 4 || !subkey.bytes().all(|b| b.is_ascii_digit()) {
            return Err("internal error: bad adapter key".to_owned());
        }
        let key = class_key(subkey, KEY_READ | KEY_SET_VALUE).map_err(|e| e.to_string())?;
        match value {
            RegCurrent::Absent => match key.delete_value(keyword) {
                Ok(()) => Ok(()),
                Err(e) if e.kind() == ErrorKind::NotFound => Ok(()),
                Err(e) => Err(e.to_string()),
            },
            RegCurrent::Dword(n) => key.set_value(keyword, n).map_err(|e| e.to_string()),
            RegCurrent::Sz(s) => key.set_value(keyword, s).map_err(|e| e.to_string()),
            RegCurrent::Raw { .. } => Err("the saved value can't be written back".to_owned()),
        }
    }

    fn joined(errors: Vec<String>) -> Result<(), String> {
        if errors.is_empty() { Ok(()) } else { Err(errors.join("; ")) }
    }

    /// `op_set` picks which adapters are eligible, `target` is what is written to each. Tries every adapter.
    pub(crate) fn write_all(keyword: &str, op_set: NicSet, target: NicSet) -> Result<(), String> {
        check_keyword(keyword)?;
        let (_list, adapters) = enumerate()?;
        let cores = physical_cores();
        let mut errors = Vec::new();
        for e in &adapters {
            let Some(a) = read_one(e, keyword, op_set, cores) else { continue };
            let Some(t) = resolve(target, &a) else { continue };
            if value_eq(&a.value, &t) {
                continue;
            }
            if let Err(m) = write_value(&e.subkey, keyword, &t) {
                errors.push(format!("{}: {m}", e.name));
            }
        }
        joined(errors)
    }

    /// Puts each saved value back on the adapter with that guid, if it is still present. The saved subkey is never used.
    pub(crate) fn write_saved(keyword: &str, list: &[NicSaved]) -> Result<(), String> {
        check_keyword(keyword)?;
        let (_set, adapters) = enumerate()?;
        let mut errors = Vec::new();
        for saved in list {
            let Some(e) = adapters.iter().find(|e| e.guid.eq_ignore_ascii_case(&saved.guid)) else { continue };
            if matches!(saved.value, RegCurrent::Raw { .. }) {
                errors.push(format!("{}: the saved value can't be written back", e.name));
                continue;
            }
            let current = crate::reg::read(Hive::Hklm, &format!(r"{CLASS_PATH}\{}", e.subkey), keyword);
            if current.as_ref().is_ok_and(|c| value_eq(c, &saved.value)) {
                continue;
            }
            if let Err(m) = write_value(&e.subkey, keyword, &saved.value) {
                errors.push(format!("{}: {m}", e.name));
            }
        }
        joined(errors)
    }

    /// Restarts the eligible adapters with one of `guids` (every eligible adapter when the slice is empty) so the
    /// driver reloads its properties. Ok(true): Windows needs a restart to finish.
    pub(crate) fn restart_adapters(guids: &[String]) -> Result<bool, String> {
        let (list, adapters) = enumerate()?;
        let mut needs_reboot = false;
        let mut errors = Vec::new();
        for e in adapters.iter().filter(|e| super::wanted_guid(&e.guid, guids)) {
            let params = SP_PROPCHANGE_PARAMS {
                ClassInstallHeader: SP_CLASSINSTALL_HEADER {
                    cbSize: size_of::<SP_CLASSINSTALL_HEADER>() as u32,
                    InstallFunction: DIF_PROPERTYCHANGE,
                },
                StateChange: DICS_PROPCHANGE,
                Scope: DICS_FLAG_GLOBAL,
                HwProfile: 0,
            };
            // SAFETY: the list is live, `e.dev` came from it, and `params` is a fully initialised struct whose
            // first member is the class install header, with its true size passed.
            let result = unsafe {
                SetupDiSetClassInstallParamsW(
                    list.0,
                    Some(&e.dev),
                    Some(&params.ClassInstallHeader),
                    size_of::<SP_PROPCHANGE_PARAMS>() as u32,
                )
                .and_then(|()| SetupDiCallClassInstaller(DIF_PROPERTYCHANGE, list.0, Some(&e.dev)))
            };
            if let Err(err) = result {
                errors.push(format!("{}: {}", e.name, err.message()));
                continue;
            }
            // SAFETY: zeroed is a valid SP_DEVINSTALL_PARAMS_W; cbSize is set as the API requires.
            let mut install: SP_DEVINSTALL_PARAMS_W = unsafe { std::mem::zeroed() };
            install.cbSize = size_of::<SP_DEVINSTALL_PARAMS_W>() as u32;
            // SAFETY: the list is live and `install` has its size set.
            if unsafe { SetupDiGetDeviceInstallParamsW(list.0, Some(&e.dev), &mut install) }.is_ok()
                && (install.Flags.contains(DI_NEEDREBOOT) || install.Flags.contains(DI_NEEDRESTART))
            {
                needs_reboot = true;
            }
        }
        joined(errors).map(|()| needs_reboot)
    }

    /// Physical cores across all processor groups; never 0.
    fn physical_cores() -> u32 {
        let counted = count_cores().filter(|n| *n > 0);
        counted
            .or_else(|| std::thread::available_parallelism().ok().and_then(|n| u32::try_from(n.get()).ok()))
            .unwrap_or(1)
            .max(1)
    }

    fn count_cores() -> Option<u32> {
        let mut len = 0u32;
        // SAFETY: a null buffer with a zero length only asks for the required size.
        let _ = unsafe { GetLogicalProcessorInformationEx(RelationProcessorCore, None, &mut len) };
        if len == 0 {
            return None;
        }
        // u64 elements keep the buffer 8-byte aligned, as the records need.
        let mut buf = vec![0u64; (len as usize).div_ceil(8)];
        // SAFETY: the buffer is at least `len` bytes and suitably aligned for the records.
        unsafe { GetLogicalProcessorInformationEx(RelationProcessorCore, Some(buf.as_mut_ptr().cast::<SYSTEM_LOGICAL_PROCESSOR_INFORMATION_EX>()), &mut len) }
            .ok()?;
        // SAFETY: the buffer holds `len` initialised bytes.
        let bytes = unsafe { std::slice::from_raw_parts(buf.as_ptr().cast::<u8>(), len as usize) };
        let (mut offset, mut cores) = (0usize, 0u32);
        // Each record starts with its relationship (i32) and its size (u32).
        while offset + 8 <= bytes.len() {
            let relationship = i32::from_ne_bytes(bytes[offset..offset + 4].try_into().ok()?);
            let size = u32::from_ne_bytes(bytes[offset + 4..offset + 8].try_into().ok()?) as usize;
            if size == 0 {
                break;
            }
            if relationship == RelationProcessorCore.0 {
                cores += 1;
            }
            offset += size;
        }
        Some(cores)
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn this_machine_has_at_least_one_core() {
            assert!(physical_cores() >= 1);
        }

        #[test]
        fn reading_the_ethernet_settings_works_without_elevation() {
            let adapters = ethernet_settings().expect("the adapters can be listed");
            for a in &adapters {
                assert!(!a.name.trim().is_empty());
                for s in &a.settings {
                    assert!(!s.label.is_empty(), "{}", s.keyword);
                    assert!(!s.value.is_empty(), "{}", s.keyword);
                }
            }
            eprintln!("smoke: {} adapters, {} settings", adapters.len(), adapters.iter().map(|a| a.settings.len()).sum::<usize>());
        }

        #[test]
        fn the_class_guid_constant_matches() {
            assert!(CLASS_PATH.ends_with(super::super::CLASS_GUID));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn adapter(value: RegCurrent, params: NicParams, cores: u32) -> NicValue {
        NicValue { guid: "{A}".into(), name: "Test NIC".into(), subkey: "0007".into(), value, params, cores }
    }

    fn en(items: &[(&str, &str)], default: Option<&str>) -> NicParams {
        NicParams::Enum {
            values: items.iter().map(|(a, b)| ((*a).to_owned(), (*b).to_owned())).collect(),
            default: default.map(str::to_owned),
        }
    }

    fn int(min: i64, max: i64, step: i64, default: Option<&str>) -> NicParams {
        NicParams::Int { min, max, step, default: default.map(str::to_owned) }
    }

    fn sz(s: &str) -> RegCurrent {
        RegCurrent::Sz(s.to_owned())
    }

    #[test]
    fn wanted_guid_matches_case_insensitively_and_empty_means_all() {
        assert!(wanted_guid("{A}", &[]));
        assert!(wanted_guid("{ab}", &["{AB}".to_owned()]));
        assert!(!wanted_guid("{C}", &["{AB}".to_owned()]));
    }

    #[test]
    fn max_follows_the_driver_range_and_step() {
        let a = adapter(sz("256"), int(32, 4096, 8, None), 4);
        assert_eq!(resolve(NicSet::Max, &a), Some(sz("4096")));
        let b = adapter(sz("256"), int(80, 4095, 8, None), 4);
        assert_eq!(resolve(NicSet::Max, &b), Some(sz("4088")));
        let zero_step = adapter(RegCurrent::Absent, int(0, 10, 0, None), 4);
        assert_eq!(resolve(NicSet::Max, &zero_step), Some(sz("10")));
        let backwards = adapter(RegCurrent::Absent, int(10, 0, 1, None), 4);
        assert_eq!(resolve(NicSet::Max, &backwards), None);
        let e = adapter(sz("1"), en(&[("1", "a"), ("8", "b"), ("x", "c"), ("4", "d")], None), 4);
        assert_eq!(resolve(NicSet::Max, &e), Some(sz("8")));
        assert_eq!(resolve(NicSet::Max, &adapter(RegCurrent::Absent, NicParams::Bits, 1)), None);
    }

    #[test]
    fn rss_queues_stay_within_the_core_count() {
        let values = en(&[("1", "1 Queue"), ("2", "2 Queues"), ("4", "4 Queues")], None);
        assert_eq!(resolve(NicSet::RssQueuesMax, &adapter(sz("1"), values.clone(), 6)), Some(sz("4")));
        assert_eq!(resolve(NicSet::RssQueuesMax, &adapter(sz("1"), values.clone(), 2)), Some(sz("2")));
        assert_eq!(resolve(NicSet::RssQueuesMax, &adapter(sz("1"), values, 1)), Some(sz("1")));
        let range = adapter(sz("1"), int(1, 16, 1, None), 6);
        assert_eq!(resolve(NicSet::RssQueuesMax, &range), Some(sz("6")));
        let stepped = adapter(sz("2"), int(2, 16, 2, None), 7);
        assert_eq!(resolve(NicSet::RssQueuesMax, &stepped), Some(sz("6")));
        let too_few = adapter(sz("2"), int(4, 16, 1, None), 2);
        assert_eq!(resolve(NicSet::RssQueuesMax, &too_few), None);
        let only_big = adapter(sz("8"), en(&[("8", "8 Queues")], None), 2);
        assert_eq!(resolve(NicSet::RssQueuesMax, &only_big), None);
    }

    #[test]
    fn off_and_on_check_what_the_entry_means() {
        let normal = adapter(sz("1"), en(&[("0", "Disabled"), ("1", "Enabled")], None), 2);
        assert_eq!(resolve(NicSet::Off, &normal), Some(sz("0")));
        assert_eq!(resolve(NicSet::On, &normal), Some(sz("1")));
        let flipped = adapter(sz("1"), en(&[("0", "Enabled"), ("1", "Disabled")], None), 2);
        assert_eq!(resolve(NicSet::Off, &flipped), None, "0 means Enabled here");
        assert_eq!(resolve(NicSet::On, &flipped), None, "1 means Disabled here");
        let word = adapter(sz("1"), en(&[("0", "Off"), ("1", "On")], None), 2);
        assert_eq!(resolve(NicSet::Off, &word), Some(sz("0")));
        assert_eq!(resolve(NicSet::On, &word), Some(sz("1")));
        let backwards_word = adapter(sz("1"), en(&[("0", "On"), ("1", "Off")], None), 2);
        assert_eq!(resolve(NicSet::Off, &backwards_word), None);
        assert_eq!(resolve(NicSet::On, &backwards_word), None);
        let no_zero = adapter(sz("2"), en(&[("1", "Enabled"), ("2", "Other")], None), 2);
        assert_eq!(resolve(NicSet::Off, &no_zero), None);
        let flow = adapter(sz("3"), en(&[("0", "Disabled"), ("1", "Tx Enabled"), ("3", "Rx & Tx Enabled")], None), 2);
        assert_eq!(resolve(NicSet::Off, &flow), Some(sz("0")));
        let range = adapter(sz("1"), int(0, 1, 1, None), 2);
        assert_eq!(resolve(NicSet::Off, &range), Some(sz("0")));
        let high = adapter(sz("5"), int(2, 8, 1, None), 2);
        assert_eq!(resolve(NicSet::Off, &high), None);
        assert_eq!(resolve(NicSet::On, &adapter(sz("1"), NicParams::Bits, 2)), None);
    }

    #[test]
    fn or_bits_adds_flags_to_the_current_value() {
        let set = NicSet::OrBits(0x18);
        assert_eq!(resolve(set, &adapter(RegCurrent::Absent, NicParams::Bits, 1)), Some(RegCurrent::Dword(0x18)));
        assert_eq!(resolve(set, &adapter(RegCurrent::Dword(0x100), NicParams::Bits, 1)), Some(RegCurrent::Dword(0x118)));
        assert_eq!(resolve(set, &adapter(sz("24"), NicParams::Bits, 1)), None);
        assert_eq!(resolve(set, &adapter(RegCurrent::Absent, int(0, 1, 1, None), 1)), None);
    }

    #[test]
    fn driver_default_is_the_declared_default_or_absent() {
        let with = adapter(sz("0"), en(&[("0", "Disabled"), ("1", "Enabled")], Some("1")), 2);
        assert_eq!(resolve(NicSet::DriverDefault, &with), Some(sz("1")));
        let without = adapter(sz("0"), en(&[("0", "Disabled"), ("1", "Enabled")], None), 2);
        assert_eq!(resolve(NicSet::DriverDefault, &without), Some(RegCurrent::Absent));
        let bits = adapter(RegCurrent::Dword(24), NicParams::Bits, 2);
        assert_eq!(resolve(NicSet::DriverDefault, &bits), Some(RegCurrent::Absent));
        let dword = adapter(RegCurrent::Dword(0), int(0, 1, 1, Some("1")), 2);
        assert_eq!(resolve(NicSet::DriverDefault, &dword), Some(RegCurrent::Dword(1)));
        let bad_default = adapter(RegCurrent::Dword(0), int(0, 1, 1, Some("x")), 2);
        assert_eq!(resolve(NicSet::DriverDefault, &bad_default), None);
    }

    #[test]
    fn value_must_be_declared_by_the_driver() {
        let v = |stored, text_has, reject_disabled| NicSet::Value { stored, label: "x", text_has, reject_disabled };
        let cs = v("3", None, true);
        let full = en(&[("0", "Disabled"), ("1", "Tx Enabled"), ("2", "Rx Enabled"), ("3", "Rx & Tx Enabled")], None);
        assert_eq!(resolve(cs, &adapter(sz("0"), full, 2)), Some(sz("3")));
        let no3 = en(&[("0", "Disabled"), ("1", "Tx Enabled")], None);
        assert_eq!(resolve(cs, &adapter(sz("0"), no3, 2)), None);
        let spaced = en(&[("0", "Disabled"), (" 3 ", "Rx & Tx Enabled")], None);
        assert_eq!(resolve(cs, &adapter(sz("0"), spaced, 2)), Some(sz("3")));
        let contradiction = en(&[("3", "Disabled")], None);
        assert_eq!(resolve(cs, &adapter(sz("0"), contradiction, 2)), None);

        let auto = v("0", Some("auto"), false);
        let speed = en(&[("0", "Auto Negotiation"), ("6", "1.0 Gbps Full Duplex")], None);
        assert_eq!(resolve(auto, &adapter(sz("6"), speed, 2)), Some(sz("0")));
        let fixed = en(&[("0", "10 Mbps Half Duplex")], None);
        assert_eq!(resolve(auto, &adapter(sz("6"), fixed, 2)), None);

        let jumbo = v("1514", None, false);
        let off = en(&[("1514", "Disabled"), ("9014", "9014 Bytes")], None);
        assert_eq!(resolve(jumbo, &adapter(RegCurrent::Dword(9014), off, 2)), Some(RegCurrent::Dword(1514)));
        assert_eq!(resolve(jumbo, &adapter(sz("9014"), int(1514, 9014, 1, None), 2)), Some(sz("1514")));
        assert_eq!(resolve(jumbo, &adapter(sz("9014"), int(1514, 9014, 500, None), 2)), Some(sz("1514")));
        assert_eq!(resolve(jumbo, &adapter(sz("9014"), int(4088, 9014, 1, None), 2)), None);
        assert_eq!(resolve(jumbo, &adapter(sz("9014"), int(1000, 9014, 500, None), 2)), None);
        assert_eq!(resolve(jumbo, &adapter(RegCurrent::Dword(0), NicParams::Bits, 2)), None);
    }

    #[test]
    fn a_dword_value_gets_a_dword_target_and_raw_is_never_touched() {
        let a = adapter(RegCurrent::Dword(256), int(32, 4096, 8, None), 2);
        assert_eq!(resolve(NicSet::Max, &a), Some(RegCurrent::Dword(4096)));
        let neg = adapter(RegCurrent::Dword(0), int(-5, -1, 1, None), 2);
        assert_eq!(resolve(NicSet::Max, &neg), None, "-1 doesn't fit a DWORD");
        let raw = RegCurrent::Raw { vtype: 3, bytes: vec![1] };
        for set in [NicSet::Off, NicSet::On, NicSet::Max, NicSet::RssQueuesMax, NicSet::OrBits(8), NicSet::DriverDefault] {
            assert_eq!(resolve(set, &adapter(raw.clone(), int(0, 1, 1, None), 2)), None, "{set:?}");
            assert_eq!(resolve(set, &adapter(raw.clone(), NicParams::Bits, 2)), None, "{set:?}");
        }
    }

    #[test]
    fn values_compare_across_types() {
        assert!(value_eq(&RegCurrent::Absent, &RegCurrent::Absent));
        assert!(!value_eq(&RegCurrent::Absent, &sz("")));
        assert!(!value_eq(&RegCurrent::Absent, &RegCurrent::Dword(0)));
        assert!(value_eq(&RegCurrent::Dword(5), &RegCurrent::Dword(5)));
        assert!(!value_eq(&RegCurrent::Dword(5), &RegCurrent::Dword(6)));
        assert!(value_eq(&sz(" 4 "), &sz("4")));
        assert!(value_eq(&sz("24"), &RegCurrent::Dword(24)));
        assert!(value_eq(&RegCurrent::Dword(24), &sz(" 24")));
        assert!(!value_eq(&sz("x"), &RegCurrent::Dword(0)));
        assert!(!value_eq(&sz("-1"), &RegCurrent::Dword(1)));
        let raw = RegCurrent::Raw { vtype: 3, bytes: vec![1] };
        assert!(value_eq(&raw, &raw.clone()));
        assert!(!value_eq(&raw, &RegCurrent::Dword(1)));
        assert!(!value_eq(&raw, &RegCurrent::Raw { vtype: 3, bytes: vec![2] }));
    }

    #[test]
    fn params_parse_only_known_types() {
        let enum_values = vec![("0".to_owned(), "Disabled".to_owned())];
        assert_eq!(
            parse_params("enum", Some("0"), None, None, None, enum_values.clone()),
            Some(NicParams::Enum { values: enum_values.clone(), default: Some("0".into()) })
        );
        assert_eq!(parse_params("ENUM", None, None, None, None, vec![]), None);
        assert_eq!(parse_params("int", Some("256"), Some("32"), Some("4096"), Some("8"), vec![]), Some(int(32, 4096, 8, Some("256"))));
        assert_eq!(parse_params("Long", None, None, Some("10"), None, vec![]), Some(int(0, 10, 1, None)));
        assert_eq!(parse_params("dword", Some(""), Some("1"), Some("2"), Some("0"), vec![]), Some(int(1, 2, 1, None)));
        assert_eq!(parse_params("int", None, None, None, None, vec![]), None, "missing max");
        assert_eq!(parse_params("int", None, None, Some("lots"), None, vec![]), None);
        assert_eq!(parse_params("edit", None, None, Some("10"), None, enum_values.clone()), None);
        assert_eq!(parse_params("", None, None, None, None, enum_values), None);
    }

    #[test]
    fn status_keywords_cover_the_catalog_once() {
        let list = status_keywords();
        assert!(list.contains(&("*JumboPacket", false)));
        assert!(list.contains(&("*SpeedDuplex", false)));
        assert!(list.contains(&("PnPCapabilities", true)));
        assert!(list.contains(&("*ReceiveBuffers", false)));
        let mut names: Vec<_> = list.iter().map(|(k, _)| *k).collect();
        names.sort_unstable();
        let before = names.len();
        names.dedup();
        assert_eq!(before, names.len());
    }

    #[test]
    fn display_values_use_the_driver_texts() {
        let params = en(&[("0", "Disabled"), (" 3 ", " Rx & Tx Enabled "), ("1", "Enabled")], Some("1"));
        assert_eq!(display_value(&params, &sz("3")), ("Rx & Tx Enabled".to_owned(), false));
        assert_eq!(display_value(&params, &RegCurrent::Dword(3)), ("Rx & Tx Enabled".to_owned(), false));
        assert_eq!(display_value(&params, &sz(" 1 ")), ("Enabled".to_owned(), true));
        assert_eq!(display_value(&params, &sz("7")), ("7".to_owned(), false), "unlisted value shows raw");
        assert_eq!(display_value(&params, &RegCurrent::Absent), ("Enabled".to_owned(), true));
        let odd_default = en(&[("0", "Disabled")], Some("9"));
        assert_eq!(display_value(&odd_default, &RegCurrent::Absent), ("9".to_owned(), true));
        let no_default = en(&[("0", "Disabled")], None);
        assert_eq!(display_value(&no_default, &RegCurrent::Absent), ("Not set".to_owned(), true));
        assert_eq!(display_value(&no_default, &sz("0")), ("Disabled".to_owned(), false));
    }

    #[test]
    fn display_values_for_int_bits_and_raw() {
        let p = int(0, 9000, 1, Some("256"));
        assert_eq!(display_value(&p, &RegCurrent::Dword(256)), ("256".to_owned(), true));
        assert_eq!(display_value(&p, &sz("512")), ("512".to_owned(), false));
        assert_eq!(display_value(&p, &RegCurrent::Absent), ("256".to_owned(), true));
        assert_eq!(display_value(&int(0, 9, 1, None), &RegCurrent::Absent), ("Not set".to_owned(), true));
        let on = "Windows can turn it off to save power".to_owned();
        let off = "Windows can't turn it off".to_owned();
        assert_eq!(display_value(&NicParams::Bits, &RegCurrent::Absent), (on.clone(), true));
        assert_eq!(display_value(&NicParams::Bits, &RegCurrent::Dword(0x100)), (on, false));
        assert_eq!(display_value(&NicParams::Bits, &RegCurrent::Dword(0x18)), (off.clone(), false));
        assert_eq!(display_value(&NicParams::Bits, &sz("24")), (off, false));
        let raw = RegCurrent::Raw { vtype: 3, bytes: vec![1] };
        assert_eq!(display_value(&p, &raw), ("Unreadable value".to_owned(), false));
        assert_eq!(display_value(&NicParams::Bits, &raw), ("Unreadable value".to_owned(), false));
        assert_eq!(display_value(&NicParams::Bits, &sz("x")), ("Unreadable value".to_owned(), false));
    }

    #[test]
    fn class_subkeys_are_validated() {
        assert_eq!(valid_class_subkey(r"{4d36e972-e325-11ce-bfc1-08002be10318}\0007"), Some("0007".into()));
        assert_eq!(valid_class_subkey(r"{4D36E972-E325-11CE-BFC1-08002BE10318}\0012"), Some("0012".into()));
        for bad in [
            r"{4d36e972-e325-11ce-bfc1-08002be10319}\0007",
            r"{4d36e972-e325-11ce-bfc1-08002be10318}\..",
            r"{4d36e972-e325-11ce-bfc1-08002be10318}\00007",
            r"{4d36e972-e325-11ce-bfc1-08002be10318}\007",
            r"{4d36e972-e325-11ce-bfc1-08002be10318}\000a",
            r"{4d36e972-e325-11ce-bfc1-08002be10318}\0007\x",
            r"{4d36e972-e325-11ce-bfc1-08002be10318}",
            r"0007",
            "",
        ] {
            assert_eq!(valid_class_subkey(bad), None, "{bad}");
        }
    }
}
