//! Read-only persistence sources: other ways a program can start at sign-in or boot. None of
//! these can be switched here; they are listed so they can be seen and scored. A missing key just
//! means nothing is registered there and never produces a warning.

use std::time::{Duration, Instant};

use core_types::{StartupScope, StartupSource};
use winreg::RegKey;
use winreg::enums::{HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, KEY_READ};

use super::registry::{normalize_image_path, read_service_key};
use crate::com::ComGuard;
use crate::raw::RawEntry;
use crate::wmi::Wmi;

const IFEO: &str = r"SOFTWARE\Microsoft\Windows NT\CurrentVersion\Image File Execution Options";
const IFEO_32: &str = r"SOFTWARE\WOW6432Node\Microsoft\Windows NT\CurrentVersion\Image File Execution Options";
const NT_WINDOWS: &str = r"SOFTWARE\Microsoft\Windows NT\CurrentVersion\Windows";
const NT_WINDOWS_32: &str = r"SOFTWARE\WOW6432Node\Microsoft\Windows NT\CurrentVersion\Windows";
const ACTIVE_SETUP: &str = r"SOFTWARE\Microsoft\Active Setup\Installed Components";
const ACTIVE_SETUP_32: &str = r"SOFTWARE\WOW6432Node\Microsoft\Active Setup\Installed Components";
const GP_SCRIPTS: &str = r"Software\Microsoft\Windows\CurrentVersion\Group Policy\Scripts";

const APPINIT_REASON: &str = "Loaded into every program that uses user32. Read-only here.";
const ACTIVE_SETUP_REASON: &str = "Runs once per user at sign-in. Read-only here.";
const LOGON_SCRIPT_REASON: &str = "Logon script. Read-only here.";
const WMI_REASON: &str = "WMI event subscription. Read-only here.";
const DRIVER_REASON: &str = "Driver: changing it can stop Windows from starting. Read-only here.";

/// The slice of the registry these sources read, so the walks can be tested on a fake.
pub(crate) trait KeyTree {
    fn subkeys(&self, path: &str) -> Vec<String>;
    /// A non-empty string value; the empty name is the key's default value.
    fn string(&self, path: &str, name: &str) -> Option<String>;
    fn dword(&self, path: &str, name: &str) -> Option<u32>;
}

/// One registry hive.
struct Hive(RegKey);

impl Hive {
    fn machine() -> Self {
        Self(RegKey::predef(HKEY_LOCAL_MACHINE))
    }
    fn user() -> Self {
        Self(RegKey::predef(HKEY_CURRENT_USER))
    }
}

impl KeyTree for Hive {
    fn subkeys(&self, path: &str) -> Vec<String> {
        self.0.open_subkey_with_flags(path, KEY_READ).map(|k| k.enum_keys().flatten().collect()).unwrap_or_default()
    }
    fn string(&self, path: &str, name: &str) -> Option<String> {
        let v: String = self.0.open_subkey_with_flags(path, KEY_READ).ok()?.get_value(name).ok()?;
        let v = v.trim();
        (!v.is_empty()).then(|| v.to_owned())
    }
    fn dword(&self, path: &str, name: &str) -> Option<u32> {
        self.0.open_subkey_with_flags(path, KEY_READ).ok()?.get_value(name).ok()
    }
}

/// Display form of an HKLM path, with the 32-bit view marked (the UI's "32-bit" chip keys off `\WOW6432Node\`).
fn hklm_label(path: &str, tail: &str) -> String {
    if path.contains(r"\WOW6432Node\") {
        format!(r"HKLM\...\WOW6432Node\...\{tail}")
    } else {
        format!(r"HKLM\...\{tail}")
    }
}

pub(crate) fn ifeo_entries(tree: &dyn KeyTree, base: &str) -> Vec<RawEntry> {
    tree.subkeys(base)
        .into_iter()
        .filter_map(|exe| {
            let debugger = tree.string(&format!(r"{base}\{exe}"), "Debugger")?;
            Some(RawEntry::read_only(
                format!("{exe} \u{2192} debugger"),
                StartupSource::Ifeo,
                StartupScope::Machine,
                hklm_label(base, &format!(r"Image File Execution Options\{exe}")),
                debugger,
                &format!("Image hijack: runs this program instead of {exe}. Read-only here."),
            ))
        })
        .collect()
}

/// Splits `AppInit_DLLs`: Windows accepts commas or spaces between entries.
pub(crate) fn split_appinit(value: &str) -> Vec<String> {
    value.split([',', ' ', '\t']).map(str::trim).filter(|s| !s.is_empty()).map(str::to_owned).collect()
}

pub(crate) fn appinit_entries(tree: &dyn KeyTree, path: &str) -> Vec<RawEntry> {
    if tree.dword(path, "LoadAppInit_DLLs") != Some(1) {
        return Vec::new();
    }
    let Some(value) = tree.string(path, "AppInit_DLLs") else { return Vec::new() };
    split_appinit(&value)
        .into_iter()
        .map(|dll| {
            RawEntry::read_only(
                format!("AppInit_DLLs: {dll}"),
                StartupSource::AppInit,
                StartupScope::Machine,
                hklm_label(path, "Windows"),
                dll,
                APPINIT_REASON,
            )
        })
        .collect()
}

pub(crate) fn active_setup_entries(tree: &dyn KeyTree, base: &str) -> Vec<RawEntry> {
    tree.subkeys(base)
        .into_iter()
        .filter_map(|key| {
            let path = format!(r"{base}\{key}");
            let stub = tree.string(&path, "StubPath")?;
            if tree.dword(&path, "IsInstalled") == Some(0) {
                return None;
            }
            let name = tree.string(&path, "").unwrap_or_else(|| key.clone());
            Some(RawEntry::read_only(
                name,
                StartupSource::ActiveSetup,
                StartupScope::Machine,
                hklm_label(base, &format!(r"Active Setup\{key}")),
                stub,
                ACTIVE_SETUP_REASON,
            ))
        })
        .collect()
}

/// `script parameters`, as one command line.
fn script_command(script: &str, parameters: Option<&str>) -> String {
    match parameters {
        Some(p) => format!("{script} {p}"),
        None => script.to_owned(),
    }
}

/// Group Policy logon/startup scripts: `Scripts\{Logon,Startup}\<n>\<m>` with `Script` + `Parameters`.
pub(crate) fn gp_script_entries(tree: &dyn KeyTree, hive_label: &str, scope: StartupScope) -> Vec<RawEntry> {
    let mut out = Vec::new();
    for kind in ["Logon", "Startup"] {
        let kind_path = format!(r"{GP_SCRIPTS}\{kind}");
        for n in tree.subkeys(&kind_path) {
            for m in tree.subkeys(&format!(r"{kind_path}\{n}")) {
                let path = format!(r"{kind_path}\{n}\{m}");
                let Some(script) = tree.string(&path, "Script") else { continue };
                let leaf = script.rsplit(['\\', '/']).next().unwrap_or(&script).to_owned();
                out.push(RawEntry::read_only(
                    format!("{kind} script: {leaf}"),
                    StartupSource::LogonScript,
                    scope,
                    format!(r"{hive_label}\...\Group Policy\Scripts\{kind}\{n}\{m}"),
                    script_command(&script, tree.string(&path, "Parameters").as_deref()),
                    LOGON_SCRIPT_REASON,
                ));
            }
        }
    }
    out
}

fn user_init_logon_script(user: &dyn KeyTree) -> Vec<RawEntry> {
    user.string("Environment", "UserInitMprLogonScript")
        .map(|script| {
            RawEntry::read_only(
                "UserInitMprLogonScript",
                StartupSource::LogonScript,
                StartupScope::User,
                r"HKCU\Environment",
                script,
                LOGON_SCRIPT_REASON,
            )
        })
        .into_iter()
        .collect()
}

/// Boot-time and automatic drivers. The Windows ones are dropped later (by `scan::run`, once their
/// signature is known); third-party drivers stay listed.
pub fn driver_entries(warnings: &mut Vec<String>) -> Vec<RawEntry> {
    /// Kernel (1), file system (2) and recognizer (8) drivers.
    const DRIVER_TYPES: u32 = 0x0B;
    let services =
        match RegKey::predef(HKEY_LOCAL_MACHINE).open_subkey_with_flags(r"SYSTEM\CurrentControlSet\Services", KEY_READ) {
            Ok(k) => k,
            Err(e) => {
                warnings.push(format!("Could not read drivers: {e}"));
                return Vec::new();
            }
        };
    services
        .enum_keys()
        .flatten()
        .filter_map(|name| read_service_key(&services, &name))
        .filter(|s| s.kind & DRIVER_TYPES != 0 && s.start <= 2)
        .map(|s| {
            // A driver with no ImagePath loads `System32\drivers\<name>.sys`.
            let image = s.image.clone().unwrap_or_else(|| format!(r"System32\drivers\{}.sys", s.name));
            RawEntry::read_only(
                s.name.clone(),
                StartupSource::Driver,
                StartupScope::Machine,
                format!(r"HKLM\SYSTEM\CurrentControlSet\Services\{}", s.name),
                normalize_image_path(&image),
                DRIVER_REASON,
            )
        })
        .collect()
}

/// `E_ACCESSDENIED` and `WBEM_E_ACCESS_DENIED`: what a standard user gets from `ROOT\subscription`.
fn is_access_denied(code: u32) -> bool {
    matches!(code, 0x8007_0005 | 0x8004_1003)
}

/// Pulls a hex HRESULT out of an error text such as `HRESULT(0x80041003)`.
fn code_in_text(text: &str) -> Option<u32> {
    let start = text.find("0x")? + 2;
    let hex: String = text[start..].chars().take_while(char::is_ascii_hexdigit).collect();
    u32::from_str_radix(&hex, 16).ok()
}

const WMI_DEADLINE: Duration = Duration::from_secs(5);

/// Entries for WMI consumers: command-line ones as `(name, template, executable)`, script ones as
/// `(name, engine)`.
pub(crate) fn wmi_entries_from(
    command_line: Vec<(String, Option<String>, Option<String>)>,
    scripts: Vec<(String, Option<String>)>,
) -> Vec<RawEntry> {
    let mut out = Vec::new();
    for (name, template, exe) in command_line {
        out.push(RawEntry::read_only(
            name,
            StartupSource::WmiSubscription,
            StartupScope::Machine,
            r"WMI ROOT\subscription\CommandLineEventConsumer",
            template.or(exe).unwrap_or_default(),
            WMI_REASON,
        ));
    }
    for (name, engine) in scripts {
        out.push(RawEntry::read_only(
            name,
            StartupSource::WmiSubscription,
            StartupScope::Machine,
            r"WMI ROOT\subscription\ActiveScriptEventConsumer",
            format!("{} script", engine.unwrap_or_else(|| "WMI".to_owned())),
            WMI_REASON,
        ));
    }
    out
}

pub fn wmi_entries(warnings: &mut Vec<String>) -> Vec<RawEntry> {
    // Declared first so it drops last, after every COM object below.
    let _com = match ComGuard::new() {
        Ok(g) => g,
        Err(e) => {
            warnings.push(format!("Could not read WMI subscriptions: {e}"));
            return Vec::new();
        }
    };
    let deadline = Instant::now() + WMI_DEADLINE;
    let wmi = match Wmi::connect(r"ROOT\subscription") {
        Ok(w) => w,
        // A standard user can't read this namespace: nothing to list, and nothing to warn about.
        Err(e) if is_access_denied(e.code().0 as u32) => return Vec::new(),
        Err(e) => {
            warnings.push(format!("Could not read WMI subscriptions: {e}"));
            return Vec::new();
        }
    };
    let mut run = |wql: &str, props: &[&str]| match wmi.query(wql, props, deadline) {
        Ok(rows) => rows,
        Err(e) if code_in_text(&e).is_some_and(is_access_denied) => Vec::new(),
        Err(e) => {
            warnings.push(format!("Could not read WMI subscriptions: {e}"));
            Vec::new()
        }
    };
    let cmd_rows = run(
        "SELECT Name,CommandLineTemplate,ExecutablePath FROM CommandLineEventConsumer",
        &["Name", "CommandLineTemplate", "ExecutablePath"],
    );
    let script_rows = run("SELECT Name,ScriptingEngine FROM ActiveScriptEventConsumer", &["Name", "ScriptingEngine"]);

    let command_line = cmd_rows
        .into_iter()
        .filter_map(|mut r| {
            let exe = r.pop()?.string();
            let template = r.pop()?.string();
            Some((r.pop()?.string()?, template, exe))
        })
        .collect();
    let scripts = script_rows
        .into_iter()
        .filter_map(|mut r| {
            let engine = r.pop()?.string();
            Some((r.pop()?.string()?, engine))
        })
        .collect();
    wmi_entries_from(command_line, scripts)
}

/// Every read-only persistence source. Drivers are filtered by signature later, in `scan::run`.
pub fn persistence_entries(warnings: &mut Vec<String>) -> Vec<RawEntry> {
    let (machine, user) = (Hive::machine(), Hive::user());
    let mut out = Vec::new();
    for base in [IFEO, IFEO_32] {
        out.extend(ifeo_entries(&machine, base));
    }
    for path in [NT_WINDOWS, NT_WINDOWS_32] {
        out.extend(appinit_entries(&machine, path));
    }
    for base in [ACTIVE_SETUP, ACTIVE_SETUP_32] {
        out.extend(active_setup_entries(&machine, base));
    }
    out.extend(user_init_logon_script(&user));
    out.extend(gp_script_entries(&machine, "HKLM", StartupScope::Machine));
    out.extend(gp_script_entries(&user, "HKCU", StartupScope::User));
    out.extend(driver_entries(warnings));
    out.extend(wmi_entries(warnings));
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    /// A fake registry: key paths plus string and DWORD values by `(path, name)`.
    #[derive(Default)]
    struct Fake {
        strings: HashMap<(String, String), String>,
        dwords: HashMap<(String, String), u32>,
        keys: Vec<String>,
    }

    impl Fake {
        fn key(mut self, path: &str) -> Self {
            self.keys.push(path.to_owned());
            self
        }
        fn s(mut self, path: &str, name: &str, v: &str) -> Self {
            self.strings.insert((path.to_owned(), name.to_owned()), v.to_owned());
            self
        }
        fn d(mut self, path: &str, name: &str, v: u32) -> Self {
            self.dwords.insert((path.to_owned(), name.to_owned()), v);
            self
        }
    }

    impl KeyTree for Fake {
        fn subkeys(&self, path: &str) -> Vec<String> {
            let prefix = format!("{path}\\");
            let mut out: Vec<String> = self
                .keys
                .iter()
                .filter_map(|k| k.strip_prefix(&prefix))
                .map(|rest| rest.split('\\').next().unwrap_or(rest).to_owned())
                .collect();
            out.sort();
            out.dedup();
            out
        }
        fn string(&self, path: &str, name: &str) -> Option<String> {
            self.strings.get(&(path.to_owned(), name.to_owned())).cloned()
        }
        fn dword(&self, path: &str, name: &str) -> Option<u32> {
            self.dwords.get(&(path.to_owned(), name.to_owned())).copied()
        }
    }

    #[test]
    fn appinit_list_splits_on_commas_and_spaces() {
        assert_eq!(split_appinit("a.dll,b.dll c.dll , ,d.dll"), ["a.dll", "b.dll", "c.dll", "d.dll"]);
        assert!(split_appinit("  ").is_empty());
    }

    #[test]
    fn appinit_needs_the_load_flag() {
        let off = Fake::default().s("W", "AppInit_DLLs", "x.dll").d("W", "LoadAppInit_DLLs", 0);
        assert!(appinit_entries(&off, "W").is_empty());
        let on = Fake::default().s("W", "AppInit_DLLs", "x.dll,y.dll").d("W", "LoadAppInit_DLLs", 1);
        let e = appinit_entries(&on, "W");
        assert_eq!(e.len(), 2);
        assert_eq!(e[1].command, "y.dll");
        assert_eq!(e[1].source, StartupSource::AppInit);
    }

    #[test]
    fn ifeo_lists_only_non_empty_debuggers() {
        let t = Fake::default()
            .key("B\\notepad.exe")
            .key("B\\calc.exe")
            .s("B\\notepad.exe", "Debugger", "C:\\x\\dbg.exe")
            .s("B\\calc.exe", "GlobalFlag", "ignored");
        let e = ifeo_entries(&t, "B");
        assert_eq!(e.len(), 1);
        assert!(e[0].name.starts_with("notepad.exe"));
        assert_eq!(e[0].command, "C:\\x\\dbg.exe");
    }

    #[test]
    fn active_setup_skips_uninstalled_and_stubless_components() {
        let t = Fake::default()
            .key("A\\{one}")
            .key("A\\{two}")
            .key("A\\{three}")
            .s("A\\{one}", "StubPath", "one.exe")
            .s("A\\{one}", "", "Pretty name")
            .s("A\\{two}", "StubPath", "two.exe")
            .d("A\\{two}", "IsInstalled", 0)
            .d("A\\{three}", "IsInstalled", 1);
        let e = active_setup_entries(&t, "A");
        assert_eq!(e.len(), 1);
        assert_eq!(e[0].name, "Pretty name");
    }

    #[test]
    fn group_policy_scripts_are_walked_two_levels_deep() {
        let base = GP_SCRIPTS;
        let t = Fake::default()
            .key(&format!("{base}\\Logon\\0\\0"))
            .key(&format!("{base}\\Logon\\0\\1"))
            .key(&format!("{base}\\Startup\\0\\0"))
            .s(&format!("{base}\\Logon\\0\\0"), "Script", "\\\\srv\\share\\login.bat")
            .s(&format!("{base}\\Logon\\0\\0"), "Parameters", "/quiet")
            .s(&format!("{base}\\Logon\\0\\1"), "Parameters", "no script value")
            .s(&format!("{base}\\Startup\\0\\0"), "Script", "boot.ps1");
        let e = gp_script_entries(&t, "HKLM", StartupScope::Machine);
        assert_eq!(e.len(), 2);
        assert_eq!(e[0].command, "\\\\srv\\share\\login.bat /quiet");
        assert_eq!(e[0].name, "Logon script: login.bat");
        assert_eq!(e[1].command, "boot.ps1");
        assert_ne!(e[0].location, e[1].location);
    }

    #[test]
    fn wmi_rows_become_read_only_entries() {
        let e = wmi_entries_from(
            vec![("A".into(), Some("cmd /c x".into()), None), ("B".into(), None, Some("C:\\b.exe".into()))],
            vec![("S".into(), Some("VBScript".into()))],
        );
        assert_eq!(e.len(), 3);
        assert_eq!(e[1].command, "C:\\b.exe");
        assert_eq!(e[2].command, "VBScript script");
        assert!(e.iter().all(|r| matches!(r.toggle, crate::raw::ToggleTarget::ReadOnly(_))));
    }

    #[test]
    fn access_denied_is_recognised_in_error_text() {
        assert_eq!(code_in_text("HRESULT(0x80041003)"), Some(0x8004_1003));
        assert!(is_access_denied(0x8004_1003));
        assert!(!is_access_denied(0x8004_1008));
        assert_eq!(code_in_text("timed out"), None);
    }
}
