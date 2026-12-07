//! Turning auto-start entries on and off.
//!
//! Run values and Startup-folder items use the same mechanism as Task Manager: a 12-byte
//! `StartupApproved` record whose first byte has bit 0 set when disabled. Nothing is deleted,
//! so re-enabling restores the entry exactly. Scheduled tasks use their own Enabled flag,
//! services switch between automatic and manual (never Disabled), and Store apps use the
//! `State` value Windows Settings writes.

use core_types::StartupState;

use crate::raw::{Hive, ToggleTarget};
use crate::sources::{packaged, registry, tasks};
use crate::svc::{self, SvcStart};

/// Seconds between 1601-01-01 (FILETIME epoch) and 1970-01-01.
const FILETIME_UNIX_OFFSET_SECS: u64 = 11_644_473_600;

/// The 12-byte `StartupApproved` value. Bit 0 of the first byte means disabled; the other bits
/// (Windows writes 02/03 and also 06/07) are kept from the record being replaced, so re-enabling
/// restores exactly what was there. With no existing record: `02` enabled, `03` disabled.
/// Disabled keeps the FILETIME of the change in bytes 4..12; enabled writes zeros there.
pub fn state_bytes(enabled: bool, now_unix: u64, current_first: Option<u8>) -> [u8; 12] {
    let mut bytes = [0u8; 12];
    bytes[0] = (current_first.unwrap_or(0x02) & !1) | u8::from(!enabled);
    if !enabled {
        let filetime = now_unix.saturating_add(FILETIME_UNIX_OFFSET_SECS).saturating_mul(10_000_000);
        bytes[4..].copy_from_slice(&filetime.to_le_bytes());
    }
    bytes
}

const REQUIRES_ADMIN: &str = "Requires administrator";

/// Why `target` can't be toggled right now, or `None` if it can.
pub fn blocked_reason(target: &ToggleTarget, elevated: bool, other_account: bool) -> Option<String> {
    match target {
        ToggleTarget::ReadOnly(reason) => Some(reason.clone()),
        ToggleTarget::Approved { hive: Hive::Machine, .. }
        | ToggleTarget::Task { user_owned: false, .. }
        | ToggleTarget::Service { .. }
            if !elevated =>
        {
            Some(REQUIRES_ADMIN.to_owned())
        }
        // Under over-the-shoulder elevation HKCU belongs to the admin account, not the signed-in user.
        ToggleTarget::Approved { hive: Hive::User, .. }
        | ToggleTarget::Task { user_owned: true, .. }
        | ToggleTarget::Packaged { .. }
            if other_account =>
        {
            Some("Belongs to the signed-in user; this app is running as a different account".to_owned())
        }
        _ => None,
    }
}

/// Everything the service needs from the OS to toggle an entry. A trait so the safety logic
/// (journal first, verify after, refuse on drift) can be tested without touching real entries.
pub trait ToggleBackend {
    fn read_state(&self, target: &ToggleTarget) -> Result<StartupState, String>;
    /// Describes the value about to be changed, so the journal can restore it by hand.
    /// Errors if the existing data is in a form we refuse to overwrite.
    fn describe_previous(&self, target: &ToggleTarget) -> Result<String, String>;
    fn apply(&self, target: &ToggleTarget, enabled: bool, now_unix: u64) -> Result<(), String>;
}

pub struct RealBackend;

fn is_access_denied(message: &str) -> bool {
    let lower = message.to_lowercase();
    lower.contains("0x80070005") || lower.contains("access is denied") || lower.contains("access denied")
}

impl ToggleBackend for RealBackend {
    fn read_state(&self, target: &ToggleTarget) -> Result<StartupState, String> {
        match target {
            ToggleTarget::Approved { hive, key, value_name } => Ok(registry::approved_state(*hive, *key, value_name)),
            ToggleTarget::Task { path, .. } => tasks::task_enabled(path)
                .map(|on| if on { StartupState::Enabled } else { StartupState::Disabled }),
            ToggleTarget::Service { name } => Ok(match svc::read_start(name)? {
                SvcStart::Auto | SvcStart::AutoDelayed => StartupState::Enabled,
                _ => StartupState::Disabled,
            }),
            ToggleTarget::Packaged { family, task_id } => {
                Ok(if matches!(packaged::read_task_state(family, task_id)?, 2 | 4) {
                    StartupState::Enabled
                } else {
                    StartupState::Disabled
                })
            }
            ToggleTarget::ReadOnly(reason) => Err(reason.clone()),
        }
    }

    fn describe_previous(&self, target: &ToggleTarget) -> Result<String, String> {
        match target {
            ToggleTarget::Approved { hive, key, value_name } => {
                let prev = registry::check_approved_writable(*hive, *key, value_name)?;
                Ok(format!(
                    "StartupApproved\\{} [{hive:?}] \"{value_name}\" previous={}",
                    key.subkey(),
                    prev.map_or_else(|| "absent".to_owned(), |b| core_types::hex(&b))
                ))
            }
            ToggleTarget::Task { path, .. } => Ok(format!("task {path} previous_enabled={}", tasks::task_enabled(path)?)),
            ToggleTarget::Service { name } => {
                Ok(format!("service {name} previous_start={}", svc::read_start(name)?.word()))
            }
            ToggleTarget::Packaged { family, task_id } => Ok(format!(
                "packaged {family}\\{task_id} previous_state={}",
                packaged::read_task_state(family, task_id)?
            )),
            ToggleTarget::ReadOnly(reason) => Err(reason.clone()),
        }
    }

    fn apply(&self, target: &ToggleTarget, enabled: bool, now_unix: u64) -> Result<(), String> {
        match target {
            ToggleTarget::Approved { hive, key, value_name } => {
                // Keep the other bits of the current record (02<->03, 06<->07).
                let current = registry::check_approved_writable(*hive, *key, value_name)?;
                let bytes = state_bytes(enabled, now_unix, current.as_ref().and_then(|b| b.first().copied()));
                registry::write_approved(*hive, *key, value_name, &bytes)
                    .map_err(|e| format!("could not write StartupApproved: {e}"))
            }
            ToggleTarget::Task { path, user_owned } => tasks::set_task_enabled(path, enabled).map_err(|e| {
                if *user_owned && is_access_denied(&e) { REQUIRES_ADMIN.to_owned() } else { e }
            }),
            ToggleTarget::Service { name } => apply_service(name, enabled),
            ToggleTarget::Packaged { family, task_id } => {
                packaged::write_task_state(family, task_id, enabled, now_unix)
            }
            ToggleTarget::ReadOnly(reason) => Err(reason.clone()),
        }
    }
}

/// The service-control and record operations a service toggle needs, so the sequencing can be
/// tested without touching real services or HKLM.
trait ServiceOps {
    fn read_start(&self, name: &str) -> Result<SvcStart, String>;
    fn write_start(&self, name: &str, start: SvcStart) -> Result<(), String>;
    fn record_get(&self, name: &str) -> Option<String>;
    fn record_put(&self, name: &str, previous: &str) -> Result<(), String>;
    fn record_remove(&self, name: &str) -> Result<(), String>;
}

struct RealServiceOps;

impl ServiceOps for RealServiceOps {
    fn read_start(&self, name: &str) -> Result<SvcStart, String> {
        svc::read_start(name)
    }
    fn write_start(&self, name: &str, start: SvcStart) -> Result<(), String> {
        svc::write_start(name, start)
    }
    fn record_get(&self, name: &str) -> Option<String> {
        svc::disabled_by_us_get(name)
    }
    fn record_put(&self, name: &str, previous: &str) -> Result<(), String> {
        svc::disabled_by_us_put(name, previous)
    }
    fn record_remove(&self, name: &str) -> Result<(), String> {
        svc::disabled_by_us_remove(name)
    }
}

fn apply_service(name: &str, enabled: bool) -> Result<(), String> {
    apply_service_with(&RealServiceOps, name, enabled)
}

/// Disabling sets the service to Manual (start type 3), never Disabled (4): the service can
/// still start when another program or service asks for it, so dependents don't break outright.
/// The previous automatic type is recorded in HKLM first so re-enabling restores it exactly.
fn apply_service_with(ops: &dyn ServiceOps, name: &str, enabled: bool) -> Result<(), String> {
    if enabled {
        let previous = ops.record_get(name).and_then(|w| SvcStart::from_record(&w)).unwrap_or(SvcStart::Auto);
        ops.write_start(name, previous)?;
        // The start type is already restored, so a record that can't be removed is not an error: an automatic
        // service is listed Enabled whatever the record says (sources/registry.rs), and the next disable
        // overwrites the record.
        let _ = ops.record_remove(name);
        Ok(())
    } else {
        let current = ops.read_start(name)?;
        if !matches!(current, SvcStart::Auto | SvcStart::AutoDelayed) {
            return Err("Service start type changed outside the app".to_owned());
        }
        ops.record_put(name, current.word())?;
        if let Err(e) = ops.write_start(name, SvcStart::Manual) {
            let _ = ops.record_remove(name);
            return Err(e);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::raw::ApprovedKey;

    #[test]
    fn enabled_bytes_match_what_windows_writes() {
        assert_eq!(core_types::hex(&state_bytes(true, 1_700_000_000, None)), "020000000000000000000000");
    }

    #[test]
    fn disabled_bytes_carry_the_time_and_set_bit_zero() {
        let b = state_bytes(false, 1_700_000_000, None);
        assert_eq!(b[0], 0x03);
        assert_eq!(b.len(), 12);
        assert_eq!(b[0] & 1, 1, "bit 0 means disabled");
        assert_eq!(&b[1..4], &[0, 0, 0]);
        let filetime = u64::from_le_bytes(b[4..].try_into().unwrap());
        assert_eq!(filetime / 10_000_000 - FILETIME_UNIX_OFFSET_SECS, 1_700_000_000);
    }

    #[test]
    fn the_other_bits_of_the_record_survive_a_round_trip() {
        // 02 <-> 03 and 06 <-> 07: re-enabling restores exactly what Windows had written.
        for (enabled_first, disabled_first) in [(0x02u8, 0x03u8), (0x06, 0x07)] {
            let off = state_bytes(false, 1_700_000_000, Some(enabled_first));
            assert_eq!(off[0], disabled_first);
            let on = state_bytes(true, 1_700_000_001, Some(off[0]));
            assert_eq!(on[0], enabled_first);
            assert_eq!(&on[1..], &[0u8; 11], "enabled records carry a zero FILETIME");
            // Disabling an already-disabled record keeps it disabled.
            assert_eq!(state_bytes(false, 1, Some(disabled_first))[0], disabled_first);
        }
    }

    #[test]
    fn read_only_and_privileged_targets_are_blocked_correctly() {
        let machine = ToggleTarget::Approved { hive: Hive::Machine, key: ApprovedKey::Run, value_name: "x".into() };
        let user = ToggleTarget::Approved { hive: Hive::User, key: ApprovedKey::Run, value_name: "x".into() };
        let task = ToggleTarget::Task { path: "\\t".into(), user_owned: false };
        let own_task = ToggleTarget::Task { path: "\\mine".into(), user_owned: true };
        let service = ToggleTarget::Service { name: "Svc".into() };
        let store = ToggleTarget::Packaged { family: "F_x".into(), task_id: "T".into() };
        let ro = ToggleTarget::ReadOnly("nope".into());

        assert_eq!(blocked_reason(&ro, true, false).as_deref(), Some("nope"));
        assert!(blocked_reason(&machine, false, false).is_some());
        assert!(blocked_reason(&task, false, false).is_some());
        assert!(blocked_reason(&machine, true, false).is_none());
        assert!(blocked_reason(&task, true, false).is_none());
        // Per-user entries don't need admin...
        assert!(blocked_reason(&user, false, false).is_none());
        // ...but must not be edited when elevated as someone else.
        assert!(blocked_reason(&user, true, true).is_some());
        assert!(blocked_reason(&machine, true, true).is_none());
        // Services need admin; user-owned tasks and Store apps don't, but follow the signed-in user.
        assert_eq!(blocked_reason(&service, false, false).as_deref(), Some("Requires administrator"));
        assert!(blocked_reason(&service, true, false).is_none());
        assert!(blocked_reason(&service, true, true).is_none());
        assert!(blocked_reason(&own_task, false, false).is_none());
        assert!(blocked_reason(&store, false, false).is_none());
        assert!(blocked_reason(&own_task, true, true).is_some());
        assert!(blocked_reason(&store, true, true).is_some());
    }

    /// Exercises the real registry path on a throwaway value in the *current user's*
    /// StartupApproved\Run key, never on a real entry, and removes it afterwards.
    #[test]
    fn real_backend_round_trips_a_throwaway_value() {
        use winreg::RegKey;
        use winreg::enums::{HKEY_CURRENT_USER, KEY_SET_VALUE};

        let name = format!("OptimizerTest-{}", std::process::id());
        let target = ToggleTarget::Approved { hive: Hive::User, key: ApprovedKey::Run, value_name: name.clone() };
        let backend = RealBackend;
        let cleanup = || {
            let path = r"SOFTWARE\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved\Run";
            if let Ok(k) = RegKey::predef(HKEY_CURRENT_USER).open_subkey_with_flags(path, KEY_SET_VALUE) {
                let _ = k.delete_value(&name);
            }
        };

        assert!(backend.describe_previous(&target).unwrap().contains("previous=absent"));
        assert_eq!(backend.read_state(&target).unwrap(), StartupState::Enabled, "no record means enabled");

        backend.apply(&target, false, 1_700_000_000).unwrap();
        assert_eq!(backend.read_state(&target).unwrap(), StartupState::Disabled);
        assert!(backend.describe_previous(&target).unwrap().contains("previous=03"));

        backend.apply(&target, true, 1_700_000_001).unwrap();
        assert_eq!(backend.read_state(&target).unwrap(), StartupState::Enabled);
        cleanup();
    }

    #[test]
    fn values_in_an_unexpected_format_are_refused() {
        use winreg::enums::{HKEY_CURRENT_USER, KEY_SET_VALUE, REG_SZ};
        use winreg::{RegKey, RegValue};

        let name = format!("OptimizerTestBad-{}", std::process::id());
        let path = r"SOFTWARE\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved\Run";
        let (key, _) = RegKey::predef(HKEY_CURRENT_USER).create_subkey_with_flags(path, KEY_SET_VALUE).unwrap();
        key.set_raw_value(&name, &RegValue { bytes: b"x\0".to_vec().into(), vtype: REG_SZ }).unwrap();

        let target = ToggleTarget::Approved { hive: Hive::User, key: ApprovedKey::Run, value_name: name.clone() };
        let result = RealBackend.describe_previous(&target);
        // A scan sees the same record and leaves the entry read-only.
        let scanned_toggle = registry::approved_toggle(Hive::User, ApprovedKey::Run, &name);
        let _ = key.delete_value(&name);
        assert!(matches!(scanned_toggle, ToggleTarget::ReadOnly(_)));
        assert!(result.is_err(), "must not overwrite a value we don't understand");
    }

    use std::cell::RefCell;
    use std::collections::HashMap;

    /// An in-memory service control manager plus record, logging the order of operations.
    struct FakeOps {
        start: RefCell<SvcStart>,
        record: RefCell<HashMap<String, String>>,
        log: RefCell<Vec<String>>,
        fail_write: bool,
        fail_remove: bool,
    }

    impl FakeOps {
        fn new(start: SvcStart) -> Self {
            Self { start: RefCell::new(start), record: RefCell::new(HashMap::new()), log: RefCell::new(Vec::new()), fail_write: false, fail_remove: false }
        }
    }

    impl ServiceOps for FakeOps {
        fn read_start(&self, _: &str) -> Result<SvcStart, String> {
            Ok(*self.start.borrow())
        }
        fn write_start(&self, _: &str, start: SvcStart) -> Result<(), String> {
            self.log.borrow_mut().push(format!("write:{}", start.word()));
            if self.fail_write {
                return Err("denied".into());
            }
            *self.start.borrow_mut() = start;
            Ok(())
        }
        fn record_get(&self, name: &str) -> Option<String> {
            self.record.borrow().get(name).cloned()
        }
        fn record_put(&self, name: &str, previous: &str) -> Result<(), String> {
            self.log.borrow_mut().push(format!("put:{previous}"));
            self.record.borrow_mut().insert(name.into(), previous.into());
            Ok(())
        }
        fn record_remove(&self, name: &str) -> Result<(), String> {
            self.log.borrow_mut().push("remove".into());
            if self.fail_remove {
                return Err("denied".into());
            }
            self.record.borrow_mut().remove(name);
            Ok(())
        }
    }

    #[test]
    fn disabling_a_service_records_the_previous_type_before_setting_manual() {
        let ops = FakeOps::new(SvcStart::AutoDelayed);
        apply_service_with(&ops, "Svc", false).unwrap();
        assert_eq!(*ops.start.borrow(), SvcStart::Manual, "manual, never Disabled");
        assert_eq!(ops.record.borrow().get("Svc").map(String::as_str), Some("auto_delayed"));
        assert_eq!(*ops.log.borrow(), vec!["put:auto_delayed", "write:manual"], "record first, then change");
    }

    #[test]
    fn enabling_restores_delayed_auto_and_clears_the_record() {
        let ops = FakeOps::new(SvcStart::AutoDelayed);
        apply_service_with(&ops, "Svc", false).unwrap();
        apply_service_with(&ops, "Svc", true).unwrap();
        assert_eq!(*ops.start.borrow(), SvcStart::AutoDelayed);
        assert!(ops.record.borrow().is_empty());
        // Without a record, re-enabling falls back to plain automatic.
        let bare = FakeOps::new(SvcStart::Manual);
        apply_service_with(&bare, "Svc", true).unwrap();
        assert_eq!(*bare.start.borrow(), SvcStart::Auto);
    }

    #[test]
    fn enabling_succeeds_when_only_the_record_removal_fails() {
        let mut ops = FakeOps::new(SvcStart::AutoDelayed);
        apply_service_with(&ops, "Svc", false).unwrap();
        ops.fail_remove = true;
        assert_eq!(apply_service_with(&ops, "Svc", true), Ok(()));
        assert_eq!(*ops.start.borrow(), SvcStart::AutoDelayed, "written with the recorded type");
        assert_eq!(ops.log.borrow().last().map(String::as_str), Some("remove"));
    }

    #[test]
    fn a_failed_service_write_removes_the_record_again() {
        let mut ops = FakeOps::new(SvcStart::Auto);
        ops.fail_write = true;
        assert!(apply_service_with(&ops, "Svc", false).is_err());
        assert!(ops.record.borrow().is_empty());
        assert_eq!(*ops.start.borrow(), SvcStart::Auto);
    }

    #[test]
    fn a_service_changed_outside_the_app_is_not_touched() {
        for start in [SvcStart::Manual, SvcStart::Disabled, SvcStart::Boot] {
            let ops = FakeOps::new(start);
            let err = apply_service_with(&ops, "Svc", false).unwrap_err();
            assert!(err.contains("changed outside the app"));
            assert!(ops.log.borrow().is_empty());
        }
    }
}
