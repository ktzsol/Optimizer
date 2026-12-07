//! Run / RunOnce / policy Run keys, services, and Winlogon values (all registry-backed).

use core_types::{StartupScope, StartupSource, StartupState};
use winreg::RegKey;
use winreg::enums::{
    HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, KEY_READ, KEY_SET_VALUE, REG_BINARY,
};
use winreg::types::FromRegValue;

use crate::allowlist::is_never_service;
use crate::identity::strip_user_service_suffix;
use crate::raw::{ApprovedKey, Hive, RawEntry, ToggleTarget};

const APPROVED_BASE: &str = r"SOFTWARE\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved";

pub fn hive_root(hive: Hive) -> RegKey {
    RegKey::predef(match hive {
        Hive::Machine => HKEY_LOCAL_MACHINE,
        Hive::User => HKEY_CURRENT_USER,
    })
}

fn approved_path(key: ApprovedKey) -> String {
    format!(r"{APPROVED_BASE}\{}", key.subkey())
}

/// Reads an entry's enabled/disabled state. Windows stores it in the first byte of a binary
/// value: bit 0 set means disabled (observed 02/06 enabled, 03/07 disabled). A missing
/// record means enabled.
pub fn approved_state(hive: Hive, key: ApprovedKey, value_name: &str) -> StartupState {
    let Ok(approved) = hive_root(hive).open_subkey_with_flags(approved_path(key), KEY_READ) else {
        return StartupState::Enabled;
    };
    match approved.get_raw_value(value_name) {
        Ok(raw) if raw.vtype == REG_BINARY && raw.bytes.first().is_some_and(|b| b & 1 == 1) => StartupState::Disabled,
        _ => StartupState::Enabled,
    }
}

/// Raw bytes of an entry's `StartupApproved` value, or `None` when there's no such value.
pub fn approved_raw(hive: Hive, key: ApprovedKey, value_name: &str) -> Option<Vec<u8>> {
    let approved = hive_root(hive).open_subkey_with_flags(approved_path(key), KEY_READ).ok()?;
    let raw = approved.get_raw_value(value_name).ok()?;
    (raw.vtype == REG_BINARY).then(|| raw.bytes.to_vec())
}

/// Confirms a toggle can safely write `value_name`, returning its current raw bytes.
///
/// A missing value is fine (entries never toggled have none). A value that exists but isn't
/// a binary of at least 12 bytes is something we don't understand, so we refuse to overwrite it.
pub fn check_approved_writable(hive: Hive, key: ApprovedKey, value_name: &str) -> Result<Option<Vec<u8>>, String> {
    let Ok(approved) = hive_root(hive).open_subkey_with_flags(approved_path(key), KEY_READ) else {
        return Ok(None);
    };
    match approved.get_raw_value(value_name) {
        Ok(raw) if raw.vtype == REG_BINARY && raw.bytes.len() >= 12 => Ok(Some(raw.bytes.to_vec())),
        Ok(raw) => Err(format!(
            "StartupApproved value has an unexpected format ({:?}, {} bytes); not changing it",
            raw.vtype,
            raw.bytes.len()
        )),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(format!("could not read StartupApproved value: {e}")),
    }
}

const UNREADABLE_RECORD: &str =
    "Windows' on/off record for this entry has an unexpected format, so it's left alone";

/// The toggle for a `StartupApproved`-governed entry, read-only when its existing record is in a
/// form we refuse to overwrite.
pub fn approved_toggle(hive: Hive, key: ApprovedKey, value_name: &str) -> ToggleTarget {
    match check_approved_writable(hive, key, value_name) {
        Ok(_) => ToggleTarget::Approved { hive, key, value_name: value_name.to_owned() },
        Err(_) => ToggleTarget::ReadOnly(UNREADABLE_RECORD.to_owned()),
    }
}

/// Writes an entry's `StartupApproved` value (creating the key if needed).
pub fn write_approved(hive: Hive, key: ApprovedKey, value_name: &str, bytes: &[u8]) -> std::io::Result<()> {
    use winreg::RegValue;
    let (approved, _) = hive_root(hive).create_subkey_with_flags(approved_path(key), KEY_SET_VALUE | KEY_READ)?;
    approved.set_raw_value(value_name, &RegValue { bytes: bytes.to_vec().into(), vtype: REG_BINARY })
}

struct RunLocation {
    hive: Hive,
    path: &'static str,
    source: StartupSource,
    approved: Option<ApprovedKey>,
    label: &'static str,
}

const RUN_LOCATIONS: &[RunLocation] = &[
    RunLocation {
        hive: Hive::Machine,
        path: r"SOFTWARE\Microsoft\Windows\CurrentVersion\Run",
        source: StartupSource::Run,
        approved: Some(ApprovedKey::Run),
        label: r"HKLM\...\CurrentVersion\Run",
    },
    RunLocation {
        hive: Hive::Machine,
        path: r"SOFTWARE\WOW6432Node\Microsoft\Windows\CurrentVersion\Run",
        source: StartupSource::Run,
        approved: Some(ApprovedKey::Run32),
        label: r"HKLM\...\WOW6432Node\...\Run",
    },
    RunLocation {
        hive: Hive::User,
        path: r"SOFTWARE\Microsoft\Windows\CurrentVersion\Run",
        source: StartupSource::Run,
        approved: Some(ApprovedKey::Run),
        label: r"HKCU\...\CurrentVersion\Run",
    },
    RunLocation {
        hive: Hive::Machine,
        path: r"SOFTWARE\Microsoft\Windows\CurrentVersion\RunOnce",
        source: StartupSource::RunOnce,
        approved: None,
        label: r"HKLM\...\CurrentVersion\RunOnce",
    },
    RunLocation {
        hive: Hive::User,
        path: r"SOFTWARE\Microsoft\Windows\CurrentVersion\RunOnce",
        source: StartupSource::RunOnce,
        approved: None,
        label: r"HKCU\...\CurrentVersion\RunOnce",
    },
    RunLocation {
        hive: Hive::Machine,
        path: r"SOFTWARE\Microsoft\Windows\CurrentVersion\Policies\Explorer\Run",
        source: StartupSource::PolicyRun,
        approved: None,
        label: r"HKLM\...\Policies\Explorer\Run",
    },
    RunLocation {
        hive: Hive::User,
        path: r"SOFTWARE\Microsoft\Windows\CurrentVersion\Policies\Explorer\Run",
        source: StartupSource::PolicyRun,
        approved: None,
        label: r"HKCU\...\Policies\Explorer\Run",
    },
];

fn scope_of(hive: Hive) -> StartupScope {
    match hive {
        Hive::Machine => StartupScope::Machine,
        Hive::User => StartupScope::User,
    }
}

pub fn run_entries(warnings: &mut Vec<String>) -> Vec<RawEntry> {
    let mut out = Vec::new();
    for loc in RUN_LOCATIONS {
        let key = match hive_root(loc.hive).open_subkey_with_flags(loc.path, KEY_READ) {
            Ok(key) => key,
            // A missing key just means nothing is registered there.
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            Err(e) => {
                warnings.push(format!("Could not read {}: {e}", loc.label));
                continue;
            }
        };
        for value in key.enum_values().flatten() {
            let (name, raw) = value;
            let Ok(command) = String::from_reg_value(&raw) else { continue };
            let (state, toggle) = match loc.approved {
                Some(approved) => (
                    approved_state(loc.hive, approved, &name),
                    approved_toggle(loc.hive, approved, &name),
                ),
                None => (
                    StartupState::Enabled,
                    ToggleTarget::ReadOnly("Run-once and policy entries can't be toggled".to_owned()),
                ),
            };
            out.push(RawEntry {
                name,
                source: loc.source,
                scope: scope_of(loc.hive),
                location: loc.label.to_owned(),
                command,
                state,
                toggle,
                target_override: None,
                winlogon_deviation: None,
                group: None,
                note: None,
                dependents: Vec::new(),
            });
        }
    }
    out
}

/// Type bits: own-process (0x10) or share-process (0x20) services; drivers are excluded.
const SERVICE_WIN32_MASK: u32 = 0x30;
/// Per-user service instance (name carries a per-logon suffix).
const SERVICE_USER_INSTANCE: u32 = 0x80;
const SERVICE_AUTO_START: u32 = 2;
const SERVICE_MANUAL_START: u32 = 3;

/// `ImagePath` as the SCM would resolve it: expands the `\SystemRoot\` and bare `system32\`
/// forms, and drops the `\??\` prefix.
pub fn normalize_image_path(path: &str) -> String {
    let trimmed = path.trim();
    if let Some(rest) = strip_prefix_ignore_ascii_case(trimmed, "\\systemroot\\") {
        format!("%SystemRoot%\\{rest}")
    } else if let Some(rest) = strip_prefix_ignore_ascii_case(trimmed, "\\??\\") {
        rest.to_owned()
    } else if strip_prefix_ignore_ascii_case(trimmed, "system32\\").is_some() {
        format!("%SystemRoot%\\{trimmed}")
    } else {
        trimmed.to_owned()
    }
}

/// `str::strip_prefix` that ignores ASCII case. Compares in place, so the returned slice is
/// always valid for the original string (unlike offsets computed on a lowercased copy).
fn strip_prefix_ignore_ascii_case<'a>(s: &'a str, prefix: &str) -> Option<&'a str> {
    let head = s.get(..prefix.len())?;
    head.eq_ignore_ascii_case(prefix).then(|| &s[prefix.len()..])
}

const SERVICE_READ_ONLY: &str = "Windows service the system relies on, so it's left alone";
const SERVICE_PER_USER_READ_ONLY: &str = "Per-user service instance; it follows its template service";

/// What one service key says, read in a single pass.
pub(crate) struct ServiceKey {
    pub name: String,
    pub start: u32,
    pub kind: u32,
    pub image: Option<String>,
    display: String,
    depends_on: Vec<String>,
    service_dll: Option<String>,
}

pub(crate) fn read_service_key(services: &RegKey, name: &str) -> Option<ServiceKey> {
    let svc = services.open_subkey_with_flags(name, KEY_READ).ok()?;
    let display = svc
        .get_value::<String, _>("DisplayName")
        .ok()
        .filter(|d| !d.trim().is_empty() && !d.starts_with('@'))
        .unwrap_or_else(|| name.to_owned());
    Some(ServiceKey {
        name: name.to_owned(),
        start: svc.get_value("Start").unwrap_or(u32::MAX),
        kind: svc.get_value("Type").unwrap_or(0),
        image: svc.get_value::<String, _>("ImagePath").ok(),
        display,
        depends_on: svc.get_value::<Vec<String>, _>("DependOnService").unwrap_or_default(),
        // Shared svchost hosts load the real code from Parameters\ServiceDll.
        service_dll: svc
            .open_subkey_with_flags("Parameters", KEY_READ)
            .ok()
            .and_then(|p| p.get_value::<String, _>("ServiceDll").ok())
            .map(|dll| normalize_image_path(&dll)),
    })
}

/// Lowercased service name -> display names of services that list it as a dependency and start
/// at boot, system start or automatically.
fn reverse_dependencies(all: &[ServiceKey]) -> std::collections::HashMap<String, Vec<String>> {
    let mut map: std::collections::HashMap<String, Vec<String>> = std::collections::HashMap::new();
    for svc in all.iter().filter(|s| s.start <= SERVICE_AUTO_START) {
        for dep in &svc.depends_on {
            // `+Group` entries name load-order groups, not services.
            if dep.is_empty() || dep.starts_with('+') {
                continue;
            }
            let list = map.entry(dep.to_lowercase()).or_default();
            if !list.contains(&svc.display) {
                list.push(svc.display.clone());
            }
        }
    }
    map
}

pub fn service_entries(warnings: &mut Vec<String>) -> Vec<RawEntry> {
    let services = match RegKey::predef(HKEY_LOCAL_MACHINE).open_subkey_with_flags(r"SYSTEM\CurrentControlSet\Services", KEY_READ) {
        Ok(k) => k,
        Err(e) => {
            warnings.push(format!("Could not read services: {e}"));
            return Vec::new();
        }
    };

    let all: Vec<ServiceKey> = services.enum_keys().flatten().filter_map(|n| read_service_key(&services, &n)).collect();
    let dependents = reverse_dependencies(&all);
    let disabled_by_us: std::collections::HashSet<String> =
        crate::svc::disabled_by_us_all().into_iter().map(|n| n.to_lowercase()).collect();

    let mut seen = std::collections::HashSet::new();
    let mut out = Vec::new();
    for svc in &all {
        if svc.kind & SERVICE_WIN32_MASK == 0 {
            continue;
        }
        // Enabled: automatic. Disabled: manual, but only if this app switched it (recorded in HKLM).
        let state = if svc.start == SERVICE_AUTO_START {
            StartupState::Enabled
        } else if svc.start == SERVICE_MANUAL_START && disabled_by_us.contains(&svc.name.to_lowercase()) {
            StartupState::Disabled
        } else {
            continue;
        };
        let Some(image) = &svc.image else { continue };

        let per_user = svc.kind & SERVICE_USER_INSTANCE != 0;
        let display_name = if per_user { strip_user_service_suffix(&svc.name).to_owned() } else { svc.name.clone() };
        // Several sessions can each have an instance; list the service once.
        if !seen.insert(display_name.to_lowercase()) {
            continue;
        }

        let toggle = if per_user {
            ToggleTarget::ReadOnly(SERVICE_PER_USER_READ_ONLY.to_owned())
        } else if is_never_service(&svc.name) {
            ToggleTarget::ReadOnly(SERVICE_READ_ONLY.to_owned())
        } else {
            ToggleTarget::Service { name: svc.name.clone() }
        };

        out.push(RawEntry {
            name: display_name.clone(),
            source: StartupSource::Service,
            scope: StartupScope::Machine,
            location: format!(r"HKLM\SYSTEM\CurrentControlSet\Services\{display_name}"),
            command: normalize_image_path(image),
            state,
            toggle,
            target_override: svc.service_dll.clone(),
            winlogon_deviation: None,
            group: None,
            note: None,
            dependents: dependents.get(&svc.name.to_lowercase()).cloned().unwrap_or_default(),
        });
    }
    out
}

const WINLOGON_PATH: &str = r"SOFTWARE\Microsoft\Windows NT\CurrentVersion\Winlogon";
const WINDOWS_NT_WINDOWS: &str = r"SOFTWARE\Microsoft\Windows NT\CurrentVersion\Windows";

/// Splits a Winlogon comma list; `Userinit`'s default ends with a trailing comma.
fn items(value: &str) -> Vec<String> {
    value.split(',').map(str::trim).filter(|s| !s.is_empty()).map(str::to_owned).collect()
}

fn is_default_item(value_name: &str, item: &str, system_root: &str) -> bool {
    let lower = item.to_lowercase();
    match value_name {
        "Shell" => lower == "explorer.exe",
        "Userinit" => lower == format!("{}\\system32\\userinit.exe", system_root.to_lowercase()),
        _ => false,
    }
}

const WINLOGON_READ_ONLY: &str = "Winlogon values can stop the PC from logging in, so they are read-only";

/// One entry per item of a Winlogon comma list.
///
/// Items need distinct names (and therefore ids): a second item appended to `Userinit` or
/// `Shell` is exactly how this location is abused, and identical ids would collapse it into
/// the legitimate first item.
fn winlogon_item_entries(
    value_name: &str,
    value: &str,
    scope: StartupScope,
    location: &str,
    system_root: &str,
    always_deviant: bool,
) -> Vec<RawEntry> {
    items(value)
        .into_iter()
        .map(|item| {
            let default = !always_deviant && is_default_item(value_name, &item, system_root);
            let name = if default { value_name.to_owned() } else { format!("{value_name}: {item}") };
            let mut entry =
                RawEntry::read_only(name, StartupSource::Winlogon, scope, location, item.clone(), WINLOGON_READ_ONLY);
            if !default {
                entry.winlogon_deviation = Some(if always_deviant {
                    format!("{value_name} is set to \"{item}\"")
                } else {
                    format!("{value_name} contains \"{item}\"")
                });
            }
            entry
        })
        .collect()
}

pub fn winlogon_entries(warnings: &mut Vec<String>) -> Vec<RawEntry> {
    let system_root = std::env::var("SystemRoot").unwrap_or_else(|_| "C:\\Windows".to_owned());
    let mut out = Vec::new();
    let reason = WINLOGON_READ_ONLY;

    match RegKey::predef(HKEY_LOCAL_MACHINE).open_subkey_with_flags(WINLOGON_PATH, KEY_READ) {
        Ok(key) => {
            for value_name in ["Shell", "Userinit"] {
                let Ok(value) = key.get_value::<String, _>(value_name) else { continue };
                let location = format!(r"HKLM\...\Winlogon\{value_name}");
                out.extend(winlogon_item_entries(value_name, &value, StartupScope::Machine, &location, &system_root, false));
            }
        }
        Err(e) => warnings.push(format!("Could not read Winlogon: {e}")),
    }

    // A per-user Shell override replaces the machine Shell for that user: always notable.
    if let Ok(key) = RegKey::predef(HKEY_CURRENT_USER).open_subkey_with_flags(WINLOGON_PATH, KEY_READ)
        && let Ok(value) = key.get_value::<String, _>("Shell")
    {
        out.extend(winlogon_item_entries(
            "Shell (user override)",
            &value,
            StartupScope::User,
            r"HKCU\...\Winlogon\Shell",
            &system_root,
            true,
        ));
    }

    // Legacy values that still auto-start programs when non-empty.
    if let Ok(key) = RegKey::predef(HKEY_LOCAL_MACHINE).open_subkey_with_flags(WINDOWS_NT_WINDOWS, KEY_READ) {
        for value_name in ["Load", "Run"] {
            if let Ok(value) = key.get_value::<String, _>(value_name)
                && !value.trim().is_empty()
            {
                let mut entry = RawEntry::read_only(
                    value_name,
                    StartupSource::Winlogon,
                    StartupScope::Machine,
                    format!(r"HKLM\...\NT\CurrentVersion\Windows\{value_name}"),
                    value.clone(),
                    reason,
                );
                entry.winlogon_deviation = Some(format!("legacy {value_name} auto-start is set"));
                out.push(entry);
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn image_paths_are_normalised() {
        assert_eq!(normalize_image_path("\\SystemRoot\\System32\\drivers\\x.sys"), "%SystemRoot%\\System32\\drivers\\x.sys");
        assert_eq!(normalize_image_path("\\??\\C:\\x\\y.exe"), "C:\\x\\y.exe");
        assert_eq!(normalize_image_path("system32\\svchost.exe -k netsvcs"), "%SystemRoot%\\system32\\svchost.exe -k netsvcs");
        assert_eq!(normalize_image_path("  \"C:\\a b\\c.exe\" -x "), "\"C:\\a b\\c.exe\" -x");
    }

    #[test]
    fn image_path_normalisation_survives_non_ascii_input() {
        for p in ["İİİİİİİİİİİİ", "\\SystemRoot\\İİ\\x.sys", "\\??\\Ⱥ:\\x", "system32\\İ.exe", "\\", "", "İ"] {
            let _ = normalize_image_path(p);
        }
        assert_eq!(normalize_image_path("\\SYSTEMROOT\\system32\\x.sys"), "%SystemRoot%\\system32\\x.sys");
    }

    #[test]
    fn random_hostile_values_never_panic() {
        const PIECES: &[&str] = &[
            "\\SystemRoot\\", "\\??\\", "system32\\", "SYSTEM32\\", "İ", "Ⱥ", "K", "ß", "\\", "/", ",", " ", "\"",
            "explorer.exe", "userinit.exe", "x", "日本", "\u{307}", "\u{0}",
        ];
        let mut seed: u64 = 0x9E37_79B9_7F4A_7C15;
        let mut next = move || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed
        };
        for _ in 0..20_000 {
            let len = (next() % 10) as usize;
            let value: String = (0..len).map(|_| PIECES[(next() % PIECES.len() as u64) as usize]).collect();
            let _ = normalize_image_path(&value);
            let _ = winlogon_item_entries("Userinit", &value, StartupScope::Machine, "loc", "C:\\Windows", false);
            let _ = winlogon_item_entries("Shell (user override)", &value, StartupScope::User, "loc", "C:\\Windows", true);
        }
    }

    #[test]
    fn winlogon_lists_split_on_commas() {
        assert_eq!(items("C:\\WINDOWS\\system32\\userinit.exe,"), vec!["C:\\WINDOWS\\system32\\userinit.exe"]);
        assert_eq!(items("explorer.exe, evil.exe"), vec!["explorer.exe", "evil.exe"]);
    }

    #[test]
    fn extra_userinit_item_gets_its_own_entry_and_id() {
        use crate::identity::entry_id;
        let value = "C:\\Windows\\system32\\userinit.exe, C:\\Users\\bob\\AppData\\evil.exe";
        let entries = winlogon_item_entries("Userinit", value, StartupScope::Machine, "loc", "C:\\Windows", false);
        assert_eq!(entries.len(), 2);
        assert!(entries[0].winlogon_deviation.is_none());
        assert!(entries[1].winlogon_deviation.is_some(), "the appended item must be flagged");
        let ids: Vec<_> = entries
            .iter()
            .map(|e| entry_id(e.source, e.scope, &e.location, &e.name))
            .collect();
        assert_ne!(ids[0], ids[1]);
        assert!(entries[1].command.contains("evil.exe"));
    }

    #[test]
    fn userinit_default_keeps_its_plain_name_across_trailing_comma() {
        let entries = winlogon_item_entries("Userinit", "C:\\WINDOWS\\system32\\userinit.exe,", StartupScope::Machine, "loc", "C:\\Windows", false);
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].name, "Userinit");
        assert!(entries[0].winlogon_deviation.is_none());
    }

    #[test]
    fn user_shell_override_is_always_deviant_per_item() {
        let entries = winlogon_item_entries("Shell (user override)", "explorer.exe, bad.exe", StartupScope::User, "loc", "C:\\Windows", true);
        assert_eq!(entries.len(), 2);
        assert!(entries.iter().all(|e| e.winlogon_deviation.is_some()));
        assert_ne!(entries[0].name, entries[1].name);
    }

    #[test]
    fn winlogon_defaults_are_recognised_case_insensitively() {
        assert!(is_default_item("Shell", "Explorer.EXE", "C:\\Windows"));
        assert!(!is_default_item("Shell", "explorer.exe /x", "C:\\Windows"));
        assert!(is_default_item("Userinit", "C:\\WINDOWS\\system32\\userinit.exe", "C:\\Windows"));
        assert!(!is_default_item("Userinit", "C:\\Users\\bob\\userinit.exe", "C:\\Windows"));
    }

    #[test]
    fn this_machines_run_entries_load() {
        let mut warnings = Vec::new();
        let entries = run_entries(&mut warnings);
        assert!(warnings.is_empty(), "{warnings:?}");
        // Every Run value must produce a non-empty command and a stable location label.
        for e in &entries {
            assert!(!e.command.trim().is_empty(), "{e:?}");
            assert!(e.location.starts_with("HK"), "{e:?}");
        }
    }

    #[test]
    fn this_machines_services_load_and_svchost_services_resolve_their_dll() {
        let mut warnings = Vec::new();
        let services = service_entries(&mut warnings);
        assert!(warnings.is_empty(), "{warnings:?}");
        assert!(services.len() > 10);
        let svchost_with_dll = services
            .iter()
            .filter(|s| s.command.to_lowercase().contains("svchost.exe") && s.target_override.is_some())
            .count();
        assert!(svchost_with_dll > 5, "expected svchost services to resolve ServiceDll");
        // Per-user instance suffixes must never leak into names.
        assert!(services.iter().all(|s| !s.name.contains("_1") || s.name.len() < 40));
    }

    #[test]
    fn this_machines_winlogon_is_read_without_deviation() {
        let mut warnings = Vec::new();
        let entries = winlogon_entries(&mut warnings);
        assert!(warnings.is_empty(), "{warnings:?}");
        assert!(entries.iter().any(|e| e.name == "Shell"));
        assert!(entries.iter().any(|e| e.name == "Userinit"));
        for e in &entries {
            assert!(matches!(e.toggle, ToggleTarget::ReadOnly(_)));
        }
    }
}
