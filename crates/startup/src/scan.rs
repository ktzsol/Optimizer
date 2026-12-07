//! Turns raw source entries into scored [`StartupEntry`] values.

use std::collections::HashMap;
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::UNIX_EPOCH;

use core_types::{Risk, SignatureInfo, SignatureStatus, StartupEntry, StartupSource};
use sysinfo_proc::scoring::{self, ScoringContext, StartupFacts};

use crate::identity::{command_hash, entry_id};
use crate::raw::{RawEntry, ToggleTarget};
use crate::allowlist::{is_never_service, safe_service_note, vendor_service_note};
use crate::sources::{folders, packaged, persistence, registry, tasks};
use crate::{account, command, toggle};

const VERIFY_THREADS: usize = 4;

/// One scanned entry plus what the service needs to act on it later.
#[derive(Debug, Clone)]
pub struct Scanned {
    pub entry: StartupEntry,
    pub cmd_hash: String,
    pub toggle: ToggleTarget,
    /// Entries that are switched together (all actions of one scheduled task).
    pub group: Option<String>,
}

/// Identifies a file version: (lowercase path, length, mtime in seconds).
type FileKey = (String, u64, u64);

/// Signature verdicts keyed by file version so unchanged files aren't re-verified every scan.
type SigCache = Mutex<HashMap<FileKey, SignatureInfo>>;

fn sig_cache() -> &'static SigCache {
    static CACHE: OnceLock<SigCache> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

fn file_key(path: &str) -> Option<FileKey> {
    let meta = std::fs::metadata(path).ok()?;
    let mtime = meta.modified().ok()?.duration_since(UNIX_EPOCH).ok()?.as_secs();
    Some((path.to_lowercase(), meta.len(), mtime))
}

/// Verifies every distinct path, in parallel, reusing cached verdicts.
fn verify_all(paths: &[String]) -> HashMap<String, SignatureInfo> {
    let mut results: HashMap<String, SignatureInfo> = HashMap::new();
    let mut todo: Vec<(String, FileKey)> = Vec::new();

    for path in paths {
        let lower = path.to_lowercase();
        if results.contains_key(&lower) || todo.iter().any(|(p, _)| p.to_lowercase() == lower) {
            continue;
        }
        match file_key(path) {
            None => {
                results.insert(lower, SignatureInfo::with_status(SignatureStatus::Unknown));
            }
            Some(key) => {
                let cached = sig_cache().lock().ok().and_then(|c| c.get(&key).cloned());
                match cached {
                    Some(info) => {
                        results.insert(lower, info);
                    }
                    None => todo.push((path.clone(), key)),
                }
            }
        }
    }

    let next = AtomicUsize::new(0);
    let done: Mutex<Vec<(String, FileKey, SignatureInfo)>> = Mutex::new(Vec::new());
    std::thread::scope(|scope| {
        for _ in 0..VERIFY_THREADS.min(todo.len()) {
            scope.spawn(|| {
                loop {
                    let i = next.fetch_add(1, Ordering::Relaxed);
                    let Some((path, key)) = todo.get(i) else { break };
                    let info = sysinfo_proc::signature::verify(Path::new(path));
                    if let Ok(mut d) = done.lock() {
                        d.push((path.clone(), key.clone(), info));
                    }
                }
            });
        }
    });
    for (path, key, info) in done.into_inner().unwrap_or_default() {
        if let Ok(mut cache) = sig_cache().lock() {
            cache.insert(key, info.clone());
        }
        results.insert(path.to_lowercase(), info);
    }
    results
}

fn collect_raw(warnings: &mut Vec<String>) -> Vec<RawEntry> {
    let mut raw = registry::run_entries(warnings);
    raw.extend(folders::folder_entries(warnings));
    raw.extend(tasks::task_entries(warnings));
    raw.extend(registry::service_entries(warnings));
    raw.extend(registry::winlogon_entries(warnings));
    raw.extend(packaged::packaged_entries(warnings));
    raw
}

struct Resolved {
    raw: RawEntry,
    launch: command::Launch,
    target: Option<String>,
    scored_path: Option<String>,
}

fn env_var(name: &str) -> Option<String> {
    std::env::var(name).ok()
}

fn file_exists(path: &str) -> bool {
    Path::new(path).is_file()
}

const DEPENDENTS_NOTE: &str = "Other services depend on this one: they may stop working while it's off.";
const SERVICE_READ_ONLY: &str = "Windows service the system relies on, so it's left alone";

/// What the service policy needs to know about one service.
pub struct ServiceFacts<'a> {
    pub name: &'a str,
    pub is_windows_component: bool,
    pub microsoft_rooted: bool,
    pub publisher: Option<&'a str>,
    /// The image path or the ServiceDll target is under `%SystemRoot%\`.
    pub under_system_root: bool,
    /// The image is svchost.exe and its ServiceDll couldn't be determined.
    pub svchost_without_dll: bool,
}

/// Fail-closed service policy: `Some(reason)` means read-only. The hard denylist wins, then the
/// safe allowlist, then anything that looks like part of Windows is left alone.
pub fn service_read_only_reason(f: &ServiceFacts<'_>) -> Option<&'static str> {
    if is_never_service(f.name) {
        return Some(SERVICE_READ_ONLY);
    }
    if safe_service_note(f.name).is_some() {
        return None;
    }
    let microsoft_publisher = f.publisher.is_some_and(|p| p.to_lowercase().contains("microsoft"));
    if vendor_service_note(f.name).is_some() {
        // Listed vendor names are waived from the system-root rule only (some live in System32).
        return (f.is_windows_component || f.microsoft_rooted || microsoft_publisher || f.svchost_without_dll)
            .then_some(SERVICE_READ_ONLY);
    }
    (f.is_windows_component
        || f.microsoft_rooted
        || microsoft_publisher
        || f.under_system_root
        || f.svchost_without_dll)
        .then_some(SERVICE_READ_ONLY)
}

fn path_under(path: &str, root: &str) -> bool {
    let (p, r) = (path.to_lowercase().replace('/', "\\"), root.trim_end_matches('\\').to_lowercase());
    p.starts_with(&format!("{r}\\"))
}

fn is_svchost(exe: Option<&str>) -> bool {
    exe.is_some_and(|e| e.rsplit(['\\', '/']).next().is_some_and(|n| n.eq_ignore_ascii_case("svchost.exe")))
}

/// How a read-only source starts a program, when that route is rarely legitimate.
fn hook_kind(source: StartupSource) -> Option<String> {
    match source {
        StartupSource::Ifeo => Some("image hijack (debugger)"),
        StartupSource::AppInit => Some("AppInit DLL"),
        StartupSource::WmiSubscription => Some("WMI event subscription"),
        StartupSource::LogonScript => Some("logon script"),
        _ => None,
    }
    .map(str::to_owned)
}

/// The file shown as "Launches"/"Actually runs" (target preferred) is known not to exist.
/// An unreadable path (access denied) is not missing, and a Store app whose command fell back to
/// its family name has no file to check.
fn is_file_missing(r: &Resolved) -> bool {
    if r.raw.source == StartupSource::PackagedApp && r.raw.target_override.is_none() {
        return false;
    }
    r.target
        .as_deref()
        .or(r.launch.exe.as_deref())
        .is_some_and(|p| matches!(Path::new(p).try_exists(), Ok(false)))
}

/// Enumerates, parses, verifies and scores every auto-start entry.
pub fn run(elevated: bool) -> (Vec<Scanned>, Vec<String>) {
    let mut warnings = Vec::new();
    let mut raw = collect_raw(&mut warnings);
    // Read-only sources are never toggled, so `fresh()` (which runs on every toggle) skips them.
    raw.extend(persistence::persistence_entries(&mut warnings));
    let other_account = elevated && account::elevated_as_different_account();
    if other_account {
        warnings.push(
            "Running as a different administrator account than the signed-in user: per-user startup entries are read-only"
                .to_owned(),
        );
    }

    let resolved: Vec<Resolved> = raw
        .into_iter()
        .map(|raw| {
            // A Store app's command is `family!task`, not a command line; its real file is the target override.
            let launch = if raw.source == StartupSource::PackagedApp {
                command::Launch::default()
            } else {
                command::parse(&raw.command, &env_var, &file_exists)
            };
            // A service's ServiceDll is what a shared svchost really runs.
            let target = raw
                .target_override
                .as_deref()
                .map(|t| command::expand_env(t, &env_var))
                .or_else(|| launch.target.clone());
            let scored_path = target.clone().or_else(|| launch.exe.clone());
            Resolved { raw, launch, target, scored_path }
        })
        .collect();

    let paths: Vec<String> = resolved.iter().filter_map(|r| r.scored_path.clone()).collect();
    let signatures = verify_all(&paths);

    let system_root = std::env::var("SystemRoot").unwrap_or_else(|_| "C:\\Windows".to_owned());
    let ctx = ScoringContext::new(&system_root);

    let mut seen_ids = std::collections::HashSet::new();
    let mut out = Vec::with_capacity(resolved.len());
    for r in resolved {
        let id = entry_id(r.raw.source, r.raw.scope, &r.raw.location, &r.raw.name);
        if !seen_ids.insert(id.clone()) {
            continue;
        }

        let mut signature = r
            .scored_path
            .as_ref()
            .and_then(|p| signatures.get(&p.to_lowercase()).cloned())
            .unwrap_or_else(|| SignatureInfo::with_status(SignatureStatus::Unknown));
        // WindowsApps files are identified by the package system; their signatures often can't be read.
        if r.raw.source == StartupSource::PackagedApp
            && matches!(signature.status, SignatureStatus::Unsigned | SignatureStatus::Unknown)
            && r.scored_path.as_deref().is_some_and(|p| p.to_lowercase().contains("\\windowsapps\\"))
        {
            signature = SignatureInfo::with_status(SignatureStatus::Packaged);
        }
        let file_missing = is_file_missing(&r);

        let facts = StartupFacts {
            scored_path: r.scored_path.clone(),
            // Only script/DLL hosts count as "has a target"; a svchost service DLL is the code itself.
            has_target: r.launch.target.is_some(),
            host_name: r.launch.host.clone(),
            script_flags: r.launch.flags.clone(),
            signature: signature.clone(),
            file_missing,
            winlogon_deviation: r.raw.winlogon_deviation.clone(),
            hook_kind: hook_kind(r.raw.source),
        };
        let verdict = scoring::score_startup(&ctx, &facts);
        // Windows' own drivers are noise; third-party (even WHQL-signed) ones stay listed.
        if r.raw.source == StartupSource::Driver && verdict.is_windows_component {
            continue;
        }

        // Service policy (fail closed): decided before the toggle is checked or stored.
        let mut toggle = r.raw.toggle.clone();
        let mut note = r.raw.note.clone();
        if let ToggleTarget::Service { name } = &toggle {
            let service_facts = ServiceFacts {
                name,
                is_windows_component: verdict.is_windows_component,
                microsoft_rooted: signature.microsoft_rooted,
                publisher: signature.publisher.as_deref(),
                under_system_root: [r.launch.exe.as_deref(), r.target.as_deref()]
                    .into_iter()
                    .flatten()
                    .any(|p| path_under(p, &system_root)),
                svchost_without_dll: is_svchost(r.launch.exe.as_deref()) && r.raw.target_override.is_none(),
            };
            if let Some(reason) = service_read_only_reason(&service_facts) {
                toggle = ToggleTarget::ReadOnly(reason.to_owned());
            } else if let Some(safe) = safe_service_note(name).or_else(|| vendor_service_note(name)) {
                note = Some(safe.to_owned());
            } else if !r.raw.dependents.is_empty() {
                note = Some(DEPENDENTS_NOTE.to_owned());
            }
        }

        let toggle_blocked_reason = toggle::blocked_reason(&toggle, elevated, other_account);
        let can_toggle = toggle_blocked_reason.is_none();

        out.push(Scanned {
            cmd_hash: command_hash(&r.raw.command),
            toggle,
            group: r.raw.group.clone(),
            entry: StartupEntry {
                id,
                name: r.raw.name,
                source: r.raw.source,
                scope: r.raw.scope,
                location: r.raw.location,
                command: r.raw.command,
                exe_path: r.launch.exe,
                target_path: r.target,
                state: r.raw.state,
                can_toggle,
                toggle_blocked_reason,
                signature,
                score: verdict.score,
                risk: verdict.risk,
                reasons: verdict.reasons,
                is_windows_component: verdict.is_windows_component,
                is_new: false,
                changed: false,
                first_seen: 0,
                note,
                dependents: r.raw.dependents.clone(),
                file_missing,
                managed_by: None,
            },
        });
    }

    out.sort_by(|a, b| {
        b.entry.risk.cmp(&a.entry.risk).then(b.entry.score.cmp(&a.entry.score)).then_with(|| {
            a.entry.name.to_lowercase().cmp(&b.entry.name.to_lowercase())
        })
    });
    (out, warnings)
}

/// What an entry looks like right now, without verifying or scoring it.
#[derive(Debug, Clone)]
pub struct Fresh {
    pub id: String,
    pub cmd_hash: String,
    pub toggle: ToggleTarget,
    pub group: Option<String>,
}

/// Re-reads the sources and returns each entry's current id, command hash and toggle target.
/// Used right before a change to confirm the entry still matches what the user saw.
pub fn fresh() -> Vec<Fresh> {
    let mut warnings = Vec::new();
    collect_raw(&mut warnings)
        .into_iter()
        .map(|r| Fresh {
            id: entry_id(r.source, r.scope, &r.location, &r.name),
            cmd_hash: command_hash(&r.command),
            toggle: r.toggle,
            group: r.group,
        })
        .collect()
}

/// Convenience for tests and summaries.
pub fn count_by_risk(entries: &[Scanned], risk: Risk) -> usize {
    entries.iter().filter(|s| s.entry.risk == risk).count()
}

#[cfg(test)]
mod tests {
    use super::*;
    use core_types::{StartupSource, StartupState};

    /// Runs against the real machine. Use `--nocapture` to list everything not rated Low.
    #[test]
    fn live_scan_is_sane() {
        let (entries, warnings) = run(false);
        assert!(warnings.is_empty(), "{warnings:?}");
        assert!(entries.len() > 20, "found only {}", entries.len());

        for s in &entries {
            let e = &s.entry;
            if e.risk != Risk::Low || e.target_path.is_some() && e.exe_path.is_some() && e.source != StartupSource::Service {
                println!(
                    "{:?} {:>3} {:?}/{:?} {} -> exe={:?} target={:?} sig={:?} {:?}",
                    e.risk,
                    e.score,
                    e.source,
                    e.scope,
                    e.name,
                    e.exe_path,
                    e.target_path,
                    e.signature.status,
                    e.reasons.iter().filter(|r| r.weight != 0).map(|r| r.code.as_str()).collect::<Vec<_>>()
                );
            }
            // Ids are unique and entries never score High on a healthy machine.
            assert_ne!(e.risk, Risk::High, "unexpected High: {e:?}");
            // Anything launched through a host must not be classed as a Windows component.
            if e.target_path.is_some() && e.exe_path.is_some() && e.source != StartupSource::Service {
                assert!(!e.is_windows_component, "host-launched entry hidden as Windows component: {e:?}");
            }
        }
        let mut ids: Vec<_> = entries.iter().map(|s| &s.entry.id).collect();
        ids.sort();
        ids.dedup();
        assert_eq!(ids.len(), entries.len(), "duplicate ids");

        let sources: std::collections::HashSet<_> = entries.iter().map(|s| s.entry.source).collect();
        for expected in [StartupSource::Run, StartupSource::ScheduledTask, StartupSource::Service, StartupSource::Winlogon] {
            assert!(sources.contains(&expected), "no {expected:?} entries");
        }
        println!(
            "{} entries ({} low, {} medium, {} high), {} disabled, {} windows components",
            entries.len(),
            count_by_risk(&entries, Risk::Low),
            count_by_risk(&entries, Risk::Medium),
            count_by_risk(&entries, Risk::High),
            entries.iter().filter(|s| s.entry.state == StartupState::Disabled).count(),
            entries.iter().filter(|s| s.entry.is_windows_component).count(),
        );
    }

    #[test]
    fn svchost_services_are_judged_by_their_service_dll() {
        let (entries, _) = run(false);
        let with_dll: Vec<_> = entries
            .iter()
            .filter(|s| s.entry.source == StartupSource::Service)
            .filter(|s| s.entry.exe_path.as_deref().is_some_and(|p| p.to_lowercase().ends_with("svchost.exe")))
            .filter(|s| s.entry.target_path.is_some())
            .collect();
        assert!(with_dll.len() > 5);
        // The scored file is the DLL, not svchost.exe.
        assert!(with_dll.iter().all(|s| s.entry.target_path.as_deref().unwrap().to_lowercase().ends_with(".dll")));
    }

    fn facts(name: &str) -> ServiceFacts<'_> {
        ServiceFacts {
            name,
            is_windows_component: false,
            microsoft_rooted: false,
            publisher: Some("Contoso Ltd"),
            under_system_root: false,
            svchost_without_dll: false,
        }
    }

    #[test]
    fn service_policy_fails_closed() {
        // A plain third-party service is toggleable.
        assert_eq!(service_read_only_reason(&facts("ContosoSvc")), None);
        // Each rule alone makes a non-allowlisted service read-only.
        let rules: [fn(&mut ServiceFacts<'_>); 5] = [
            |f| f.is_windows_component = true,
            |f| f.microsoft_rooted = true,
            |f| f.publisher = Some("microsoft corporation"),
            |f| f.under_system_root = true,
            |f| f.svchost_without_dll = true,
        ];
        for rule in rules {
            let mut f = facts("ContosoSvc");
            rule(&mut f);
            assert!(service_read_only_reason(&f).is_some());
        }
        // Allowlisted Microsoft services pass those rules...
        let mut f = facts("DiagTrack");
        f.is_windows_component = true;
        f.microsoft_rooted = true;
        f.under_system_root = true;
        assert_eq!(service_read_only_reason(&f), None);
        // ...but the denylist wins over everything, including a clean third-party look.
        assert!(service_read_only_reason(&facts("WinDefend")).is_some());
        assert!(service_read_only_reason(&facts("wuauserv")).is_some());
    }

    #[test]
    fn vendor_service_policy() {
        // Under the system root with a third-party publisher: toggleable.
        let mut f = facts("GigabyteUpdateService");
        f.under_system_root = true;
        assert_eq!(service_read_only_reason(&f), None);
        // Same name with a Microsoft publisher, or an unresolved svchost: read-only.
        let mut f = facts("GigabyteUpdateService");
        f.under_system_root = true;
        f.publisher = Some("Microsoft Corporation");
        assert!(service_read_only_reason(&f).is_some());
        let mut f = facts("GigabyteUpdateService");
        f.under_system_root = true;
        f.svchost_without_dll = true;
        assert!(service_read_only_reason(&f).is_some());
        // An unlisted name under the system root stays read-only.
        let mut f = facts("ContosoSvc");
        f.under_system_root = true;
        assert!(service_read_only_reason(&f).is_some());
    }

    #[test]
    fn system_root_and_svchost_helpers() {
        assert!(path_under(r"C:\Windows\System32\svchost.exe", r"C:\Windows"));
        assert!(path_under("c:/windows/system32/x.dll", r"C:\WINDOWS"));
        assert!(!path_under(r"C:\WindowsApps\x.exe", r"C:\Windows"));
        assert!(is_svchost(Some(r"C:\Windows\System32\SvcHost.exe")));
        assert!(!is_svchost(Some(r"C:\x\notsvchost.exe.bak")));
        assert!(!is_svchost(None));
    }

    /// Read-only: `elevated = true` so "Requires administrator" can't mask the result. Asserts
    /// on the toggle target, not on `can_toggle`.
    #[test]
    fn windows_services_are_never_toggle_targets() {
        let (entries, _) = run(true);
        let mut checked = 0;
        for s in entries.iter().filter(|s| s.entry.source == StartupSource::Service) {
            let e = &s.entry;
            let svchost = is_svchost(e.exe_path.as_deref());
            let guarded = is_never_service(&e.name) || (svchost && safe_service_note(&e.name).is_none());
            if guarded {
                checked += 1;
                assert!(matches!(s.toggle, ToggleTarget::ReadOnly(_)), "{} must be read-only: {:?}", e.name, s.toggle);
                assert!(!e.can_toggle, "{}", e.name);
            }
            if let ToggleTarget::Service { name } = &s.toggle {
                // Anything toggleable is allowlisted or looks like neither Windows nor Microsoft.
                assert!(
                    safe_service_note(name).is_some()
                        || (!e.is_windows_component && !e.signature.microsoft_rooted && !svchost),
                    "{name} should not be toggleable"
                );
            }
        }
        assert!(checked > 5, "expected several guarded services, found {checked}");
    }
}
