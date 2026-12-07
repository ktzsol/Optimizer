//! Store (MSIX) app `StartupTask`s, read from the per-user AppModel registry and the package
//! manifest. The on/off switch is the `State` value Windows Settings writes (Apps > Startup).

use core_types::{StartupScope, StartupSource, StartupState};
use winreg::RegKey;
use winreg::enums::{HKEY_CURRENT_USER, KEY_READ, KEY_SET_VALUE};

use crate::raw::{RawEntry, ToggleTarget};

const APPMODEL: &str = r"Software\Classes\Local Settings\Software\Microsoft\Windows\CurrentVersion\AppModel";

fn system_app_data() -> String {
    format!(r"{APPMODEL}\SystemAppData")
}

fn packages_key() -> String {
    format!(r"{APPMODEL}\Repository\Packages")
}

/// `Name_Version_Arch_ResourceId_PublisherId` split into its parts, or `None` for other shapes.
fn split_full_name(full: &str) -> Option<[&str; 5]> {
    let mut parts = full.split('_');
    let parsed = [parts.next()?, parts.next()?, parts.next()?, parts.next()?, parts.next()?];
    (parts.next().is_none() && !parsed[0].is_empty() && !parsed[4].is_empty()).then_some(parsed)
}

/// Package family name (`Name_PublisherId`) of a package full name.
pub fn family_of_full_name(full: &str) -> Option<String> {
    let p = split_full_name(full)?;
    Some(format!("{}_{}", p[0], p[4]))
}

/// Numeric components of the version part, for comparing `10.0.9` above `10.0.10`-style strings correctly.
fn version_of(full: &str) -> Vec<u64> {
    split_full_name(full)
        .map(|p| p[1].split('.').map(|n| n.parse().unwrap_or(0)).collect())
        .unwrap_or_default()
}

/// The best package full name for `family`: prefer the main package (empty ResourceId, not a
/// language/scale resource package), then the highest version (compared numerically).
pub fn pick_package(full_names: &[String], family: &str) -> Option<String> {
    full_names
        .iter()
        .filter(|n| family_of_full_name(n).is_some_and(|f| f.eq_ignore_ascii_case(family)))
        .max_by_key(|n| (split_full_name(n).is_some_and(|p| p[3].is_empty()), version_of(n)))
        .cloned()
}

#[derive(Debug, Default, PartialEq, Eq)]
pub struct ManifestInfo {
    /// `Executable` of the task's Extension, else of the enclosing Application.
    pub executable: Option<String>,
    /// The task's `DisplayName` attribute (may be an `ms-resource:` reference).
    pub task_display: Option<String>,
}

/// Finds the `StartupTask` with `task_id` in an `AppxManifest.xml` (any namespace).
pub fn parse_manifest(xml: &str, task_id: &str) -> Option<ManifestInfo> {
    let doc = roxmltree::Document::parse(xml).ok()?;
    let task = doc
        .descendants()
        .find(|n| n.is_element() && n.tag_name().name() == "StartupTask" && n.attribute("TaskId").is_some_and(|t| t.eq_ignore_ascii_case(task_id)))?;
    let attr = |n: Option<roxmltree::Node<'_, '_>>, a: &str| n.and_then(|n| n.attribute(a)).filter(|v| !v.is_empty()).map(str::to_owned);
    let extension = task.parent_element();
    let application = task.ancestors().find(|n| n.is_element() && n.tag_name().name() == "Application");
    Some(ManifestInfo {
        executable: attr(extension, "Executable").or_else(|| attr(application, "Executable")),
        task_display: task.attribute("DisplayName").filter(|v| !v.is_empty()).map(str::to_owned),
    })
}

/// Entry state and, when Windows policy or an unknown value controls it, why it can't be toggled.
fn interpret_state(state: u32) -> (StartupState, Option<&'static str>) {
    match state {
        0 | 1 => (StartupState::Disabled, None),
        2 => (StartupState::Enabled, None),
        3 => (StartupState::Disabled, Some("Set by policy")),
        4 => (StartupState::Enabled, Some("Set by policy")),
        _ => (StartupState::Disabled, Some("Unknown startup state")),
    }
}

fn is_resource_ref(s: &str) -> bool {
    s.trim_start().to_ascii_lowercase().starts_with("ms-resource:")
}

/// Resolves an `ms-resource:` reference of a package through the shell, best effort.
fn load_resource(full_name: &str, reference: &str) -> Option<String> {
    use windows::Win32::UI::Shell::SHLoadIndirectString;
    use windows::core::HSTRING;
    let source = HSTRING::from(format!("@{{{full_name}?{reference}}}"));
    let mut out = [0u16; 260];
    // SAFETY: `source` is a valid NUL-terminated string and `out` is a writable buffer of the stated size.
    unsafe { SHLoadIndirectString(&source, &mut out, None) }.ok()?;
    let len = out.iter().position(|&c| c == 0).unwrap_or(out.len());
    let text = String::from_utf16_lossy(&out[..len]);
    (!text.trim().is_empty()).then_some(text)
}

/// The resource references worth trying for `reference` (e.g. `ms-resource:AppName`): the reference
/// itself, then, for a short one (no `//`), the fully qualified forms packages commonly use.
fn resource_candidates(full_name: &str, reference: &str) -> Vec<String> {
    let reference = reference.trim();
    let mut out = vec![reference.to_owned()];
    let short = reference.get("ms-resource:".len()..).filter(|r| is_resource_ref(reference) && !r.contains("//"));
    if let Some(short) = short.map(|r| r.trim_start_matches('/')).filter(|r| !r.is_empty())
        && let Some(package) = full_name.split('_').next().filter(|n| !n.is_empty())
    {
        out.push(format!("ms-resource://{package}/Resources/{short}"));
        out.push(format!("ms-resource://{package}/{short}"));
    }
    out
}

struct PackageInfo {
    full_name: String,
    root: Option<String>,
    display_name: Option<String>,
}

fn package_info(full_names: &[String], family: &str) -> Option<PackageInfo> {
    let full_name = pick_package(full_names, family)?;
    let key = RegKey::predef(HKEY_CURRENT_USER)
        .open_subkey_with_flags(format!(r"{}\{full_name}", packages_key()), KEY_READ)
        .ok();
    let value = |n: &str| key.as_ref().and_then(|k| k.get_value::<String, _>(n).ok()).filter(|v| !v.is_empty());
    Some(PackageInfo { root: value("PackageRootFolder"), display_name: value("DisplayName"), full_name })
}

/// The first usable name: plain text, else a resolved resource reference, else the package name.
fn resolve_name(info: Option<&PackageInfo>, task_display: Option<&str>, family: &str) -> String {
    let candidates = [task_display, info.and_then(|i| i.display_name.as_deref())];
    for c in candidates.into_iter().flatten() {
        if !is_resource_ref(c) {
            return c.to_owned();
        }
    }
    if let Some(info) = info {
        for c in candidates.into_iter().flatten() {
            for candidate in resource_candidates(&info.full_name, c) {
                if let Some(text) = load_resource(&info.full_name, &candidate) {
                    return text;
                }
            }
        }
        if let Some(name) = info.full_name.split('_').next().filter(|n| !n.is_empty()) {
            return name.to_owned();
        }
    }
    family.to_owned()
}

pub fn packaged_entries(_warnings: &mut Vec<String>) -> Vec<RawEntry> {
    // Missing keys just mean no packaged startup tasks; this source never warns.
    let Ok(base) = RegKey::predef(HKEY_CURRENT_USER).open_subkey_with_flags(system_app_data(), KEY_READ) else {
        return Vec::new();
    };
    let full_names: Vec<String> = RegKey::predef(HKEY_CURRENT_USER)
        .open_subkey_with_flags(packages_key(), KEY_READ)
        .map(|k| k.enum_keys().flatten().collect())
        .unwrap_or_default();

    let mut out = Vec::new();
    for family in base.enum_keys().flatten() {
        let Ok(family_key) = base.open_subkey_with_flags(&family, KEY_READ) else { continue };
        let mut family_entries: Vec<RawEntry> = Vec::new();
        for task_id in family_key.enum_keys().flatten() {
            let Ok(task_key) = family_key.open_subkey_with_flags(&task_id, KEY_READ) else { continue };
            let Ok(state) = task_key.get_value::<u32, _>("State") else { continue };
            let (entry_state, readonly) = interpret_state(state);

            let info = package_info(&full_names, &family);
            let manifest = info
                .as_ref()
                .and_then(|i| i.root.as_ref())
                .and_then(|root| std::fs::read_to_string(format!("{}\\AppxManifest.xml", root.trim_end_matches('\\'))).ok())
                .and_then(|xml| parse_manifest(&xml, &task_id));
            let target_override = info.as_ref().and_then(|i| i.root.as_ref()).zip(manifest.as_ref().and_then(|m| m.executable.as_ref())).map(
                |(root, exe)| format!("{}\\{}", root.trim_end_matches('\\'), exe.replace('/', "\\")),
            );
            let name = resolve_name(info.as_ref(), manifest.as_ref().and_then(|m| m.task_display.as_deref()), &family);

            family_entries.push(RawEntry {
                name,
                source: StartupSource::PackagedApp,
                scope: StartupScope::User,
                location: format!("Store app {family}"),
                command: if info.is_some() { format!("{family}!{task_id}") } else { family.clone() },
                state: entry_state,
                toggle: match readonly {
                    Some(reason) => ToggleTarget::ReadOnly(reason.to_owned()),
                    None => ToggleTarget::Packaged { family: family.clone(), task_id: task_id.clone() },
                },
                target_override,
                winlogon_deviation: None,
                group: None,
                note: None,
                dependents: Vec::new(),
            });
        }
        // Two tasks of one app can resolve to the same display name; ids hash the name, so keep them apart.
        if family_entries.len() > 1 {
            let names: Vec<String> = family_entries.iter().map(|e| e.name.to_lowercase()).collect();
            for (i, e) in family_entries.iter_mut().enumerate() {
                if names.iter().filter(|n| **n == names[i]).count() > 1
                    && let ToggleTarget::Packaged { task_id, .. } = &e.toggle
                {
                    e.name = format!("{} ({task_id})", e.name);
                }
            }
        }
        out.extend(family_entries);
    }
    out
}

fn task_key_path(family: &str, task_id: &str) -> Result<String, String> {
    if family.is_empty() || task_id.is_empty() || family.contains(['\\', '/']) || task_id.contains(['\\', '/']) {
        return Err("invalid packaged app startup task".to_owned());
    }
    Ok(format!(r"{}\{family}\{task_id}", system_app_data()))
}

/// Current `State` of a packaged startup task. Never creates the key.
pub fn read_task_state(family: &str, task_id: &str) -> Result<u32, String> {
    let key = RegKey::predef(HKEY_CURRENT_USER)
        .open_subkey_with_flags(task_key_path(family, task_id)?, KEY_READ)
        .map_err(|e| format!("startup task not found: {e}"))?;
    key.get_value::<u32, _>("State").map_err(|e| format!("could not read the startup task state: {e}"))
}

/// Mirrors what Windows Settings writes. Enable: `State`=2 and `UserEnabledStartupOnce`=1
/// (`LastDisabledTime` untouched). Disable: `State`=1 and `LastDisabledTime`=unix seconds
/// (`UserEnabledStartupOnce` untouched). Never creates the key.
pub fn write_task_state(family: &str, task_id: &str, enabled: bool, now_unix: u64) -> Result<(), String> {
    let key = RegKey::predef(HKEY_CURRENT_USER)
        .open_subkey_with_flags(task_key_path(family, task_id)?, KEY_READ | KEY_SET_VALUE)
        .map_err(|e| format!("startup task not found: {e}"))?;
    let write = |r: std::io::Result<()>| r.map_err(|e| format!("could not write the startup task: {e}"));
    if enabled {
        write(key.set_value("State", &2u32))?;
        write(key.set_value("UserEnabledStartupOnce", &1u32))
    } else {
        write(key.set_value("State", &1u32))?;
        write(key.set_value("LastDisabledTime", &now_unix))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn short_resource_references_also_try_qualified_forms() {
        let c = resource_candidates("Microsoft.WindowsTerminal_1.0.0.0_x64__8wekyb3d8bbwe", "ms-resource:AppName");
        assert_eq!(
            c,
            [
                "ms-resource:AppName",
                "ms-resource://Microsoft.WindowsTerminal/Resources/AppName",
                "ms-resource://Microsoft.WindowsTerminal/AppName",
            ]
        );
        // A reference that is already qualified is tried as is.
        assert_eq!(resource_candidates("A_1_x64__p", "ms-resource://A/Resources/X"), ["ms-resource://A/Resources/X"]);
    }

    #[test]
    fn full_names_map_to_families() {
        assert_eq!(
            family_of_full_name("Elgato.WaveLink_2.0.1.0_x64__abcdef123").as_deref(),
            Some("Elgato.WaveLink_abcdef123")
        );
        assert_eq!(family_of_full_name("Microsoft.WindowsTerminal_1.20.0.0_neutral_~_8wekyb3d8bbwe"), Some("Microsoft.WindowsTerminal_8wekyb3d8bbwe".to_owned()));
        assert_eq!(family_of_full_name("NotAPackage"), None);
        assert_eq!(family_of_full_name("a_b_c_d_e_f"), None);
    }

    #[test]
    fn package_pick_prefers_main_package_then_highest_numeric_version() {
        let names: Vec<String> = [
            "App.One_1.9.0.0_x64__pub",
            "App.One_1.10.0.0_x64__pub",
            "App.One_1.99.0.0_x64_en-us_pub",
            "Other.App_5.0.0.0_x64__pub",
        ]
        .map(String::from)
        .to_vec();
        assert_eq!(pick_package(&names, "App.One_pub").as_deref(), Some("App.One_1.10.0.0_x64__pub"));
        assert_eq!(pick_package(&names, "app.one_PUB").as_deref(), Some("App.One_1.10.0.0_x64__pub"));
        assert_eq!(pick_package(&names, "Missing_pub"), None);
    }

    #[test]
    fn manifest_executable_on_the_extension_wins() {
        let xml = r#"<Package xmlns="http://schemas.microsoft.com/appx/manifest/foundation/windows10"
            xmlns:uap5="http://schemas.microsoft.com/appx/manifest/uap/windows10/5">
          <Applications><Application Id="App" Executable="app.exe">
            <Extensions>
              <uap5:Extension Category="windows.startupTask" Executable="helper\login.exe" EntryPoint="Windows.FullTrustApplication">
                <uap5:StartupTask TaskId="MyTask" Enabled="false" DisplayName="ms-resource:TaskName"/>
              </uap5:Extension>
            </Extensions>
          </Application></Applications></Package>"#;
        let info = parse_manifest(xml, "mytask").unwrap();
        assert_eq!(info.executable.as_deref(), Some("helper\\login.exe"));
        assert_eq!(info.task_display.as_deref(), Some("ms-resource:TaskName"));
        assert!(parse_manifest(xml, "other").is_none());
    }

    #[test]
    fn manifest_executable_falls_back_to_the_application() {
        let xml = r#"<Package xmlns="http://schemas.microsoft.com/appx/manifest/foundation/windows10"
            xmlns:desktop="http://schemas.microsoft.com/appx/manifest/desktop/windows10">
          <Applications><Application Id="App" Executable="WindowsTerminal.exe">
            <Extensions>
              <desktop:Extension Category="windows.startupTask">
                <desktop:StartupTask TaskId="StartTerminalOnLoginTask" Enabled="false" DisplayName="Terminal"/>
              </desktop:Extension>
            </Extensions>
          </Application></Applications></Package>"#;
        let info = parse_manifest(xml, "StartTerminalOnLoginTask").unwrap();
        assert_eq!(info.executable.as_deref(), Some("WindowsTerminal.exe"));
        assert_eq!(info.task_display.as_deref(), Some("Terminal"));
        assert!(parse_manifest("not xml", "x").is_none());
    }

    #[test]
    fn state_values_map_to_entry_state_and_policy() {
        assert_eq!(interpret_state(0), (StartupState::Disabled, None));
        assert_eq!(interpret_state(1), (StartupState::Disabled, None));
        assert_eq!(interpret_state(2), (StartupState::Enabled, None));
        assert_eq!(interpret_state(3), (StartupState::Disabled, Some("Set by policy")));
        assert_eq!(interpret_state(4), (StartupState::Enabled, Some("Set by policy")));
        assert_eq!(interpret_state(9), (StartupState::Disabled, Some("Unknown startup state")));
    }

    #[test]
    fn key_paths_reject_separators() {
        assert!(task_key_path("a\\b", "t").is_err());
        assert!(task_key_path("a", "").is_err());
        assert!(task_key_path("fam_pub", "task").is_ok());
    }

    #[test]
    fn this_machines_packaged_tasks_load_without_panicking() {
        let mut warnings = Vec::new();
        for e in packaged_entries(&mut warnings) {
            assert!(!e.name.is_empty() && !e.command.is_empty(), "{e:?}");
        }
        assert!(warnings.is_empty());
    }
}
