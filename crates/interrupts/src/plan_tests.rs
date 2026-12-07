//! Plan / run / undo tests against a fake registry. Nothing here touches real device keys.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use core_types::InterruptField::{DevicePriority, MessageNumberLimit, MsiSupported};
use core_types::{
    AppError, InterruptChange, InterruptField, InterruptInventory, InterruptMode, InterruptSettings, InterruptSupport,
    PciDevice,
};

use crate::backend::SettingsBackend;
use crate::classify;
use crate::service::{InterruptsContext, InterruptsService};

const STORAGE: &str = r"PCI\VEN_1&DEV_1\3&0";
const GPU: &str = r"PCI\VEN_2&DEV_2\4&0";

#[derive(Default)]
struct Fake {
    values: Mutex<HashMap<(String, InterruptField), u64>>,
    fail_writes: Mutex<bool>,
    log: Mutex<Vec<(String, InterruptField, Option<u64>)>>,
    odd: Mutex<Vec<(String, InterruptField)>>,
    /// Raw DevicePolicy per device (the Affinity entry of `values` is the raw AssignmentSetOverride).
    policies: Mutex<HashMap<String, u32>>,
    /// Overrides the active CPU mask (default 0xFFFF).
    active: Mutex<Option<u64>>,
}

#[derive(Clone, Default)]
struct FakeBackend(Arc<Fake>);

impl FakeBackend {
    fn set(&self, id: &str, field: InterruptField, v: u64) {
        self.0.values.lock().unwrap().insert((id.to_owned(), field), v);
    }
    fn get(&self, id: &str, field: InterruptField) -> Option<u64> {
        self.0.values.lock().unwrap().get(&(id.to_owned(), field)).copied()
    }
    fn writes(&self) -> usize {
        self.0.log.lock().unwrap().len()
    }
    fn set_policy(&self, id: &str, v: u32) {
        self.0.policies.lock().unwrap().insert(id.to_owned(), v);
    }
    fn policy(&self, id: &str) -> Option<u32> {
        self.0.policies.lock().unwrap().get(id).copied()
    }
}

impl SettingsBackend for FakeBackend {
    fn unreadable(&self, id: &str) -> Vec<InterruptField> {
        self.0.odd.lock().unwrap().iter().filter(|(i, _)| i == id).map(|(_, f)| *f).collect()
    }

    fn read(&self, id: &str) -> (InterruptSettings, bool) {
        let s = InterruptSettings {
            registry_path: classify::settings_path(id),
            readable: true,
            msi_supported: self.get(id, MsiSupported).map(|v| v as u32),
            message_number_limit: self.get(id, MessageNumberLimit).map(|v| v as u32),
            device_policy: self.policy(id),
            device_priority: self.get(id, DevicePriority).map(|v| v as u32),
            assignment_set_override: self.get(id, InterruptField::Affinity),
        };
        (s, false)
    }

    fn processor_layout(&self) -> (u16, u64) {
        (1, self.0.active.lock().unwrap().unwrap_or(0xFFFF))
    }

    fn restore_affinity(&self, id: &str, policy: Option<u32>, mask: Option<u64>) -> Result<(), String> {
        if *self.0.fail_writes.lock().unwrap() {
            return Err("Access denied. Run the app as administrator.".to_owned());
        }
        self.0.log.lock().unwrap().push((id.to_owned(), InterruptField::Affinity, mask));
        let mut policies = self.0.policies.lock().unwrap();
        match policy {
            Some(p) => policies.insert(id.to_owned(), p),
            None => policies.remove(id),
        };
        let mut map = self.0.values.lock().unwrap();
        match mask {
            Some(m) => map.insert((id.to_owned(), InterruptField::Affinity), m),
            None => map.remove(&(id.to_owned(), InterruptField::Affinity)),
        };
        Ok(())
    }

    fn write(&self, id: &str, field: InterruptField, value: Option<u64>) -> Result<(), String> {
        if *self.0.fail_writes.lock().unwrap() {
            return Err("Access denied. Run the app as administrator.".to_owned());
        }
        self.0.log.lock().unwrap().push((id.to_owned(), field, value));
        if field == InterruptField::Affinity {
            let mut policies = self.0.policies.lock().unwrap();
            if value.is_some() {
                policies.insert(id.to_owned(), 4);
            } else if policies.get(id) == Some(&4) {
                policies.remove(id);
            }
        }
        let mut map = self.0.values.lock().unwrap();
        match value {
            Some(v) => map.insert((id.to_owned(), field), v),
            None => map.remove(&(id.to_owned(), field)),
        };
        Ok(())
    }
}

fn device(id: &str, name: &str, storage: bool, support: InterruptSupport) -> PciDevice {
    PciDevice {
        id: id.to_owned(),
        name: name.to_owned(),
        class: None,
        service: None,
        manufacturer: None,
        location: None,
        problem_code: None,
        mode_in_use: InterruptMode::LineBased,
        irqs: vec![],
        support: Some(support),
        max_messages: Some(4),
        settings: InterruptSettings {
            registry_path: classify::settings_path(id),
            readable: true,
            msi_supported: None,
            message_number_limit: None,
            device_policy: None,
            device_priority: None,
            assignment_set_override: None,
        },
        storage_controller: storage,
        hints: vec![],
        saved_originals: vec![],
    }
}

fn inventory() -> InterruptInventory {
    InterruptInventory {
        devices: vec![
            device(STORAGE, "SATA controller", true, InterruptSupport { line_based: true, msi: false, msix: false }),
            device(GPU, "Graphics card", false, InterruptSupport { line_based: true, msi: true, msix: true }),
        ],
        warnings: vec![],
        scanned_at: 0,
        duration_ms: 0,
        elevated: true,
    }
}

static DIRS: AtomicU64 = AtomicU64::new(0);

struct Rig {
    service: InterruptsService,
    fake: FakeBackend,
    dir: PathBuf,
    restores: Arc<AtomicU64>,
    store: store::SharedStore,
}

impl Drop for Rig {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

const ADMIN: InterruptsContext = InterruptsContext { elevated: true };

fn rig(restore_ok: bool) -> Rig {
    let dir = std::env::temp_dir().join(format!(
        "optimizer-irq-test-{}-{}",
        std::process::id(),
        DIRS.fetch_add(1, Ordering::Relaxed)
    ));
    let fake = FakeBackend::default();
    let restores = Arc::new(AtomicU64::new(0));
    let counter = Arc::clone(&restores);
    let store = Arc::new(Mutex::new(store::Store::open_in_memory().unwrap()));
    let service = InterruptsService::with_backend(
        Arc::clone(&store),
        Box::new(fake.clone()),
        dir.clone(),
        Box::new(move || {
            counter.fetch_add(1, Ordering::Relaxed);
            if restore_ok { Ok((5, true)) } else { Err("System Protection is turned off.".to_owned()) }
        }),
    );
    service.remember(inventory());
    Rig { service, fake, dir, restores, store }
}

fn change(id: &str, field: InterruptField, value: Option<u64>) -> InterruptChange {
    InterruptChange { id: id.to_owned(), field, value }
}

#[test]
fn plan_refusals() {
    let r = rig(true);
    let one = vec![change(GPU, MsiSupported, Some(1))];
    assert!(matches!(
        r.service.plan(&InterruptsContext { elevated: false }, one.clone(), 100),
        Err(AppError::NotElevated(_))
    ));
    assert!(matches!(r.service.plan(&ADMIN, vec![], 100), Err(AppError::Refused(_))));
    assert!(matches!(
        r.service.plan(&ADMIN, vec![change(r"PCI\NOPE", MsiSupported, Some(1))], 100),
        Err(AppError::NotFound(_))
    ));
    assert!(matches!(
        r.service.plan(&ADMIN, vec![change(GPU, MessageNumberLimit, Some(0))], 100),
        Err(AppError::Refused(_))
    ));
    let dup = vec![change(GPU, MsiSupported, Some(1)), change(&GPU.to_lowercase(), MsiSupported, Some(0))];
    assert!(matches!(r.service.plan(&ADMIN, dup, 100), Err(AppError::Refused(m)) if m.contains("twice")));
}

#[test]
fn plan_without_inventory_is_refused() {
    let r = rig(true);
    let store = Arc::new(Mutex::new(store::Store::open_in_memory().unwrap()));
    let bare = InterruptsService::with_backend(store, Box::new(r.fake.clone()), r.dir.clone(), Box::new(|| Ok((1, true))));
    assert!(matches!(
        bare.plan(&ADMIN, vec![change(GPU, MsiSupported, Some(1))], 1),
        Err(AppError::Refused(m)) if m.contains("Scan")
    ));
}

#[test]
fn plan_matches_ids_case_insensitively_and_adds_hints() {
    let r = rig(true);
    r.fake.set(GPU, DevicePriority, 2);
    let plan = r
        .service
        .plan(
            &ADMIN,
            vec![change(&STORAGE.to_lowercase(), DevicePriority, Some(1)), change(GPU, DevicePriority, Some(2))],
            100,
        )
        .unwrap();
    assert_eq!(plan.items[0].id, STORAGE);
    assert_eq!(plan.items[0].hints.len(), 1);
    assert_eq!(plan.items[0].hints[0].text, classify::STORAGE_HINT);
    assert!(plan.items[0].skip_reason.is_none());
    assert_eq!(plan.items[1].skip_reason.as_deref(), Some("Already set to this value."));
    assert!(plan.reboot_required && plan.restore_point_available);
    let all_skipped = r.service.plan(&ADMIN, vec![change(GPU, DevicePriority, Some(2))], 101).unwrap();
    assert!(!all_skipped.reboot_required && !all_skipped.restore_point_available);
}

#[test]
fn run_writes_journals_backs_up_and_is_single_use() {
    let r = rig(true);
    r.fake.set(GPU, MessageNumberLimit, 8);
    let plan = r
        .service
        .plan(&ADMIN, vec![change(GPU, MsiSupported, Some(1)), change(GPU, MessageNumberLimit, None)], 100)
        .unwrap();
    let res = r.service.run(&ADMIN, &plan.plan_id, false, 101).unwrap();
    assert!(res.reboot_required);
    assert!(res.items.iter().all(|i| i.ok && !i.skipped));
    assert_eq!(r.fake.get(GPU, MsiSupported), Some(1));
    assert_eq!(r.fake.get(GPU, MessageNumberLimit), None);
    assert!(res.restore_point.is_none());
    assert_eq!(r.restores.load(Ordering::Relaxed), 0);
    let path = PathBuf::from(res.backup_file.clone().unwrap());
    assert!(path.exists());
    assert_eq!(r.service.last_backup(), Some(path.clone()));
    assert_eq!(&std::fs::read(&path).unwrap()[..2], &[0xFF, 0xFE]);
    let history = r.service.history(10).unwrap();
    assert_eq!(history.len(), 2);
    assert!(history.iter().all(|h| h.kind == "interrupts.set" && h.status == "ok"));
    assert!(matches!(
        r.service.run(&ADMIN, &plan.plan_id, false, 102),
        Err(AppError::Refused(m)) if m.contains("expired")
    ));
}

#[test]
fn expired_plan_and_not_elevated_run_are_refused() {
    let r = rig(true);
    let plan = r.service.plan(&ADMIN, vec![change(GPU, MsiSupported, Some(1))], 100).unwrap();
    assert!(matches!(
        r.service.run(&InterruptsContext { elevated: false }, &plan.plan_id, false, 101),
        Err(AppError::NotElevated(_))
    ));
    assert!(matches!(r.service.run(&ADMIN, &plan.plan_id, false, 100 + 601), Err(AppError::Refused(_))));
    assert_eq!(r.fake.writes(), 0);
}

#[test]
fn value_changed_since_review_is_skipped() {
    let r = rig(true);
    let plan = r.service.plan(&ADMIN, vec![change(GPU, MsiSupported, Some(1))], 100).unwrap();
    r.fake.set(GPU, MsiSupported, 0);
    let res = r.service.run(&ADMIN, &plan.plan_id, false, 101).unwrap();
    assert!(res.items[0].ok && res.items[0].skipped);
    assert!(!res.reboot_required);
    assert_eq!(r.fake.writes(), 0);
    assert_eq!(r.fake.get(GPU, MsiSupported), Some(0));
}

#[test]
fn restore_failure_changes_nothing_and_keeps_the_plan() {
    let r = rig(false);
    let plan = r.service.plan(&ADMIN, vec![change(GPU, MsiSupported, Some(1))], 100).unwrap();
    let err = r.service.run(&ADMIN, &plan.plan_id, true, 101).unwrap_err();
    assert!(matches!(err, AppError::Refused(m) if m.contains("Nothing was changed")));
    assert_eq!(r.fake.writes(), 0);
    assert!(r.service.history(10).unwrap().is_empty());
    let res = r.service.run(&ADMIN, &plan.plan_id, false, 102).unwrap();
    assert!(res.items[0].ok);
    assert_eq!(r.fake.get(GPU, MsiSupported), Some(1));
}

#[test]
fn restore_point_is_created_and_journaled() {
    let r = rig(true);
    let plan = r.service.plan(&ADMIN, vec![change(GPU, MsiSupported, Some(1))], 100).unwrap();
    let res = r.service.run(&ADMIN, &plan.plan_id, true, 101).unwrap();
    assert_eq!(res.restore_point.unwrap().message, "Created restore point #5.");
    assert_eq!(r.restores.load(Ordering::Relaxed), 1);
    assert!(r.service.history(10).unwrap().iter().any(|h| h.kind == "interrupts.restore_point"));
}

#[test]
fn write_failure_is_reported_and_journaled() {
    let r = rig(true);
    let plan = r.service.plan(&ADMIN, vec![change(GPU, MsiSupported, Some(1))], 100).unwrap();
    *r.fake.0.fail_writes.lock().unwrap() = true;
    let res = r.service.run(&ADMIN, &plan.plan_id, false, 101).unwrap();
    assert!(!res.items[0].ok && !res.items[0].skipped);
    assert!(res.items[0].message.contains("Couldn't change MSISupported"));
    assert!(!res.reboot_required);
    assert_eq!(r.service.history(10).unwrap()[0].status, "failed");
    // Nothing changed, so there is nothing to undo.
    assert!(matches!(r.service.plan_undo_all(&ADMIN, 102), Err(AppError::Refused(_))));
}

#[test]
fn baseline_keeps_first_original_and_undo_restores_it() {
    let r = rig(true);
    r.fake.set(GPU, DevicePriority, 1);
    // Run 1: priority 1 -> 3, MSI unset -> 1.
    let p1 = r
        .service
        .plan(&ADMIN, vec![change(GPU, DevicePriority, Some(3)), change(GPU, MsiSupported, Some(1))], 100)
        .unwrap();
    r.service.run(&ADMIN, &p1.plan_id, false, 101).unwrap();
    // Run 2: priority 3 -> 0 (the baseline must still say 1).
    let p2 = r.service.plan(&ADMIN, vec![change(GPU, DevicePriority, Some(0))], 200).unwrap();
    r.service.run(&ADMIN, &p2.plan_id, false, 201).unwrap();
    assert_eq!(r.fake.get(GPU, DevicePriority), Some(0));

    let undo = r.service.plan_undo_all(&ADMIN, 300).unwrap();
    assert_eq!(undo.items.len(), 2);
    assert!(undo.items.iter().all(|i| i.undo && i.skip_reason.is_none()));
    let res = r.service.run(&ADMIN, &undo.plan_id, false, 301).unwrap();
    assert!(res.items.iter().all(|i| i.ok && !i.skipped));
    assert_eq!(r.fake.get(GPU, DevicePriority), Some(1));
    assert_eq!(r.fake.get(GPU, MsiSupported), None, "an originally absent value is deleted again");
    assert!(matches!(r.service.plan_undo_all(&ADMIN, 400), Err(AppError::Refused(_))));
    let history = r.service.history(20).unwrap();
    assert_eq!(history.iter().filter(|h| h.kind == "interrupts.undo" && h.status == "ok").count(), 2);
    assert_eq!(history.iter().filter(|h| h.kind == "interrupts.set").count(), 3);
}

#[test]
fn undo_drops_rows_already_at_the_original() {
    let r = rig(true);
    r.fake.set(GPU, DevicePriority, 1);
    let plan = r.service.plan(&ADMIN, vec![change(GPU, DevicePriority, Some(3))], 100).unwrap();
    r.service.run(&ADMIN, &plan.plan_id, false, 101).unwrap();
    r.fake.set(GPU, DevicePriority, 1);
    assert!(matches!(r.service.plan_undo_all(&ADMIN, 200), Err(AppError::Refused(_))));
    assert!(r.store.lock().unwrap().irq_baseline_all().unwrap().is_empty());
}

#[test]
fn undo_works_for_a_device_missing_from_the_inventory() {
    let r = rig(true);
    let plan = r.service.plan(&ADMIN, vec![change(GPU, MsiSupported, Some(1))], 100).unwrap();
    r.service.run(&ADMIN, &plan.plan_id, false, 101).unwrap();
    r.service.remember(InterruptInventory { devices: vec![], ..inventory() });
    let undo = r.service.plan_undo_all(&ADMIN, 200).unwrap();
    assert_eq!(undo.items[0].name, GPU);
    assert!(undo.items[0].hints.is_empty());
    let res = r.service.run(&ADMIN, &undo.plan_id, false, 201).unwrap();
    assert!(res.items[0].ok);
    assert_eq!(r.fake.get(GPU, MsiSupported), None);
}

#[test]
fn undo_needs_admin_and_history_has_interrupts_rows_only() {
    let r = rig(true);
    assert!(matches!(r.service.plan_undo_all(&InterruptsContext { elevated: false }, 1), Err(AppError::NotElevated(_))));
    // A foreign journal row must not appear.
    r.store.lock().unwrap().journal_begin(1, "tweaks.apply", "x", "{}").unwrap();
    assert!(r.service.history(10).unwrap().is_empty());
}

#[test]
fn risky_msi_changes_are_refused() {
    let r = rig(true);
    for v in [Some(0), None] {
        assert!(matches!(
            r.service.plan(&ADMIN, vec![change(STORAGE, MsiSupported, v)], 100),
            Err(AppError::Refused(m)) if m.contains("storage controller")
        ));
    }
    // The storage device reports no MSI support, so even turning it on is refused.
    assert!(matches!(
        r.service.plan(&ADMIN, vec![change(STORAGE, MsiSupported, Some(1))], 100),
        Err(AppError::Refused(m)) if m.contains("MSI support")
    ));
    assert!(r.service.plan(&ADMIN, vec![change(GPU, MsiSupported, Some(1))], 100).is_ok());
}

#[test]
fn non_dword_value_is_left_unchanged() {
    let r = rig(true);
    r.fake.0.odd.lock().unwrap().push((GPU.to_owned(), DevicePriority));
    let plan = r.service.plan(&ADMIN, vec![change(GPU, DevicePriority, Some(2))], 100).unwrap();
    assert_eq!(plan.items[0].skip_reason.as_deref(), Some("The existing value isn't a number; left unchanged."));
    assert!(!plan.reboot_required);
}

#[test]
fn backups_are_never_overwritten() {
    let r = rig(true);
    let mut paths = Vec::new();
    for (n, v) in [(1u32, 1u64), (2, 0)] {
        let plan = r.service.plan(&ADMIN, vec![change(GPU, DevicePriority, Some(v + 1))], 100).unwrap();
        let res = r.service.run(&ADMIN, &plan.plan_id, false, 101).unwrap();
        paths.push(res.backup_file.unwrap());
        assert_eq!(paths.len(), n as usize);
    }
    assert_ne!(paths[0], paths[1]);
    assert!(PathBuf::from(&paths[0]).exists() && PathBuf::from(&paths[1]).exists());
}

#[test]
fn undo_skips_damaged_rows_and_writes_nothing() {
    let r = rig(true);
    let bad_id = r"PCI\..\HKLM";
    {
        let st = r.store.lock().unwrap();
        for (id, field, original) in [(bad_id, "devicePriority", Some(1)), (GPU, "messageNumberLimit", Some(99999))] {
            let row = store::IrqBaselineRow { device_id: id.to_owned(), field: field.to_owned(), original, captured_at: 1 };
            assert!(st.irq_baseline_insert_if_absent(&row).unwrap());
        }
    }
    let undo = r.service.plan_undo_all(&ADMIN, 100).unwrap();
    assert_eq!(undo.items.len(), 2);
    assert!(undo.items.iter().all(|i| i.skip_reason.as_deref() == Some("The saved original looked damaged; left unchanged.")));
    let res = r.service.run(&ADMIN, &undo.plan_id, false, 101).unwrap();
    assert!(res.items.iter().all(|i| i.skipped));
    assert_eq!(r.fake.writes(), 0);
}

#[test]
fn affinity_plan_checks_the_mask_and_requires_a_restart() {
    let r = rig(true);
    let id = GPU;
    let aff = |v| change(id, InterruptField::Affinity, v);
    assert!(r.service.plan(&ADMIN, vec![aff(Some(0))], 1000).is_err());
    assert!(r.service.plan(&ADMIN, vec![aff(Some(1 << 20))], 1000).is_err());
    let plan = r.service.plan(&ADMIN, vec![aff(Some(0xFF00))], 1000).unwrap();
    assert!(plan.reboot_required);
    assert_eq!(plan.items[0].current, None);
    assert_eq!(plan.items[0].new, Some(0xFF00));
    assert_eq!(plan.items[0].hints.len(), 1);
    let res = r.service.run(&ADMIN, &plan.plan_id, false, 1001).unwrap();
    assert!(res.reboot_required && res.items[0].ok);
    assert_eq!(r.fake.get(id, InterruptField::Affinity), Some(0xFF00));
    let undo = r.service.plan_undo_all(&ADMIN, 1002).unwrap();
    assert_eq!(undo.items[0].new, None);
    r.service.run(&ADMIN, &undo.plan_id, false, 1003).unwrap();
    assert_eq!(r.fake.get(id, InterruptField::Affinity), None);
}

const AFF: InterruptField = InterruptField::Affinity;

fn baseline_fields(r: &Rig) -> Vec<String> {
    r.store.lock().unwrap().irq_baseline_all().unwrap().into_iter().map(|b| b.field).collect()
}

fn round_trip(r: &Rig) {
    let plan = r.service.plan(&ADMIN, vec![change(GPU, AFF, Some(0x3))], 100).unwrap();
    let res = r.service.run(&ADMIN, &plan.plan_id, false, 101).unwrap();
    assert!(res.items[0].ok && !res.items[0].skipped);
    assert_eq!(r.fake.policy(GPU), Some(4));
    assert_eq!(r.fake.get(GPU, AFF), Some(0x3));
    let undo = r.service.plan_undo_all(&ADMIN, 200).unwrap();
    assert!(undo.items[0].skip_reason.is_none());
    let res = r.service.run(&ADMIN, &undo.plan_id, false, 201).unwrap();
    assert!(res.items[0].ok && !res.items[0].skipped);
    assert_eq!(res.items[0].message, "Restored the original affinity settings.");
    assert!(baseline_fields(r).is_empty());
}

#[test]
fn undo_restores_a_preexisting_non_4_policy() {
    let r = rig(true);
    r.fake.set_policy(GPU, 5);
    round_trip(&r);
    assert_eq!(r.fake.policy(GPU), Some(5));
    assert_eq!(r.fake.get(GPU, AFF), None);
}

#[test]
fn undo_restores_an_inert_mask_and_policy() {
    let r = rig(true);
    r.fake.set_policy(GPU, 5);
    r.fake.set(GPU, AFF, 0xF0);
    round_trip(&r);
    assert_eq!(r.fake.policy(GPU), Some(5));
    assert_eq!(r.fake.get(GPU, AFF), Some(0xF0));
}

#[test]
fn legacy_affinity_row_without_policy_row_deletes_both() {
    let r = rig(true);
    r.fake.set_policy(GPU, 4);
    r.fake.set(GPU, AFF, 0xF0);
    {
        let st = r.store.lock().unwrap();
        let row = store::IrqBaselineRow { device_id: GPU.to_owned(), field: "affinity".to_owned(), original: None, captured_at: 1 };
        assert!(st.irq_baseline_insert_if_absent(&row).unwrap());
    }
    let undo = r.service.plan_undo_all(&ADMIN, 100).unwrap();
    assert_eq!(undo.items[0].current, Some(0xF0));
    assert_eq!(undo.items[0].new, None);
    let res = r.service.run(&ADMIN, &undo.plan_id, false, 101).unwrap();
    assert!(res.items[0].ok);
    assert_eq!(r.fake.policy(GPU), None);
    assert_eq!(r.fake.get(GPU, AFF), None);
    assert!(baseline_fields(&r).is_empty());
}

#[test]
fn failing_first_affinity_write_leaves_no_baseline() {
    let r = rig(true);
    r.fake.set_policy(GPU, 5);
    let plan = r.service.plan(&ADMIN, vec![change(GPU, AFF, Some(0x3))], 100).unwrap();
    *r.fake.0.fail_writes.lock().unwrap() = true;
    let res = r.service.run(&ADMIN, &plan.plan_id, false, 101).unwrap();
    assert!(!res.items[0].ok);
    assert!(baseline_fields(&r).is_empty());
    assert_eq!(r.fake.policy(GPU), Some(5));
}

#[test]
fn unreadable_affinity_is_skipped_with_its_own_message() {
    let r = rig(true);
    r.fake.0.odd.lock().unwrap().push((GPU.to_owned(), AFF));
    let plan = r.service.plan(&ADMIN, vec![change(GPU, AFF, Some(0x3))], 100).unwrap();
    assert!(plan.items[0].skip_reason.as_deref().unwrap().contains("format this app can't read"));
    assert!(!plan.reboot_required);
    let res = r.service.run(&ADMIN, &plan.plan_id, false, 101).unwrap();
    assert!(res.items.is_empty() || res.items.iter().all(|i| i.skipped));
    assert_eq!(r.fake.writes(), 0);
}

#[test]
fn affinity_outside_a_sparse_active_mask_is_refused() {
    let r = rig(true);
    *r.fake.0.active.lock().unwrap() = Some(0x0F0F);
    assert!(r.service.plan(&ADMIN, vec![change(GPU, AFF, Some(0x0010))], 100).is_err());
    assert!(r.service.plan(&ADMIN, vec![change(GPU, AFF, Some(0x0100))], 100).is_ok());
}

#[test]
fn undo_one_restores_only_the_selected_device() {
    let r = rig(true);
    r.fake.set_policy(GPU, 5);
    let plan = r.service.plan(&ADMIN, vec![change(GPU, AFF, Some(0x3))], 100).unwrap();
    r.service.run(&ADMIN, &plan.plan_id, false, 101).unwrap();
    {
        let st = r.store.lock().unwrap();
        let row = store::IrqBaselineRow { device_id: STORAGE.to_owned(), field: "devicePriority".to_owned(), original: Some(1), captured_at: 1 };
        assert!(st.irq_baseline_insert_if_absent(&row).unwrap());
    }
    let undo = r.service.plan_undo_one(&ADMIN, &GPU.to_lowercase(), AFF, 200).unwrap();
    assert_eq!(undo.items.len(), 1);
    r.service.run(&ADMIN, &undo.plan_id, false, 201).unwrap();
    assert_eq!(r.fake.policy(GPU), Some(5));
    assert_eq!(r.fake.get(GPU, AFF), None);
    assert_eq!(baseline_fields(&r), vec!["devicePriority".to_owned()]);
}

#[test]
fn undo_one_refuses_unknown_and_already_original() {
    let r = rig(true);
    let Err(AppError::Refused(m)) = r.service.plan_undo_one(&ADMIN, GPU, AFF, 1) else { panic!("expected refusal") };
    assert_eq!(m, "Nothing to undo: this app hasn't changed this setting on the device.");
    {
        let st = r.store.lock().unwrap();
        let row = store::IrqBaselineRow { device_id: GPU.to_owned(), field: "devicePriority".to_owned(), original: Some(1), captured_at: 1 };
        assert!(st.irq_baseline_insert_if_absent(&row).unwrap());
    }
    assert!(matches!(r.service.plan_undo_one(&ADMIN, GPU, AFF, 1), Err(AppError::Refused(_))));
    r.fake.set(GPU, DevicePriority, 1);
    let Err(AppError::Refused(m)) = r.service.plan_undo_one(&ADMIN, GPU, DevicePriority, 2) else { panic!("expected refusal") };
    assert_eq!(m, "Already at the original setting.");
    assert!(matches!(
        r.service.plan_undo_one(&InterruptsContext { elevated: false }, GPU, AFF, 1),
        Err(AppError::NotElevated(_))
    ));
}

#[test]
fn saved_fields_lists_changed_fields_and_ignores_the_policy_row() {
    let row = |id: &str, f: &str| store::IrqBaselineRow { device_id: id.to_owned(), field: f.to_owned(), original: None, captured_at: 1 };
    let rows = vec![
        row(&GPU.to_lowercase(), "affinity"),
        row(&GPU.to_lowercase(), classify::AFFINITY_POLICY_BASELINE_KEY),
        row(STORAGE, "devicePriority"),
    ];
    assert_eq!(crate::service::saved_fields(&rows, GPU), vec![AFF]);
    assert!(crate::service::saved_fields(&rows, r"PCI\OTHER").is_empty());
}
