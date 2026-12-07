//! Preinstalled (inbox) Appx packages through the WinRT `PackageManager` (never PowerShell or DISM).
//!
//! Removal is for all users plus deprovisioning, so new accounts don't get the apps. Nothing is
//! written to any policy key. Allowing the apps again only deletes the "Deprovisioned" markers.

use crate::model::AppxCurrent;

/// One installed or provisioned package.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Found {
    pub name: String,
    pub full_name: String,
    pub family: String,
    pub system: bool,
    pub framework: bool,
    pub provisioned: bool,
    /// Installed for at least one user (false = only provisioned for new accounts).
    pub installed: bool,
}

/// The listed packages that may be removed: name equal (ignoring case), never a system or framework package.
#[cfg_attr(not(windows), allow(dead_code))]
pub fn wanted<'a>(found: &'a [Found], packages: &[&str]) -> Vec<&'a Found> {
    found
        .iter()
        .filter(|f| !f.system && !f.framework && packages.iter().any(|p| p.eq_ignore_ascii_case(&f.name)))
        .collect()
}

/// `Present` with the sorted, deduplicated names that are still there, or `Removed`.
#[cfg_attr(not(windows), allow(dead_code))]
pub fn summarize(found: &[Found], packages: &[&str]) -> AppxCurrent {
    let mut names: Vec<String> = wanted(found, packages).iter().map(|f| f.name.clone()).collect();
    names.sort();
    names.dedup();
    if names.is_empty() { AppxCurrent::Removed } else { AppxCurrent::Present(names) }
}

/// The "Deprovisioned" subkeys (`Name_publisherid`) that belong to a listed package: the part before
/// the LAST '_' equals a listed name, ignoring case.
#[cfg_attr(not(windows), allow(dead_code))]
pub fn marker_matches(subkeys: &[String], packages: &[&str]) -> Vec<String> {
    subkeys
        .iter()
        .filter(|k| k.rsplit_once('_').is_some_and(|(name, _)| packages.iter().any(|p| p.eq_ignore_ascii_case(name))))
        .cloned()
        .collect()
}

#[cfg(not(windows))]
mod imp {
    use super::*;

    const UNSUPPORTED: &str = "not supported on this platform";

    pub fn read(_: &[&str]) -> Result<AppxCurrent, String> {
        Err(UNSUPPORTED.to_owned())
    }
    pub fn remove(_: &[&str]) -> Result<(), String> {
        Err(UNSUPPORTED.to_owned())
    }
    pub fn allow(_: &[&str]) -> Result<(), String> {
        Err(UNSUPPORTED.to_owned())
    }
}

#[cfg(not(windows))]
pub use imp::{allow, read, remove};

#[cfg(windows)]
mod win {
    use std::collections::HashMap;
    use std::sync::{Mutex, MutexGuard};
    use std::time::{Duration, Instant};

    use windows::ApplicationModel::{Package, PackageSignatureKind};
    use windows::Management::Deployment::{PackageManager, RemovalOptions};
    use windows::core::HSTRING;
    use winreg::RegKey;
    use winreg::enums::{HKEY_LOCAL_MACHINE, KEY_READ, KEY_WOW64_64KEY, KEY_WRITE};

    use super::*;

    const TTL: Duration = Duration::from_secs(15);
    const MARKERS: &str = r"SOFTWARE\Microsoft\Windows\CurrentVersion\Appx\AppxAllUserStore\Deprovisioned";

    static CACHE: Mutex<Option<(Instant, Vec<Found>)>> = Mutex::new(None);

    fn cache() -> MutexGuard<'static, Option<(Instant, Vec<Found>)>> {
        CACHE.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub(crate) fn clear_cache() {
        *cache() = None;
    }

    fn describe(e: &windows::core::Error) -> String {
        let text = e.message();
        let text = text.trim();
        if text.is_empty() { format!("0x{:08X}", e.code().0 as u32) } else { format!("0x{:08X} {text}", e.code().0 as u32) }
    }

    fn found_of(p: &Package, provisioned: bool) -> Option<Found> {
        let id = p.Id().ok()?;
        Some(Found {
            name: id.Name().ok()?.to_string(),
            full_name: id.FullName().ok()?.to_string(),
            family: id.FamilyName().ok()?.to_string(),
            system: p.SignatureKind().ok()? == PackageSignatureKind::System,
            framework: p.IsFramework().ok()?,
            provisioned,
            installed: !provisioned,
        })
    }

    fn enumerate_uncached() -> Result<Vec<Found>, String> {
        let pm = PackageManager::new().map_err(|e| format!("Couldn't open the Windows app manager: {}", describe(&e)))?;
        let installed = match pm.FindPackages() {
            Ok(list) => list,
            Err(_) => pm
                .FindPackagesByUserSecurityId(&HSTRING::new())
                .map_err(|e| format!("Couldn't list the installed apps: {}", describe(&e)))?,
        };
        let mut by_full: HashMap<String, Found> = HashMap::new();
        for p in installed {
            if let Some(f) = found_of(&p, false) {
                by_full.entry(f.full_name.clone()).or_insert(f);
            }
        }
        if let Ok(list) = pm.FindProvisionedPackages() {
            for p in list {
                if let Some(f) = found_of(&p, true) {
                    by_full.entry(f.full_name.clone()).and_modify(|e| e.provisioned = true).or_insert(f);
                }
            }
        }
        Ok(by_full.into_values().collect())
    }

    fn enumerate() -> Result<Vec<Found>, String> {
        let mut c = cache();
        if let Some((at, list)) = c.as_ref()
            && at.elapsed() < TTL
        {
            return Ok(list.clone());
        }
        let list = enumerate_uncached()?;
        *c = Some((Instant::now(), list.clone()));
        Ok(list)
    }

    pub fn read(packages: &[&str]) -> Result<AppxCurrent, String> {
        Ok(summarize(&enumerate()?, packages))
    }

    pub fn remove(packages: &[&str]) -> Result<(), String> {
        clear_cache();
        let before = enumerate_uncached()?;
        let targets = wanted(&before, packages);
        let pm = PackageManager::new().map_err(|e| format!("Couldn't open the Windows app manager: {}", describe(&e)))?;
        let mut failures: Vec<(String, String)> = Vec::new();
        let mut deprovisioned: Vec<&str> = Vec::new();
        for f in &targets {
            if f.provisioned && !deprovisioned.contains(&f.family.as_str()) {
                deprovisioned.push(&f.family);
                let result = pm
                    .DeprovisionPackageForAllUsersAsync(&HSTRING::from(f.family.as_str()))
                    .and_then(|op| op.join());
                match result {
                    Ok(r) if r.ExtendedErrorCode().map(|h| h.is_ok()).unwrap_or(true) => {}
                    Ok(r) => failures.push((f.name.clone(), format!("0x{:08X} {}", r.ExtendedErrorCode().map(|h| h.0 as u32).unwrap_or(0), r.ErrorText().map(|t| t.to_string()).unwrap_or_default()))),
                    Err(e) => failures.push((f.name.clone(), describe(&e))),
                }
            }
        }
        for f in &targets {
            if !f.installed {
                continue;
            }
            let result = pm
                .RemovePackageWithOptionsAsync(&HSTRING::from(f.full_name.as_str()), RemovalOptions::RemoveForAllUsers)
                .and_then(|op| op.join());
            match result {
                Ok(r) if r.ExtendedErrorCode().map(|h| h.is_ok()).unwrap_or(true) => {}
                Ok(r) => failures.push((f.name.clone(), format!("0x{:08X} {}", r.ExtendedErrorCode().map(|h| h.0 as u32).unwrap_or(0), r.ErrorText().map(|t| t.to_string()).unwrap_or_default()))),
                Err(e) => failures.push((f.name.clone(), describe(&e))),
            }
        }
        clear_cache();
        let after = enumerate()?;
        let mut left: Vec<String> = Vec::new();
        for f in wanted(&after, packages) {
            if !left.contains(&f.name) {
                left.push(f.name.clone());
            }
        }
        if left.is_empty() {
            return Ok(());
        }
        let mut names: Vec<&str> = targets.iter().map(|f| f.name.as_str()).collect();
        names.sort_unstable();
        names.dedup();
        let removed = names.len().saturating_sub(left.len());
        let shown: Vec<String> = left
            .iter()
            .take(5)
            .map(|n| match failures.iter().find(|(f, _)| f == n) {
                Some((_, d)) => format!("{n} ({})", d.split_whitespace().next().unwrap_or("")),
                None => n.clone(),
            })
            .collect();
        let more = if left.len() > 5 { format!(" and {} more", left.len() - 5) } else { String::new() };
        Err(format!("Removed {removed} apps. Windows refused to remove: {}{more}", shown.join(", ")))
    }

    pub fn allow(packages: &[&str]) -> Result<(), String> {
        clear_cache();
        let hklm = RegKey::predef(HKEY_LOCAL_MACHINE);
        let key = match hklm.open_subkey_with_flags(MARKERS, KEY_READ | KEY_WRITE | KEY_WOW64_64KEY) {
            Ok(k) => k,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(e) => return Err(format!("Couldn't open the app markers: {e}")),
        };
        let subkeys: Vec<String> = key.enum_keys().filter_map(Result::ok).collect();
        let mut failed: Vec<String> = Vec::new();
        for name in marker_matches(&subkeys, packages) {
            if let Err(e) = key.delete_subkey_with_flags(&name, KEY_WOW64_64KEY)
                && e.kind() != std::io::ErrorKind::NotFound
            {
                failed.push(format!("{name} ({e})"));
            }
        }
        clear_cache();
        if failed.is_empty() { Ok(()) } else { Err(format!("Couldn't clear: {}", failed.join(", "))) }
    }
}

#[cfg(windows)]
pub use win::{allow, read, remove};

#[cfg(test)]
mod tests {
    use super::*;

    fn found(name: &str, system: bool, framework: bool) -> Found {
        Found {
            name: name.to_owned(),
            full_name: format!("{name}_1.0_x64__abc"),
            family: format!("{name}_abc"),
            system,
            framework,
            provisioned: false,
            installed: true,
        }
    }

    const LIST: &[&str] = &["Microsoft.Todos", "Microsoft.BingNews", "MSTeams"];

    #[test]
    fn wanted_skips_system_framework_and_unlisted() {
        let all = vec![
            found("microsoft.todos", false, false),
            found("Microsoft.BingNews", true, false),
            found("MSTeams", false, true),
            found("Microsoft.WindowsStore", false, false),
        ];
        let w = wanted(&all, LIST);
        assert_eq!(w.len(), 1);
        assert_eq!(w[0].name, "microsoft.todos");
    }

    #[test]
    fn summarize_sorts_dedups_and_reports_removed() {
        let all = vec![
            found("Microsoft.Todos", false, false),
            found("Microsoft.Todos", false, false),
            found("MSTeams", false, false),
            found("Other", false, false),
        ];
        assert_eq!(
            summarize(&all, LIST),
            AppxCurrent::Present(vec!["MSTeams".to_owned(), "Microsoft.Todos".to_owned()])
        );
        assert_eq!(summarize(&[found("Other", false, false)], LIST), AppxCurrent::Removed);
        assert_eq!(summarize(&[], LIST), AppxCurrent::Removed);
    }

    #[test]
    fn marker_matches_splits_at_the_last_underscore_ignoring_case() {
        let keys: Vec<String> = [
            "Microsoft.Todos_8wekyb3d8bbwe",
            "microsoft.bingnews_8wekyb3d8bbwe",
            "Some_Name_8wekyb3d8bbwe",
            "Microsoft.Todos",
            "Microsoft.Paint_8wekyb3d8bbwe",
        ]
        .iter()
        .map(|s| (*s).to_owned())
        .collect();
        assert_eq!(
            marker_matches(&keys, LIST),
            vec!["Microsoft.Todos_8wekyb3d8bbwe".to_owned(), "microsoft.bingnews_8wekyb3d8bbwe".to_owned()]
        );
        assert_eq!(marker_matches(&keys, &["Some_Name"]), vec!["Some_Name_8wekyb3d8bbwe".to_owned()]);
    }

    /// Read-only probe of this machine. Never removes or allows anything.
    #[cfg(windows)]
    #[test]
    #[ignore = "reads this machine's installed apps"]
    fn real_appx_read() {
        let started = std::time::Instant::now();
        let tweak = crate::catalog::find("features.preinstalled_apps_remove").unwrap();
        let crate::model::Op::AppxRemove { packages } = tweak.ops[0] else { panic!("not an appx op") };
        let r = read(packages);
        println!("real_appx_read: {r:?} in {} ms", started.elapsed().as_millis());
        assert!(r.is_ok(), "{r:?}");
    }
}
