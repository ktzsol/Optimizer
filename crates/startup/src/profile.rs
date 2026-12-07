//! Which startup items the "safe startup items" profile tweak may switch. Pure predicate over a toggle
//! target: nothing is read or written here.

use crate::allowlist::{
    builtin_task_note, is_never_service, safe_service_note, updater_task_note, vendor_service_note,
};
use crate::raw::ToggleTarget;

/// Services never touched by the profile tweak even though the Startup page allows them (user-visible breakage).
pub const PROFILE_SKIP_SERVICES: &[&str] = &["Spooler", "WSearch", "lfsvc"];

/// Every vendor/app item is in scope only while this is true: updater, vendor-telemetry, default-browser-agent and
/// licence-check tasks (UPDATER_TASK_PREFIXES), the Edge update services (edgeupdate, edgeupdatem,
/// MicrosoftEdgeElevationService) and the third-party VENDOR_SERVICES. One switch, so the user can drop them all.
pub const PROFILE_INCLUDES_UPDATERS: bool = true;

/// Updater-only services: in scope only together with the updater tasks.
const UPDATER_SERVICES: &[&str] = &["edgeupdate", "edgeupdatem", "MicrosoftEdgeElevationService"];

/// Targets another tweak already owns. Task paths are lowercase full paths; service names match case-insensitively.
pub struct ProfileExclusions<'a> {
    pub services: &'a [String],
    pub task_paths: &'a [String],
}

/// One switch the profile covers. `id` is the representative startup id (the lowest of the entries sharing the switch).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProfileItem {
    pub id: String,
    pub name: String,
    pub enabled: bool,
}

/// True iff the toggle target is a Service whose name has allowlist::safe_service_note (or, with the vendor switch on,
/// allowlist::vendor_service_note), is not is_never_service, not in PROFILE_SKIP_SERVICES, not in
/// exclusions.services; OR a scheduled Task whose lowercased full path has
/// builtin_task_note, or whose lowercased leaf has updater_task_note, and whose path is not in exclusions.task_paths.
/// Every other ToggleTarget (Run, StartupFolder, Packaged, ReadOnly, ...) is false.
pub fn fits_profile(target: &ToggleTarget, ex: &ProfileExclusions) -> bool {
    fits_with(target, ex, PROFILE_INCLUDES_UPDATERS)
}

/// What a toggle target is, for matching it against catalog-owned names: a service by its lowercase internal name, a
/// task by its lowercase full path. Shared by [`fits_profile`] and the owner lookup so the two can't diverge.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TargetKey {
    Service(String),
    Task(String),
}

/// The key of a Service or Task target; None for every other kind (Run, StartupFolder, Packaged, ReadOnly, ...).
pub fn target_key(target: &ToggleTarget) -> Option<TargetKey> {
    match target {
        ToggleTarget::Service { name } => Some(TargetKey::Service(name.to_lowercase())),
        ToggleTarget::Task { path, .. } => Some(TargetKey::Task(path.to_lowercase())),
        _ => None,
    }
}

fn fits_with(target: &ToggleTarget, ex: &ProfileExclusions, updaters: bool) -> bool {
    match target {
        ToggleTarget::Service { name } => {
            let Some(TargetKey::Service(key)) = target_key(target) else { return false };
            let is_updater = UPDATER_SERVICES.iter().any(|n| n.eq_ignore_ascii_case(name));
            let ms_ok = safe_service_note(name).is_some() && (updaters || !is_updater);
            let vendor_ok = updaters && vendor_service_note(name).is_some();
            !is_never_service(name)
                && !PROFILE_SKIP_SERVICES.iter().any(|n| n.eq_ignore_ascii_case(name))
                && !ex.services.iter().any(|n| n.eq_ignore_ascii_case(&key))
                && (ms_ok || vendor_ok)
        }
        ToggleTarget::Task { .. } => {
            let Some(TargetKey::Task(lower)) = target_key(target) else { return false };
            if ex.task_paths.iter().any(|p| p.eq_ignore_ascii_case(&lower)) {
                return false;
            }
            let leaf = lower.rsplit('\\').next().unwrap_or(&lower);
            builtin_task_note(&lower).is_some() || (updaters && updater_task_note(leaf).is_some())
        }
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::allowlist::{NEVER_SERVICES, SAFE_BUILTIN_TASKS, SAFE_MS_SERVICES};
    use crate::raw::{ApprovedKey, Hive};

    const NONE: ProfileExclusions<'static> = ProfileExclusions { services: &[], task_paths: &[] };

    fn svc(name: &str) -> ToggleTarget {
        ToggleTarget::Service { name: name.to_owned() }
    }

    fn task(path: &str) -> ToggleTarget {
        ToggleTarget::Task { path: path.to_owned(), user_owned: false }
    }

    #[test]
    fn every_safe_service_fits_unless_skipped_or_excluded() {
        for (name, _) in SAFE_MS_SERVICES {
            let skipped = PROFILE_SKIP_SERVICES.iter().any(|s| s.eq_ignore_ascii_case(name));
            assert_eq!(fits_profile(&svc(name), &NONE), !skipped, "{name}");
            let owned = [name.to_ascii_uppercase()];
            let ex = ProfileExclusions { services: &owned, task_paths: &[] };
            assert!(!fits_profile(&svc(name), &ex), "{name} excluded");
        }
    }

    #[test]
    fn owner_lookup_uses_the_same_keys_as_the_profile() {
        use crate::service::Owners;
        let mut owners = Owners::default();
        owners.services.insert("sysmain".into(), "Svc owner".into());
        owners.tasks.insert(r"\microsoft\windows\x\y".into(), "Task owner".into());
        assert_eq!(owners.lookup(&svc("SysMain")), Some("Svc owner"));
        assert_eq!(owners.lookup(&svc("SYSMAIN")), Some("Svc owner"));
        assert_eq!(owners.lookup(&task(r"\Microsoft\Windows\X\Y")), Some("Task owner"));
        assert_eq!(owners.lookup(&svc("Other")), None);
        let run = ToggleTarget::Approved { hive: Hive::User, key: ApprovedKey::Run, value_name: "SysMain".into() };
        assert_eq!(owners.lookup(&run), None, "a Run-key entry has no owner");
        // The same normalisation as exclusions: an upper-case owned name still excludes the service.
        let ex = ProfileExclusions { services: &["spooler2".to_owned()], task_paths: &[] };
        assert_eq!(target_key(&svc("Spooler2")), Some(TargetKey::Service("spooler2".into())));
        assert!(!fits_profile(&svc("Spooler2"), &ex));
    }

    #[test]
    fn skip_services_never_fit() {
        for name in ["Spooler", "WSearch", "lfsvc", "spooler", "WSEARCH"] {
            assert!(!fits_profile(&svc(name), &NONE), "{name}");
        }
    }

    #[test]
    fn never_services_never_fit() {
        for name in NEVER_SERVICES {
            assert!(!fits_profile(&svc(name), &NONE), "{name}");
            assert!(!fits_profile(&svc(&name.to_uppercase()), &NONE), "{name}");
        }
    }

    #[test]
    fn unknown_service_does_not_fit() {
        assert!(!fits_profile(&svc("SomeThirdPartyService"), &NONE));
    }

    #[test]
    fn builtin_tasks_fit_and_exclusion_by_path_drops_them() {
        for (path, _) in SAFE_BUILTIN_TASKS {
            assert!(fits_profile(&task(path), &NONE), "{path}");
        }
        let (path, _) = SAFE_BUILTIN_TASKS[0];
        let excluded = [path.to_owned()];
        let ex = ProfileExclusions { services: &[], task_paths: &excluded };
        assert!(!fits_profile(&task(path), &ex));
        // Case-insensitive on both sides.
        assert!(!fits_profile(&task(&path.to_uppercase()), &ex));
        let other = SAFE_BUILTIN_TASKS[1].0;
        assert!(fits_profile(&task(other), &ex));
    }

    #[test]
    fn updater_leaf_fits_and_exclusion_applies() {
        let path = r"\MicrosoftEdgeUpdateTaskMachineCore{8A11B5F2-0001-4A20-9C11-123456789ABC}";
        assert!(fits_profile(&task(path), &NONE));
        assert!(fits_profile(&task(r"\Folder\GoogleUpdateTaskMachineUA"), &NONE));
        let excluded = [path.to_lowercase()];
        let ex = ProfileExclusions { services: &[], task_paths: &excluded };
        assert!(!fits_profile(&task(path), &ex));
        assert!(!fits_profile(&task(r"\SomeVendor\NotAnUpdater"), &NONE));
    }

    #[test]
    fn updaters_drop_out_when_the_switch_is_off() {
        let updater_task = task(r"\MicrosoftEdgeUpdateTaskMachineCore{X}");
        assert!(fits_with(&updater_task, &NONE, true));
        assert!(!fits_with(&updater_task, &NONE, false));
        for name in UPDATER_SERVICES {
            assert!(fits_with(&svc(name), &NONE, true), "{name}");
            assert!(!fits_with(&svc(name), &NONE, false), "{name}");
        }
        assert!(fits_with(&svc("gupdate"), &NONE, true));
        assert!(!fits_with(&svc("gupdate"), &NONE, false));
        assert!(fits_with(&svc("AGSService"), &NONE, true));
        assert!(!fits_with(&svc("AGSService"), &NONE, false));
        let new_task = task(r"\microsoft\windows\flighting\featureconfig\usagedatareporting");
        assert!(fits_with(&new_task, &NONE, true));
        assert!(fits_with(&new_task, &NONE, false));
        // Non-updater entries are unaffected by the switch.
        assert!(fits_with(&svc("DiagTrack"), &NONE, false));
        assert!(fits_with(&task(SAFE_BUILTIN_TASKS[0].0), &NONE, false));
    }

    #[test]
    fn vendor_services_fit_and_exclusion_applies() {
        assert!(fits_profile(&svc("gupdate"), &NONE));
        assert!(fits_profile(&svc("GoogleUpdaterService1.2.3"), &NONE));
        let owned = ["GUPDATE".to_owned()];
        let ex = ProfileExclusions { services: &owned, task_paths: &[] };
        assert!(!fits_profile(&svc("gupdate"), &ex));
        assert!(fits_profile(&svc("gupdatem"), &ex));
    }

    #[test]
    fn updater_services_are_all_on_the_safe_list() {
        for name in UPDATER_SERVICES {
            assert!(safe_service_note(name).is_some(), "{name}");
        }
    }

    #[test]
    fn other_targets_never_fit() {
        assert!(!fits_profile(&ToggleTarget::ReadOnly("x".into()), &NONE));
        assert!(!fits_profile(
            &ToggleTarget::Approved { hive: Hive::User, key: ApprovedKey::Run, value_name: "DiagTrack".into() },
            &NONE
        ));
        assert!(!fits_profile(
            &ToggleTarget::Approved { hive: Hive::Machine, key: ApprovedKey::StartupFolder, value_name: "x".into() },
            &NONE
        ));
        assert!(!fits_profile(&ToggleTarget::Packaged { family: "A_b".into(), task_id: "t".into() }, &NONE));
    }
}
