//! The tweaks service: list, review (plan), apply (run) and history.
//!
//! Plans are server-side and single-use. The UI only ever sends tweak ids and plan ids.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Mutex};
use std::time::{Duration, Instant};

use core_types::lock;
use core_types::{
    AppError, DeviceManagement, DisplayConfirm, JournalEntry, PlannedOp, RestartNeed, RestartNeeds, RestorePointResult, RevertSource,
    TweakAction, TweakChange, TweakList, TweakPlan, TweakPlanItem, TweakRunItem, TweakRunResult, TweakStatus,
};
use serde_json::json;
use store::SharedStore;

use crate::backend::{Backend, RealBackend};
use crate::catalog;
use crate::detect::{self, Baselines, Detection, NOTHING_TO_REVERT, Restoreds};
use crate::engine;
use crate::model::{DisplaySaved, LiveRefresh, NicValue, Op, Tweak, Val, satisfies};
use crate::regfile::{self, RegBackupEntry};
use crate::restore::RestorePointOutcome;
use crate::system;

/// A stage of a running plan, sent to the UI as it starts.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "camelCase", tag = "stage")]
pub enum TweakProgress {
    #[serde(rename_all = "camelCase")]
    RestorePoint { plan_id: String },
    #[serde(rename_all = "camelCase")]
    Item { plan_id: String, index: u32, total: u32, id: String },
    /// A refresh-rate change is waiting for the user's answer; the caller arms the revert timer.
    #[serde(rename_all = "camelCase")]
    DisplayConfirm { plan_id: String, confirm: DisplayConfirm },
}

/// How long the user has to keep a changed refresh rate before it is put back.
pub const DISPLAY_CONFIRM_SECS: u32 = 15;

/// Restarts the listed adapters (an empty slice = every eligible one); Ok(true) = Windows needs a restart.
type NicRestart = Box<dyn Fn(&[String]) -> Result<bool, String> + Send + Sync>;

/// A refresh-rate change that is waiting to be kept or put back.
struct PendingDisplay {
    token: u32,
    tweak_id: String,
    snapshot: Vec<DisplaySaved>,
    /// Display baseline row's raw `original` JSON as it was before the FIRST run of this (possibly
    /// chained) confirm. Outer None = the store read failed (revert leaves the baseline alone);
    /// Some(None) = no row existed; Some(Some(json)) = the row's original then.
    baseline_before: Option<Option<String>>,
}

/// Meta key holding the pending refresh-rate revert, so it survives a crash.
const DISPLAY_PENDING_KEY: &str = "display.pending";

/// `PendingDisplay::baseline_before`, serialised without the nested-Option ambiguity.
#[derive(serde::Serialize, serde::Deserialize)]
enum BaselineBefore {
    /// The store read failed.
    Unknown,
    /// No row existed.
    None,
    /// The row's `original` JSON.
    Row(String),
}

impl From<&Option<Option<String>>> for BaselineBefore {
    fn from(b: &Option<Option<String>>) -> Self {
        match b {
            None => Self::Unknown,
            Some(None) => Self::None,
            Some(Some(json)) => Self::Row(json.clone()),
        }
    }
}

impl From<BaselineBefore> for Option<Option<String>> {
    fn from(b: BaselineBefore) -> Self {
        match b {
            BaselineBefore::Unknown => None,
            BaselineBefore::None => Some(None),
            BaselineBefore::Row(json) => Some(Some(json)),
        }
    }
}

/// A `PendingDisplay` as stored. The token is not stored: tokens restart with each process.
#[derive(serde::Serialize, serde::Deserialize)]
struct PendingRecord {
    tweak_id: String,
    snapshot: Vec<DisplaySaved>,
    baseline_before: BaselineBefore,
}

const PLAN_TTL_SECS: u64 = 600;
const MAX_PLANS: usize = 8;
const MAX_CHANGES: usize = 200;
const EXPIRED: &str = "This review has expired. Review the changes again.";

/// What this process may do. Evaluated per call, never cached.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TweaksContext {
    pub elevated: bool,
    /// Elevated as a different account than the signed-in user.
    pub other_account: bool,
    pub build: u32,
}

#[derive(Clone)]
struct PlanRecord {
    items: Vec<(String, TweakAction)>,
    expires_at: u64,
}

pub struct TweaksService {
    store: SharedStore,
    backend: Box<dyn Backend + Send + Sync>,
    /// Told after anything was written; the argument is true when a policy key changed.
    notify: Box<dyn Fn(bool) + Send + Sync>,
    /// Pushes a per-user setting to the running session (real: `live::refresh`).
    live: Box<dyn Fn(LiveRefresh) -> Result<(), String> + Send + Sync>,
    /// Creates a System Restore point (real: `restore::create`).
    restore: Box<dyn Fn() -> Result<RestorePointOutcome, String> + Send + Sync>,
    /// Restarts the wired adapters once after a run changed their settings (real: `nic::restart_adapters`).
    /// The argument lists the adapters whose value changed; an empty slice means every eligible adapter.
    /// Ok(true): Windows needs a restart to finish the change.
    nic_restart: NicRestart,
    /// Restarts Windows Audio once after a run changed an audio effect (real: `audio::restart_audio_service`).
    audio_restart: Box<dyn Fn() -> Result<(), String> + Send + Sync>,
    /// Where the .reg backup of each run is written.
    backup_dir: PathBuf,
    last_backup: Mutex<Option<PathBuf>>,
    plans: Mutex<HashMap<String, PlanRecord>>,
    next_plan: AtomicU64,
    running: AtomicBool,
    display_pending: Mutex<Option<PendingDisplay>>,
    /// Serialises Keep and Revert: a Keep pressed while a revert is switching back must not persist.
    display_io: Mutex<()>,
    next_token: AtomicU32,
}

/// The adapters whose value differs between two reads of a tweak's adapter ops (compared per op, by guid,
/// adapters present in only one read ignored). `None` = a read failed and no adapter was seen at all, so
/// the caller must restart every adapter; after a failed read, every adapter seen is counted as changed.
fn changed_nics(before: &[Result<Vec<NicValue>, String>], after: &[Result<Vec<NicValue>, String>]) -> Option<Vec<String>> {
    if before.iter().chain(after).any(Result::is_err) {
        let seen: Vec<String> = before.iter().chain(after).filter_map(|r| r.as_ref().ok()).flatten().map(|a| a.guid.clone()).collect();
        return if seen.is_empty() { None } else { Some(seen) };
    }
    let mut changed = Vec::new();
    for (b, a) in before.iter().zip(after) {
        let (Ok(b), Ok(a)) = (b, a) else { continue };
        for x in b {
            if a.iter().any(|y| y.guid.eq_ignore_ascii_case(&x.guid) && !crate::nic::value_eq(&x.value, &y.value)) {
                changed.push(x.guid.clone());
            }
        }
    }
    Some(changed)
}

/// Whether applying this tweak can change a monitor's refresh rate.
fn changes_refresh_rate(id: &str) -> bool {
    catalog::find(id).is_some_and(|t| t.ops.iter().any(|op| matches!(op, Op::DisplayRefreshMax)))
}

/// Clears the `running` flag on every exit path.
struct RunningGuard<'a>(&'a AtomicBool);

impl Drop for RunningGuard<'_> {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Release);
    }
}

fn internal(e: impl ToString) -> AppError {
    AppError::Internal(e.to_string())
}

impl TweaksService {
    pub fn new(store: SharedStore, backup_dir: PathBuf) -> Self {
        let mut service = Self::with_backend(store, Box::new(RealBackend), backup_dir);
        service.notify = Box::new(system::broadcast_changes);
        service.live = Box::new(crate::live::refresh);
        service.restore = Box::new(crate::restore::create);
        #[cfg(windows)]
        {
            service.nic_restart = Box::new(crate::nic::restart_adapters);
            service.audio_restart = Box::new(crate::audio::restart_audio_service);
        }
        #[cfg(not(windows))]
        {
            service.nic_restart = Box::new(|_| Err("Windows only".to_owned()));
            service.audio_restart = Box::new(|| Err("Windows only".to_owned()));
        }
        service
    }

    /// For tests: the OS is replaced, nothing is broadcast, pushed, restored or restarted (the `notify`,
    /// `live`, `restore`, `nic_restart` and `audio_restart` hooks are fields a test can replace).
    pub fn with_backend(store: SharedStore, backend: Box<dyn Backend + Send + Sync>, backup_dir: PathBuf) -> Self {
        Self {
            store,
            backend,
            notify: Box::new(|_| {}),
            live: Box::new(|_| Ok(())),
            restore: Box::new(|| Ok(RestorePointOutcome { sequence: 1, created: true })),
            nic_restart: Box::new(|_| Ok(false)),
            audio_restart: Box::new(|| Ok(())),
            backup_dir,
            last_backup: Mutex::new(None),
            plans: Mutex::new(HashMap::new()),
            next_plan: AtomicU64::new(1),
            running: AtomicBool::new(false),
            display_pending: Mutex::new(None),
            display_io: Mutex::new(()),
            next_token: AtomicU32::new(1),
        }
    }

    fn baselines(&self) -> Result<Baselines, AppError> {
        let rows = lock(&self.store).baseline_all().map_err(internal)?;
        Ok(rows.into_iter().map(|r| (r.target.clone(), r)).collect())
    }

    fn restoreds(&self) -> Result<Restoreds, AppError> {
        let rows = lock(&self.store).restored_all().map_err(internal)?;
        Ok(rows.into_iter().map(|r| (r.target.clone(), r)).collect())
    }

    pub fn list(&self, ctx: &TweaksContext, management: DeviceManagement) -> Result<TweakList, AppError> {
        let baselines = self.baselines()?;
        let restoreds = self.restoreds()?;
        let tweaks = catalog::all()
            .map(|t| detect::detect_with(self.backend.as_ref(), t, &baselines, &restoreds, ctx).info)
            .collect();
        Ok(TweakList { tweaks, build: ctx.build, elevated: ctx.elevated, other_account: ctx.other_account, management })
    }

    pub fn plan(&self, ctx: &TweaksContext, changes: Vec<TweakChange>, now: u64) -> Result<TweakPlan, AppError> {
        if changes.len() > MAX_CHANGES {
            return Err(AppError::Refused(format!("At most {MAX_CHANGES} changes can be reviewed at once.")));
        }
        let mut wanted: Vec<(String, TweakAction)> = Vec::new();
        for change in changes {
            if catalog::find(&change.id).is_none() {
                return Err(AppError::NotFound(format!("Unknown tweak: {}", change.id)));
            }
            // Last action for an id wins, keeping the id's first position.
            match wanted.iter_mut().find(|(id, _)| *id == change.id) {
                Some(entry) => entry.1 = change.action,
                None => wanted.push((change.id, change.action)),
            }
        }
        check_exclusive(&mut wanted)?;
        // A power plan switch goes first, so a value set on the active plan lands on the plan that stays active.
        let (plan_switches, others): (Vec<_>, Vec<_>) = wanted.into_iter().partition(|(id, _)| switches_plan(id));
        let wanted: Vec<_> = plan_switches.into_iter().chain(others).collect();
        // A refresh-rate change goes last: if the screen goes black, the rest of the run is already done.
        let (last, mut first): (Vec<_>, Vec<_>) =
            wanted.into_iter().partition(|(id, action)| *action == TweakAction::Apply && changes_refresh_rate(id));
        first.extend(last);
        self.make_plan(ctx, first, now)
    }

    /// Reverts every tweak this app has changed (one that has at least one saved original).
    pub fn plan_revert_all(&self, ctx: &TweaksContext, now: u64) -> Result<TweakPlan, AppError> {
        let baselines = self.baselines()?;
        let wanted = catalog::all()
            .filter(|t| t.ops.iter().any(|op| baselines.contains_key(&op.key())))
            .map(|t| (t.id.to_owned(), TweakAction::Revert))
            .collect();
        self.make_plan(ctx, wanted, now)
    }

    fn make_plan(&self, ctx: &TweaksContext, wanted: Vec<(String, TweakAction)>, now: u64) -> Result<TweakPlan, AppError> {
        let baselines = self.baselines()?;
        let restoreds = self.restoreds()?;
        let mut items = Vec::with_capacity(wanted.len());
        let mut reverted: HashSet<&str> = HashSet::new();
        for (id, action) in &wanted {
            let tweak = catalog::find(id).ok_or_else(|| AppError::NotFound(format!("Unknown tweak: {id}")))?;
            let detection = detect::detect_with(self.backend.as_ref(), tweak, &baselines, &restoreds, ctx);
            items.push(plan_item(tweak, &detection, *action, &baselines, &reverted));
            if *action == TweakAction::Revert {
                reverted.insert(id.as_str());
            }
        }
        let restart = restart_needs(items.iter().filter(|i| i.skip_reason.is_none() && !i.ops.is_empty()).map(|i| i.restart));
        let restore_point_available = ctx.elevated && items.iter().any(|i| i.skip_reason.is_none());

        let plan_id = format!("{:016x}{:08x}", now, self.next_plan.fetch_add(1, Ordering::Relaxed));
        let expires_at = now + PLAN_TTL_SECS;
        let mut plans = lock(&self.plans);
        plans.retain(|_, p| p.expires_at > now);
        while plans.len() >= MAX_PLANS {
            let Some(oldest) = plans.iter().min_by_key(|(_, p)| p.expires_at).map(|(k, _)| k.clone()) else { break };
            plans.remove(&oldest);
        }
        plans.insert(plan_id.clone(), PlanRecord { items: wanted, expires_at });
        Ok(TweakPlan { plan_id, items, restart, expires_at, restore_point_available })
    }

    /// Runs a reviewed plan once. Everything is re-detected and re-checked first. With
    /// `restore_point`, a System Restore point is created before anything is touched; if that
    /// fails nothing runs and the plan stays reviewable. Before the first change the current
    /// values of everything about to change are written to a .reg backup.
    pub fn run(
        &self,
        ctx: &TweaksContext,
        plan_id: &str,
        restore_point: bool,
        now: u64,
    ) -> Result<TweakRunResult, AppError> {
        self.run_with_progress(ctx, plan_id, restore_point, now, &mut |_| {})
    }

    /// Same as [`Self::run`], reporting each stage to `progress` as it starts.
    pub fn run_with_progress(
        &self,
        ctx: &TweaksContext,
        plan_id: &str,
        restore_point: bool,
        now: u64,
        progress: &mut dyn FnMut(TweakProgress),
    ) -> Result<TweakRunResult, AppError> {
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
        // A run decides from fresh reads only: whatever list/plan cached earlier is dropped.
        crate::startup_profile::invalidate();

        if self.running.compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire).is_err() {
            return Err(AppError::Refused("Another tweak change is already running.".to_owned()));
        }
        let _running = RunningGuard(&self.running);

        let restore_point_result = if restore_point {
            progress(TweakProgress::RestorePoint { plan_id: plan_id.to_owned() });
            Some(self.create_restore_point(ctx, now)?)
        } else {
            None
        };

        // From here the plan is spent.
        lock(&self.plans).remove(plan_id);

        let backup_file = self.write_backup(ctx, &record.items, now)?;

        let mut items = Vec::with_capacity(record.items.len());
        let mut changed_restarts = Vec::new();
        let mut wrote_policy = false;
        let mut refreshed: Vec<LiveRefresh> = Vec::new();
        // Loaded once (an error here is before any change); refreshed after each item, where an
        // error only fails that item so the results of earlier ones are never lost.
        let mut baselines = self.baselines()?;
        let mut restoreds = self.restoreds()?;
        let mut stale = false;
        // Index in `items` of the last adapter tweak that changed something: the adapters restart once, after the loop.
        let mut nic_item: Option<usize> = None;
        let mut nic_guids: Vec<String> = Vec::new();
        // Set when a read failed and no adapter was seen: then every eligible adapter is restarted.
        let mut nic_restart_all = false;
        let mut audio_item: Option<usize> = None;
        let mut display_confirm: Option<DisplayConfirm> = None;
        let total = u32::try_from(record.items.len()).unwrap_or(u32::MAX);
        for (index, (id, action)) in record.items.into_iter().enumerate() {
            progress(TweakProgress::Item {
                plan_id: plan_id.to_owned(),
                index: u32::try_from(index).unwrap_or(u32::MAX),
                total,
                id: id.clone(),
            });
            let Some(tweak) = catalog::find(&id) else { continue };
            if stale {
                match self.baselines().and_then(|b| self.restoreds().map(|r| (b, r))) {
                    Ok((b, r)) => {
                        baselines = b;
                        restoreds = r;
                        stale = false;
                    }
                    Err(e) => {
                        items.push(TweakRunItem {
                            id,
                            action,
                            ok: false,
                            skipped: false,
                            message: Some(format!("Couldn't read the saved state, so this was not run: {e}")),
                            note: None,
                        });
                        continue;
                    }
                }
            }
            let detection = detect::detect_with_fresh(self.backend.as_ref(), tweak, &baselines, &restoreds, ctx);
            // Fresh baselines only: a partner whose revert failed or was skipped still counts as applied.
            let skip = skip_reason(&detection, action)
                .or_else(|| conflict_reason(tweak, action, &baselines, &HashSet::new()));
            if let Some(reason) = skip {
                items.push(TweakRunItem { id, action, ok: true, skipped: true, message: Some(reason), note: None });
                continue;
            }
            let display_before = (action == TweakAction::Apply && changes_refresh_rate(&id))
                .then(|| self.backend.read_display_modes().unwrap_or_default());
            let baseline_before = if display_before.is_some() { self.display_baseline_row(tweak) } else { None };
            let has_nic = tweak.ops.iter().any(|op| matches!(op, Op::Nic { .. }));
            let nic_before = has_nic.then(|| self.read_nics(tweak));
            let outcome = match action {
                TweakAction::Apply => engine::apply(self.backend.as_ref(), &self.store, tweak, now),
                TweakAction::Revert => engine::revert(self.backend.as_ref(), &self.store, tweak, now),
            };
            stale = true;
            if let Some(before) = display_before
                && display_confirm.is_none()
                && outcome.ok
                && outcome.changed
            {
                // A re-read right after a mode change can fail or miss a re-initialising monitor, so the
                // engine's `changed` is the authority.
                let confirm = DisplayConfirm {
                    token: self.next_token.fetch_add(1, Ordering::Relaxed),
                    seconds: DISPLAY_CONFIRM_SECS,
                    tweak_id: id.clone(),
                };
                let new_snapshot: Vec<DisplaySaved> = before.iter().map(crate::model::DisplayMode::saved).collect();
                let mut pending = lock(&self.display_pending);
                // A confirm still waiting is chained, not dropped: reverting the newer one must also put back
                // what the older one changed, and the saved original is restored to what it was before the first.
                let next = match pending.take() {
                    Some(old) => {
                        let mut snapshot = old.snapshot;
                        for s in new_snapshot {
                            if !snapshot.iter().any(|o| o.key.eq_ignore_ascii_case(&s.key)) {
                                snapshot.push(s);
                            }
                        }
                        PendingDisplay { token: confirm.token, tweak_id: id.clone(), snapshot, baseline_before: old.baseline_before }
                    }
                    None => PendingDisplay { token: confirm.token, tweak_id: id.clone(), snapshot: new_snapshot, baseline_before },
                };
                self.save_pending_record(Some(&next));
                *pending = Some(next);
                drop(pending);
                progress(TweakProgress::DisplayConfirm { plan_id: plan_id.to_owned(), confirm: confirm.clone() });
                display_confirm = Some(confirm);
            }
            let mut notes = outcome.notes;
            if outcome.changed {
                changed_restarts.push(tweak.restart);
                wrote_policy |= outcome.wrote_policy;
            }
            // Once per kind per run, and only for a change that was kept.
            if outcome.ok
                && outcome.changed
                && let Some(kind) = tweak.live
                && !refreshed.contains(&kind)
            {
                refreshed.push(kind);
                if let Err(e) = (self.live)(kind) {
                    notes.push(format!("Couldn't refresh the live setting: {e}. Sign out to see it."));
                }
            }
            if outcome.ok
                && outcome.changed
                && let Some(before) = nic_before
            {
                // Only the adapters whose value really changed are restarted.
                match changed_nics(&before, &self.read_nics(tweak)) {
                    None => {
                        nic_restart_all = true;
                        nic_item = Some(items.len());
                    }
                    Some(guids) if !guids.is_empty() => {
                        for g in guids {
                            if !nic_guids.iter().any(|x| x.eq_ignore_ascii_case(&g)) {
                                nic_guids.push(g);
                            }
                        }
                        nic_item = Some(items.len());
                    }
                    Some(_) => {}
                }
            }
            if outcome.ok && outcome.changed && tweak.ops.iter().any(|op| matches!(op, Op::AudioFx { .. })) {
                audio_item = Some(items.len());
            }
            items.push(TweakRunItem {
                id,
                action,
                ok: outcome.ok,
                skipped: !outcome.changed && outcome.ok,
                message: Some(outcome.message),
                note: join_notes(&notes),
            });
        }
        let mut nic_needs_reboot = false;
        if let Some(index) = nic_item {
            let wanted: &[String] = if nic_restart_all { &[] } else { &nic_guids };
            let note = match (self.nic_restart)(wanted) {
                Ok(false) => "Restarted the network adapter to apply the change; the connection dropped for a few seconds.".to_owned(),
                Ok(true) => {
                    nic_needs_reboot = true;
                    "Restart Windows to finish applying the network adapter change.".to_owned()
                }
                Err(e) => {
                    nic_needs_reboot = true;
                    format!("Couldn't restart the network adapter ({e}). Restart Windows to finish applying the change.")
                }
            };
            let item = &mut items[index];
            item.note = Some(match item.note.take() {
                Some(old) => format!("{old} {note}"),
                None => note,
            });
        }
        let mut audio_needs_reboot = false;
        if let Some(index) = audio_item {
            let note = match (self.audio_restart)() {
                Ok(()) => "Restarted Windows Audio to apply the change; sound stopped for a moment.".to_owned(),
                Err(e) => {
                    audio_needs_reboot = true;
                    format!("Couldn't restart Windows Audio ({e}). Restart Windows to finish applying the change.")
                }
            };
            let item = &mut items[index];
            item.note = Some(match item.note.take() {
                Some(old) => format!("{old} {note}"),
                None => note,
            });
        }
        if !changed_restarts.is_empty() {
            (self.notify)(wrote_policy);
        }
        let mut restart = restart_needs(changed_restarts.into_iter());
        restart.reboot |= nic_needs_reboot || audio_needs_reboot;
        Ok(TweakRunResult {
            items,
            restart,
            restore_point: restore_point_result,
            backup_file: backup_file.map(|p| p.display().to_string()),
            explorer_restarted: false,
            explorer_restart_error: None,
            display_confirm,
        })
    }

    /// User kept the new rate: writes it to the registry. Ok(true) = it was still pending under this token
    /// (now cleared); Ok(false) = not pending (already kept, reverted, replaced, or being reverted).
    /// An Err means the rate is kept for now but could not be saved; the pending confirm is cleared anyway.
    pub fn display_keep(&self, token: u32) -> Result<bool, AppError> {
        let _io = lock(&self.display_io);
        {
            let mut pending = lock(&self.display_pending);
            if !pending.as_ref().is_some_and(|p| p.token == token) {
                return Ok(false);
            }
            *pending = None;
            self.save_pending_record(None);
        }
        self.backend.persist_display_modes().map_err(|e| {
            AppError::Internal(format!(
                "The refresh rate was kept for now but couldn't be saved, so Windows will go back to the old rate after a restart: {e}"
            ))
        })?;
        Ok(true)
    }

    /// Writes (Some) or removes (None) the persisted pending-revert record. Errors are only logged.
    fn save_pending_record(&self, p: Option<&PendingDisplay>) {
        let result = match p {
            Some(p) => {
                let record = PendingRecord {
                    tweak_id: p.tweak_id.clone(),
                    snapshot: p.snapshot.clone(),
                    baseline_before: BaselineBefore::from(&p.baseline_before),
                };
                match serde_json::to_string(&record) {
                    Ok(json) => lock(&self.store).meta_set(DISPLAY_PENDING_KEY, &json),
                    Err(e) => {
                        eprintln!("display pending record: {e}");
                        return;
                    }
                }
            }
            None => lock(&self.store).meta_remove(DISPLAY_PENDING_KEY),
        };
        if let Err(e) = result {
            eprintln!("display pending record: {e}");
        }
    }

    /// At startup: a revert that was pending when the app last stopped. Returns the confirm to arm a timer for
    /// (`seconds: 0`: revert at once), or None when nothing was pending.
    pub fn recover_display_pending(&self) -> Option<DisplayConfirm> {
        let stored = match lock(&self.store).meta_get(DISPLAY_PENDING_KEY) {
            Ok(Some(json)) => json,
            Ok(None) => return None,
            Err(e) => {
                eprintln!("display pending record: {e}");
                return None;
            }
        };
        let record: PendingRecord = match serde_json::from_str(&stored) {
            Ok(r) => r,
            Err(e) => {
                eprintln!("display pending record is unreadable and was dropped: {e}");
                if let Err(e) = lock(&self.store).meta_remove(DISPLAY_PENDING_KEY) {
                    eprintln!("display pending record: {e}");
                }
                return None;
            }
        };
        let mut pending = lock(&self.display_pending);
        if pending.is_some() {
            return None;
        }
        let token = self.next_token.fetch_add(1, Ordering::Relaxed);
        let tweak_id = record.tweak_id.clone();
        *pending = Some(PendingDisplay {
            token,
            tweak_id: record.tweak_id,
            snapshot: record.snapshot,
            baseline_before: record.baseline_before.into(),
        });
        Some(DisplayConfirm { token, seconds: 0, tweak_id })
    }

    /// Token of the pending confirm, if any (the exit hook).
    pub fn display_pending_token(&self) -> Option<u32> {
        lock(&self.display_pending).as_ref().map(|p| p.token)
    }

    /// Time ran out, the user pressed Revert, or the app is closing: puts the previous rate back.
    /// `Ok(false)` = not pending under this token (already kept, reverted or replaced): a no-op.
    /// The rate is restored first, even while the rest of a run is still going; then the tweak's
    /// saved original goes back to what it was before the (first) confirmed run: cleared when there
    /// was none, otherwise rewritten to its earlier content so rates the user already kept stay
    /// undoable. This holds the run flag (waiting up to `max_wait` for a running plan) and writes no
    /// backup, so `last_backup` is untouched. Trouble in that second part is logged and does not
    /// change the result.
    pub fn display_revert(&self, _ctx: &TweaksContext, token: u32, now: u64, max_wait: Duration) -> Result<bool, AppError> {
        let io = lock(&self.display_io);
        let (tweak_id, snapshot, baseline_before) = {
            let pending = lock(&self.display_pending);
            match pending.as_ref() {
                Some(p) if p.token == token => (p.tweak_id.clone(), p.snapshot.clone(), p.baseline_before.clone()),
                _ => return Ok(false),
            }
        };
        self.backend.write_display_saved(&snapshot).map_err(|e| AppError::Internal(format!("Couldn't put the previous refresh rate back: {e}")))?;
        // Puts back monitors the snapshot missed (unreadable before the apply).
        if let Err(e) = self.backend.reset_display_modes() {
            eprintln!("display revert: couldn't return every monitor to its saved mode: {e}");
        }
        {
            let mut pending = lock(&self.display_pending);
            if pending.as_ref().is_some_and(|p| p.token == token) {
                *pending = None;
                self.save_pending_record(None);
            }
        }
        drop(io);
        // A monitor that is gone keeps its saved original, so Undo works after it is plugged in again.
        let modes = self.backend.read_display_modes().unwrap_or_default();
        let all_present = snapshot.iter().all(|s| modes.iter().any(|m| m.key.eq_ignore_ascii_case(&s.key)));
        if all_present {
            match baseline_before {
                Some(before) => {
                    if let Err(e) = self.clear_display_baseline(&tweak_id, before.as_deref(), now, max_wait) {
                        eprintln!("display revert bookkeeping for {tweak_id}: {e}");
                    }
                }
                None => eprintln!("display revert bookkeeping for {tweak_id}: the saved original couldn't be read before the change, so it was left alone"),
            }
        }
        Ok(true)
    }

    /// The display baseline row's raw `original` as it is now. Outer None = the store read failed.
    fn display_baseline_row(&self, tweak: &Tweak) -> Option<Option<String>> {
        let op = tweak.ops.iter().find(|op| matches!(op, Op::DisplayRefreshMax))?;
        let result = lock(&self.store).baseline_get(&op.key());
        match result {
            Ok(row) => Some(row.map(|r| r.original)),
            Err(e) => {
                eprintln!("display baseline for {}: {e}", tweak.id);
                None
            }
        }
    }

    /// Every adapter-setting op of the tweak, read now: one list (or error) per op.
    fn read_nics(&self, tweak: &Tweak) -> Vec<Result<Vec<NicValue>, String>> {
        tweak
            .ops
            .iter()
            .filter_map(|op| match op {
                Op::Nic { keyword, set } => Some(self.backend.read_nic(keyword, *set)),
                _ => None,
            })
            .collect()
    }

    /// Puts the tweak's saved display original back where the confirmed run found it: no plan, no
    /// backup file, no progress events, so `last_backup` keeps pointing at the user's own run.
    /// `before` = the row's original JSON then; `None` = there was no row, so the row (which only holds
    /// the pre-run rates the snapshot just restored) is cleared through the engine's revert. With a
    /// row, only its content is rewritten, and never re-created if it is gone meanwhile (Undo).
    fn clear_display_baseline(&self, tweak_id: &str, before: Option<&str>, now: u64, max_wait: Duration) -> Result<(), String> {
        let start = Instant::now();
        while self.running.compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire).is_err() {
            if start.elapsed() >= max_wait {
                return Err("another change was still running".to_owned());
            }
            std::thread::sleep(Duration::from_millis(250));
        }
        let _guard = RunningGuard(&self.running);
        let tweak = catalog::find(tweak_id).ok_or_else(|| format!("unknown tweak {tweak_id}"))?;
        match before {
            None => {
                let outcome = engine::revert(self.backend.as_ref(), &self.store, tweak, now);
                if outcome.ok { Ok(()) } else { Err(outcome.message) }
            }
            Some(json) => {
                let op = tweak.ops.iter().find(|op| matches!(op, Op::DisplayRefreshMax)).ok_or("no refresh-rate step")?;
                // false = the row is gone: nothing to put back.
                lock(&self.store).baseline_replace_original(&op.key(), json).map(|_| ()).map_err(|e| e.to_string())
            }
        }
    }

    /// Creates the restore point and journals it. A failure means nothing may be changed.
    fn create_restore_point(&self, ctx: &TweaksContext, now: u64) -> Result<RestorePointResult, AppError> {
        if !ctx.elevated {
            return Err(AppError::NotElevated(
                "A restore point needs administrator rights. Restart the app as administrator, or untick \"Create a restore point first\".".to_owned(),
            ));
        }
        let refuse = |e: &str| {
            AppError::Refused(format!(
                "Couldn't create a restore point: {e} Nothing was changed. Untick \"Create a restore point first\" to apply without one."
            ))
        };
        let outcome = (self.restore)().map_err(|e| refuse(&e))?;
        let RestorePointOutcome { sequence, created } = outcome;
        // Nothing new and nothing older: Windows has no restore point at all.
        if sequence == 0 && !created {
            return Err(refuse("Windows didn't create a restore point."));
        }
        let detail = json!({ "sequence": sequence, "created": created }).to_string();
        {
            let store = lock(&self.store);
            let id = store.journal_begin(now, "tweaks.restore_point", "restore point", &detail).map_err(internal)?;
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

    /// Writes the current value of every op this run will change. Registry values go in as
    /// importable lines; everything else is listed in comments. `None` when nothing will change.
    fn write_backup(
        &self,
        ctx: &TweaksContext,
        wanted: &[(String, TweakAction)],
        now: u64,
    ) -> Result<Option<PathBuf>, AppError> {
        let mut entries: Vec<RegBackupEntry> = Vec::new();
        let mut comments: Vec<String> = Vec::new();
        let mut seen_entries: std::collections::HashSet<(std::mem::Discriminant<crate::model::Hive>, String, String)> =
            std::collections::HashSet::new();
        let mut seen_comments: std::collections::HashSet<String> = std::collections::HashSet::new();
        let baselines = self.baselines()?;
        let restoreds = self.restoreds()?;
        for (id, action) in wanted {
            let Some(tweak) = catalog::find(id) else { continue };
            let detection = detect::detect_with_fresh(self.backend.as_ref(), tweak, &baselines, &restoreds, ctx);
            if skip_reason(&detection, *action).is_some() {
                continue;
            }
            for (i, op) in tweak.ops.iter().enumerate() {
                let Ok(current) = &detection.current[i] else { continue };
                let to = match action {
                    TweakAction::Apply if detection.info.restored_default => match &detection.restored[i] {
                        Some(previous) => previous.val(),
                        None => continue,
                    },
                    TweakAction::Apply => op.set_val(),
                    TweakAction::Revert => engine::revert_target_with(op, detection.originals[i].as_ref(), detection.defaults[i].clone()).0,
                };
                if !current.is_present() || *current == to {
                    continue;
                }
                match (op, current) {
                    (Op::Reg { hive, path, name, .. }, Val::Reg(value)) => {
                        let key = (std::mem::discriminant(hive), path.to_ascii_lowercase(), name.to_ascii_lowercase());
                        if seen_entries.insert(key) {
                            entries.push(RegBackupEntry {
                                hive: *hive,
                                path: (*path).to_owned(),
                                name: (*name).to_owned(),
                                value: value.clone(),
                            });
                        }
                    }
                    (Op::AudioFx { effect }, Val::AudioEndpoints { list, .. }) => {
                        let value_name = crate::audio::target(*effect).value;
                        for a in list {
                            let Some(path) = crate::audio::endpoint_path(*effect, &a.guid) else { continue };
                            let key = (std::mem::discriminant(&crate::model::Hive::Hklm), path.to_ascii_lowercase(), value_name.to_ascii_lowercase());
                            if seen_entries.insert(key) {
                                entries.push(RegBackupEntry {
                                    hive: crate::model::Hive::Hklm,
                                    path,
                                    name: value_name.to_owned(),
                                    value: a.value.clone(),
                                });
                            }
                        }
                    }
                    (Op::Nic { keyword, .. }, Val::NicAdapters(list)) => {
                        for a in list {
                            let path = format!(r"SYSTEM\CurrentControlSet\Control\Class\{{4d36e972-e325-11ce-bfc1-08002be10318}}\{}", a.subkey);
                            let key = (std::mem::discriminant(&crate::model::Hive::Hklm), path.to_ascii_lowercase(), keyword.to_ascii_lowercase());
                            if seen_entries.insert(key) {
                                entries.push(RegBackupEntry {
                                    hive: crate::model::Hive::Hklm,
                                    path,
                                    name: (*keyword).to_owned(),
                                    value: a.value.clone(),
                                });
                            }
                        }
                    }
                    _ => {
                        let line = format!("{}: {}", op.label(), current.display());
                        if seen_comments.insert(line.clone()) {
                            comments.push(line);
                        }
                    }
                }
            }
        }
        if entries.is_empty() && comments.is_empty() {
            return Ok(None);
        }
        let note = format!(
            "Values before Optimizer changed them on {}. Importing this file restores registry values only; power, service, task, hibernation, Windows feature and capability lines are listed for reference.",
            regfile::utc_text(now)
        );
        let text = regfile::render(&entries, &comments, &note);
        let path = regfile::write(&self.backup_dir, now, &text)
            .map_err(|e| AppError::Internal(format!("Couldn't write the registry backup: {e}. Nothing was changed.")))?;
        *lock(&self.last_backup) = Some(path.clone());
        Ok(Some(path))
    }

    /// The backup written by the most recent run in this session, if any.
    pub fn last_backup(&self) -> Option<PathBuf> {
        lock(&self.last_backup).clone()
    }

    /// The most recent tweak changes, newest first.
    pub fn history(&self, limit: u32) -> Result<Vec<JournalEntry>, AppError> {
        let rows = lock(&self.store).journal_recent("tweaks.", limit).map_err(internal)?;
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

fn restart_needs(needs: impl Iterator<Item = RestartNeed>) -> RestartNeeds {
    let mut out = RestartNeeds::default();
    for need in needs {
        match need {
            RestartNeed::None => {}
            RestartNeed::Explorer => out.explorer = true,
            RestartNeed::SignOut => out.sign_out = true,
            RestartNeed::Reboot => out.reboot = true,
        }
    }
    out
}

/// Notes as sentences for the UI: capitalised, each ending in a full stop.
fn join_notes(notes: &[String]) -> Option<String> {
    let sentences: Vec<String> = notes
        .iter()
        .map(|n| {
            let mut chars = n.chars();
            let mut text: String = chars.next().into_iter().flat_map(char::to_uppercase).chain(chars).collect();
            if !text.ends_with(['.', '!', '?']) {
                text.push('.');
            }
            text
        })
        .collect();
    (!sentences.is_empty()).then(|| sentences.join(" "))
}

/// Why this action can't run now, if it can't.
fn skip_reason(detection: &Detection, action: TweakAction) -> Option<String> {
    let info = &detection.info;
    match action {
        TweakAction::Apply => info
            .apply_blocked
            .clone()
            .or_else(|| (info.status == TweakStatus::Applied && !info.restored_default).then(|| "Already applied.".to_owned())),
        TweakAction::Revert => info.revert_blocked.clone(),
    }
}

/// Whether the tweak changes which power plan is active.
fn switches_plan(id: &str) -> bool {
    catalog::find(id).is_some_and(|t| t.ops.iter().any(|op| matches!(op, Op::PowerPlan { .. })))
}

/// Refuses a plan that applies both tweaks of an exclusive pair, and puts an Apply right after
/// the Revert of its partner so the partner's saved state is gone before the Apply runs.
fn check_exclusive(wanted: &mut Vec<(String, TweakAction)>) -> Result<(), AppError> {
    let title = |id: &str| catalog::find(id).map_or_else(|| id.to_owned(), |t| t.title.to_owned());
    let action_of = |w: &[(String, TweakAction)], id: &str| w.iter().find(|(i, _)| i == id).map(|(_, a)| *a);
    for &(a, b) in catalog::EXCLUSIVE {
        let (aa, ab) = (action_of(wanted, a), action_of(wanted, b));
        if aa == Some(TweakAction::Apply) && ab == Some(TweakAction::Apply) {
            return Err(AppError::Refused(format!("“{}” and “{}” can't be used together. Pick one.", title(a), title(b))));
        }
        for (apply, revert) in [(a, b), (b, a)] {
            if action_of(wanted, apply) == Some(TweakAction::Apply) && action_of(wanted, revert) == Some(TweakAction::Revert) {
                let from = wanted.iter().position(|(i, _)| i == apply).unwrap_or(0);
                let entry = wanted.remove(from);
                let at = wanted.iter().position(|(i, _)| i == revert).map_or(wanted.len(), |p| p + 1);
                wanted.insert(at, entry);
            }
        }
    }
    Ok(())
}

/// Why an Apply can't run because a partner of an exclusive pair is applied (it has a saved
/// original). `reverted_earlier` lists tweaks the same plan reverts before this one (plan time only).
fn conflict_reason(tweak: &Tweak, action: TweakAction, baselines: &Baselines, reverted_earlier: &HashSet<&str>) -> Option<String> {
    if action != TweakAction::Apply {
        return None;
    }
    catalog::conflicts_of(tweak.id).filter(|p| !reverted_earlier.contains(p)).find_map(|p| {
        let partner = catalog::find(p)?;
        partner
            .ops
            .iter()
            .any(|op| baselines.contains_key(&op.key()))
            .then(|| format!("Undo “{}” first: the two can't be used together.", partner.title))
    })
}

fn plan_item(
    tweak: &Tweak,
    detection: &Detection,
    action: TweakAction,
    baselines: &Baselines,
    reverted_earlier: &HashSet<&str>,
) -> TweakPlanItem {
    let mut ops = Vec::new();
    let (mut saved, mut default) = (0, 0);
    let tweak_has_saved = detection.has_baseline.iter().any(|b| *b);
    for (i, op) in tweak.ops.iter().enumerate() {
        let current = &detection.current[i];
        if matches!(current, Ok(v) if !v.is_present()) {
            continue;
        }
        let to = match action {
            TweakAction::Apply if detection.info.restored_default => match &detection.restored[i] {
                Some(previous) => previous.val(),
                None => continue,
            },
            TweakAction::Apply => op.set_val(),
            TweakAction::Revert => {
                // The app never changed this op, so revert leaves it alone.
                if tweak_has_saved && !detection.has_baseline[i] {
                    continue;
                }
                let (target, from_saved) = engine::revert_target_with(op, detection.originals[i].as_ref(), detection.defaults[i].clone());
                if current.as_ref().is_ok_and(|v| satisfies(v, &target)) {
                    continue;
                }
                if from_saved { saved += 1 } else { default += 1 }
                target
            }
        };
        if action == TweakAction::Apply && current.as_ref().is_ok_and(|v| satisfies(v, &to)) {
            continue;
        }
        ops.push(PlannedOp {
            target_label: op.label(),
            from: current.as_ref().map_or_else(|_| "unreadable".to_owned(), Val::display),
            to: to.display(),
        });
    }

    let revert_source = (action == TweakAction::Revert && !ops.is_empty()).then_some(match (saved > 0, default > 0) {
        (true, true) => RevertSource::Mixed,
        (true, false) => RevertSource::SavedOriginal,
        _ => RevertSource::WindowsDefault,
    });
    let mut skip = skip_reason(detection, action);
    if skip.is_none() && ops.is_empty() {
        skip = match action {
            TweakAction::Apply => Some("Already applied.".to_owned()),
            // Only a leftover saved original to clear: nothing visible changes, so keep it runnable.
            TweakAction::Revert => (!detection.info.changed_by_app).then(|| NOTHING_TO_REVERT.to_owned()),
        };
    }
    if skip.is_none() {
        skip = conflict_reason(tweak, action, baselines, reverted_earlier);
    }

    TweakPlanItem {
        id: tweak.id.to_owned(),
        title: tweak.title.to_owned(),
        action,
        ops,
        tradeoff: detection.info.tradeoff.clone().filter(|_| action == TweakAction::Apply),
        restart: tweak.restart,
        revert_source,
        skip_reason: skip,
    }
}

#[cfg(test)]
mod tests {
    use std::ops::{Deref, DerefMut};
    use std::sync::Arc;

    use store::Store;

    use super::*;
    use crate::backend::fake::FakeBackend;
    use crate::model::{Hive, PLAN_BALANCED, RegCurrent, ServiceCurrent, StartType};

    const CTX: TweaksContext = TweaksContext { elevated: true, other_account: false, build: 26100 };
    const EXT: &str = "ui.show_file_extensions";
    const TASK_VIEW: &str = "ui.hide_task_view";
    const ADV: &str = r"Software\Microsoft\Windows\CurrentVersion\Explorer\Advanced";

    /// A service whose backups go to a throwaway folder that is deleted with it.
    struct TestService {
        svc: TweaksService,
    }

    impl Deref for TestService {
        type Target = TweaksService;
        fn deref(&self) -> &TweaksService {
            &self.svc
        }
    }

    impl DerefMut for TestService {
        fn deref_mut(&mut self) -> &mut TweaksService {
            &mut self.svc
        }
    }

    impl Drop for TestService {
        fn drop(&mut self) {
            let dir = &self.svc.backup_dir;
            // Only ever a folder this test module made.
            if dir.to_string_lossy().contains("optimizer-service-test-") {
                let _ = std::fs::remove_dir_all(dir);
            }
        }
    }

    fn setup() -> (TestService, FakeBackend, SharedStore) {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let dir = std::env::temp_dir().join(format!(
            "optimizer-service-test-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        let store: SharedStore = Arc::new(Mutex::new(Store::open_in_memory().unwrap()));
        let fake = FakeBackend::default();
        let svc = TweaksService::with_backend(Arc::clone(&store), Box::new(fake.clone()), dir);
        (TestService { svc }, fake, store)
    }

    fn change(id: &str, action: TweakAction) -> TweakChange {
        TweakChange { id: id.to_owned(), action }
    }

    const REFRESH: &str = "gaming.refresh_rate_max";

    fn mon(key: &str, hz: u32, max_hz: u32) -> crate::model::DisplayMode {
        crate::model::DisplayMode { key: key.into(), name: format!("Mon {key}"), width: 1920, height: 1080, bpp: 32, hz, max_hz }
    }

    /// Applies the refresh tweak on a fake with one 60 Hz (max 144) monitor; returns the run with its progress events.
    fn apply_refresh(svc: &TweaksService, fake: &FakeBackend) -> (TweakRunResult, Vec<TweakProgress>) {
        fake.set_displays(vec![mon("a", 60, 144)]);
        let plan = svc.plan(&CTX, vec![change(REFRESH, TweakAction::Apply)], 1_000).unwrap();
        let mut events = Vec::new();
        let result = svc.run_with_progress(&CTX, &plan.plan_id, false, 1_001, &mut |p| events.push(p)).unwrap();
        (result, events)
    }

    fn refresh_baseline(store: &SharedStore) -> bool {
        store.lock().unwrap().baseline_all().unwrap().iter().any(|r| r.target == "display:refresh")
    }

    fn pending_token(result: &TweakRunResult, events: &[TweakProgress]) -> u32 {
        let confirm = result.display_confirm.clone().expect("a confirm");
        assert_eq!((confirm.seconds, confirm.tweak_id.as_str()), (15, REFRESH));
        assert!(events.iter().any(|e| matches!(e, TweakProgress::DisplayConfirm { confirm: c, .. } if *c == confirm)));
        confirm.token
    }

    #[test]
    fn a_changed_refresh_rate_asks_and_reverting_restores_it() {
        let (svc, fake, store) = setup();
        let (result, events) = apply_refresh(&svc, &fake);
        let token = pending_token(&result, &events);
        assert_eq!(fake.displays()[0].hz, 144);
        assert!(refresh_baseline(&store));
        assert_eq!(svc.display_pending_token(), Some(token));
        let backup = svc.last_backup();

        assert_eq!(svc.display_revert(&CTX, token, 1_002, Duration::ZERO), Ok(true));
        assert_eq!(svc.last_backup(), backup, "the bookkeeping revert writes no backup");
        assert_eq!(fake.displays()[0].hz, 60);
        assert!(!refresh_baseline(&store), "the saved original is cleared too");
        let list = svc.list(&CTX, DeviceManagement { domain_joined: false, mdm_enrolled: false }).unwrap();
        assert_ne!(list.tweaks.iter().find(|t| t.id == REFRESH).unwrap().status, TweakStatus::Applied);
        assert_eq!(svc.display_revert(&CTX, token, 1_003, Duration::ZERO), Ok(false));
        assert_eq!(svc.display_pending_token(), None);
    }

    #[test]
    fn an_unplugged_monitor_keeps_its_saved_original() {
        let (svc, fake, store) = setup();
        let (result, events) = apply_refresh(&svc, &fake);
        let token = pending_token(&result, &events);
        fake.set_displays(vec![]);
        assert_eq!(svc.display_revert(&CTX, token, 1_002, Duration::ZERO), Ok(true));
        assert!(refresh_baseline(&store));
    }

    #[test]
    fn a_running_plan_does_not_stop_the_rate_coming_back() {
        let (svc, fake, store) = setup();
        let (result, events) = apply_refresh(&svc, &fake);
        let token = pending_token(&result, &events);
        svc.running.store(true, Ordering::Release);
        assert_eq!(svc.display_revert(&CTX, token, 1_002, Duration::ZERO), Ok(true));
        svc.running.store(false, Ordering::Release);
        assert_eq!(fake.displays()[0].hz, 60);
        assert!(refresh_baseline(&store), "bookkeeping was skipped");
    }

    #[test]
    fn keeping_the_rate_cancels_the_revert() {
        let (svc, fake, _) = setup();
        let (result, events) = apply_refresh(&svc, &fake);
        let token = pending_token(&result, &events);
        assert_eq!(svc.display_keep(token + 1), Ok(false));
        assert_eq!(svc.display_keep(token), Ok(true));
        assert_eq!(svc.display_keep(token), Ok(false));
        assert_eq!(svc.display_revert(&CTX, token, 1_002, Duration::ZERO), Ok(false));
        assert_eq!(fake.displays()[0].hz, 144);
    }

    #[test]
    fn no_confirm_when_nothing_changed_or_on_revert() {
        let (svc, fake, _) = setup();
        fake.set_displays(vec![mon("a", 144, 144)]);
        let plan = svc.plan(&CTX, vec![change(REFRESH, TweakAction::Apply)], 1_000).unwrap();
        let mut events = Vec::new();
        let result = svc.run_with_progress(&CTX, &plan.plan_id, false, 1_001, &mut |p| events.push(p)).unwrap();
        assert_eq!(result.display_confirm, None);
        assert!(events.iter().all(|e| !matches!(e, TweakProgress::DisplayConfirm { .. })));

        let (result, events) = apply_refresh(&svc, &fake);
        let token = pending_token(&result, &events);
        assert_eq!(svc.display_keep(token), Ok(true));
        let plan = svc.plan(&CTX, vec![change(REFRESH, TweakAction::Revert)], 2_000).unwrap();
        let mut events = Vec::new();
        let result = svc.run_with_progress(&CTX, &plan.plan_id, false, 2_001, &mut |p| events.push(p)).unwrap();
        assert_eq!(result.display_confirm, None);
        assert!(events.iter().all(|e| !matches!(e, TweakProgress::DisplayConfirm { .. })));
        assert_eq!(fake.displays()[0].hz, 60);
    }

    fn pending_record(store: &SharedStore) -> Option<String> {
        store.lock().unwrap().meta_get(DISPLAY_PENDING_KEY).unwrap()
    }

    fn second_service(store: &SharedStore, fake: &FakeBackend) -> TestService {
        let dir = std::env::temp_dir().join(format!("optimizer-service-test-{}-second", std::process::id()));
        TestService { svc: TweaksService::with_backend(Arc::clone(store), Box::new(fake.clone()), dir) }
    }

    #[test]
    fn baseline_before_round_trips_in_all_three_states() {
        for before in [None, Some(None), Some(Some("{\"a\":1}".to_owned()))] {
            let record = PendingRecord { tweak_id: REFRESH.to_owned(), snapshot: vec![mon("a", 60, 144).saved()], baseline_before: BaselineBefore::from(&before) };
            let json = serde_json::to_string(&record).unwrap();
            let back: PendingRecord = serde_json::from_str(&json).unwrap();
            assert_eq!(Option::<Option<String>>::from(back.baseline_before), before);
            assert_eq!(back.snapshot, vec![mon("a", 60, 144).saved()]);
        }
    }

    #[test]
    fn arming_writes_the_record_and_keep_removes_it_and_persists_once() {
        let (svc, fake, store) = setup();
        let (result, events) = apply_refresh(&svc, &fake);
        let token = pending_token(&result, &events);
        assert!(pending_record(&store).is_some());
        assert_eq!(fake.persists(), 0, "nothing is stored before the user keeps it");
        assert_eq!(svc.display_keep(token), Ok(true));
        assert_eq!(pending_record(&store), None);
        assert_eq!(fake.persists(), 1);
        assert_eq!(fake.resets(), 0);
    }

    #[test]
    fn reverting_removes_the_record_and_resets_once() {
        let (svc, fake, store) = setup();
        let (result, events) = apply_refresh(&svc, &fake);
        let token = pending_token(&result, &events);
        assert_eq!(svc.display_revert(&CTX, token, 1_002, Duration::ZERO), Ok(true));
        assert_eq!(pending_record(&store), None);
        assert_eq!(fake.resets(), 1);
        assert_eq!(fake.persists(), 0);
    }

    #[test]
    fn a_failed_keep_persist_is_an_error_and_clears_the_pending_confirm() {
        let (svc, fake, store) = setup();
        let (result, events) = apply_refresh(&svc, &fake);
        let token = pending_token(&result, &events);
        fake.fail_writes_to("display");
        let err = svc.display_keep(token).unwrap_err();
        assert!(err.to_string().contains("couldn't be saved"), "{err}");
        assert_eq!(svc.display_pending_token(), None);
        assert_eq!(pending_record(&store), None);
        assert_eq!(fake.persists(), 0);
    }

    #[test]
    fn a_pending_revert_is_recovered_by_a_new_service_and_reverted() {
        let (svc, fake, store) = setup();
        let (result, events) = apply_refresh(&svc, &fake);
        let _ = pending_token(&result, &events);
        assert_eq!(fake.displays()[0].hz, 144);
        assert!(refresh_baseline(&store));
        // The app dies here; a new process opens the same store.
        let second = second_service(&store, &fake);
        let confirm = second.recover_display_pending().expect("a recovered confirm");
        assert_eq!((confirm.seconds, confirm.tweak_id.as_str()), (0, REFRESH));
        assert_eq!(second.display_pending_token(), Some(confirm.token));
        assert_eq!(second.recover_display_pending(), None, "already pending");
        assert_eq!(second.display_revert(&CTX, confirm.token, 3_000, Duration::ZERO), Ok(true));
        assert_eq!(fake.displays()[0].hz, 60);
        assert!(!refresh_baseline(&store), "the saved original is cleared as in a live revert");
        assert_eq!(pending_record(&store), None);
        let third = second_service(&store, &fake);
        assert_eq!(third.recover_display_pending(), None);
    }

    #[test]
    fn an_unreadable_pending_record_is_dropped() {
        let (svc, _, store) = setup();
        store.lock().unwrap().meta_set(DISPLAY_PENDING_KEY, "not json").unwrap();
        assert_eq!(svc.recover_display_pending(), None);
        assert_eq!(pending_record(&store), None);
    }

    #[test]
    fn a_confirm_is_armed_even_when_the_re_read_after_the_write_is_empty() {
        let (svc, fake, _) = setup();
        fake.set_displays(vec![mon("a", 60, 144)]);
        let backend = fake.clone();
        fake.on_write(move || backend.set_displays_unreadable(true));
        let plan = svc.plan(&CTX, vec![change(REFRESH, TweakAction::Apply)], 1_000).unwrap();
        let mut events = Vec::new();
        let result = svc.run_with_progress(&CTX, &plan.plan_id, false, 1_001, &mut |p| events.push(p)).unwrap();
        fake.set_displays_unreadable(false);
        let token = pending_token(&result, &events);
        assert_eq!(svc.display_pending_token(), Some(token));
    }

    #[test]
    fn a_keep_during_a_revert_sees_nothing_pending_and_never_persists() {
        let store: SharedStore = Arc::new(Mutex::new(Store::open_in_memory().unwrap()));
        let fake = FakeBackend::default();
        let dir = std::env::temp_dir().join(format!("optimizer-service-test-{}-keep", std::process::id()));
        let svc = Arc::new(TweaksService::with_backend(Arc::clone(&store), Box::new(fake.clone()), dir));
        let (result, events) = apply_refresh(&svc, &fake);
        let token = pending_token(&result, &events);

        let (started_tx, started_rx) = std::sync::mpsc::channel::<()>();
        let started_tx = Mutex::new(started_tx);
        // Runs inside the revert's write, while it holds the Keep/Revert lock.
        fake.on_write(move || {
            let _ = started_tx.lock().unwrap().send(());
            std::thread::sleep(Duration::from_millis(150));
        });
        let reverting = {
            let svc = Arc::clone(&svc);
            std::thread::spawn(move || svc.display_revert(&CTX, token, 1_002, Duration::ZERO))
        };
        started_rx.recv().unwrap();
        assert_eq!(svc.display_keep(token), Ok(false));
        assert_eq!(reverting.join().unwrap(), Ok(true));
        assert_eq!(fake.persists(), 0);
        assert_eq!(fake.displays()[0].hz, 60);
        let _ = std::fs::remove_dir_all(&svc.backup_dir);
    }

    /// Applies the refresh tweak again on whatever the fake shows now; returns the new confirm's token.
    fn reapply_refresh(svc: &TweaksService, now: u64) -> u32 {
        let plan = svc.plan(&CTX, vec![change(REFRESH, TweakAction::Apply)], now).unwrap();
        let mut events = Vec::new();
        let result = svc.run_with_progress(&CTX, &plan.plan_id, false, now + 1, &mut |p| events.push(p)).unwrap();
        pending_token(&result, &events)
    }

    /// The raw saved original of the refresh tweak, if it has one.
    fn refresh_original(store: &SharedStore) -> Option<String> {
        store.lock().unwrap().baseline_get("display:refresh").unwrap().map(|r| r.original)
    }

    fn display_original(list: &[crate::model::DisplayMode]) -> String {
        crate::model::Original::Display(list.iter().map(crate::model::DisplayMode::saved).collect()).to_json()
    }

    #[test]
    fn reverting_a_later_confirm_keeps_the_rates_already_kept() {
        let (svc, fake, store) = setup();
        let (result, events) = apply_refresh(&svc, &fake);
        assert_eq!(svc.display_keep(pending_token(&result, &events)), Ok(true));
        // A second monitor shows up; applying again changes only that one.
        fake.set_displays(vec![mon("a", 144, 144), mon("b", 75, 144)]);
        let token = reapply_refresh(&svc, 2_000);
        assert_eq!(fake.displays().iter().map(|m| m.hz).collect::<Vec<_>>(), [144, 144]);
        assert_eq!(svc.display_revert(&CTX, token, 2_002, Duration::ZERO), Ok(true));
        assert_eq!(fake.displays().iter().map(|m| m.hz).collect::<Vec<_>>(), [144, 75]);
        assert_eq!(refresh_original(&store), Some(display_original(&[mon("a", 60, 144)])), "A's kept change stays undoable");
    }

    #[test]
    fn reverting_a_later_confirm_keeps_a_rate_set_by_hand_in_between() {
        let (svc, fake, store) = setup();
        let (result, events) = apply_refresh(&svc, &fake);
        assert_eq!(svc.display_keep(pending_token(&result, &events)), Ok(true));
        fake.set_displays(vec![mon("a", 120, 144), mon("b", 75, 144)]);
        let token = reapply_refresh(&svc, 2_000);
        assert_eq!(svc.display_revert(&CTX, token, 2_002, Duration::ZERO), Ok(true));
        assert_eq!(fake.displays().iter().map(|m| m.hz).collect::<Vec<_>>(), [120, 75]);
        assert_eq!(refresh_original(&store), Some(display_original(&[mon("a", 60, 144)])));
    }

    #[test]
    fn a_newer_pending_confirm_chains_the_older_one() {
        let (svc, fake, store) = setup();
        let (first, events) = apply_refresh(&svc, &fake);
        let old = pending_token(&first, &events);
        // Not kept: a second monitor is changed under a new confirm.
        fake.set_displays(vec![mon("a", 144, 144), mon("b", 75, 165)]);
        let new = reapply_refresh(&svc, 2_000);
        assert_ne!(old, new);
        assert_eq!(fake.displays().iter().map(|m| m.hz).collect::<Vec<_>>(), [144, 165]);
        assert_eq!(svc.display_revert(&CTX, old, 2_002, Duration::ZERO), Ok(false));
        assert_eq!(svc.display_pending_token(), Some(new));

        assert_eq!(svc.display_revert(&CTX, new, 2_003, Duration::ZERO), Ok(true));
        assert_eq!(fake.displays().iter().map(|m| m.hz).collect::<Vec<_>>(), [60, 75], "both monitors are put back");
        assert!(!refresh_baseline(&store), "there was no saved original before the first run");
        assert_eq!(svc.display_pending_token(), None);
    }

    #[test]
    fn a_failed_restore_keeps_the_confirm_pending() {
        let (svc, fake, _) = setup();
        let (result, events) = apply_refresh(&svc, &fake);
        let token = pending_token(&result, &events);
        fake.fail_writes_to("display");
        assert!(svc.display_revert(&CTX, token, 1_002, Duration::ZERO).is_err());
        assert_eq!(svc.display_pending_token(), Some(token));
    }

    #[test]
    fn the_refresh_change_runs_last() {
        let (svc, fake, _) = setup();
        fake.set_displays(vec![mon("a", 60, 144)]);
        let plan = svc.plan(&CTX, vec![change(REFRESH, TweakAction::Apply), change(EXT, TweakAction::Apply)], 1_000).unwrap();
        let ids: Vec<&str> = plan.items.iter().map(|i| i.id.as_str()).collect();
        assert_eq!(ids, [EXT, REFRESH]);
        let result = svc.run(&CTX, &plan.plan_id, false, 1_001).unwrap();
        let ran: Vec<&str> = result.items.iter().map(|i| i.id.as_str()).collect();
        assert_eq!(ran, [EXT, REFRESH]);
    }

    const SYSMAIN_OFF: &str = "performance.sysmain_off";
    const MEM_KEEP: &str = "performance.memory_compression_keep";

    /// A fake with SysMain on Auto and "Keep memory compression" applied through the service.
    fn with_memory_keep_applied() -> (TestService, FakeBackend, SharedStore) {
        let (svc, fake, store) = setup();
        fake.set_service("SysMain", ServiceCurrent::Start(StartType::Auto));
        let plan = svc.plan(&CTX, vec![change(MEM_KEEP, TweakAction::Apply)], 1_000).unwrap();
        let result = svc.run(&CTX, &plan.plan_id, false, 1_001).unwrap();
        assert!(result.items.iter().all(|i| i.ok && !i.skipped), "{result:?}");
        (svc, fake, store)
    }

    fn service_writes(fake: &FakeBackend) -> usize {
        fake.calls().iter().filter(|c| c.starts_with("write_service")).count()
    }

    #[test]
    fn applying_both_exclusive_tweaks_is_refused() {
        let (svc, _, _) = setup();
        let err = svc
            .plan(&CTX, vec![change(SYSMAIN_OFF, TweakAction::Apply), change(MEM_KEEP, TweakAction::Apply)], 1)
            .unwrap_err();
        let AppError::Refused(msg) = err else { panic!("expected Refused") };
        assert!(msg.contains("Turn off SysMain (Superfetch)") && msg.contains("Keep memory compression"), "{msg}");
        assert!(msg.ends_with("can't be used together. Pick one."), "{msg}");
    }

    #[test]
    fn an_applied_partner_blocks_the_apply_at_plan_and_run_time() {
        let (svc, fake, _) = with_memory_keep_applied();
        let writes = service_writes(&fake);
        let plan = svc.plan(&CTX, vec![change(SYSMAIN_OFF, TweakAction::Apply)], 2_000).unwrap();
        let reason = plan.items[0].skip_reason.clone().unwrap();
        assert!(reason.starts_with("Undo “Keep memory compression, stop app prelaunch” first"), "{reason}");
        let result = svc.run(&CTX, &plan.plan_id, false, 2_001).unwrap();
        assert!(result.items[0].skipped && result.items[0].ok);
        assert_eq!(service_writes(&fake), writes, "no service write");
        assert_eq!(fake.service("SysMain"), ServiceCurrent::Start(StartType::Auto));
    }

    #[test]
    fn a_revert_of_the_partner_goes_first_in_either_input_order() {
        for reversed in [false, true] {
            let (svc, fake, _) = with_memory_keep_applied();
            let mut changes = vec![change(MEM_KEEP, TweakAction::Revert), change(SYSMAIN_OFF, TweakAction::Apply)];
            if reversed {
                changes.reverse();
            }
            let plan = svc.plan(&CTX, changes, 2_000).unwrap();
            let ids: Vec<&str> = plan.items.iter().map(|i| i.id.as_str()).collect();
            assert_eq!(ids, [MEM_KEEP, SYSMAIN_OFF]);
            assert_eq!(plan.items[1].skip_reason, None);
            let result = svc.run(&CTX, &plan.plan_id, false, 2_001).unwrap();
            assert!(result.items.iter().all(|i| i.ok && !i.skipped), "{result:?}");
            assert_eq!(fake.service("SysMain"), ServiceCurrent::Start(StartType::Disabled));
        }
    }

    #[test]
    fn a_power_plan_switch_runs_before_values_set_on_the_active_plan() {
        const CPU: &str = "performance.processor_min_100";
        const HIGH: &str = "performance.high_performance_plan";
        const PROCESSOR: u128 = 0x54533251_82be_4824_96c1_47b60b740d00;
        const MIN_STATE: u128 = 0x893dee8e_2bef_41e0_89c6_b55d0929964c;
        let (svc, fake, _) = setup();
        fake.set_active(crate::model::PLAN_BALANCED);
        fake.add_scheme(crate::model::PLAN_HIGH);
        fake.set_power(crate::model::PLAN_BALANCED, PROCESSOR, MIN_STATE, crate::model::PowerLine::Ac, 5);
        fake.set_power(crate::model::PLAN_HIGH, PROCESSOR, MIN_STATE, crate::model::PowerLine::Ac, 5);
        let plan = svc.plan(&CTX, vec![change(EXT, TweakAction::Apply), change(CPU, TweakAction::Apply), change(HIGH, TweakAction::Apply)], 1).unwrap();
        let ids: Vec<&str> = plan.items.iter().map(|i| i.id.as_str()).collect();
        assert_eq!(ids, [HIGH, EXT, CPU]);
        let result = svc.run(&CTX, &plan.plan_id, false, 2).unwrap();
        assert!(result.items.iter().all(|i| i.ok && !i.skipped), "{result:?}");
        assert_eq!(fake.active(), crate::model::PLAN_HIGH);
        let read = |plan| fake.power(plan, PROCESSOR, MIN_STATE, crate::model::PowerLine::Ac);
        assert_eq!((read(crate::model::PLAN_HIGH), read(crate::model::PLAN_BALANCED)), (crate::model::PowerCurrent::Value(100), crate::model::PowerCurrent::Value(5)));
    }

    #[test]
    fn reverting_plans_already_at_their_own_defaults_has_nothing_to_change() {
        const ASPM: &str = "performance.pcie_aspm_off";
        const PCIE: u128 = 0x501a4d13_42af_4429_9fd1_a8218c268e20;
        const SETTING: u128 = 0xee12f906_d277_404b_b6da_e5fa1a576df5;
        use crate::model::{PLAN_HIGH, PowerLine};
        let (svc, fake, _) = setup();
        fake.set_active(PLAN_BALANCED);
        fake.add_scheme(PLAN_HIGH);
        // Balanced keeps the catalog's 1 / 2; High performance has its own 0 / 0.
        for (plan, ac, dc) in [(PLAN_BALANCED, 1, 2), (PLAN_HIGH, 0, 0)] {
            for (line, v) in [(PowerLine::Ac, ac), (PowerLine::Dc, dc)] {
                fake.set_power(plan, PCIE, SETTING, line, v);
                fake.set_power_default(plan, PCIE, SETTING, line, v);
            }
        }
        let plan = svc.plan(&CTX, vec![change(ASPM, TweakAction::Revert)], 1).unwrap();
        assert!(plan.items[0].ops.is_empty(), "{:?}", plan.items[0].ops);
        assert_eq!(plan.items[0].skip_reason.as_deref(), Some(NOTHING_TO_REVERT));
    }

    #[test]
    fn a_plan_with_one_of_the_pair_is_unchanged() {
        let (svc, fake, _) = setup();
        fake.set_service("SysMain", ServiceCurrent::Start(StartType::Auto));
        let plan = svc.plan(&CTX, vec![change(EXT, TweakAction::Apply), change(SYSMAIN_OFF, TweakAction::Apply)], 1).unwrap();
        let ids: Vec<&str> = plan.items.iter().map(|i| i.id.as_str()).collect();
        assert_eq!(ids, [EXT, SYSMAIN_OFF]);
        assert_eq!(plan.items[1].skip_reason, None);
    }

    #[test]
    fn a_failed_partner_revert_skips_the_apply() {
        let (svc, fake, _) = with_memory_keep_applied();
        let writes = service_writes(&fake);
        let plan = svc
            .plan(&CTX, vec![change(MEM_KEEP, TweakAction::Revert), change(SYSMAIN_OFF, TweakAction::Apply)], 2_000)
            .unwrap();
        assert_eq!(plan.items[1].skip_reason, None, "planned as runnable");
        fake.fail_writes_to("mmagent");
        let result = svc.run(&CTX, &plan.plan_id, false, 2_001).unwrap();
        assert!(!result.items[0].ok, "{result:?}");
        assert!(result.items[1].skipped, "{result:?}");
        assert_eq!(service_writes(&fake), writes, "no service write");
        assert_eq!(fake.service("SysMain"), ServiceCurrent::Start(StartType::Auto));
    }

    #[test]
    fn list_returns_the_whole_catalog() {
        let (svc, _, _) = setup();
        let list = svc.list(&CTX, DeviceManagement { domain_joined: true, mdm_enrolled: false }).unwrap();
        assert_eq!(list.tweaks.len(), 123);
        assert_eq!((list.build, list.elevated, list.other_account), (26100, true, false));
        assert!(list.management.domain_joined);
    }

    #[test]
    fn a_plan_runs_once_and_changes_the_system() {
        let (svc, fake, _) = setup();
        let plan = svc.plan(&CTX, vec![change(EXT, TweakAction::Apply)], 1_000).unwrap();
        assert_eq!(plan.expires_at, 1_600);
        assert_eq!(plan.items.len(), 1);
        let item = &plan.items[0];
        assert_eq!(item.skip_reason, None);
        assert_eq!(item.ops.len(), 1);
        assert_eq!((item.ops[0].from.as_str(), item.ops[0].to.as_str()), ("not set", "0"));
        assert_eq!(item.revert_source, None);
        assert_eq!(fake.reg(Hive::Hkcu, ADV, "HideFileExt"), RegCurrent::Absent, "planning writes nothing");

        let result = svc.run(&CTX, &plan.plan_id, false, 1_001).unwrap();
        assert_eq!(result.items.len(), 1);
        assert!(result.items[0].ok && !result.items[0].skipped, "{:?}", result.items[0]);
        assert_eq!(fake.reg(Hive::Hkcu, ADV, "HideFileExt"), RegCurrent::Dword(0));
        assert_eq!(result.restart, RestartNeeds::default());

        assert!(matches!(svc.run(&CTX, &plan.plan_id, false, 1_002), Err(AppError::Refused(m)) if m.contains("expired")));
        assert!(!svc.running.load(Ordering::Acquire));
        let history = svc.history(10).unwrap();
        assert_eq!((history.len(), history[0].kind.as_str(), history[0].status.as_str()), (1, "tweaks.apply", "ok"));
    }

    #[test]
    fn an_expired_plan_is_refused_and_not_run() {
        let (svc, fake, _) = setup();
        let plan = svc.plan(&CTX, vec![change(EXT, TweakAction::Apply)], 1_000).unwrap();
        let err = svc.run(&CTX, &plan.plan_id, false, plan.expires_at).unwrap_err();
        assert_eq!(err, AppError::Refused("This review has expired. Review the changes again.".to_owned()));
        assert_eq!(fake.reg(Hive::Hkcu, ADV, "HideFileExt"), RegCurrent::Absent);
        assert!(svc.run(&CTX, "no-such-plan", false, 1_000).is_err());
        assert!(!svc.running.load(Ordering::Acquire), "the flag is released on every path");
    }

    #[test]
    fn unknown_ids_and_oversized_requests_are_rejected() {
        let (svc, _, _) = setup();
        let err = svc.plan(&CTX, vec![change("nope.nothing", TweakAction::Apply)], 1).unwrap_err();
        assert_eq!(err, AppError::NotFound("Unknown tweak: nope.nothing".to_owned()));
        let many = (0..=MAX_CHANGES).map(|_| change(EXT, TweakAction::Apply)).collect();
        assert!(matches!(svc.plan(&CTX, many, 1), Err(AppError::Refused(_))));
        let max = (0..MAX_CHANGES).map(|_| change(EXT, TweakAction::Apply)).collect();
        assert_eq!(svc.plan(&CTX, max, 1).unwrap().items.len(), 1, "duplicates collapse");
    }

    #[test]
    fn duplicate_ids_use_the_last_action() {
        let (svc, _, _) = setup();
        let plan = svc
            .plan(&CTX, vec![change(EXT, TweakAction::Apply), change(TASK_VIEW, TweakAction::Apply), change(EXT, TweakAction::Revert)], 1)
            .unwrap();
        assert_eq!(plan.items.len(), 2);
        assert_eq!((plan.items[0].id.as_str(), plan.items[0].action), (EXT, TweakAction::Revert));
        assert_eq!(plan.items[0].skip_reason.as_deref(), Some("Nothing to revert."));
        assert_eq!((plan.items[1].id.as_str(), plan.items[1].action), (TASK_VIEW, TweakAction::Apply));
    }

    #[test]
    fn already_applied_and_blocked_items_are_skipped_with_a_reason() {
        let (svc, fake, _) = setup();
        fake.set_reg(Hive::Hkcu, ADV, "HideFileExt", RegCurrent::Dword(0));
        let old_build = TweaksContext { build: 19045, ..CTX };
        let standard = TweaksContext { elevated: false, ..CTX };
        let changes = || vec![change(EXT, TweakAction::Apply), change("ui.taskbar_left", TweakAction::Apply)];
        let plan = svc.plan(&old_build, changes(), 1).unwrap();
        assert_eq!(plan.items[0].skip_reason.as_deref(), Some("Already applied."));
        assert_eq!(plan.items[1].skip_reason.as_deref(), Some("Needs Windows build 22000 or later"));
        assert_eq!(plan.restart, RestartNeeds::default());

        let result = svc.run(&old_build, &plan.plan_id, false, 2).unwrap();
        assert!(result.items.iter().all(|i| i.skipped && i.ok));
        assert!(svc.history(10).unwrap().is_empty());

        // A plan made while allowed is re-checked at run time.
        let hklm = vec![change("ui.widgets_off", TweakAction::Apply)];
        let plan = svc.plan(&CTX, hklm, 3).unwrap();
        assert_eq!(plan.items[0].skip_reason, None);
        let result = svc.run(&standard, &plan.plan_id, false, 4).unwrap();
        assert!(result.items[0].skipped);
        assert!(result.items[0].message.as_deref().unwrap().starts_with("Needs administrator"));
        assert_eq!(fake.reg(Hive::Hklm, r"SOFTWARE\Policies\Microsoft\Dsh", "AllowNewsAndInterests"), RegCurrent::Absent);
    }

    #[test]
    fn apply_after_a_restore_plans_the_previous_values() {
        use crate::backend::fake::{test_dword, test_tweak};
        use crate::model::Original;
        let fake = FakeBackend::default();
        let t = test_tweak("ui.t", vec![test_dword("P", "A", 0, Some(1))]);
        let key = t.ops[0].key();
        let prev = Original::Reg { value: RegCurrent::Dword(0), created_keys: vec![] };
        let restoreds: Restoreds =
            [(key.clone(), store::RestoredRow { target: key, tweak_id: "ui.t".into(), previous: prev.to_json(), restored_at: 1 })].into();
        fake.set_reg(Hive::Hkcu, "P", "A", RegCurrent::Dword(1));
        let d = detect::detect_with(&fake, &t, &Baselines::new(), &restoreds, &CTX);
        assert!(d.info.restored_default);
        let item = plan_item(&t, &d, TweakAction::Apply, &Baselines::new(), &HashSet::new());
        assert_eq!(item.skip_reason, None);
        assert_eq!(item.ops.len(), 1);
        assert_eq!(item.ops[0].to, "0");
    }

    #[test]
    fn a_second_run_is_refused_while_one_is_running() {
        let (svc, _, _) = setup();
        let plan = svc.plan(&CTX, vec![change(EXT, TweakAction::Apply)], 1).unwrap();
        svc.running.store(true, Ordering::Release);
        let err = svc.run(&CTX, &plan.plan_id, false, 2).unwrap_err();
        assert_eq!(err, AppError::Refused("Another tweak change is already running.".to_owned()));
        assert!(svc.running.load(Ordering::Acquire), "the other run still owns the flag");
        svc.running.store(false, Ordering::Release);
        assert!(svc.run(&CTX, &plan.plan_id, false, 3).is_ok(), "the refused call didn't consume the plan");
    }

    #[test]
    fn revert_all_covers_only_tweaks_with_saved_originals() {
        let (svc, fake, store) = setup();
        assert!(svc.plan_revert_all(&CTX, 1).unwrap().items.is_empty());

        let apply = svc
            .plan(&CTX, vec![change(EXT, TweakAction::Apply), change("gaming.game_dvr", TweakAction::Apply)], 2)
            .unwrap();
        svc.run(&CTX, &apply.plan_id, false, 3).unwrap();
        fake.set_reg(Hive::Hkcu, ADV, "ShowTaskViewButton", RegCurrent::Dword(0)); // set outside the app

        let plan = svc.plan_revert_all(&CTX, 4).unwrap();
        let ids: Vec<&str> = plan.items.iter().map(|i| i.id.as_str()).collect();
        assert_eq!(ids, [EXT, "gaming.game_dvr"]);
        assert!(plan.items.iter().all(|i| i.action == TweakAction::Revert && i.skip_reason.is_none()));
        assert!(plan.items.iter().all(|i| i.revert_source == Some(RevertSource::SavedOriginal)));
        assert_eq!(plan.restart, RestartNeeds { explorer: false, sign_out: true, reboot: false });

        // Drop one saved original and revert leaves that op alone.
        let dvr_ops = catalog::find("gaming.game_dvr").unwrap().ops;
        store.lock().unwrap().baseline_remove(&dvr_ops[1].key()).unwrap();
        let partial = svc.plan_revert_all(&CTX, 5).unwrap();
        let dvr = partial.items.iter().find(|i| i.id == "gaming.game_dvr").unwrap();
        assert!(dvr.ops.iter().all(|o| o.target_label != dvr_ops[1].label()));
        assert_eq!(dvr.revert_source, Some(RevertSource::SavedOriginal));

        let result = svc.run(&CTX, &plan.plan_id, false, 6).unwrap();
        assert!(result.items.iter().all(|i| i.ok && !i.skipped), "{:?}", result.items);
        assert_eq!(fake.reg(Hive::Hkcu, ADV, "HideFileExt"), RegCurrent::Absent);
        assert_eq!(fake.reg(Hive::Hkcu, ADV, "ShowTaskViewButton"), RegCurrent::Dword(0), "untouched tweaks stay as they were");
        assert!(store.lock().unwrap().baseline_all().unwrap().is_empty());
    }

    #[test]
    fn revert_all_reverts_an_older_ultimate_plan_without_the_high_plan_installed() {
        let (svc, fake, store) = setup();
        let id = "performance.high_performance_plan";
        let original = crate::model::Original::Scheme { value: PLAN_BALANCED, created: vec![crate::model::PLAN_ULTIMATE] };
        let row = store::BaselineRow { target: "power:active".to_owned(), tweak_id: "performance.ultimate_performance_plan".to_owned(), original: original.to_json(), captured_at: 1 };
        assert!(store.lock().unwrap().baseline_insert_if_absent(&row).unwrap());
        fake.add_scheme(PLAN_BALANCED);
        fake.set_active(crate::model::PLAN_ULTIMATE);

        let plan = svc.plan_revert_all(&CTX, 2).unwrap();
        assert!(plan.items.iter().any(|i| i.id == id && i.skip_reason.is_none()), "{:?}", plan.items);
        let result = svc.run(&CTX, &plan.plan_id, false, 3).unwrap();
        let item = result.items.iter().find(|i| i.id == id).unwrap();
        assert!(item.ok && !item.skipped, "{item:?}");
        assert_eq!(fake.active(), PLAN_BALANCED);
        assert!(!fake.has_scheme(crate::model::PLAN_ULTIMATE));
        assert!(store.lock().unwrap().baseline_all().unwrap().is_empty());
    }

    #[test]
    fn revert_keeps_values_the_app_found_already_set() {
        let (svc, fake, store) = setup();
        let cdm = crate::catalog::CDM;
        let policy = r"SOFTWARE\Policies\Microsoft\Windows\CloudContent";
        fake.set_reg(Hive::Hkcu, cdm, "SilentInstalledAppsEnabled", RegCurrent::Dword(0));
        fake.set_reg(Hive::Hkcu, cdm, "OemPreInstalledAppsEnabled", RegCurrent::Dword(1));
        fake.set_reg(Hive::Hkcu, cdm, "PreInstalledAppsEnabled", RegCurrent::Dword(1));
        fake.set_reg(Hive::Hklm, policy, "DisableWindowsConsumerFeatures", RegCurrent::Dword(1));

        let apply = svc.plan(&CTX, vec![change("privacy.suggested_apps", TweakAction::Apply)], 1).unwrap();
        svc.run(&CTX, &apply.plan_id, false, 2).unwrap();
        assert_eq!(store.lock().unwrap().baseline_all().unwrap().len(), 2);

        let plan = svc.plan_revert_all(&CTX, 3).unwrap();
        assert_eq!(plan.items.len(), 1);
        assert_eq!(plan.items[0].ops.len(), 2, "{:?}", plan.items[0].ops);
        assert!(plan.items[0].ops.iter().all(|o| o.target_label.contains("PreInstalledAppsEnabled")));
        let result = svc.run(&CTX, &plan.plan_id, false, 4).unwrap();
        assert!(result.items.iter().all(|i| i.ok && !i.skipped), "{:?}", result.items);
        assert_eq!(fake.reg(Hive::Hkcu, cdm, "OemPreInstalledAppsEnabled"), RegCurrent::Dword(1));
        assert_eq!(fake.reg(Hive::Hkcu, cdm, "PreInstalledAppsEnabled"), RegCurrent::Dword(1));
        assert_eq!(fake.reg(Hive::Hkcu, cdm, "SilentInstalledAppsEnabled"), RegCurrent::Dword(0));
        assert_eq!(fake.reg(Hive::Hklm, policy, "DisableWindowsConsumerFeatures"), RegCurrent::Dword(1));
        assert!(store.lock().unwrap().baseline_all().unwrap().is_empty());
    }

    #[test]
    fn restart_needs_come_from_items_that_changed_something() {
        let (svc, _, _) = setup();
        let changes = vec![change("privacy.diagnostic_data_required", TweakAction::Apply), change("ui.widgets_off", TweakAction::Apply)];
        let plan = svc.plan(&CTX, changes, 1).unwrap();
        assert_eq!(plan.restart, RestartNeeds { explorer: true, sign_out: false, reboot: true });
        let result = svc.run(&CTX, &plan.plan_id, false, 2).unwrap();
        assert!(result.items.iter().all(|i| i.ok && !i.skipped));
        assert_eq!(result.restart, RestartNeeds { explorer: true, sign_out: false, reboot: true });
        assert_eq!(svc.history(1).unwrap().len(), 1, "the limit is honoured");
    }

    fn utf16_file(path: &str) -> String {
        let bytes = std::fs::read(path).unwrap();
        assert_eq!(&bytes[..2], [0xFF, 0xFE], "UTF-16LE byte order mark");
        let units: Vec<u16> = bytes[2..].chunks(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
        String::from_utf16(&units).unwrap()
    }

    fn run_ok(svc: &TweaksService, ctx: &TweaksContext, changes: Vec<TweakChange>, restore: bool) -> TweakRunResult {
        let plan = svc.plan(ctx, changes, 1_000).unwrap();
        svc.run(ctx, &plan.plan_id, restore, 1_001).unwrap()
    }

    #[test]
    fn progress_reports_the_restore_point_then_each_item_in_order() {
        let (mut svc, _, _) = setup();
        let changes = || vec![change(EXT, TweakAction::Apply), change(TASK_VIEW, TweakAction::Apply)];
        let items = |plan_id: &str| {
            vec![
                TweakProgress::Item { plan_id: plan_id.to_owned(), index: 0, total: 2, id: EXT.to_owned() },
                TweakProgress::Item { plan_id: plan_id.to_owned(), index: 1, total: 2, id: TASK_VIEW.to_owned() },
            ]
        };

        let plan = svc.plan(&CTX, changes(), 1_000).unwrap();
        let mut events = Vec::new();
        svc.run_with_progress(&CTX, &plan.plan_id, false, 1_001, &mut |p| events.push(p)).unwrap();
        assert_eq!(events, items(&plan.plan_id));

        svc.restore = Box::new(|| Ok(RestorePointOutcome { sequence: 5, created: true }));
        let plan = svc.plan(&CTX, changes(), 2_000).unwrap();
        let mut events = Vec::new();
        svc.run_with_progress(&CTX, &plan.plan_id, true, 2_001, &mut |p| events.push(p)).unwrap();
        let mut expected = vec![TweakProgress::RestorePoint { plan_id: plan.plan_id.clone() }];
        expected.extend(items(&plan.plan_id));
        assert_eq!(events, expected);
    }

    #[test]
    fn a_failed_restore_point_stops_everything_and_keeps_the_plan() {
        let (mut svc, fake, _) = setup();
        let plan = svc.plan(&CTX, vec![change(EXT, TweakAction::Apply)], 1_000).unwrap();
        svc.restore = Box::new(|| Err("System Protection is turned off.".to_owned()));
        let err = svc.run(&CTX, &plan.plan_id, true, 1_001).unwrap_err();
        assert_eq!(
            err,
            AppError::Refused(
                "Couldn't create a restore point: System Protection is turned off. Nothing was changed. Untick \"Create a restore point first\" to apply without one."
                    .to_owned()
            )
        );
        assert_eq!(fake.reg(Hive::Hkcu, ADV, "HideFileExt"), RegCurrent::Absent);
        assert!(!svc.backup_dir.exists(), "no backup before anything ran");
        assert_eq!(svc.last_backup(), None);
        assert!(svc.history(10).unwrap().is_empty());
        assert!(!svc.running.load(Ordering::Acquire));

        // The same plan still runs without the restore point.
        let result = svc.run(&CTX, &plan.plan_id, false, 1_002).unwrap();
        assert!(result.items[0].ok && result.restore_point.is_none());
        assert_eq!(fake.reg(Hive::Hkcu, ADV, "HideFileExt"), RegCurrent::Dword(0));
    }

    #[test]
    fn a_skipped_restore_point_is_still_fine_unless_there_is_none_at_all() {
        let (mut svc, fake, _) = setup();
        svc.restore = Box::new(|| Ok(RestorePointOutcome { sequence: 9, created: false }));
        let result = run_ok(&svc, &CTX, vec![change(EXT, TweakAction::Apply)], true);
        let rp = result.restore_point.unwrap();
        assert!(rp.ok);
        assert_eq!(
            rp.message,
            "Windows didn't make a new restore point because one was made in the last 24 hours; the newest is #9."
        );
        assert_eq!(fake.reg(Hive::Hkcu, ADV, "HideFileExt"), RegCurrent::Dword(0));

        svc.restore = Box::new(|| Ok(RestorePointOutcome { sequence: 0, created: false }));
        let plan = svc.plan(&CTX, vec![change(TASK_VIEW, TweakAction::Apply)], 2_000).unwrap();
        let err = svc.run(&CTX, &plan.plan_id, true, 2_001).unwrap_err();
        assert!(matches!(&err, AppError::Refused(m) if m.contains("Windows didn't create a restore point.")), "{err:?}");
        assert_eq!(fake.reg(Hive::Hkcu, ADV, "ShowTaskViewButton"), RegCurrent::Absent);
    }

    #[test]
    fn a_restore_point_needs_an_elevated_process() {
        let (svc, fake, _) = setup();
        let standard = TweaksContext { elevated: false, ..CTX };
        let plan = svc.plan(&standard, vec![change(EXT, TweakAction::Apply)], 1_000).unwrap();
        assert!(!plan.restore_point_available);
        let err = svc.run(&standard, &plan.plan_id, true, 1_001).unwrap_err();
        assert!(matches!(err, AppError::NotElevated(_)), "{err:?}");
        assert_eq!(fake.reg(Hive::Hkcu, ADV, "HideFileExt"), RegCurrent::Absent);
        assert!(svc.run(&standard, &plan.plan_id, false, 1_002).is_ok(), "the plan survived");
    }

    #[test]
    fn a_restore_point_is_journaled_and_reported() {
        let (mut svc, fake, _) = setup();
        let calls = Arc::new(AtomicU64::new(0));
        let seen = Arc::clone(&calls);
        svc.restore = Box::new(move || {
            seen.fetch_add(1, Ordering::Relaxed);
            Ok(RestorePointOutcome { sequence: 17, created: true })
        });
        let result = run_ok(&svc, &CTX, vec![change(EXT, TweakAction::Apply)], true);
        assert_eq!(calls.load(Ordering::Relaxed), 1);
        let rp = result.restore_point.unwrap();
        assert!(rp.ok);
        assert_eq!(rp.message, "Created restore point #17.");
        assert_eq!(fake.reg(Hive::Hkcu, ADV, "HideFileExt"), RegCurrent::Dword(0));
        let history = svc.history(10).unwrap();
        let row = history.iter().find(|h| h.kind == "tweaks.restore_point").expect("restore point journaled");
        assert_eq!((row.status.as_str(), row.target_id.as_str(), row.detail.as_str()), ("ok", "restore point", r#"{"created":true,"sequence":17}"#));
        assert!(history.iter().any(|h| h.kind == "tweaks.apply"));
    }

    #[test]
    fn the_registry_backup_holds_the_values_before_the_run() {
        let (svc, fake, _) = setup();
        fake.set_reg(Hive::Hkcu, ADV, "HideFileExt", RegCurrent::Dword(1));
        fake.set_active(PLAN_BALANCED);
        fake.add_scheme(crate::model::PLAN_HIGH);
        let changes = vec![
            change(EXT, TweakAction::Apply),
            change(TASK_VIEW, TweakAction::Apply),
            change("performance.high_performance_plan", TweakAction::Apply),
        ];
        let result = run_ok(&svc, &CTX, changes, false);
        assert!(result.items.iter().all(|i| i.ok && !i.skipped), "{:?}", result.items);

        let file = result.backup_file.clone().expect("a backup was written");
        assert_eq!(svc.last_backup(), Some(PathBuf::from(&file)));
        assert!(file.starts_with(&svc.backup_dir.display().to_string()) && file.ends_with("tweaks-19700101-001641Z.reg"), "{file}");
        let text = utf16_file(&file);
        assert!(text.starts_with("Windows Registry Editor Version 5.00\r\n\r\n; Values before Optimizer changed them on 1970-01-01 00:16:41 UTC."), "{text}");
        assert!(text.contains("; Active power plan: Balanced\r\n"), "{text}");
        let key = format!("[HKEY_CURRENT_USER\\{ADV}]\r\n");
        assert!(text.contains(&key), "{text}");
        assert!(text.contains("\"HideFileExt\"=dword:00000001\r\n"), "the value that was there");
        assert!(text.contains("\"ShowTaskViewButton\"=-\r\n"), "a value that didn't exist is a delete line");
        assert_eq!(text.matches(&key).count(), 1, "values of one key share its header");
    }

    #[test]
    fn nothing_is_backed_up_when_every_item_is_skipped() {
        let (svc, fake, _) = setup();
        fake.set_reg(Hive::Hkcu, ADV, "HideFileExt", RegCurrent::Dword(0));
        let result = run_ok(&svc, &CTX, vec![change(EXT, TweakAction::Apply), change(TASK_VIEW, TweakAction::Revert)], false);
        assert!(result.items.iter().all(|i| i.skipped));
        assert_eq!(result.backup_file, None);
        assert!(!svc.backup_dir.exists());
        assert_eq!(svc.last_backup(), None);
    }

    #[test]
    fn a_backup_that_cannot_be_written_stops_the_run() {
        let (mut svc, fake, _) = setup();
        let blocker = svc.backup_dir.with_extension("file");
        std::fs::write(&blocker, "x").unwrap();
        svc.backup_dir = blocker.clone();
        let plan = svc.plan(&CTX, vec![change(EXT, TweakAction::Apply)], 1_000).unwrap();
        let err = svc.run(&CTX, &plan.plan_id, false, 1_001).unwrap_err();
        assert!(matches!(&err, AppError::Internal(m) if m.starts_with("Couldn't write the registry backup:") && m.ends_with("Nothing was changed.")), "{err:?}");
        assert_eq!(fake.reg(Hive::Hkcu, ADV, "HideFileExt"), RegCurrent::Absent);
        let _ = std::fs::remove_file(blocker);
    }

    #[test]
    fn live_settings_are_refreshed_once_for_changed_items_only() {
        let (mut svc, fake, _) = setup();
        let pushed: Arc<Mutex<Vec<LiveRefresh>>> = Arc::default();
        let log = Arc::clone(&pushed);
        svc.live = Box::new(move |kind| {
            log.lock().unwrap().push(kind);
            if kind == LiveRefresh::Animation { Err("no access".to_owned()) } else { Ok(()) }
        });
        // The mouse tweak is already applied, so only the other two change anything.
        for (name, value) in [("MouseSpeed", "0"), ("MouseThreshold1", "0"), ("MouseThreshold2", "0")] {
            fake.set_reg(Hive::Hkcu, r"Control Panel\Mouse", name, RegCurrent::Sz(value.into()));
        }
        let changes = ["gaming.mouse_acceleration_off", "ui.sticky_keys_prompt", "ui.animations_off"]
            .map(|id| change(id, TweakAction::Apply))
            .to_vec();
        let result = run_ok(&svc, &CTX, changes, false);
        assert_eq!(*pushed.lock().unwrap(), vec![LiveRefresh::StickyKeys, LiveRefresh::Animation]);

        let by_id = |id: &str| result.items.iter().find(|i| i.id == id).unwrap();
        assert!(by_id("gaming.mouse_acceleration_off").skipped);
        assert_eq!(by_id("ui.sticky_keys_prompt").note, None);
        let anim = by_id("ui.animations_off");
        assert!(anim.ok && !anim.skipped, "a live error doesn't fail the item: {anim:?}");
        assert_eq!(anim.note.as_deref(), Some("Couldn't refresh the live setting: no access. Sign out to see it."));
        assert_eq!(anim.message.as_deref(), Some("applied 1 change(s)"), "the message keeps its meaning");
    }

    #[test]
    fn live_settings_are_not_refreshed_for_a_failed_item() {
        let (mut svc, fake, _) = setup();
        let pushed: Arc<Mutex<Vec<LiveRefresh>>> = Arc::default();
        let log = Arc::clone(&pushed);
        svc.live = Box::new(move |kind| {
            log.lock().unwrap().push(kind);
            Ok(())
        });
        fake.fail_writes_to("MinAnimate");
        let result = run_ok(&svc, &CTX, vec![change("ui.animations_off", TweakAction::Apply)], false);
        assert!(!result.items[0].ok);
        assert!(pushed.lock().unwrap().is_empty());
    }

    #[test]
    fn engine_notes_reach_the_run_item() {
        let (svc, fake, store) = setup();
        // A baseline an older version saved when it added the Ultimate Performance plan.
        let id = "performance.high_performance_plan";
        let original = crate::model::Original::Scheme { value: PLAN_BALANCED, created: vec![crate::model::PLAN_ULTIMATE] };
        let row = store::BaselineRow { target: "power:active".to_owned(), tweak_id: "performance.ultimate_performance_plan".to_owned(), original: original.to_json(), captured_at: 1 };
        assert!(store.lock().unwrap().baseline_insert_if_absent(&row).unwrap());
        fake.add_scheme(PLAN_BALANCED);
        fake.add_scheme(crate::model::PLAN_HIGH);
        fake.set_active(crate::model::PLAN_ULTIMATE);
        fake.fail_writes_to("plan-delete");
        let result = run_ok(&svc, &CTX, vec![change(id, TweakAction::Revert)], false);
        let item = &result.items[0];
        assert!(item.ok && !item.skipped, "{item:?}");
        assert_eq!(item.message.as_deref(), Some("reverted 1 change(s)"));
        assert!(item.note.as_deref().is_some_and(|n| n.starts_with("Couldn't remove the power plan this app added:") && n.ends_with('.')), "{:?}", item.note);
    }

    const NIC_A: &str = "{00000000-0000-0000-0000-0000000000A1}";
    const POWER_SAVING: &str = "network.nic_power_saving_off";
    const BUFFERS: &str = "network.nic_buffers_max";

    fn nic_fake(fake: &FakeBackend) {
        use crate::model::NicParams;
        let onoff = || NicParams::Enum {
            values: vec![("0".into(), "Disabled".into()), ("1".into(), "Enabled".into())],
            default: Some("1".into()),
        };
        let buffers = || NicParams::Int { min: 32, max: 4096, step: 8, default: None };
        fake.add_nic(
            NIC_A,
            "Test Ethernet",
            4,
            &[
                ("*EEE", onoff(), RegCurrent::Sz("1".into())),
                ("*ReceiveBuffers", buffers(), RegCurrent::Sz("256".into())),
                ("*TransmitBuffers", buffers(), RegCurrent::Sz("128".into())),
            ],
        );
    }

    /// Records the adapter list of every restart and answers with `reply`.
    fn count_restarts(svc: &mut TweaksService, reply: Result<bool, String>) -> Arc<Mutex<Vec<Vec<String>>>> {
        let calls = Arc::new(Mutex::new(Vec::new()));
        let seen = Arc::clone(&calls);
        svc.nic_restart = Box::new(move |guids| {
            seen.lock().unwrap().push(guids.to_vec());
            reply.clone()
        });
        calls
    }

    const NIC_B: &str = "{00000000-0000-0000-0000-0000000000B2}";

    fn onoff() -> crate::model::NicParams {
        crate::model::NicParams::Enum {
            values: vec![("0".into(), "Disabled".into()), ("1".into(), "Enabled".into())],
            default: Some("1".into()),
        }
    }

    fn buffers() -> crate::model::NicParams {
        crate::model::NicParams::Int { min: 32, max: 4096, step: 8, default: None }
    }

    #[test]
    fn only_adapters_offering_the_setting_are_restarted() {
        let (mut svc, fake, _) = setup();
        nic_fake(&fake);
        // B has no receive-buffer setting at all.
        fake.add_nic(NIC_B, "Other Ethernet", 4, &[("*EEE", onoff(), RegCurrent::Sz("1".into()))]);
        let calls = count_restarts(&mut svc, Ok(false));
        let result = run_ok(&svc, &CTX, vec![change(BUFFERS, TweakAction::Apply)], false);
        assert!(result.items[0].ok);
        assert_eq!(*calls.lock().unwrap(), vec![vec![NIC_A.to_owned()]]);
    }

    #[test]
    fn an_adapter_already_at_the_target_is_not_restarted() {
        let (mut svc, fake, _) = setup();
        nic_fake(&fake);
        fake.add_nic(NIC_B, "Other Ethernet", 4, &[("*ReceiveBuffers", buffers(), RegCurrent::Sz("4096".into()))]);
        let calls = count_restarts(&mut svc, Ok(false));
        let result = run_ok(&svc, &CTX, vec![change(BUFFERS, TweakAction::Apply)], false);
        assert!(result.items[0].ok && !result.items[0].skipped, "{:?}", result.items);
        assert_eq!(fake.nic_value(NIC_A, "*ReceiveBuffers"), RegCurrent::Sz("4096".into()));
        assert_eq!(*calls.lock().unwrap(), vec![vec![NIC_A.to_owned()]]);
    }

    #[test]
    fn a_failed_adapter_read_restarts_the_adapters_that_were_seen() {
        let (mut svc, fake, _) = setup();
        nic_fake(&fake);
        let calls = count_restarts(&mut svc, Ok(false));
        // Reading fails from the tweak's second (last) write on, so the run's "after" read errors.
        let f = fake.clone();
        let writes = std::sync::atomic::AtomicUsize::new(0);
        fake.on_write(move || {
            if writes.fetch_add(1, Ordering::SeqCst) == 1 {
                f.fail_nic_reads();
            }
        });
        let result = run_ok(&svc, &CTX, vec![change(BUFFERS, TweakAction::Apply)], false);
        assert!(result.items[0].ok, "{:?}", result.items);
        assert_eq!(*calls.lock().unwrap(), vec![vec![NIC_A.to_owned()]]);
    }

    #[test]
    fn changed_nics_compares_by_guid_and_falls_back_to_all() {
        use crate::model::NicValue;
        let nv = |guid: &str, v: &str| NicValue {
            guid: guid.into(),
            name: "n".into(),
            subkey: "0001".into(),
            value: RegCurrent::Sz(v.into()),
            params: buffers(),
            cores: 1,
        };
        let before = vec![Ok(vec![nv("{a}", "1"), nv("{b}", "2"), nv("{gone}", "3")])];
        let after = vec![Ok(vec![nv("{A}", "9"), nv("{B}", "2"), nv("{new}", "5")])];
        assert_eq!(changed_nics(&before, &after), Some(vec!["{a}".to_owned()]));
        assert_eq!(changed_nics(&[Err("x".into())], &[Err("y".into())]), None);
        assert_eq!(changed_nics(&before, &[Err("y".into())]), Some(vec!["{a}".to_owned(), "{b}".to_owned(), "{gone}".to_owned()]));
    }

    #[test]
    fn adapters_restart_once_after_all_the_adapter_tweaks_of_a_run() {
        let (mut svc, fake, _) = setup();
        nic_fake(&fake);
        let calls = count_restarts(&mut svc, Ok(false));
        let result = run_ok(&svc, &CTX, vec![change(POWER_SAVING, TweakAction::Apply), change(BUFFERS, TweakAction::Apply)], false);
        assert!(result.items.iter().all(|i| i.ok && !i.skipped), "{:?}", result.items);
        assert_eq!(calls.lock().unwrap().len(), 1);
        assert_eq!(fake.nic_value(NIC_A, "*EEE"), RegCurrent::Sz("0".into()));
        assert_eq!(fake.nic_value(NIC_A, "*ReceiveBuffers"), RegCurrent::Sz("4096".into()));
        assert_eq!(result.items[0].note, None);
        assert_eq!(
            result.items[1].note.as_deref(),
            Some("Restarted the network adapter to apply the change; the connection dropped for a few seconds.")
        );
        assert!(!result.restart.reboot);

        // Undoing restarts them again, once.
        let result = run_ok(&svc, &CTX, vec![change(POWER_SAVING, TweakAction::Revert), change(BUFFERS, TweakAction::Revert)], false);
        assert!(result.items.iter().all(|i| i.ok && !i.skipped), "{:?}", result.items);
        assert_eq!(calls.lock().unwrap().len(), 2);
        assert_eq!(fake.nic_value(NIC_A, "*ReceiveBuffers"), RegCurrent::Sz("256".into()));
    }

    #[test]
    fn adapters_are_not_restarted_when_nothing_changed_or_no_adapter_tweak_ran() {
        let (mut svc, fake, _) = setup();
        nic_fake(&fake);
        let calls = count_restarts(&mut svc, Ok(false));
        fake.set_nic_value(NIC_A, "*EEE", RegCurrent::Sz("0".into()));
        let result = run_ok(&svc, &CTX, vec![change(POWER_SAVING, TweakAction::Apply)], false);
        assert_eq!(result.items[0].message.as_deref(), Some("Already applied."));
        assert_eq!(calls.lock().unwrap().len(), 0, "an already-applied adapter tweak restarts nothing");

        let result = run_ok(&svc, &CTX, vec![change(EXT, TweakAction::Apply)], false);
        assert!(result.items[0].ok && !result.items[0].skipped);
        assert_eq!(calls.lock().unwrap().len(), 0, "a run without adapter tweaks restarts nothing");

        // A failed adapter tweak is rolled back, so nothing needs a restart.
        fake.fail_writes_to("*ReceiveBuffers");
        let result = run_ok(&svc, &CTX, vec![change(BUFFERS, TweakAction::Apply)], false);
        assert!(!result.items[0].ok);
        assert_eq!(calls.lock().unwrap().len(), 0);
    }

    #[test]
    fn a_failed_adapter_restart_asks_for_a_windows_restart() {
        let (mut svc, fake, _) = setup();
        nic_fake(&fake);
        count_restarts(&mut svc, Err("The device is busy".to_owned()));
        let result = run_ok(&svc, &CTX, vec![change(BUFFERS, TweakAction::Apply)], false);
        assert!(result.items[0].ok, "the setting was written");
        assert!(result.restart.reboot);
        assert_eq!(
            result.items[0].note.as_deref(),
            Some("Couldn't restart the network adapter (The device is busy). Restart Windows to finish applying the change.")
        );

        let (mut svc, fake, _) = setup();
        nic_fake(&fake);
        count_restarts(&mut svc, Ok(true));
        let result = run_ok(&svc, &CTX, vec![change(BUFFERS, TweakAction::Apply)], false);
        assert!(result.restart.reboot);
        assert_eq!(result.items[0].note.as_deref(), Some("Restart Windows to finish applying the network adapter change."));
    }

    #[test]
    fn the_backup_lists_each_adapters_value_as_a_registry_line() {
        let (svc, fake, _) = setup();
        nic_fake(&fake);
        let result = run_ok(&svc, &CTX, vec![change(BUFFERS, TweakAction::Apply)], false);
        let text = utf16_file(&result.backup_file.expect("a backup was written"));
        assert!(
            text.contains("[HKEY_LOCAL_MACHINE\\SYSTEM\\CurrentControlSet\\Control\\Class\\{4d36e972-e325-11ce-bfc1-08002be10318}\\0001]\r\n"),
            "{text}"
        );
        assert!(text.contains("\"*ReceiveBuffers\"=\"256\"\r\n"), "{text}");
        assert!(text.contains("\"*TransmitBuffers\"=\"128\"\r\n"), "{text}");
    }

    #[test]
    fn restore_points_are_offered_only_when_something_will_run() {
        let (svc, fake, _) = setup();
        let plan = svc.plan(&CTX, vec![change(EXT, TweakAction::Apply)], 1).unwrap();
        assert!(plan.restore_point_available);
        let standard = TweaksContext { elevated: false, ..CTX };
        assert!(!svc.plan(&standard, vec![change(EXT, TweakAction::Apply)], 1).unwrap().restore_point_available);
        fake.set_reg(Hive::Hkcu, ADV, "HideFileExt", RegCurrent::Dword(0));
        let skipped = svc.plan(&CTX, vec![change(EXT, TweakAction::Apply)], 1).unwrap();
        assert!(!skipped.restore_point_available, "the only item is already applied");
    }

    #[test]
    fn hibernation_needs_administrator_rights() {
        let (svc, fake, _) = setup();
        fake.set_hibernation(true);
        let standard = TweaksContext { elevated: false, ..CTX };
        let id = "performance.hibernation_off";
        let plan = svc.plan(&standard, vec![change(id, TweakAction::Apply)], 1).unwrap();
        assert!(plan.items[0].skip_reason.as_deref().is_some_and(|m| m.starts_with("Needs administrator")));
        let plan = svc.plan(&CTX, vec![change(id, TweakAction::Apply)], 1).unwrap();
        assert_eq!(plan.items[0].skip_reason, None);
        assert_eq!((plan.items[0].ops[0].from.as_str(), plan.items[0].ops[0].to.as_str()), ("on", "off"));
        let result = svc.run(&CTX, &plan.plan_id, false, 2).unwrap();
        assert!(result.items[0].ok && !fake.hibernation());
    }

    #[test]
    fn windows_feature_tweaks_need_administrator_rights() {
        let (svc, fake, _) = setup();
        fake.set_feature("WorkFolders-Client", crate::model::FeatureCurrent::Enabled);
        let standard = TweaksContext { elevated: false, ..CTX };
        let id = "features.work_folders_off";
        let plan = svc.plan(&standard, vec![change(id, TweakAction::Apply)], 1).unwrap();
        assert!(plan.items[0].skip_reason.as_deref().is_some_and(|m| m.starts_with("Needs administrator")));
        let plan = svc.plan(&CTX, vec![change(id, TweakAction::Apply)], 1).unwrap();
        assert_eq!(plan.items[0].skip_reason, None);
        assert_eq!((plan.items[0].ops[0].from.as_str(), plan.items[0].ops[0].to.as_str()), ("enabled", "disabled"));
        let result = svc.run(&CTX, &plan.plan_id, false, 2).unwrap();
        assert!(result.items[0].ok);
        assert_eq!(fake.feature("WorkFolders-Client"), crate::model::FeatureCurrent::Disabled);
    }

    #[test]
    fn dns_tweaks_need_administrator_rights() {
        let (svc, fake, _) = setup();
        fake.set_dns(vec![crate::model::AdapterDns { guid: "{E}".into(), name: "Ethernet".into(), v4: vec![], v6: Some(vec![]), doh: vec![] }]);
        let standard = TweaksContext { elevated: false, ..CTX };
        let id = "network.dns_cloudflare";
        let plan = svc.plan(&standard, vec![change(id, TweakAction::Apply)], 1).unwrap();
        assert!(plan.items[0].skip_reason.as_deref().is_some_and(|m| m.starts_with("Needs administrator")));
        let plan = svc.plan(&CTX, vec![change(id, TweakAction::Apply)], 1).unwrap();
        assert_eq!(plan.items[0].skip_reason, None);
        assert_eq!(plan.items[0].ops[0].from, "Ethernet: automatic");
        let result = svc.run(&CTX, &plan.plan_id, false, 2).unwrap();
        assert!(result.items[0].ok);
        assert_eq!(fake.dns()[0].v4, vec!["1.1.1.1".to_owned(), "1.0.0.1".to_owned()]);
    }

    const AUDIO_OUT: &str = "performance.audio_enhancements_off";
    const AUDIO_MIC: &str = "performance.voice_focus_off";
    const SPK_A: &str = "{00000000-0000-0000-0000-0000000000A1}";
    const SPK_B: &str = "{00000000-0000-0000-0000-0000000000B2}";
    const MIC_A: &str = "{00000000-0000-0000-0000-0000000000C3}";

    fn audio_fake(fake: &FakeBackend) {
        use crate::model::AudioEffect;
        fake.add_audio(AudioEffect::OutputEnhancements, SPK_A, "Speakers", RegCurrent::Absent);
        fake.add_audio(AudioEffect::OutputEnhancements, SPK_B, "Headphones", RegCurrent::Dword(0));
        fake.add_audio(AudioEffect::VoiceFocus, MIC_A, "Microphone", RegCurrent::Absent);
    }

    /// Counts how often Windows Audio was restarted and answers with `reply`.
    fn count_audio_restarts(svc: &mut TweaksService, reply: Result<(), String>) -> Arc<std::sync::atomic::AtomicUsize> {
        let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let seen = Arc::clone(&calls);
        svc.audio_restart = Box::new(move || {
            seen.fetch_add(1, Ordering::SeqCst);
            reply.clone()
        });
        calls
    }

    #[test]
    fn audio_apply_restarts_windows_audio_once_and_revert_restores_the_originals() {
        use crate::model::AudioEffect::OutputEnhancements as O;
        let (mut svc, fake, _) = setup();
        audio_fake(&fake);
        let calls = count_audio_restarts(&mut svc, Ok(()));
        let result = run_ok(&svc, &CTX, vec![change(AUDIO_OUT, TweakAction::Apply)], false);
        assert!(result.items[0].ok && !result.items[0].skipped, "{:?}", result.items);
        assert_eq!((fake.audio_value(O, SPK_A), fake.audio_value(O, SPK_B)), (RegCurrent::Dword(1), RegCurrent::Dword(1)));
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        assert!(result.items[0].note.as_deref().unwrap_or("").contains("Restarted Windows Audio"), "{:?}", result.items[0].note);
        assert!(!result.restart.reboot);

        let result = run_ok(&svc, &CTX, vec![change(AUDIO_OUT, TweakAction::Revert)], false);
        assert!(result.items[0].ok && !result.items[0].skipped, "{:?}", result.items);
        assert_eq!((fake.audio_value(O, SPK_A), fake.audio_value(O, SPK_B)), (RegCurrent::Absent, RegCurrent::Dword(0)));
        assert_eq!(calls.load(Ordering::SeqCst), 2);
    }

    #[test]
    fn both_audio_tweaks_in_one_run_restart_windows_audio_once() {
        use crate::model::AudioEffect::VoiceFocus as V;
        let (mut svc, fake, _) = setup();
        audio_fake(&fake);
        let calls = count_audio_restarts(&mut svc, Ok(()));
        let result = run_ok(&svc, &CTX, vec![change(AUDIO_OUT, TweakAction::Apply), change(AUDIO_MIC, TweakAction::Apply)], false);
        assert!(result.items.iter().all(|i| i.ok && !i.skipped), "{:?}", result.items);
        assert_eq!(fake.audio_value(V, MIC_A), RegCurrent::Dword(0));
        assert_eq!(calls.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn a_failed_audio_restart_asks_for_a_windows_restart() {
        let (mut svc, fake, _) = setup();
        audio_fake(&fake);
        count_audio_restarts(&mut svc, Err("Access is denied".to_owned()));
        let result = run_ok(&svc, &CTX, vec![change(AUDIO_OUT, TweakAction::Apply)], false);
        assert!(result.items[0].ok, "the setting was written");
        assert!(result.restart.reboot);
        assert!(result.items[0].note.as_deref().unwrap_or("").contains("Restart Windows"), "{:?}", result.items[0].note);
    }

    #[test]
    fn audio_tweaks_without_endpoints_are_not_applicable_and_restart_nothing() {
        let (mut svc, _, _) = setup();
        let calls = count_audio_restarts(&mut svc, Ok(()));
        let result = run_ok(&svc, &CTX, vec![change(AUDIO_OUT, TweakAction::Apply)], false);
        assert!(!result.items[0].ok || result.items[0].skipped, "{:?}", result.items);
        assert_eq!(result.items[0].message.as_deref(), Some("No audio device on this PC has this setting"));
        assert_eq!(calls.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn the_backup_lists_each_endpoints_value_under_its_own_path() {
        let (svc, fake, _) = setup();
        audio_fake(&fake);
        let result = run_ok(&svc, &CTX, vec![change(AUDIO_OUT, TweakAction::Apply)], false);
        let text = utf16_file(&result.backup_file.expect("a backup was written"));
        assert!(
            text.contains(&format!("[HKEY_LOCAL_MACHINE\\SOFTWARE\\Microsoft\\Windows\\CurrentVersion\\MMDevices\\Audio\\Render\\{SPK_B}\\FxProperties]\r\n")),
            "{text}"
        );
        assert!(text.contains("\"{1da5d803-d492-4edd-8c23-e0c0ffee7f0e},5\"=dword:00000000\r\n"), "{text}");
        assert!(!text.contains("Capture"), "{text}");
    }
}

/// Read-only: nothing here writes a setting, service or task.
#[cfg(all(test, windows))]
mod smoke_tests {
    use std::sync::Arc;

    use core_types::TweakOpKind;
    use store::Store;

    use super::*;
    use crate::model::{ServiceCurrent, TaskCurrent};

    #[test]
    fn this_machines_catalog_can_be_read() {
        let store: SharedStore = Arc::new(Mutex::new(Store::open_in_memory().unwrap()));
        let svc = TweaksService::new(store, std::env::temp_dir().join("optimizer-service-smoke-never-written"));
        let ctx = TweaksContext { elevated: false, other_account: false, build: system::os_build() };
        let list = svc.list(&ctx, DeviceManagement::default()).unwrap();
        assert_eq!(list.tweaks.len(), 123);
        assert!(list.build >= 10240, "build {}", list.build);
        for tweak in &list.tweaks {
            for op in tweak.ops.iter().filter(|o| o.kind == TweakOpKind::Registry) {
                assert_eq!(op.error, None, "{}: {}", tweak.id, op.target_label);
            }
        }
    }

    #[test]
    fn services_and_tasks_can_be_read_without_error() {
        let backend = RealBackend;
        assert!(matches!(backend.read_service("DiagTrack"), Ok(ServiceCurrent::NotPresent | ServiceCurrent::Start(_) | ServiceCurrent::Other(_))));
        let task = r"\Microsoft\Windows\Customer Experience Improvement Program\Consolidator";
        assert!(matches!(backend.read_task(task), Ok(TaskCurrent::NotPresent | TaskCurrent::Enabled(_))));
        assert_eq!(backend.read_task(r"\Optimizer\NoSuchTask").unwrap(), TaskCurrent::NotPresent);
        assert_eq!(backend.read_task(r"\OptimizerNoSuchFolder\NoSuchTask").unwrap(), TaskCurrent::NotPresent);
    }
}
