//! Stateful front for the startup feature: scans, records history, and (M2b) toggles entries.

use std::collections::HashMap;
use std::sync::{Mutex, RwLock};
use std::sync::atomic::{AtomicU64, Ordering};

use core_types::lock;
use core_types::{AppError, BulkToggleResult, JournalEntry, StartupEntry, StartupScan, StartupSource, StartupState};
use store::{Observed, SharedStore, Store};

use crate::profile::{ProfileExclusions, ProfileItem, TargetKey, fits_profile, target_key};
use crate::raw::ToggleTarget;
use crate::scan::{self, Fresh, Scanned};
use crate::toggle::{self, RealBackend, ToggleBackend};

/// How long an entry keeps its "new" / "changed" marker after it appears or changes.
pub const RECENT_WINDOW_SECS: u64 = 7 * 24 * 60 * 60;

/// Sorted `(id, command hash)` pairs of every entry in `group`, for comparing a task's actions
/// before and after.
fn group_fingerprint<'a>(
    items: impl Iterator<Item = (&'a Option<String>, &'a String, &'a String)>,
    group: &str,
) -> Vec<(String, String)> {
    let mut v: Vec<_> = items
        .filter(|(g, _, _)| g.as_deref() == Some(group))
        .map(|(_, id, hash)| (id.clone(), hash.clone()))
        .collect();
    v.sort();
    v
}

/// The text of an error without its category prefix, for showing next to the entry it concerns.
fn user_message(e: AppError) -> String {
    match e {
        AppError::NotElevated(m) | AppError::Refused(m) | AppError::NotFound(m) | AppError::Os(m) | AppError::Internal(m) => m,
    }
}

fn internal(e: impl std::fmt::Display) -> AppError {
    AppError::Internal(e.to_string())
}

/// Meta key holding when the v2 sources (Store apps, drivers, persistence hooks, noted tasks
/// and services) were first scanned, so upgrading doesn't flag them all as new.
const V2_BASELINE_KEY: &str = "startup_baseline_v2";

/// Bump the suffix whenever the allowlists (allowlist.rs) widen, so entries they newly list aren't flagged as new.
const NOTED_BASELINE_KEY: &str = "startup_baseline_noted_3";

/// Seconds at which the baseline stored under `key` was set. If it isn't set yet the answer is `now`, and with `record`
/// true it is stored as the baseline (the first recording scan to read it sets it); with `record` false nothing is written.
fn baseline_at(store: &Store, key: &str, now: u64, record: bool) -> u64 {
    match store.meta_get(key) {
        Ok(Some(v)) => v.parse().unwrap_or(now),
        Ok(None) => {
            if record && let Err(e) = store.meta_set(key, &now.to_string()) {
                eprintln!("could not record the startup baseline {key}: {e}");
            }
            now
        }
        Err(e) => {
            eprintln!("could not read the startup baseline {key}: {e}");
            now
        }
    }
}

/// Entries that only exist because of the v2 sources, so they must not look "new" on the scan
/// that first lists them.
fn is_v2_introduced(e: &StartupEntry) -> bool {
    match e.source {
        StartupSource::PackagedApp
        | StartupSource::Driver
        | StartupSource::Ifeo
        | StartupSource::AppInit
        | StartupSource::ActiveSetup
        | StartupSource::WmiSubscription
        | StartupSource::LogonScript => true,
        StartupSource::ScheduledTask | StartupSource::Service => e.note.is_some(),
        _ => false,
    }
}

/// Copies first-seen / new / changed markers from the history diff onto the scanned entries.
fn apply_history(scanned: &mut [Scanned], diff: &store::StartupDiff, now: u64, v2_at: u64, noted_at: u64) {
    let recently = |t: u64| now.saturating_sub(t) <= RECENT_WINDOW_SECS;
    for s in scanned {
        if let Some(info) = diff.seen.get(&s.entry.id) {
            s.entry.first_seen = info.first_seen;
            s.entry.is_new = !diff.is_baseline
                && ((info.first_seen > diff.baseline_at && recently(info.first_seen)) || info.reappeared);
            s.entry.changed = info.changed_at.is_some_and(recently);
            if is_v2_introduced(&s.entry) && info.first_seen <= v2_at {
                s.entry.is_new = false;
            }
            if matches!(s.entry.source, StartupSource::ScheduledTask | StartupSource::Service)
                && s.entry.note.is_some()
                && info.first_seen <= noted_at
            {
                s.entry.is_new = false;
            }
        }
    }
}

/// Which catalog item owns a service or task, so the Startup page can say so. Keys are lowercase service names and
/// lowercase full task paths (see [`target_key`]); values are the owner's label.
#[derive(Default, Clone)]
pub struct Owners {
    pub services: HashMap<String, String>,
    pub tasks: HashMap<String, String>,
    /// Whether the owner currently holds a saved original (the owning tweak is applied). None => never blocks.
    pub applied: Option<AppliedCheck>,
}

/// Whether the owner of a service/task currently holds a saved original (i.e. the owning tweak is applied).
/// Called with the startup service's own store, locked by the caller.
pub type AppliedCheck = std::sync::Arc<dyn Fn(&Store, &TargetKey) -> bool + Send + Sync>;

impl Owners {
    /// The owner label of a toggle target; None for targets that aren't a service or task, or have no owner.
    pub fn lookup(&self, target: &ToggleTarget) -> Option<&str> {
        match target_key(target)? {
            TargetKey::Service(name) => self.services.get(&name),
            TargetKey::Task(path) => self.tasks.get(&path),
        }
        .map(String::as_str)
    }
}

pub struct StartupService {
    store: SharedStore,
    /// The most recent scan. Mutations resolve entries from here and never from UI input.
    last: Mutex<Vec<Scanned>>,
    /// Serialises toggles so two requests can't interleave their read-check-write steps.
    toggle_lock: Mutex<()>,
    /// Bumped before and after every toggle, undo and scan (attempted or not). A reader that cached a scan can tell
    /// from a changed value that something may have changed since.
    generation: AtomicU64,
    /// Who owns which service or task; set once at startup. Never persisted.
    owners: RwLock<Owners>,
}

fn state_word(state: StartupState) -> &'static str {
    match state {
        StartupState::Enabled => "enabled",
        StartupState::Disabled => "disabled",
    }
}

impl StartupService {
    /// Wraps `store` and flags journal rows a dead run left `pending`. The app instead creates one
    /// [`SharedStore`], does that review itself once, and uses [`Self::with_store`].
    pub fn new(store: Store) -> Self {
        if let Err(e) = store.journal_interrupt_pending(core_types::unix_now()) {
            eprintln!("could not review earlier journal rows: {e}");
        }
        Self::with_store(std::sync::Arc::new(Mutex::new(store)))
    }

    pub fn with_store(store: SharedStore) -> Self {
        Self { store, last: Mutex::new(Vec::new()), toggle_lock: Mutex::new(()), generation: AtomicU64::new(0), owners: RwLock::default() }
    }

    /// Replaces the owner table; entries scanned afterwards carry `managed_by`.
    pub fn set_owners(&self, owners: Owners) {
        *self.owners.write().unwrap_or_else(std::sync::PoisonError::into_inner) = owners;
    }

    /// Why `target` can't be toggled here because the catalog tweak that owns it is applied; None if it has no owner,
    /// the owner isn't applied, or no check is set. Locks the store (only after releasing the owners lock), so the
    /// caller must not hold the store lock.
    fn owner_block(&self, target: &ToggleTarget) -> Option<String> {
        let (title, check, key) = {
            let owners = self.owners.read().unwrap_or_else(std::sync::PoisonError::into_inner);
            let title = owners.lookup(target)?.to_owned();
            (title, owners.applied.clone()?, target_key(target)?)
        };
        let applied = check(&lock(&self.store), &key);
        applied.then(|| format!("Managed by the tweak “{title}”, which is applied. Undo it on the Tweaks page to change this here."))
    }

    /// The owned target a service name resolves to: the name itself, or for a per-user instance (`name_1a2b3`) the
    /// template it was cloned from. Only names that look like an instance fall back to the template.
    fn owned_service_target(&self, name: &str) -> Option<ToggleTarget> {
        let owners = self.owners.read().unwrap_or_else(std::sync::PoisonError::into_inner);
        let exact = ToggleTarget::Service { name: name.to_owned() };
        if owners.lookup(&exact).is_some() {
            return Some(exact);
        }
        let template = crate::services::template_name(name, crate::services::looks_like_instance(name))?;
        let target = ToggleTarget::Service { name: template.to_owned() };
        owners.lookup(&target).is_some().then_some(target)
    }

    /// The title of the tweak that owns this service (applied or not); None if it has no owner.
    pub(crate) fn service_owner(&self, name: &str) -> Option<String> {
        let target = self.owned_service_target(name)?;
        let owners = self.owners.read().unwrap_or_else(std::sync::PoisonError::into_inner);
        owners.lookup(&target).map(str::to_owned)
    }

    /// [`Self::owner_block`] for a service by name; the message is exactly the same.
    pub(crate) fn service_owner_block(&self, name: &str) -> Option<String> {
        self.owner_block(&self.owned_service_target(name)?)
    }

    /// A counter that changes whenever this service may have changed a startup item or re-scanned.
    pub fn generation(&self) -> u64 {
        self.generation.load(Ordering::SeqCst)
    }

    pub(crate) fn bump(&self) {
        self.generation.fetch_add(1, Ordering::SeqCst);
    }

    /// Most recent journal rows, newest first.
    pub fn recent_changes(&self, limit: u32) -> Result<Vec<JournalEntry>, AppError> {
        let rows = lock(&self.store).journal_recent("startup.", limit).map_err(internal)?;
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

    /// Enables or disables the entry with this id, as listed by the last scan. Returns every
    /// entry whose state may have changed: the toggled entry plus the entries that share its
    /// switch (other actions of a task, entries with the same toggle target).
    pub fn set_enabled(&self, id: &str, enabled: bool, elevated: bool) -> Result<Vec<StartupEntry>, AppError> {
        let other_account = elevated && crate::account::elevated_as_different_account();
        self.set_enabled_with(id, enabled, elevated, other_account, &RealBackend, &scan::fresh)
    }

    /// The toggle procedure, with the OS access injected for testing.
    ///
    /// The entry is resolved from our own last scan (never from caller-supplied keys or paths),
    /// re-read to confirm it hasn't changed, journaled *before* anything is written, then
    /// written and verified, and the journal row is finished with the outcome.
    pub fn set_enabled_with(
        &self,
        id: &str,
        enabled: bool,
        elevated: bool,
        other_account: bool,
        backend: &dyn ToggleBackend,
        fresh: &dyn Fn() -> Vec<Fresh>,
    ) -> Result<Vec<StartupEntry>, AppError> {
        self.bump();
        let out = self.toggle_with_snapshot(id, enabled, elevated, other_account, backend, &fresh()).map(|(entries, _)| entries);
        self.bump();
        out
    }

    /// Enables or disables several entries, one journaled change each, sequentially. The sources
    /// are re-read once for the whole batch; one failure doesn't stop the rest.
    pub fn set_enabled_many(&self, ids: &[String], enabled: bool, elevated: bool) -> Vec<BulkToggleResult> {
        let other_account = elevated && crate::account::elevated_as_different_account();
        self.set_enabled_many_with(ids, enabled, elevated, other_account, &RealBackend, &scan::fresh)
    }

    pub fn set_enabled_many_with(
        &self,
        ids: &[String],
        enabled: bool,
        elevated: bool,
        other_account: bool,
        backend: &dyn ToggleBackend,
        fresh: &dyn Fn() -> Vec<Fresh>,
    ) -> Vec<BulkToggleResult> {
        self.bump();
        let snapshot = fresh();
        let out = ids
            .iter()
            .map(|id| match self.toggle_with_snapshot(id, enabled, elevated, other_account, backend, &snapshot) {
                Ok((entries, changed)) => BulkToggleResult { id: id.clone(), ok: true, changed, error: None, entries },
                Err(e) => BulkToggleResult { id: id.clone(), ok: false, changed: false, error: Some(user_message(e)), entries: Vec::new() },
            })
            .collect();
        self.bump();
        out
    }

    /// Reverses one journaled change by setting the entry back to the state before it. Only the
    /// newest successful change of an entry can be undone. The undo is journaled like any change.
    pub fn undo(&self, journal_id: u64, elevated: bool) -> Result<Vec<StartupEntry>, AppError> {
        let other_account = elevated && crate::account::elevated_as_different_account();
        self.undo_with(journal_id, elevated, other_account, &RealBackend, &scan::fresh)
    }

    pub fn undo_with(
        &self,
        journal_id: u64,
        elevated: bool,
        other_account: bool,
        backend: &dyn ToggleBackend,
        fresh: &dyn Fn() -> Vec<Fresh>,
    ) -> Result<Vec<StartupEntry>, AppError> {
        self.bump();
        let out = self.undo_inner(journal_id, elevated, other_account, backend, fresh);
        self.bump();
        out
    }

    fn undo_inner(
        &self,
        journal_id: u64,
        elevated: bool,
        other_account: bool,
        backend: &dyn ToggleBackend,
        fresh: &dyn Fn() -> Vec<Fresh>,
    ) -> Result<Vec<StartupEntry>, AppError> {
        let cannot = || AppError::Refused("This change can't be undone".to_owned());
        let row = lock(&self.store)
            .journal_get(i64::try_from(journal_id).map_err(|_| cannot())?)
            .map_err(internal)?
            .ok_or_else(cannot)?;
        if row.status != "ok" || !matches!(row.kind.as_str(), "startup.enable" | "startup.disable") {
            return Err(cannot());
        }
        let newest = lock(&self.store)
            .journal_recent("startup.", 2000)
            .map_err(internal)?
            .into_iter()
            .find(|r| r.target_id == row.target_id && r.status == "ok" && matches!(r.kind.as_str(), "startup.enable" | "startup.disable"));
        if newest.is_none_or(|r| r.id != row.id) {
            return Err(AppError::Refused("A later change to this entry exists; undo that first".to_owned()));
        }
        // Undoing a disable enables, and the other way round.
        self.set_enabled_with(&row.target_id, row.kind == "startup.disable", elevated, other_account, backend, fresh)
    }

    /// The file to show in Explorer for an entry of the last scan: the file it really runs, else
    /// the launched one. Resolved here; no path is ever taken from the caller.
    pub fn reveal_path_of(&self, id: &str) -> Result<String, AppError> {
        let last = lock(&self.last);
        let entry = &last
            .iter()
            .find(|s| s.entry.id == id)
            .ok_or_else(|| AppError::NotFound("That entry isn't in the last scan; rescan and try again".to_owned()))?
            .entry;
        entry
            .target_path
            .clone()
            .or_else(|| entry.exe_path.clone())
            .filter(|_| !entry.file_missing)
            .ok_or_else(|| AppError::NotFound("This entry has no file on disk to show".to_owned()))
    }

    fn toggle_with_snapshot(
        &self,
        id: &str,
        enabled: bool,
        elevated: bool,
        other_account: bool,
        backend: &dyn ToggleBackend,
        now_entries: &[Fresh],
    ) -> Result<(Vec<StartupEntry>, bool), AppError> {
        // The lock guards no data, so a panic in an earlier toggle (debug builds) is safe to recover from.
        let _serial = lock(&self.toggle_lock);

        let (scanned, then_group) = {
            let last = lock(&self.last);
            let scanned = last
                .iter()
                .find(|s| s.entry.id == id)
                .cloned()
                .ok_or_else(|| AppError::NotFound("That entry isn't in the last scan; rescan and try again".to_owned()))?;
            let then_group = scanned.group.as_ref().map(|g| group_fingerprint(last.iter().map(|s| (&s.group, &s.entry.id, &s.cmd_hash)), g));
            (scanned, then_group)
        };
        let desired = if enabled { StartupState::Enabled } else { StartupState::Disabled };

        // Recomputed now: privileges may differ from when the scan ran.
        if let Some(reason) = toggle::blocked_reason(&scanned.toggle, elevated, other_account) {
            return Err(if reason == "Requires administrator" {
                AppError::NotElevated(reason)
            } else {
                AppError::Refused(reason)
            });
        }

        // Re-checked here, not trusted from the scan: the owning tweak may have been applied since. Nothing is held
        // but `toggle_lock`, and this happens before any backend access or journal write.
        if let Some(msg) = self.owner_block(&scanned.toggle) {
            return Err(AppError::Refused(msg));
        }

        // The entry must still be what the user saw: same place, same command, same target.
        let current = now_entries.iter().find(|f| f.id == id).ok_or_else(|| {
            AppError::NotFound("That entry no longer exists; rescan to refresh the list".to_owned())
        })?;
        if current.cmd_hash != scanned.cmd_hash || current.toggle != scanned.toggle {
            return Err(AppError::Refused(
                "That entry changed since the last scan, so nothing was modified. Rescan and review it first."
                    .to_owned(),
            ));
        }
        // A switch that governs several entries (all actions of a task) must not have gained,
        // lost or altered any of them since the user reviewed the list: enabling the task would
        // also run an action they never saw.
        if let (Some(group), Some(then)) = (&scanned.group, &then_group) {
            let now = group_fingerprint(now_entries.iter().map(|f| (&f.group, &f.id, &f.cmd_hash)), group);
            if &now != then {
                return Err(AppError::Refused(
                    "The actions of that task changed since the last scan, so nothing was modified. Rescan and review it first."
                        .to_owned(),
                ));
            }
        }

        let before = backend.read_state(&scanned.toggle).map_err(AppError::Os)?;
        if before == desired {
            return Ok((self.record_state(id, desired).unwrap_or_else(|| vec![scanned.entry]), false));
        }
        // Also fails if the existing record is in a format we won't overwrite.
        let previous = backend.describe_previous(&scanned.toggle).map_err(AppError::Refused)?;

        // Journal first. If we can't record the change we don't make it.
        let detail = format!(
            "{} ({}): {} -> {}; {}",
            scanned.entry.name,
            scanned.entry.location,
            state_word(before),
            state_word(desired),
            previous
        );
        let journal_id = {
            let store = lock(&self.store);
            store
                .journal_begin(core_types::unix_now(), if enabled { "startup.enable" } else { "startup.disable" }, id, &detail)
                .map_err(|e| AppError::Internal(format!("could not write the change journal; nothing was changed ({e})")))?
        };

        let outcome = backend
            .apply(&scanned.toggle, enabled, core_types::unix_now())
            .and_then(|()| match backend.read_state(&scanned.toggle) {
                Ok(after) if after == desired => Ok(()),
                Ok(_) => Err("the change did not take effect".to_owned()),
                Err(e) => Err(format!("could not verify the change: {e}")),
            });

        let message = outcome.as_ref().map_or_else(Clone::clone, |()| "done".to_owned());
        let finished = lock(&self.store).journal_finish(journal_id, core_types::unix_now(), outcome.is_ok(), &message).map_err(|e| e.to_string());
        if let Err(e) = finished {
            // The change itself is applied (or failed) regardless; the row stays `pending` and is
            // marked `interrupted` at the next start.
            eprintln!("could not close journal row {journal_id}: {e}");
        }

        match outcome {
            Ok(()) => Ok((self.record_state(id, desired).unwrap_or_else(|| vec![scanned.entry]), true)),
            Err(e) if e == "Requires administrator" => Err(AppError::NotElevated(e)),
            Err(e) => Err(AppError::Os(e)),
        }
    }

    /// Updates the remembered state after a successful change and returns the entry itself first,
    /// then every entry that shares its switch: the other actions of the same task and any entry
    /// with the same (writable) toggle target.
    fn record_state(&self, id: &str, state: StartupState) -> Option<Vec<StartupEntry>> {
        let mut last = lock(&self.last);
        let (group, toggle) = {
            let s = last.iter().find(|s| s.entry.id == id)?;
            (s.group.clone(), s.toggle.clone())
        };
        let shares = |s: &Scanned| {
            s.entry.id == id
                || (group.is_some() && s.group == group)
                || (!matches!(toggle, ToggleTarget::ReadOnly(_)) && s.toggle == toggle)
        };
        for s in last.iter_mut().filter(|s| shares(s)) {
            s.entry.state = state;
        }
        let mut out: Vec<StartupEntry> = last.iter().filter(|s| s.entry.id == id).map(|s| s.entry.clone()).collect();
        out.extend(last.iter().filter(|s| s.entry.id != id && shares(s)).map(|s| s.entry.clone()));
        Some(out)
    }

    /// Read-only: scans as if elevated (so the set is the same either way) WITHOUT touching `last` or the history.
    /// One item per switch: entries that share a group or a toggle target collapse to the lowest id (stable across scans).
    /// Sorted by id.
    pub fn profile_items(&self, ex: &ProfileExclusions) -> Result<Vec<ProfileItem>, AppError> {
        let (scanned, _) = scan::run(true);
        Ok(profile_items_of(&scanned, ex))
    }

    /// Refreshes `last` with a scan, then switches the given profile items. An id that isn't a profile item after the
    /// scan is refused ("Not a profile item") and never toggled. An item already in the requested state is reported ok
    /// without a toggle (no journal row). Every toggle goes through the usual gates and is journaled.
    pub fn profile_set(
        &self,
        ids: &[String],
        enabled: bool,
        elevated: bool,
        ex: &ProfileExclusions,
    ) -> Result<Vec<BulkToggleResult>, AppError> {
        self.scan(elevated)?;
        let other_account = elevated && crate::account::elevated_as_different_account();
        Ok(self.profile_set_with(ids, enabled, elevated, other_account, ex, &RealBackend, &scan::fresh))
    }

    /// `profile_set` on whatever the last scan holds, with the OS access injected for testing.
    #[allow(clippy::too_many_arguments)]
    pub fn profile_set_with(
        &self,
        ids: &[String],
        enabled: bool,
        elevated: bool,
        other_account: bool,
        ex: &ProfileExclusions,
        backend: &dyn ToggleBackend,
        fresh: &dyn Fn() -> Vec<Fresh>,
    ) -> Vec<BulkToggleResult> {
        self.bump();
        let desired = if enabled { StartupState::Enabled } else { StartupState::Disabled };
        // Per id: Err(()) = refuse, Ok(Some(entry)) = already there, Ok(None) = toggle it.
        let verdicts: Vec<Result<Option<StartupEntry>, ()>> = {
            let last = lock(&self.last);
            ids.iter()
                .map(|id| match last.iter().find(|s| s.entry.id == *id) {
                    Some(s) if fits_profile(&s.toggle, ex) && !s.entry.file_missing => {
                        Ok((s.entry.state == desired).then(|| s.entry.clone()))
                    }
                    _ => Err(()),
                })
                .collect()
        };
        let to_toggle: Vec<String> =
            ids.iter().zip(&verdicts).filter(|(_, v)| matches!(v, Ok(None))).map(|(id, _)| id.clone()).collect();
        let mut toggled = if to_toggle.is_empty() {
            Vec::new()
        } else {
            self.set_enabled_many_with(&to_toggle, enabled, elevated, other_account, backend, fresh)
        }
        .into_iter();
        let out = ids
            .iter()
            .zip(verdicts)
            .map(|(id, v)| match v {
                Err(()) => BulkToggleResult { id: id.clone(), ok: false, changed: false, error: Some("Not a profile item".to_owned()), entries: Vec::new() },
                Ok(Some(entry)) => BulkToggleResult { id: id.clone(), ok: true, changed: false, error: None, entries: vec![entry] },
                Ok(None) => toggled.next().unwrap_or_else(|| BulkToggleResult {
                    id: id.clone(),
                    ok: false,
                    changed: false,
                    error: Some("No result".to_owned()),
                    entries: Vec::new(),
                }),
            })
            .collect();
        self.bump();
        out
    }

    /// Scans every startup source, records the result and flags what's new or changed.
    pub fn scan(&self, elevated: bool) -> Result<StartupScan, AppError> {
        self.bump();
        let r = self.scan_inner(elevated, true);
        self.bump();
        r
    }

    /// Same scan and the same flags, but records nothing: `startup_seen` and the baseline keys stay as they are.
    /// For outside agents (MCP).
    pub fn scan_without_recording(&self, elevated: bool) -> Result<StartupScan, AppError> {
        self.bump();
        let r = self.scan_inner(elevated, false);
        self.bump();
        r
    }

    fn scan_inner(&self, elevated: bool, record: bool) -> Result<StartupScan, AppError> {
        let now = core_types::unix_now();
        let (mut scanned, warnings) = scan::run(elevated);

        let observed: Vec<Observed> = scanned
            .iter()
            .map(|s| Observed { id: s.entry.id.clone(), name: s.entry.name.clone(), cmd_hash: s.cmd_hash.clone() })
            .collect();
        let diff = {
            let mut store = lock(&self.store);
            if record { store.record_startup_scan(now, &observed) } else { store.preview_startup_scan(now, &observed) }
                .map_err(internal)?
        };
        let (v2_at, noted_at) = {
            let store = lock(&self.store);
            (baseline_at(&store, V2_BASELINE_KEY, now, record), baseline_at(&store, NOTED_BASELINE_KEY, now, record))
        };
        apply_history(&mut scanned, &diff, now, v2_at, noted_at);
        // The one place entries are produced for `last`, so every later return path (toggle, bulk, undo) carries it.
        {
            let owners = self.owners.read().unwrap_or_else(std::sync::PoisonError::into_inner);
            for s in &mut scanned {
                s.entry.managed_by = owners.lookup(&s.toggle).map(str::to_owned);
            }
        }
        // No lock is held here. Existing reasons win.
        for s in &mut scanned {
            if s.entry.managed_by.is_some()
                && s.entry.toggle_blocked_reason.is_none()
                && let Some(msg) = self.owner_block(&s.toggle)
            {
                s.entry.can_toggle = false;
                s.entry.toggle_blocked_reason = Some(msg);
            }
        }

        let entries = scanned.iter().map(|s| s.entry.clone()).collect();
        *lock(&self.last) = scanned;

        Ok(StartupScan {
            entries,
            scanned_at: now,
            is_baseline: diff.is_baseline,
            removed_since_last: diff.removed,
            elevated,
            warnings,
        })
    }
}

/// The profile items of a scan: one per switch, the lowest id of the entries that share it, sorted by id.
fn profile_items_of(scanned: &[Scanned], ex: &ProfileExclusions) -> Vec<ProfileItem> {
    let mut candidates: Vec<&Scanned> =
        scanned.iter().filter(|s| fits_profile(&s.toggle, ex) && s.entry.can_toggle && !s.entry.file_missing).collect();
    candidates.sort_by(|a, b| a.entry.id.cmp(&b.entry.id));
    let mut kept: Vec<&Scanned> = Vec::new();
    for s in candidates {
        let shares = |k: &&Scanned| (s.group.is_some() && k.group == s.group) || k.toggle == s.toggle;
        if !kept.iter().any(shares) {
            kept.push(s);
        }
    }
    kept.into_iter()
        .map(|s| ProfileItem { id: s.entry.id.clone(), name: s.entry.name.clone(), enabled: s.entry.state == StartupState::Enabled })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::raw::{ApprovedKey, Hive, ToggleTarget};
    use core_types::{Risk, SignatureInfo, SignatureStatus, StartupScope, StartupSource};
    use std::cell::{Cell, RefCell};

    fn target() -> ToggleTarget {
        ToggleTarget::Approved { hive: Hive::User, key: ApprovedKey::Run, value_name: "Thing".into() }
    }

    fn scanned(id: &str, toggle: ToggleTarget, state: StartupState) -> Scanned {
        Scanned {
            cmd_hash: "h1".into(),
            toggle,
            group: None,
            entry: StartupEntry {
                id: id.into(),
                name: "Thing".into(),
                source: StartupSource::Run,
                scope: StartupScope::User,
                location: "HKCU\\Run".into(),
                command: "C:\\thing.exe".into(),
                exe_path: Some("C:\\thing.exe".into()),
                target_path: None,
                state,
                can_toggle: true,
                toggle_blocked_reason: None,
                signature: SignatureInfo::with_status(SignatureStatus::Signed),
                score: 0,
                risk: Risk::Low,
                reasons: Vec::new(),
                is_windows_component: false,
                is_new: false,
                changed: false,
                first_seen: 1,
                note: None,
                dependents: Vec::new(),
                file_missing: false,
                managed_by: None,
            },
        }
    }

    fn service_with(entries: Vec<Scanned>) -> StartupService {
        let service = StartupService::new(Store::open_in_memory().unwrap());
        *service.last.lock().unwrap() = entries;
        service
    }

    fn fresh_of(id: &str, hash: &str, toggle: ToggleTarget) -> impl Fn() -> Vec<Fresh> {
        let (id, hash) = (id.to_owned(), hash.to_owned());
        move || vec![Fresh { id: id.clone(), cmd_hash: hash.clone(), toggle: toggle.clone(), group: None }]
    }

    fn task_toggle() -> ToggleTarget {
        ToggleTarget::Task { path: "\\MyTask".into(), user_owned: false }
    }

    /// A two-action task: `t1` toggles the task, `t2` is its read-only second action.
    fn two_action_task(service: &StartupService) {
        let mut first = scanned("t1", task_toggle(), StartupState::Disabled);
        first.group = Some("\\MyTask".into());
        let mut second = scanned(
            "t2",
            ToggleTarget::ReadOnly("Another action of the same task".into()),
            StartupState::Disabled,
        );
        second.group = Some("\\MyTask".into());
        *service.last.lock().unwrap() = vec![first, second];
    }

    fn task_fresh(entries: &[(&str, &str)]) -> impl Fn() -> Vec<Fresh> {
        let entries: Vec<(String, String)> = entries.iter().map(|(i, h)| ((*i).into(), (*h).into())).collect();
        move || {
            entries
                .iter()
                .map(|(id, hash)| Fresh {
                    id: id.clone(),
                    cmd_hash: hash.clone(),
                    toggle: if id == "t1" { task_toggle() } else { ToggleTarget::ReadOnly("Another action of the same task".into()) },
                    group: Some("\\MyTask".into()),
                })
                .collect()
        }
    }

    #[test]
    fn an_action_added_to_a_task_after_the_scan_blocks_enabling_it() {
        let service = StartupService::new(Store::open_in_memory().unwrap());
        two_action_task(&service);
        let fake = Fake::new(&service, StartupState::Disabled);
        // The first action is unchanged but a third action appeared.
        let err = service
            .set_enabled_with("t1", true, true, false, &fake, &task_fresh(&[("t1", "h1"), ("t2", "h1"), ("t3", "evil")]))
            .unwrap_err();
        assert!(matches!(err, AppError::Refused(m) if m.contains("actions of that task changed")));
        assert!(fake.writes.borrow().is_empty());
        assert!(service.recent_changes(5).unwrap().is_empty());
    }

    #[test]
    fn a_modified_sibling_action_also_blocks() {
        let service = StartupService::new(Store::open_in_memory().unwrap());
        two_action_task(&service);
        let fake = Fake::new(&service, StartupState::Disabled);
        let err = service
            .set_enabled_with("t1", true, true, false, &fake, &task_fresh(&[("t1", "h1"), ("t2", "SWAPPED")]))
            .unwrap_err();
        assert!(matches!(err, AppError::Refused(_)));
        assert!(fake.writes.borrow().is_empty());
    }

    #[test]
    fn toggling_a_task_updates_all_its_remembered_actions() {
        let service = StartupService::new(Store::open_in_memory().unwrap());
        two_action_task(&service);
        let fake = Fake::new(&service, StartupState::Disabled);
        let entry = service
            .set_enabled_with("t1", true, true, false, &fake, &task_fresh(&[("t1", "h1"), ("t2", "h1")]))
            .unwrap();
        assert_eq!(entry[0].state, StartupState::Enabled);
        let last = service.last.lock().unwrap();
        assert!(last.iter().all(|s| s.entry.state == StartupState::Enabled), "siblings follow the task");
    }

    #[test]
    fn creating_the_service_marks_stale_pending_rows_interrupted() {
        let store = Store::open_in_memory().unwrap();
        store.journal_begin(1, "startup.toggle", "x", "died mid-change").unwrap();
        let service = StartupService::new(store);
        assert_eq!(service.recent_changes(5).unwrap()[0].status, "interrupted");
    }

    /// Records what the service did, and whether a pending journal row already existed when
    /// the write happened.
    struct Fake<'a> {
        service: &'a StartupService,
        state: Cell<StartupState>,
        writes: RefCell<Vec<bool>>,
        journal_pending_at_write: Cell<bool>,
        fail_apply: bool,
        ignore_apply: bool,
        previous: Result<String, String>,
    }

    impl<'a> Fake<'a> {
        fn new(service: &'a StartupService, state: StartupState) -> Self {
            Self {
                service,
                state: Cell::new(state),
                writes: RefCell::new(Vec::new()),
                journal_pending_at_write: Cell::new(false),
                fail_apply: false,
                ignore_apply: false,
                previous: Ok("previous=02000000".into()),
            }
        }
    }

    impl ToggleBackend for Fake<'_> {
        fn read_state(&self, _: &ToggleTarget) -> Result<StartupState, String> {
            Ok(self.state.get())
        }
        fn describe_previous(&self, _: &ToggleTarget) -> Result<String, String> {
            self.previous.clone()
        }
        fn apply(&self, _: &ToggleTarget, enabled: bool, _: u64) -> Result<(), String> {
            let rows = self.service.recent_changes(5).unwrap();
            self.journal_pending_at_write.set(rows.first().is_some_and(|r| r.status == "pending"));
            self.writes.borrow_mut().push(enabled);
            if self.fail_apply {
                return Err("access denied".into());
            }
            if !self.ignore_apply {
                self.state.set(if enabled { StartupState::Enabled } else { StartupState::Disabled });
            }
            Ok(())
        }
    }

    #[test]
    fn toggle_journals_before_writing_then_records_success() {
        let service = service_with(vec![scanned("a", target(), StartupState::Enabled)]);
        let fake = Fake::new(&service, StartupState::Enabled);
        let entry = service.set_enabled_with("a", false, false, false, &fake, &fresh_of("a", "h1", target())).unwrap();

        assert_eq!(entry[0].state, StartupState::Disabled);
        assert_eq!(*fake.writes.borrow(), vec![false]);
        assert!(fake.journal_pending_at_write.get(), "the journal row must exist before the write");
        let rows = service.recent_changes(5).unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!((rows[0].status.as_str(), rows[0].kind.as_str()), ("ok", "startup.disable"));
        assert!(rows[0].detail.contains("previous=02000000") && rows[0].detail.contains("enabled -> disabled"));
        assert_eq!(service.last.lock().unwrap()[0].entry.state, StartupState::Disabled, "remembered state updated");
    }

    #[test]
    fn failed_write_is_journaled_as_failed_and_reported() {
        let service = service_with(vec![scanned("a", target(), StartupState::Enabled)]);
        let mut fake = Fake::new(&service, StartupState::Enabled);
        fake.fail_apply = true;
        let err = service.set_enabled_with("a", false, false, false, &fake, &fresh_of("a", "h1", target())).unwrap_err();

        assert!(matches!(err, AppError::Os(m) if m.contains("access denied")));
        assert_eq!(service.recent_changes(5).unwrap()[0].status, "failed");
        assert_eq!(service.last.lock().unwrap()[0].entry.state, StartupState::Enabled, "state not updated");
    }

    #[test]
    fn a_write_that_does_not_take_effect_is_a_failure() {
        let service = service_with(vec![scanned("a", target(), StartupState::Enabled)]);
        let mut fake = Fake::new(&service, StartupState::Enabled);
        fake.ignore_apply = true;
        let err = service.set_enabled_with("a", false, false, false, &fake, &fresh_of("a", "h1", target())).unwrap_err();
        assert!(matches!(err, AppError::Os(m) if m.contains("did not take effect")));
        assert_eq!(service.recent_changes(5).unwrap()[0].status, "failed");
    }

    fn fresh_all(ids: &[&str]) -> impl Fn() -> Vec<Fresh> {
        let ids: Vec<String> = ids.iter().map(|i| (*i).to_owned()).collect();
        move || {
            ids.iter()
                .map(|id| Fresh { id: id.clone(), cmd_hash: "h1".into(), toggle: target(), group: None })
                .collect()
        }
    }

    #[test]
    fn bulk_toggle_reads_the_sources_once_and_one_failure_does_not_stop_the_rest() {
        let ro = ToggleTarget::ReadOnly("nope".into());
        let service = service_with(vec![
            scanned("a", target(), StartupState::Enabled),
            scanned("ro", ro.clone(), StartupState::Enabled),
            scanned("b", target(), StartupState::Enabled),
        ]);
        let fake = Fake::new(&service, StartupState::Enabled);
        let calls = Cell::new(0);
        let snapshot = fresh_all(&["a", "ro", "b"]);
        let counted = || {
            calls.set(calls.get() + 1);
            snapshot()
        };
        let ids: Vec<String> = ["a", "ro", "zzz", "b"].iter().map(|s| (*s).to_owned()).collect();
        let results = service.set_enabled_many_with(&ids, false, false, false, &fake, &counted);

        assert_eq!(calls.get(), 1, "one fresh scan for the whole batch");
        let ok: Vec<_> = results.iter().map(|r| (r.id.as_str(), r.ok)).collect();
        assert_eq!(ok, [("a", true), ("ro", false), ("zzz", false), ("b", true)]);
        assert_eq!(results[1].error.as_deref(), Some("nope"));
        assert!(results[2].error.as_deref().is_some_and(|e| e.contains("isn't in the last scan")));
        assert_eq!(results[0].entries[0].state, StartupState::Disabled);
        let changed: Vec<_> = results.iter().map(|r| r.changed).collect();
        assert_eq!(changed, [true, false, false, false], "\"b\" was already disabled by the time its turn came");
        // The fake has one shared state, so "b" finds it already disabled: a no-op with no journal row.
        assert_eq!(service.recent_changes(10).unwrap().len(), 1, "each real change is journaled");
    }

    #[test]
    fn undo_reverses_only_the_newest_ok_change_of_an_entry() {
        let service = service_with(vec![scanned("a", target(), StartupState::Enabled)]);
        let fake = Fake::new(&service, StartupState::Enabled);
        let fresh = fresh_of("a", "h1", target());
        service.set_enabled_with("a", false, false, false, &fake, &fresh).unwrap();
        let disable_id = service.recent_changes(5).unwrap()[0].id;

        let entries = service.undo_with(disable_id, false, false, &fake, &fresh).unwrap();
        assert_eq!(entries[0].state, StartupState::Enabled);
        let rows = service.recent_changes(5).unwrap();
        assert_eq!((rows[0].kind.as_str(), rows[0].status.as_str()), ("startup.enable", "ok"));

        // The disable is no longer the newest change of that entry.
        let err = service.undo_with(disable_id, false, false, &fake, &fresh).unwrap_err();
        assert!(matches!(err, AppError::Refused(m) if m.contains("later change")));
        // Undoing the undo works and flips it back.
        let entries = service.undo_with(rows[0].id, false, false, &fake, &fresh).unwrap();
        assert_eq!(entries[0].state, StartupState::Disabled);
    }

    #[test]
    fn undo_refuses_failed_unknown_and_foreign_rows() {
        let service = service_with(vec![scanned("a", target(), StartupState::Enabled)]);
        let mut fake = Fake::new(&service, StartupState::Enabled);
        fake.fail_apply = true;
        let fresh = fresh_of("a", "h1", target());
        service.set_enabled_with("a", false, false, false, &fake, &fresh).unwrap_err();
        let failed_id = service.recent_changes(5).unwrap()[0].id;
        let cant = |r: Result<Vec<StartupEntry>, AppError>| matches!(r, Err(AppError::Refused(m)) if m.contains("can't be undone"));
        assert!(cant(service.undo_with(failed_id, false, false, &fake, &fresh)));
        assert!(cant(service.undo_with(9999, false, false, &fake, &fresh)));
        let legacy = lock(&service.store).journal_begin(1, "startup.toggle", "a", "old row").unwrap();
        lock(&service.store).journal_finish(legacy, 2, true, "done").unwrap();
        assert!(cant(service.undo_with(u64::try_from(legacy).unwrap(), false, false, &fake, &fresh)));
    }

    #[test]
    fn reveal_prefers_the_target_and_never_a_missing_file() {
        let mut with_target = scanned("t", target(), StartupState::Enabled);
        with_target.entry.target_path = Some("C:\\real\\target.dll".into());
        let mut missing = scanned("m", target(), StartupState::Enabled);
        missing.entry.file_missing = true;
        let mut bare = scanned("n", target(), StartupState::Enabled);
        bare.entry.exe_path = None;
        let service = service_with(vec![with_target, scanned("e", target(), StartupState::Enabled), missing, bare]);
        assert_eq!(service.reveal_path_of("t").unwrap(), "C:\\real\\target.dll");
        assert_eq!(service.reveal_path_of("e").unwrap(), "C:\\thing.exe");
        for id in ["m", "n", "zzz"] {
            assert!(matches!(service.reveal_path_of(id), Err(AppError::NotFound(_))), "{id}");
        }
    }

    #[test]
    fn already_in_the_requested_state_is_a_no_op_without_journal_noise() {
        let service = service_with(vec![scanned("a", target(), StartupState::Enabled)]);
        let fake = Fake::new(&service, StartupState::Disabled);
        let entry = service.set_enabled_with("a", false, false, false, &fake, &fresh_of("a", "h1", target())).unwrap();
        assert_eq!(entry[0].state, StartupState::Disabled);
        assert!(fake.writes.borrow().is_empty());
        assert!(service.recent_changes(5).unwrap().is_empty());
    }

    #[test]
    fn unknown_ids_are_not_found_and_nothing_is_written() {
        let service = service_with(vec![scanned("a", target(), StartupState::Enabled)]);
        let fake = Fake::new(&service, StartupState::Enabled);
        let err = service.set_enabled_with("zzz", false, false, false, &fake, &fresh_of("zzz", "h1", target())).unwrap_err();
        assert!(matches!(err, AppError::NotFound(_)));
        assert!(fake.writes.borrow().is_empty());
    }

    fn svc_toggle() -> ToggleTarget {
        ToggleTarget::Service { name: "SysMain".into() }
    }

    /// A service that owns "sysmain" and whose "applied" answer the test controls.
    fn owned_service(applied: &std::sync::Arc<std::sync::atomic::AtomicBool>) -> StartupService {
        let service = service_with(vec![
            scanned("svc", svc_toggle(), StartupState::Enabled),
            scanned("free", target(), StartupState::Enabled),
        ]);
        let flag = std::sync::Arc::clone(applied);
        let mut owners = Owners::default();
        owners.services.insert("sysmain".into(), "Turn off SysMain".into());
        owners.applied = Some(std::sync::Arc::new(move |_, key| {
            matches!(key, TargetKey::Service(n) if n == "sysmain") && flag.load(Ordering::SeqCst)
        }));
        service.set_owners(owners);
        service
    }

    fn fresh_owned() -> impl Fn() -> Vec<Fresh> {
        || {
            vec![
                Fresh { id: "svc".into(), cmd_hash: "h1".into(), toggle: svc_toggle(), group: None },
                Fresh { id: "free".into(), cmd_hash: "h1".into(), toggle: target(), group: None },
            ]
        }
    }

    const OWNED_MSG: &str = "Managed by the tweak “Turn off SysMain”, which is applied. Undo it on the Tweaks page to change this here.";

    #[test]
    fn an_entry_owned_by_an_applied_tweak_is_refused_without_a_write_or_journal_row() {
        let applied = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(true));
        let service = owned_service(&applied);
        let fake = Fake::new(&service, StartupState::Enabled);
        let err = service.set_enabled_with("svc", false, true, false, &fake, &fresh_owned()).unwrap_err();
        assert!(matches!(&err, AppError::Refused(m) if m == OWNED_MSG), "{err:?}");
        assert!(fake.writes.borrow().is_empty());
        assert!(service.recent_changes(5).unwrap().is_empty());
    }

    #[test]
    fn bulk_refuses_only_the_owned_item() {
        let applied = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(true));
        let service = owned_service(&applied);
        let fake = Fake::new(&service, StartupState::Enabled);
        let ids = vec!["svc".to_owned(), "free".to_owned()];
        let results = service.set_enabled_many_with(&ids, false, true, false, &fake, &fresh_owned());
        assert!(!results[0].ok);
        assert_eq!(results[0].error.as_deref(), Some(OWNED_MSG));
        assert!(results[1].ok, "{:?}", results[1].error);
        assert_eq!(fake.writes.borrow().len(), 1, "only the unowned item was written");
    }

    #[test]
    fn undo_of_an_owned_item_is_refused_once_the_tweak_is_applied() {
        let applied = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let service = owned_service(&applied);
        let fake = Fake::new(&service, StartupState::Enabled);
        service.set_enabled_with("svc", false, true, false, &fake, &fresh_owned()).unwrap();
        let journal_id = service.recent_changes(5).unwrap()[0].id;
        assert_eq!(fake.writes.borrow().len(), 1);

        applied.store(true, Ordering::SeqCst);
        let err = service.undo_with(journal_id, true, false, &fake, &fresh_owned()).unwrap_err();
        assert!(matches!(&err, AppError::Refused(m) if m == OWNED_MSG), "{err:?}");
        assert_eq!(fake.writes.borrow().len(), 1, "no second write");
        assert_eq!(service.recent_changes(5).unwrap().len(), 1, "no second journal row");
    }

    #[test]
    fn an_owned_entry_whose_tweak_is_not_applied_still_toggles() {
        let applied = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let service = owned_service(&applied);
        let fake = Fake::new(&service, StartupState::Enabled);
        let entry = service.set_enabled_with("svc", false, true, false, &fake, &fresh_owned()).unwrap();
        assert_eq!(entry[0].state, StartupState::Disabled);
        assert_eq!(*fake.writes.borrow(), vec![false]);
    }

    #[test]
    fn owner_block_without_a_check_never_blocks() {
        let service = service_with(Vec::new());
        let mut owners = Owners::default();
        owners.services.insert("sysmain".into(), "X".into());
        service.set_owners(owners);
        assert_eq!(service.owner_block(&svc_toggle()), None);
        assert_eq!(service.owner_block(&target()), None);
    }

    #[test]
    fn an_entry_that_changed_since_the_scan_is_refused() {
        let service = service_with(vec![scanned("a", target(), StartupState::Enabled)]);
        let fake = Fake::new(&service, StartupState::Enabled);
        let err = service.set_enabled_with("a", false, false, false, &fake, &fresh_of("a", "DIFFERENT", target())).unwrap_err();
        assert!(matches!(err, AppError::Refused(m) if m.contains("changed")));
        assert!(fake.writes.borrow().is_empty());
        assert!(service.recent_changes(5).unwrap().is_empty());
    }

    #[test]
    fn an_entry_that_vanished_is_not_found() {
        let service = service_with(vec![scanned("a", target(), StartupState::Enabled)]);
        let fake = Fake::new(&service, StartupState::Enabled);
        let err = service.set_enabled_with("a", false, false, false, &fake, &Vec::new).unwrap_err();
        assert!(matches!(err, AppError::NotFound(_)));
    }

    #[test]
    fn read_only_machine_and_foreign_account_entries_are_refused() {
        let ro = ToggleTarget::ReadOnly("Services can't be toggled".into());
        let machine = ToggleTarget::Approved { hive: Hive::Machine, key: ApprovedKey::Run, value_name: "M".into() };
        let service = service_with(vec![
            scanned("ro", ro.clone(), StartupState::Enabled),
            scanned("m", machine.clone(), StartupState::Enabled),
            scanned("u", target(), StartupState::Enabled),
        ]);
        let fake = Fake::new(&service, StartupState::Enabled);

        let e = service.set_enabled_with("ro", false, true, false, &fake, &fresh_of("ro", "h1", ro)).unwrap_err();
        assert!(matches!(e, AppError::Refused(_)));
        let e = service.set_enabled_with("m", false, false, false, &fake, &fresh_of("m", "h1", machine)).unwrap_err();
        assert!(matches!(e, AppError::NotElevated(_)));
        let e = service.set_enabled_with("u", false, true, true, &fake, &fresh_of("u", "h1", target())).unwrap_err();
        assert!(matches!(e, AppError::Refused(m) if m.contains("different account")));

        assert!(fake.writes.borrow().is_empty());
        assert!(service.recent_changes(5).unwrap().is_empty());
    }

    #[test]
    fn values_we_do_not_understand_are_refused_before_the_journal() {
        let service = service_with(vec![scanned("a", target(), StartupState::Enabled)]);
        let mut fake = Fake::new(&service, StartupState::Enabled);
        fake.previous = Err("unexpected format".into());
        let err = service.set_enabled_with("a", false, false, false, &fake, &fresh_of("a", "h1", target())).unwrap_err();
        assert!(matches!(err, AppError::Refused(m) if m.contains("unexpected format")));
        assert!(fake.writes.borrow().is_empty());
        assert!(service.recent_changes(5).unwrap().is_empty());
    }

    #[test]
    fn first_scan_is_baseline_second_flags_nothing_new() {
        let service = StartupService::new(Store::open_in_memory().unwrap());
        let first = service.scan(false).unwrap();
        assert!(first.is_baseline);
        assert!(first.entries.iter().all(|e| !e.is_new && !e.changed));
        assert!(first.entries.iter().all(|e| e.first_seen > 0));

        let second = service.scan(false).unwrap();
        assert!(!second.is_baseline);
        assert_eq!(second.removed_since_last, 0);
        assert!(second.entries.iter().all(|e| !e.is_new && !e.changed), "nothing changed between back-to-back scans");
        assert_eq!(first.entries.len(), second.entries.len());
    }

    #[test]
    fn scanning_without_recording_leaves_the_history_alone() {
        let service = StartupService::new(Store::open_in_memory().unwrap());
        let a = service.scan_without_recording(false).unwrap();
        let b = service.scan_without_recording(false).unwrap();
        assert!(a.is_baseline && b.is_baseline, "nothing was recorded, so it is still the first scan");
        {
            let store = lock(&service.store);
            assert_eq!(store.meta_get(V2_BASELINE_KEY).unwrap(), None);
            assert_eq!(store.meta_get(NOTED_BASELINE_KEY).unwrap(), None);
        }
        assert_eq!(lock(&service.last).len(), b.entries.len(), "ids must still resolve for a toggle");

        let recorded = service.scan(false).unwrap();
        assert!(recorded.is_baseline);
        let after = service.scan_without_recording(false).unwrap();
        assert!(!after.is_baseline);
        let ids = |s: &StartupScan| {
            let mut v: Vec<_> = s.entries.iter().map(|e| e.id.clone()).collect();
            v.sort();
            v
        };
        assert_eq!(ids(&recorded), ids(&after));
    }

    #[test]
    fn ids_are_stable_between_scans() {
        let service = StartupService::new(Store::open_in_memory().unwrap());
        let a = service.scan(false).unwrap();
        let b = service.scan(false).unwrap();
        let ids = |s: &StartupScan| {
            let mut v: Vec<_> = s.entries.iter().map(|e| e.id.clone()).collect();
            v.sort();
            v
        };
        assert_eq!(ids(&a), ids(&b));
    }

    fn history_entry(source: StartupSource, note: Option<&str>) -> Scanned {
        let mut s = scanned("v2", ToggleTarget::ReadOnly("x".into()), StartupState::Enabled);
        s.entry.source = source;
        s.entry.note = note.map(str::to_owned);
        s
    }

    /// Records one scan of `ids` at `now` and applies the history the way `scan()` does.
    fn replay(store: &mut Store, now: u64, ids: &[&str], mut entries: Vec<Scanned>) -> Vec<Scanned> {
        let observed: Vec<Observed> =
            ids.iter().map(|i| Observed { id: (*i).into(), name: (*i).into(), cmd_hash: "h".into() }).collect();
        let diff = store.record_startup_scan(now, &observed).unwrap();
        let v2_at = baseline_at(store, V2_BASELINE_KEY, now, true);
        let noted_at = baseline_at(store, NOTED_BASELINE_KEY, now, true);
        for (e, id) in entries.iter_mut().zip(ids) {
            e.entry.id = (*id).into();
        }
        apply_history(&mut entries, &diff, now, v2_at, noted_at);
        entries
    }

    #[test]
    fn v2_sources_are_silent_on_the_first_scan_after_upgrading_but_flag_later_arrivals() {
        let mut store = Store::open_in_memory().unwrap();
        let t0 = 1_000_000;
        // An old install: a baseline exists from before the v2 sources, with one classic entry.
        replay(&mut store, t0, &["old"], vec![scanned("old", target(), StartupState::Enabled)]);
        assert_eq!(store.meta_get(V2_BASELINE_KEY).unwrap().as_deref(), Some(t0.to_string().as_str()), "set on the first v2-aware scan");
        assert_eq!(store.meta_get(NOTED_BASELINE_KEY).unwrap().as_deref(), Some(t0.to_string().as_str()), "noted baseline set on the first scan");

        // First scan after upgrading: a packaged app, a noted task and an unnoted task all appear.
        let t1 = t0 + 100;
        let mut store2 = Store::open_in_memory().unwrap();
        store2.record_startup_scan(t0, &[Observed { id: "old".into(), name: "old".into(), cmd_hash: "h".into() }]).unwrap();
        let first = replay(
            &mut store2,
            t1,
            &["pkg", "noted", "plain"],
            vec![
                history_entry(StartupSource::PackagedApp, None),
                history_entry(StartupSource::ScheduledTask, Some("Telemetry")),
                history_entry(StartupSource::ScheduledTask, None),
            ],
        );
        assert!(!first[0].entry.is_new, "v2 source silent");
        assert!(!first[1].entry.is_new, "noted task silent");
        assert!(first[2].entry.is_new, "a plain new task still flags: it isn't v2-introduced");

        // A later scan finds another v2 entry: that one is genuinely new.
        let later = replay(&mut store2, t1 + 100, &["pkg", "pkg2"], vec![
            history_entry(StartupSource::PackagedApp, None),
            history_entry(StartupSource::PackagedApp, None),
        ]);
        assert!(!later[0].entry.is_new);
        assert!(later[1].entry.is_new, "first seen after the v2 baseline");
    }

    /// A store with "old" as the baseline and a noted task first seen at `t0 + 100`, with the given baselines.
    fn noted_store(v2: u64, noted: u64) -> Store {
        let mut store = Store::open_in_memory().unwrap();
        let t0 = 1_000_000;
        let obs = |ids: &[&str]| -> Vec<Observed> {
            ids.iter().map(|i| Observed { id: (*i).into(), name: (*i).into(), cmd_hash: "h".into() }).collect()
        };
        store.record_startup_scan(t0, &obs(&["old"])).unwrap();
        store.record_startup_scan(t0 + 100, &obs(&["old", "noted"])).unwrap();
        store.meta_set(V2_BASELINE_KEY, &v2.to_string()).unwrap();
        store.meta_set(NOTED_BASELINE_KEY, &noted.to_string()).unwrap();
        store
    }

    #[test]
    fn a_noted_task_first_seen_at_or_before_the_noted_baseline_is_not_new() {
        let mut store = noted_store(1_000_000, 1_000_200);
        let out = replay(&mut store, 1_000_300, &["noted"], vec![history_entry(StartupSource::ScheduledTask, Some("Telemetry"))]);
        assert!(!out[0].entry.is_new, "listed only because the allowlist widened");
    }

    #[test]
    fn a_noted_task_first_seen_after_the_noted_baseline_is_new() {
        let mut store = noted_store(1_000_000, 1_000_050);
        let out = replay(&mut store, 1_000_300, &["noted"], vec![history_entry(StartupSource::ScheduledTask, Some("Telemetry"))]);
        assert!(out[0].entry.is_new, "genuinely new after the noted baseline");
    }

    #[test]
    fn a_toggle_returns_the_entry_and_everything_sharing_its_target() {
        let shared = ToggleTarget::Service { name: "Svc".into() };
        let mut a = scanned("a", shared.clone(), StartupState::Enabled);
        a.entry.name = "A".into();
        let b = scanned("b", shared.clone(), StartupState::Enabled);
        let unrelated = scanned("c", ToggleTarget::ReadOnly("nope".into()), StartupState::Enabled);
        let other_ro = scanned("d", ToggleTarget::ReadOnly("nope".into()), StartupState::Enabled);
        let service = service_with(vec![a, b, unrelated, other_ro]);
        let fake = Fake::new(&service, StartupState::Enabled);
        let changed = service.set_enabled_with("a", false, true, false, &fake, &fresh_of("a", "h1", shared)).unwrap();
        let ids: Vec<_> = changed.iter().map(|e| e.id.as_str()).collect();
        assert_eq!(ids, vec!["a", "b"], "read-only entries never share a target");
        assert!(changed.iter().all(|e| e.state == StartupState::Disabled));
        let last = service.last.lock().unwrap();
        assert_eq!(last[2].entry.state, StartupState::Enabled);
        assert_eq!(last[3].entry.state, StartupState::Enabled);
    }

    #[test]
    fn a_read_only_microsoft_service_is_refused_and_journals_nothing() {
        let ro = ToggleTarget::ReadOnly("Windows service the system relies on, so it's left alone".into());
        let service = service_with(vec![scanned("svc", ro.clone(), StartupState::Enabled)]);
        let fake = Fake::new(&service, StartupState::Enabled);
        let err = service.set_enabled_with("svc", false, true, false, &fake, &fresh_of("svc", "h1", ro)).unwrap_err();
        assert!(matches!(err, AppError::Refused(m) if m.contains("relies on")));
        assert!(fake.writes.borrow().is_empty());
        assert!(service.recent_changes(5).unwrap().is_empty());
    }

    #[test]
    fn journal_kind_follows_the_requested_state() {
        let service = service_with(vec![scanned("a", target(), StartupState::Disabled)]);
        let fake = Fake::new(&service, StartupState::Disabled);
        service.set_enabled_with("a", true, false, false, &fake, &fresh_of("a", "h1", target())).unwrap();
        assert_eq!(service.recent_changes(5).unwrap()[0].kind, "startup.enable");
    }

    // ---- profile_items / profile_set ----

    fn none() -> ProfileExclusions<'static> {
        ProfileExclusions { services: &[], task_paths: &[] }
    }

    fn svc_entry(id: &str, name: &str, state: StartupState) -> Scanned {
        let mut s = scanned(id, ToggleTarget::Service { name: name.into() }, state);
        s.entry.name = name.into();
        s.entry.source = StartupSource::Service;
        s
    }

    fn task_entry(id: &str, path: &str, state: StartupState) -> Scanned {
        let mut s = scanned(id, ToggleTarget::Task { path: path.into(), user_owned: false }, state);
        s.group = Some(path.into());
        s
    }

    /// One state per toggle target, so several items can be switched independently.
    struct MultiFake {
        states: RefCell<Vec<(ToggleTarget, StartupState)>>,
        writes: RefCell<Vec<(ToggleTarget, bool)>>,
    }

    impl MultiFake {
        fn new(entries: &[Scanned]) -> Self {
            Self {
                states: RefCell::new(entries.iter().map(|s| (s.toggle.clone(), s.entry.state)).collect()),
                writes: RefCell::new(Vec::new()),
            }
        }
    }

    impl ToggleBackend for MultiFake {
        fn read_state(&self, t: &ToggleTarget) -> Result<StartupState, String> {
            self.states.borrow().iter().find(|(k, _)| k == t).map(|(_, s)| *s).ok_or_else(|| "unknown target".to_owned())
        }
        fn describe_previous(&self, _: &ToggleTarget) -> Result<String, String> {
            Ok("previous=x".into())
        }
        fn apply(&self, t: &ToggleTarget, enabled: bool, _: u64) -> Result<(), String> {
            self.writes.borrow_mut().push((t.clone(), enabled));
            if let Some((_, s)) = self.states.borrow_mut().iter_mut().find(|(k, _)| k == t) {
                *s = if enabled { StartupState::Enabled } else { StartupState::Disabled };
            }
            Ok(())
        }
    }

    fn profile_fresh(entries: &[Scanned]) -> impl Fn() -> Vec<Fresh> {
        let list: Vec<Fresh> = entries
            .iter()
            .map(|s| Fresh { id: s.entry.id.clone(), cmd_hash: s.cmd_hash.clone(), toggle: s.toggle.clone(), group: s.group.clone() })
            .collect();
        move || list.clone()
    }

    const MAPS: &str = r"\Microsoft\Windows\Maps\MapsUpdateTask";

    #[test]
    fn profile_items_keep_only_fitting_toggleable_present_entries_sorted_by_id() {
        let mut missing = svc_entry("0000000000000005", "MapsBroker", StartupState::Enabled);
        missing.entry.file_missing = true;
        let mut blocked = svc_entry("0000000000000006", "Fax", StartupState::Enabled);
        blocked.entry.can_toggle = false;
        let entries = vec![
            svc_entry("0000000000000009", "DiagTrack", StartupState::Enabled),
            svc_entry("0000000000000001", "Spooler", StartupState::Enabled),
            svc_entry("0000000000000002", "wuauserv", StartupState::Enabled),
            scanned("0000000000000003", target(), StartupState::Enabled),
            task_entry("0000000000000004", MAPS, StartupState::Disabled),
            missing,
            blocked,
        ];
        let items = profile_items_of(&entries, &none());
        let ids: Vec<&str> = items.iter().map(|i| i.id.as_str()).collect();
        assert_eq!(ids, ["0000000000000004", "0000000000000009"]);
        assert!(!items[0].enabled && items[1].enabled);
    }

    #[test]
    fn profile_items_respect_exclusions_and_collapse_a_shared_switch() {
        let entries = vec![
            task_entry("0000000000000007", MAPS, StartupState::Enabled),
            task_entry("0000000000000002", MAPS, StartupState::Enabled),
            svc_entry("0000000000000010", "SysMain", StartupState::Enabled),
        ];
        let items = profile_items_of(&entries, &none());
        assert_eq!(items.iter().map(|i| i.id.as_str()).collect::<Vec<_>>(), ["0000000000000002", "0000000000000010"]);
        let (services, task_paths) = (vec!["sysmain".to_owned()], vec![MAPS.to_lowercase()]);
        let ex = ProfileExclusions { services: &services, task_paths: &task_paths };
        assert!(profile_items_of(&entries, &ex).is_empty());
    }

    #[test]
    fn generation_moves_on_every_attempted_toggle() {
        let entries = vec![scanned("0000000000000003", target(), StartupState::Enabled)];
        let service = service_with(entries.clone());
        let fake = MultiFake::new(&entries);
        let g0 = service.generation();
        let ids = vec!["ffffffffffffffff".to_owned()];
        service.profile_set_with(&ids, false, true, false, &none(), &fake, &profile_fresh(&entries));
        let g1 = service.generation();
        assert!(g1 > g0, "even a refused attempt");
        let _ = service.set_enabled_with("nope", false, true, false, &fake, &profile_fresh(&entries));
        assert!(service.generation() > g1);
        let g2 = service.generation();
        let _ = service.undo_with(999, true, false, &fake, &profile_fresh(&entries));
        assert!(service.generation() > g2);
    }

    #[test]
    fn profile_set_refuses_non_profile_ids_untouched() {
        let entries = vec![
            scanned("0000000000000003", target(), StartupState::Enabled),
            svc_entry("0000000000000002", "wuauserv", StartupState::Enabled),
            svc_entry("0000000000000001", "Spooler", StartupState::Enabled),
        ];
        let service = service_with(entries.clone());
        let fake = MultiFake::new(&entries);
        let ids: Vec<String> = ["0000000000000003", "0000000000000002", "0000000000000001", "ffffffffffffffff"].map(String::from).to_vec();
        let results = service.profile_set_with(&ids, false, true, false, &none(), &fake, &profile_fresh(&entries));
        assert_eq!(results.len(), 4);
        for r in &results {
            assert!(!r.ok, "{}", r.id);
            assert_eq!(r.error.as_deref(), Some("Not a profile item"));
        }
        assert!(fake.writes.borrow().is_empty());
        assert!(service.recent_changes(5).unwrap().is_empty());
    }

    #[test]
    fn profile_set_toggles_fitting_items_journaled_and_skips_ones_already_there() {
        let entries = vec![
            svc_entry("0000000000000001", "DiagTrack", StartupState::Enabled),
            svc_entry("0000000000000002", "MapsBroker", StartupState::Disabled),
            svc_entry("0000000000000003", "Fax", StartupState::Enabled),
        ];
        let service = service_with(entries.clone());
        let fake = MultiFake::new(&entries);
        let ids: Vec<String> = ["0000000000000001", "0000000000000002", "0000000000000003"].map(String::from).to_vec();
        let results = service.profile_set_with(&ids, false, true, false, &none(), &fake, &profile_fresh(&entries));
        assert!(results.iter().all(|r| r.ok), "{results:?}");
        assert_eq!(
            results.iter().map(|r| r.id.as_str()).collect::<Vec<_>>(),
            ["0000000000000001", "0000000000000002", "0000000000000003"]
        );
        assert_eq!(fake.writes.borrow().len(), 2, "the already-disabled item is not toggled");
        let rows = service.recent_changes(10).unwrap();
        assert_eq!(rows.len(), 2);
        assert!(rows.iter().all(|r| r.kind == "startup.disable" && r.status == "ok"));
        assert!(service.last.lock().unwrap().iter().all(|s| s.entry.state == StartupState::Disabled));
    }

    #[test]
    fn profile_set_never_bypasses_the_elevation_gate() {
        let entries = vec![svc_entry("0000000000000001", "DiagTrack", StartupState::Enabled)];
        let service = service_with(entries.clone());
        let fake = MultiFake::new(&entries);
        let ids = vec!["0000000000000001".to_owned()];
        let results = service.profile_set_with(&ids, false, false, false, &none(), &fake, &profile_fresh(&entries));
        assert!(!results[0].ok);
        assert!(fake.writes.borrow().is_empty());
    }
}
