//! The service behind the Interrupts page: scan, and reviewed single-use plans that change
//! interrupt registry hints. The UI only ever sends device ids, fields, values and plan ids.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Mutex};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use core_types::lock;
use core_types::{
    AppError, InterruptChange, InterruptField, InterruptInventory, InterruptPlan, InterruptPlanItem, InterruptRunItem,
    InterruptRunResult, JournalEntry, PciDevice, RestorePointResult,
};
use serde_json::json;
use store::{IrqBaselineRow, SharedStore};

use crate::backend::{RealBackend, SettingsBackend};
use crate::classify::{self, classify_mode, is_storage, parse_support};
use crate::regfile::{self, RegBackupLine};
use crate::{devices, resources};

/// A raw-mode (policy, mask) pair; `Err` when the stored policy does not fit a u32.
type RawPair = Result<(Option<u32>, Option<u64>), ()>;

const DENIED_WARNING: &str = "Some interrupt settings could not be read. Run as administrator to see them.";
const PLAN_TTL_SECS: u64 = 600;
const MAX_PLANS: usize = 8;
const MAX_CHANGES: usize = 64;
const EXPIRED: &str = "This review has expired. Review the changes again.";
const NEEDS_ADMIN: &str = "Changing interrupt settings needs administrator rights. Restart the app as administrator.";
const DENIED_READ: &str = "Couldn't read the current value.";
const NOT_A_NUMBER: &str = "The existing value isn't a number; left unchanged.";
const UNREADABLE_AFFINITY: &str =
    "The existing affinity value is in a format this app can't read (for example several processor groups); left unchanged.";

/// What this process may do. Evaluated per call, never cached.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InterruptsContext {
    pub elevated: bool,
}

/// Creates a System Restore point: `(sequence, created)`.
pub type RestoreFn = Box<dyn Fn() -> Result<(i64, bool), String> + Send + Sync>;

#[derive(Clone)]
struct PlannedWrite {
    id: String,
    name: String,
    field: InterruptField,
    from: Option<u64>,
    to: Option<u64>,
    undo: bool,
    /// Affinity only: the raw `(DevicePolicy, AssignmentSetOverride)` seen at review time (for the .reg backup).
    prior_affinity: Option<(Option<u32>, Option<u64>)>,
    /// Undo of an affinity change with a saved raw original: the exact (DevicePolicy, AssignmentSetOverride) to put back.
    restore_affinity: Option<(Option<u32>, Option<u64>)>,
}

#[derive(Clone)]
struct PlanRecord {
    writes: Vec<PlannedWrite>,
    expires_at: u64,
}

/// Clears the `running` flag on every exit path.
struct RunningGuard<'a>(&'a AtomicBool);

impl Drop for RunningGuard<'_> {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Release);
    }
}

/// A PnP instance id as stored in the database: printable ASCII, no `..` or empty segments,
/// no leading or trailing backslash.
fn plausible_device_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 200
        && id.bytes().all(|b| b.is_ascii_graphic())
        && !id.starts_with('\\')
        && !id.ends_with('\\')
        && !id.contains("..")
        && id.split('\\').all(|seg| !seg.is_empty())
}

fn prior_affinity(field: InterruptField, s: &core_types::InterruptSettings) -> Option<(Option<u32>, Option<u64>)> {
    (field == InterruptField::Affinity).then_some((s.device_policy, s.assignment_set_override))
}

fn unreadable_reason(field: InterruptField) -> String {
    if field == InterruptField::Affinity { UNREADABLE_AFFINITY } else { NOT_A_NUMBER }.to_owned()
}

/// Deletes the saved original of a field (for Affinity, also its saved raw policy row).
fn delete_baseline(store: &store::Store, id: &str, field: InterruptField) -> Result<(), store::Error> {
    store.irq_baseline_delete(id, classify::field_key(field))?;
    if field == InterruptField::Affinity {
        store.irq_baseline_delete(id, classify::AFFINITY_POLICY_BASELINE_KEY)?;
    }
    Ok(())
}

/// The fields of one device that have a saved original (the aux affinity-policy row is ignored).
pub(crate) fn saved_fields(rows: &[store::IrqBaselineRow], device_id: &str) -> Vec<InterruptField> {
    let mut out = Vec::new();
    for row in rows.iter().filter(|r| r.device_id.eq_ignore_ascii_case(device_id)) {
        if let Some(f) = classify::field_from_key(&row.field)
            && !out.contains(&f)
        {
            out.push(f);
        }
    }
    out
}

fn internal(e: impl ToString) -> AppError {
    AppError::Internal(e.to_string())
}

/// Scans PCI devices, remembers the latest inventory, and plans / runs reviewed edits against it.
pub struct InterruptsService {
    last: Mutex<Option<InterruptInventory>>,
    store: SharedStore,
    backend: Box<dyn SettingsBackend + Send + Sync>,
    restore: RestoreFn,
    backup_dir: PathBuf,
    last_backup: Mutex<Option<PathBuf>>,
    plans: Mutex<HashMap<String, PlanRecord>>,
    next_plan: AtomicU64,
    running: AtomicBool,
}

impl InterruptsService {
    pub fn new(store: SharedStore, backup_dir: PathBuf, restore: RestoreFn) -> Self {
        Self::with_backend(store, Box::new(RealBackend), backup_dir, restore)
    }

    /// For tests: the registry is replaced.
    pub fn with_backend(
        store: SharedStore,
        backend: Box<dyn SettingsBackend + Send + Sync>,
        backup_dir: PathBuf,
        restore: RestoreFn,
    ) -> Self {
        Self {
            last: Mutex::new(None),
            store,
            backend,
            restore,
            backup_dir,
            last_backup: Mutex::new(None),
            plans: Mutex::new(HashMap::new()),
            next_plan: AtomicU64::new(1),
            running: AtomicBool::new(false),
        }
    }

    /// Read-only scan. Stores a clone as the latest inventory.
    pub fn scan(&self, elevated: bool) -> Result<InterruptInventory, AppError> {
        let started = Instant::now();
        let raw = devices::enumerate()?;
        let mut warnings = Vec::new();
        let mut seen = HashSet::new();
        let baseline_rows = lock(&self.store).irq_baseline_all().unwrap_or_default();
        let mut list = Vec::with_capacity(raw.len());
        for r in raw {
            if !seen.insert(r.id.clone()) {
                continue;
            }
            let irqs = resources::allocated_irqs(r.dev_inst);
            let mode_in_use = classify_mode(irqs.as_deref());
            let (settings, denied) = self.backend.read(&r.id);
            if denied && !warnings.iter().any(|w| w == DENIED_WARNING) {
                warnings.push(DENIED_WARNING.to_owned());
            }
            let mut device = PciDevice {
                saved_originals: saved_fields(&baseline_rows, &r.id),
                storage_controller: is_storage(r.class.as_deref(), r.service.as_deref()),
                id: r.id,
                name: r.name,
                class: r.class,
                service: r.service,
                manufacturer: r.manufacturer,
                location: r.location,
                problem_code: r.problem_code,
                mode_in_use,
                irqs: irqs.unwrap_or_default(),
                support: r.support_bits.map(parse_support),
                max_messages: r.max_messages,
                settings,
                hints: Vec::new(),
            };
            device.hints = classify::hints(&device);
            list.push(device);
        }
        classify::sort_devices(&mut list);
        let inventory = InterruptInventory {
            devices: list,
            warnings,
            scanned_at: SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs()),
            duration_ms: u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX),
            elevated,
        };
        *self.last.lock().map_err(|_| AppError::Internal("interrupt inventory lock poisoned".to_owned()))? =
            Some(inventory.clone());
        Ok(inventory)
    }

    /// The most recent inventory, if a scan has run.
    pub fn last(&self) -> Option<InterruptInventory> {
        self.last.lock().ok().and_then(|g| g.clone())
    }

    #[cfg(test)]
    pub(crate) fn remember(&self, inv: InterruptInventory) {
        *lock(&self.last) = Some(inv);
    }

    /// Reviews a set of changes against the latest scan. Nothing is written.
    pub fn plan(&self, ctx: &InterruptsContext, changes: Vec<InterruptChange>, now: u64) -> Result<InterruptPlan, AppError> {
        if !ctx.elevated {
            return Err(AppError::NotElevated(NEEDS_ADMIN.to_owned()));
        }
        if changes.is_empty() {
            return Err(AppError::Refused("Nothing to change.".to_owned()));
        }
        if changes.len() > MAX_CHANGES {
            return Err(AppError::Refused(format!("At most {MAX_CHANGES} changes can be reviewed at once.")));
        }
        let inventory = self.last().ok_or_else(|| AppError::Refused("Scan the devices first.".to_owned()))?;
        let mut seen: HashSet<(String, InterruptField)> = HashSet::new();
        let mut items = Vec::with_capacity(changes.len());
        let mut writes = Vec::new();
        for change in changes {
            let device = inventory
                .devices
                .iter()
                .find(|d| d.id.eq_ignore_ascii_case(&change.id))
                .ok_or_else(|| AppError::NotFound(format!("Unknown device: {}", change.id)))?;
            classify::validate_value(change.field, change.value).map_err(AppError::Refused)?;
            if change.field == InterruptField::Affinity
                && let Some(mask) = change.value
            {
                let (groups, active) = self.backend.processor_layout();
                classify::check_affinity_mask(mask, groups, active).map_err(AppError::Refused)?;
            }
            if let Some(msg) = classify::refuse_reason(device, change.field, change.value) {
                return Err(AppError::Refused(msg));
            }
            if !seen.insert((device.id.to_ascii_lowercase(), change.field)) {
                return Err(AppError::Refused("The same setting is listed twice.".to_owned()));
            }
            let (settings, denied) = self.backend.read(&device.id);
            let current = classify::current_value(&settings, change.field);
            let skip_reason = if denied {
                Some(DENIED_READ.to_owned())
            } else if self.backend.unreadable(&device.id).contains(&change.field) {
                Some(unreadable_reason(change.field))
            } else if current == change.value {
                Some("Already set to this value.".to_owned())
            } else {
                None
            };
            if skip_reason.is_none() {
                writes.push(PlannedWrite {
                    id: device.id.clone(),
                    name: device.name.clone(),
                    field: change.field,
                    from: current,
                    to: change.value,
                    undo: false,
                    prior_affinity: prior_affinity(change.field, &settings),
                    restore_affinity: None,
                });
            }
            items.push(InterruptPlanItem {
                id: device.id.clone(),
                name: device.name.clone(),
                field: change.field,
                current,
                new: change.value,
                skip_reason,
                hints: classify::change_hints(device, change.field, change.value),
                undo: false,
            });
        }
        Ok(self.store_plan(items, writes, now))
    }

    /// Reviews putting every setting this app changed back to its saved original.
    /// Rows with an out-of-range value or an implausible device id are shown as skipped.
    pub fn plan_undo_all(&self, ctx: &InterruptsContext, now: u64) -> Result<InterruptPlan, AppError> {
        self.plan_undo_filtered(ctx, now, None)
    }

    /// Reviews putting one setting of one device back to its saved original.
    pub fn plan_undo_one(
        &self,
        ctx: &InterruptsContext,
        device_id: &str,
        field: InterruptField,
        now: u64,
    ) -> Result<InterruptPlan, AppError> {
        self.plan_undo_filtered(ctx, now, Some((device_id, field)))
    }

    fn plan_undo_filtered(
        &self,
        ctx: &InterruptsContext,
        now: u64,
        only: Option<(&str, InterruptField)>,
    ) -> Result<InterruptPlan, AppError> {
        if !ctx.elevated {
            return Err(AppError::NotElevated(NEEDS_ADMIN.to_owned()));
        }
        let all_rows = lock(&self.store).irq_baseline_all().map_err(internal)?;
        // Saved raw DevicePolicy of affinity changes, by device id.
        let policy_rows: HashMap<String, Option<u64>> = all_rows
            .iter()
            .filter(|r| r.field == classify::AFFINITY_POLICY_BASELINE_KEY)
            .map(|r| (r.device_id.clone(), r.original))
            .collect();
        let rows: Vec<_> = all_rows
            .into_iter()
            .filter(|r| match (classify::field_from_key(&r.field), only) {
                (None, _) => false,
                (Some(_), None) => true,
                (Some(f), Some((id, want))) => f == want && r.device_id.eq_ignore_ascii_case(id),
            })
            .collect();
        if rows.is_empty() {
            return Err(AppError::Refused(if only.is_some() {
                "Nothing to undo: this app hasn't changed this setting on the device.".to_owned()
            } else {
                "Nothing to undo: this app hasn't changed any interrupt settings.".to_owned()
            }));
        }
        let inventory = self.last();
        let mut items = Vec::with_capacity(rows.len());
        let mut writes = Vec::new();
        for row in rows {
            let Some(field) = classify::field_from_key(&row.field) else { continue };
            // Raw mode (affinity saved with its raw policy): Some(Ok(pair)); a policy that doesn't fit a u32: Some(Err).
            let raw_pair: Option<RawPair> = if field == InterruptField::Affinity {
                policy_rows.get(&row.device_id).map(|p| match p {
                    None => Ok((None, row.original)),
                    Some(v) => u32::try_from(*v).map(|v| (Some(v), row.original)).map_err(|_| ()),
                })
            } else {
                None
            };
            let damaged = !plausible_device_id(&row.device_id)
                || match raw_pair {
                    Some(r) => r.is_err(),
                    None => classify::validate_value(field, row.original).is_err(),
                };
            if damaged {
                // Never read or write for a row that looks damaged.
                items.push(InterruptPlanItem {
                    id: row.device_id.clone(),
                    name: row.device_id.clone(),
                    field,
                    current: None,
                    new: row.original,
                    skip_reason: Some("The saved original looked damaged; left unchanged.".to_owned()),
                    hints: Vec::new(),
                    undo: true,
                });
                continue;
            }
            let raw_pair = raw_pair.and_then(Result::ok);
            // What the setting should read as after the undo (raw mode: the pair's effective mask).
            let target = match raw_pair {
                Some((policy, mask)) if policy == Some(classify::POLICY_SPECIFIED_PROCESSORS) => mask,
                Some(_) => None,
                None => row.original,
            };
            let at_original = |s: &core_types::InterruptSettings| match raw_pair {
                Some(pair) => (s.device_policy, s.assignment_set_override) == pair,
                None => classify::current_value(s, field) == row.original,
            };
            {
                let (settings, denied) = self.backend.read(&row.device_id);
                if !denied && !self.backend.unreadable(&row.device_id).contains(&field) && at_original(&settings) {
                    delete_baseline(&lock(&self.store), &row.device_id, field).map_err(internal)?;
                    continue;
                }
            }
            let device =
                inventory.as_ref().and_then(|inv| inv.devices.iter().find(|d| d.id.eq_ignore_ascii_case(&row.device_id)));
            let name = device.map_or_else(|| row.device_id.clone(), |d| d.name.clone());
            let (settings, denied) = self.backend.read(&row.device_id);
            let current = classify::current_value(&settings, field);
            let skip_reason = if denied {
                Some(DENIED_READ.to_owned())
            } else if self.backend.unreadable(&row.device_id).contains(&field) {
                Some(unreadable_reason(field))
            } else if at_original(&settings) {
                Some("Already at the original value.".to_owned())
            } else {
                None
            };
            if skip_reason.is_none() {
                writes.push(PlannedWrite {
                    id: row.device_id.clone(),
                    name: name.clone(),
                    field,
                    from: current,
                    to: target,
                    undo: true,
                    prior_affinity: prior_affinity(field, &settings),
                    restore_affinity: raw_pair,
                });
            }
            items.push(InterruptPlanItem {
                id: row.device_id.clone(),
                name,
                field,
                current,
                new: target,
                skip_reason,
                hints: device.map_or_else(Vec::new, |d| classify::change_hints(d, field, target)),
                undo: true,
            });
        }
        if items.is_empty() {
            return Err(AppError::Refused(if only.is_some() {
                "Already at the original setting.".to_owned()
            } else {
                "Nothing to undo: this app hasn't changed any interrupt settings.".to_owned()
            }));
        }
        Ok(self.store_plan(items, writes, now))
    }

    fn store_plan(&self, items: Vec<InterruptPlanItem>, writes: Vec<PlannedWrite>, now: u64) -> InterruptPlan {
        // Every written setting here (MSI mode, message limit, priority, affinity) needs a restart.
        let reboot_required = !writes.is_empty();
        let plan_id = format!("{:016x}{:08x}", now, self.next_plan.fetch_add(1, Ordering::Relaxed));
        let expires_at = now + PLAN_TTL_SECS;
        let mut plans = lock(&self.plans);
        plans.retain(|_, p| p.expires_at > now);
        while plans.len() >= MAX_PLANS {
            let Some(oldest) = plans.iter().min_by_key(|(_, p)| p.expires_at).map(|(k, _)| k.clone()) else { break };
            plans.remove(&oldest);
        }
        plans.insert(plan_id.clone(), PlanRecord { writes, expires_at });
        InterruptPlan { plan_id, items, expires_at, restore_point_available: reboot_required, reboot_required }
    }

    /// Runs a reviewed plan once. Every value is re-read first; a restore point (if asked for)
    /// is created before anything is touched and a failure there changes nothing.
    pub fn run(
        &self,
        ctx: &InterruptsContext,
        plan_id: &str,
        restore_point: bool,
        now: u64,
    ) -> Result<InterruptRunResult, AppError> {
        if !ctx.elevated {
            return Err(AppError::NotElevated(NEEDS_ADMIN.to_owned()));
        }
        // Looked up, not removed: a refused run leaves the plan for another try.
        let record = {
            let mut plans = lock(&self.plans);
            match plans.get(plan_id) {
                Some(p) if p.expires_at > now => Some(p.clone()),
                Some(_) => {
                    plans.remove(plan_id);
                    None
                }
                None => None,
            }
        };
        let record = record.ok_or_else(|| AppError::Refused(EXPIRED.to_owned()))?;

        if self.running.compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire).is_err() {
            return Err(AppError::Refused("Another interrupt change is already running.".to_owned()));
        }
        let _running = RunningGuard(&self.running);

        let restore_point_result = if restore_point { Some(self.create_restore_point(now)?) } else { None };

        // From here the plan is spent.
        lock(&self.plans).remove(plan_id);

        let backup_file = self.write_backup(&record.writes, now)?;

        let mut items = Vec::with_capacity(record.writes.len());
        let mut wrote_any = false;
        for w in record.writes {
            let item = |ok: bool, skipped: bool, message: String| InterruptRunItem {
                id: w.id.clone(),
                name: w.name.clone(),
                field: w.field,
                ok,
                skipped,
                message,
            };
            let (settings, denied) = self.backend.read(&w.id);
            if denied
                || self.backend.unreadable(&w.id).contains(&w.field)
                || classify::current_value(&settings, w.field) != w.from
                || prior_affinity(w.field, &settings) != w.prior_affinity
            {
                items.push(item(true, true, "Changed since the review; nothing written. Review again.".to_owned()));
                continue;
            }
            let key = classify::field_key(w.field);
            let value_name = classify::field_location(w.field).1;
            // Before the first write a store error aborts the run (nothing has changed yet); after
            // it, the results of the writes already made must still be returned.
            let store_err = |e: store::Error, wrote_any: bool| -> Result<String, AppError> {
                if wrote_any { Ok(e.to_string()) } else { Err(internal(e)) }
            };
            let mut inserted = false;
            if !w.undo {
                let is_affinity = w.field == InterruptField::Affinity;
                // Affinity saves the raw AssignmentSetOverride (whatever DevicePolicy says) plus the raw policy.
                let original = if is_affinity { w.prior_affinity.and_then(|p| p.1) } else { w.from };
                let row = IrqBaselineRow { device_id: w.id.clone(), field: key.to_owned(), original, captured_at: now };
                let saved = {
                    let store = lock(&self.store);
                    store.irq_baseline_insert_if_absent(&row).and_then(|v| {
                        if v && is_affinity {
                            let aux = IrqBaselineRow {
                                device_id: w.id.clone(),
                                field: classify::AFFINITY_POLICY_BASELINE_KEY.to_owned(),
                                original: w.prior_affinity.and_then(|p| p.0).map(u64::from),
                                captured_at: now,
                            };
                            // A stale policy row without a main row must not survive.
                            let aux_saved = store
                                .irq_baseline_delete(&w.id, classify::AFFINITY_POLICY_BASELINE_KEY)
                                .and_then(|()| store.irq_baseline_insert_if_absent(&aux));
                            if let Err(e) = aux_saved {
                                let _ = delete_baseline(&store, &w.id, w.field);
                                return Err(e);
                            }
                        }
                        Ok(v)
                    })
                };
                match saved {
                    Ok(v) => inserted = v,
                    Err(e) => {
                        let text = store_err(e, wrote_any)?;
                        items.push(item(
                            false,
                            false,
                            format!("Couldn't save the original value, so {value_name} was left unchanged: {text}"),
                        ));
                        continue;
                    }
                }
            }
            let detail = json!({ "name": w.name, "field": key, "from": w.from, "to": w.to }).to_string();
            let kind = if w.undo { "interrupts.undo" } else { "interrupts.set" };
            let began = lock(&self.store).journal_begin(now, kind, &w.id, &detail);
            let journal_id = match began {
                Ok(id) => id,
                Err(e) => {
                    if inserted {
                        let _ = delete_baseline(&lock(&self.store), &w.id, w.field);
                    }
                    let text = store_err(e, wrote_any)?;
                    items.push(item(
                        false,
                        false,
                        format!("Couldn't record the change in the journal, so {value_name} was left unchanged: {text}"),
                    ));
                    continue;
                }
            };
            let written = match w.restore_affinity {
                Some((policy, mask)) => self.backend.restore_affinity(&w.id, policy, mask),
                None => self.backend.write(&w.id, w.field, w.to),
            };
            match written {
                Ok(()) => {
                    wrote_any = true;
                    let mut message = match w.to {
                        _ if w.restore_affinity.is_some() => "Restored the original affinity settings.".to_owned(),
                        Some(v) if w.field == InterruptField::Affinity => format!("Set {value_name} to 0x{v:x}."),
                        Some(v) => format!("Set {value_name} to {v}."),
                        None => format!("Removed {value_name} (Windows default)."),
                    };
                    {
                        let store = lock(&self.store);
                        if let Err(e) = store.journal_finish(journal_id, now, true, &message) {
                            message.push_str(&format!(" (Couldn't update the history: {e}.)"));
                        }
                        if w.undo
                            && let Err(e) = delete_baseline(&store, &w.id, w.field)
                        {
                            message.push_str(&format!(" (Couldn't clear the saved original: {e}.)"));
                        }
                    }
                    items.push(item(true, false, message));
                }
                Err(e) => {
                    let mut message = format!("Couldn't change {value_name}: {e}");
                    {
                        let store = lock(&self.store);
                        if let Err(e) = store.journal_finish(journal_id, now, false, &message) {
                            message.push_str(&format!(" (Couldn't update the history: {e}.)"));
                        }
                        // Nothing changed, so the original captured just now is not worth keeping.
                        if inserted && let Err(e) = delete_baseline(&store, &w.id, w.field) {
                            message.push_str(&format!(" (Couldn't clear the saved original: {e}.)"));
                        }
                    }
                    items.push(item(false, false, message));
                }
            }
        }
        let reboot_required = items.iter().any(|i| i.ok && !i.skipped);
        Ok(InterruptRunResult {
            items,
            reboot_required,
            restore_point: restore_point_result,
            backup_file: backup_file.map(|p| p.display().to_string()),
        })
    }

    /// Creates the restore point and journals it. A failure means nothing may be changed.
    fn create_restore_point(&self, now: u64) -> Result<RestorePointResult, AppError> {
        let refuse = |e: &str| {
            AppError::Refused(format!(
                "Couldn't create a restore point: {e} Nothing was changed. Untick \"Create a restore point first\" to apply without one."
            ))
        };
        let (sequence, created) = (self.restore)().map_err(|e| refuse(&e))?;
        // Nothing new and nothing older: Windows has no restore point at all.
        if sequence == 0 && !created {
            return Err(refuse("Windows didn't create a restore point."));
        }
        let detail = json!({ "sequence": sequence, "created": created }).to_string();
        {
            let store = lock(&self.store);
            let id = store.journal_begin(now, "interrupts.restore_point", "restore point", &detail).map_err(internal)?;
            let note = if created { "restore point created" } else { "restore point skipped: one was made in the last 24 hours" };
            store.journal_finish(id, now, true, note).map_err(internal)?;
        }
        let message = if created {
            format!("Created restore point #{sequence}.")
        } else {
            format!(
                "Windows didn't make a new restore point because one was made in the last 24 hours; the newest is #{sequence}."
            )
        };
        Ok(RestorePointResult { ok: true, message })
    }

    /// Writes the values about to be replaced to an importable .reg file.
    fn write_backup(&self, writes: &[PlannedWrite], now: u64) -> Result<Option<PathBuf>, AppError> {
        if writes.is_empty() {
            return Ok(None);
        }
        let lines: Vec<RegBackupLine> =
            writes.iter().map(|w| RegBackupLine { id: w.id.clone(), field: w.field, original: w.from, prior_affinity: w.prior_affinity }).collect();
        let bytes = regfile::encode_utf16le_bom(&regfile::render(&lines, now));
        let fail = |e: std::io::Error| {
            AppError::Internal(format!("Couldn't write the registry backup: {e}. Nothing was changed."))
        };
        std::fs::create_dir_all(&self.backup_dir).map_err(fail)?;
        let mut path = self.backup_dir.join(format!("interrupts-{now}.reg"));
        let mut counter = 1u32;
        loop {
            match std::fs::OpenOptions::new().write(true).create_new(true).open(&path) {
                Ok(mut file) => {
                    std::io::Write::write_all(&mut file, &bytes).map_err(fail)?;
                    break;
                }
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists && counter < 10_000 => {
                    path = self.backup_dir.join(format!("interrupts-{now}-{counter}.reg"));
                    counter += 1;
                }
                Err(e) => return Err(fail(e)),
            }
        }
        *lock(&self.last_backup) = Some(path.clone());
        Ok(Some(path))
    }

    /// The backup written by the most recent run in this session, if any.
    pub fn last_backup(&self) -> Option<PathBuf> {
        lock(&self.last_backup).clone()
    }

    /// The most recent interrupt changes, newest first.
    pub fn history(&self, limit: u32) -> Result<Vec<JournalEntry>, AppError> {
        let rows = lock(&self.store).journal_recent("interrupts.", limit).map_err(internal)?;
        Ok(rows
            .into_iter()
            .map(|r| JournalEntry {
                id: u64::try_from(r.id).unwrap_or(0),
                at: r.at,
                kind: r.kind,
                target_id: r.target_id,
                detail: r.detail,
                status: r.status,
                finished_at: r.finished_at,
                message: r.message,
            })
            .collect())
    }
}

#[cfg(test)]
mod tests {
    use core_types::InterruptMode;

    use super::*;

    #[test]
    fn live_lists_pci_devices() {
        let store = std::sync::Arc::new(Mutex::new(store::Store::open_in_memory().expect("store")));
        let service = InterruptsService::new(
            store,
            std::env::temp_dir().join("optimizer-interrupts-live-unused"),
            Box::new(|| Err("restore points are never created by tests".to_owned())),
        );
        let inv = service.scan(false).expect("scan");
        assert!(!inv.devices.is_empty(), "no PCI devices found");
        let mut ids = HashSet::new();
        let (mut msi, mut line, mut none, mut unknown) = (0, 0, 0, 0);
        for d in &inv.devices {
            assert!(d.id.to_ascii_uppercase().starts_with("PCI\\"), "bad id {}", d.id);
            assert!(ids.insert(d.id.to_ascii_lowercase()), "duplicate id {}", d.id);
            match d.mode_in_use {
                InterruptMode::Msi => msi += 1,
                InterruptMode::LineBased => line += 1,
                InterruptMode::None => none += 1,
                InterruptMode::Unknown => unknown += 1,
            }
            println!(
                "{} | irqs={:?} | mode={:?} | support={:?} | msi_supported={:?} | max={:?}",
                d.name, d.irqs, d.mode_in_use, d.support, d.settings.msi_supported, d.max_messages
            );
        }
        println!(
            "devices={} msi={msi} line={line} none={none} unknown={unknown} duration_ms={} warnings={:?}",
            inv.devices.len(),
            inv.duration_ms,
            inv.warnings
        );
        assert!(msi + line > 0, "no device with Msi or LineBased mode");
        assert_eq!(service.last().map(|i| i.devices.len()), Some(inv.devices.len()));
    }
}
