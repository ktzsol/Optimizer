//! Plans and runs cleanups. A plan is a consent record (which categories, what the user was
//! shown), not a file list: the run re-resolves every root, re-checks every rule, and walks the
//! disk again. The UI only ever names category ids and plan ids.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use core_types::lock;
use core_types::{
    AppError, CleanupCategoryInfo, CleanupCategoryResult, CleanupPlan, CleanupPreviewItem, CleanupProgress,
    CleanupState, JournalEntry,
};
use store::SharedStore;

use super::catalog::{self, Category, Env, Source};
use super::exec::{self, Mode, RootError, Settings, Tally};
use super::recycle::{Bin, ShellBin};
use super::volcache::{SystemVolumeCaches, VolumeCaches};

const PLAN_TTL_SECS: u64 = 600;
const MAX_PLANS: usize = 8;
/// A run may delete up to the preview plus a quarter and this slack before it stops itself.
const CAP_SLACK_BYTES: u64 = 64 << 20;

/// What the caller knows about the process; the service never asks the OS itself.
#[derive(Debug, Clone, Copy)]
pub struct CleanupContext {
    pub elevated: bool,
    /// Running as a different administrator than the signed-in user (per-user folders are the
    /// administrator's, not the user's).
    pub other_account: bool,
}

type EnvFn = dyn Fn() -> Result<Env, String> + Send + Sync;

struct PlanRecord {
    items: Vec<CleanupPreviewItem>,
    expires_at: u64,
}

struct Inner {
    store: SharedStore,
    env: Box<EnvFn>,
    cats: &'static [Category],
    bin: Arc<dyn Bin>,
    vols: Arc<dyn VolumeCaches>,
    plans: Mutex<HashMap<String, PlanRecord>>,
    next_plan: AtomicU64,
    running: AtomicBool,
    cancel: AtomicBool,
    live_files: AtomicU64,
    live_bytes: AtomicU64,
    progress: Mutex<CleanupProgress>,
}

#[derive(Clone)]
pub struct CleanupService {
    inner: Arc<Inner>,
}

fn idle() -> CleanupProgress {
    CleanupProgress {
        state: CleanupState::Idle,
        plan_id: None,
        current: None,
        files_deleted: 0,
        bytes_freed: 0,
        results: Vec::new(),
        error: None,
    }
}

fn internal(e: impl std::fmt::Display) -> AppError {
    AppError::Internal(e.to_string())
}

/// Why `cat` can't be cleaned right now, if it can't.
fn unavailable(cat: &Category, ctx: CleanupContext, env: &Result<Env, String>) -> Option<String> {
    if cat.needs_admin && !ctx.elevated {
        return Some("Needs administrator rights".to_owned());
    }
    let env = match env {
        Ok(env) => env,
        Err(e) => return Some(format!("Folders could not be located: {e}")),
    };
    if cat.per_user {
        if ctx.other_account {
            return Some(
                "The app runs as a different administrator than the signed-in user, so your own folders are out of reach"
                    .to_owned(),
            );
        }
        if env.redirected {
            return Some("Your profile folders are redirected, so they are left alone".to_owned());
        }
    }
    cat.precondition.and_then(|check| check(env))
}

impl CleanupService {
    pub fn new(store: SharedStore) -> Self {
        Self::with_parts(
            store,
            Box::new(Env::from_system),
            catalog::categories(),
            Arc::new(ShellBin),
            Arc::new(SystemVolumeCaches),
        )
    }

    pub(crate) fn with_parts(
        store: SharedStore,
        env: Box<EnvFn>,
        cats: &'static [Category],
        bin: Arc<dyn Bin>,
        vols: Arc<dyn VolumeCaches>,
    ) -> Self {
        Self {
            inner: Arc::new(Inner {
                store,
                env,
                cats,
                bin,
                vols,
                plans: Mutex::new(HashMap::new()),
                next_plan: AtomicU64::new(1),
                running: AtomicBool::new(false),
                cancel: AtomicBool::new(false),
                live_files: AtomicU64::new(0),
                live_bytes: AtomicU64::new(0),
                progress: Mutex::new(idle()),
            }),
        }
    }

    pub fn categories(&self, ctx: CleanupContext) -> Vec<CleanupCategoryInfo> {
        let env = (self.inner.env)();
        self.inner
            .cats
            .iter()
            .map(|c| {
                let reason = unavailable(c, ctx, &env);
                CleanupCategoryInfo {
                    id: c.id.to_owned(),
                    name: c.name.to_owned(),
                    description: c.description.to_owned(),
                    needs_admin: c.needs_admin,
                    available: reason.is_none(),
                    unavailable_reason: reason,
                    reports_files: !matches!(c.source, Source::Handler(_)),
                }
            })
            .collect()
    }

    fn cat(&self, id: &str) -> Result<&'static Category, AppError> {
        self.inner.cats.iter().find(|c| c.id == id).ok_or_else(|| AppError::NotFound(format!("no cleanup category {id}")))
    }

    /// Dry run: measures what the chosen categories would remove right now. Changes nothing.
    pub fn analyze(&self, ids: &[String], ctx: CleanupContext) -> Result<CleanupPlan, AppError> {
        if ids.is_empty() {
            return Err(AppError::Refused("Choose at least one category".to_owned()));
        }
        let mut cats: Vec<&'static Category> = Vec::new();
        for id in ids {
            let cat = self.cat(id)?;
            if !cats.iter().any(|c| c.id == cat.id) {
                cats.push(cat);
            }
        }

        let env = (self.inner.env)();
        let never = AtomicBool::new(false);
        let items: Vec<CleanupPreviewItem> = cats.iter().map(|c| self.preview(c, ctx, &env, &never)).collect();

        let plan_id = format!("{:016x}{:08x}", core_types::unix_now(), self.inner.next_plan.fetch_add(1, Ordering::Relaxed));
        let expires_at = core_types::unix_now() + PLAN_TTL_SECS;
        let plan = CleanupPlan {
            plan_id: plan_id.clone(),
            total_bytes: items.iter().map(|i| i.bytes).sum(),
            total_files: items.iter().map(|i| i.files).sum(),
            items: items.clone(),
            expires_at,
        };
        let mut plans = lock(&self.inner.plans);
        let now = core_types::unix_now();
        plans.retain(|_, p| p.expires_at > now);
        while plans.len() >= MAX_PLANS {
            let Some(oldest) = plans.iter().min_by_key(|(_, p)| p.expires_at).map(|(k, _)| k.clone()) else { break };
            plans.remove(&oldest);
        }
        plans.insert(plan_id, PlanRecord { items, expires_at });
        Ok(plan)
    }

    fn preview(
        &self,
        cat: &'static Category,
        ctx: CleanupContext,
        env: &Result<Env, String>,
        cancel: &AtomicBool,
    ) -> CleanupPreviewItem {
        let blocked = |reason: String| CleanupPreviewItem {
            id: cat.id.to_owned(),
            files: 0,
            bytes: 0,
            young_bytes: 0,
            blocked_reason: Some(reason),
            warning: None,
        };
        if let Some(reason) = unavailable(cat, ctx, env) {
            return blocked(reason);
        }
        let Ok(env) = env else { return blocked("Folders could not be located".to_owned()) };
        match cat.source {
            Source::RecycleBin => match self.inner.bin.query() {
                Ok(info) => CleanupPreviewItem {
                    id: cat.id.to_owned(),
                    files: info.items,
                    bytes: info.bytes,
                    young_bytes: 0,
                    blocked_reason: None,
                    warning: None,
                },
                Err(e) => blocked(format!("The Recycle Bin could not be read: {e}")),
            },
            Source::Handler(spec) => match self.inner.vols.space_used(spec, env, cancel) {
                Ok(bytes) => CleanupPreviewItem {
                    id: cat.id.to_owned(),
                    files: 0,
                    bytes,
                    young_bytes: 0,
                    blocked_reason: None,
                    warning: None,
                },
                Err(e) => blocked(format!("Windows could not measure it: {e}")),
            },
            Source::Dirs(roots) => {
                let guard = match env.guard() {
                    Ok(g) => g,
                    Err(e) => return blocked(format!("Safety rules could not be set up: {e}")),
                };
                let mut tally = Tally::default();
                let mut refused: Option<String> = None;
                let settings = Settings {
                    mode: Mode::Count,
                    now_ticks: exec::now_ticks(),
                    min_age_secs: cat.min_age_secs,
                    cancel,
                    byte_cap: None,
                    on_delete: &|_| {},
                };
                for root in roots(env) {
                    let path = root.to_string_lossy().into_owned();
                    if let Err(denied) = guard.check_root(&path) {
                        refused.get_or_insert(format!("{path} is {denied}"));
                        continue;
                    }
                    match exec::clean_root(&path, &settings, &mut tally) {
                        Ok(_) | Err(RootError::Missing) => {}
                        Err(RootError::Refused(why)) => {
                            refused.get_or_insert(why);
                        }
                    }
                }
                CleanupPreviewItem {
                    id: cat.id.to_owned(),
                    files: tally.files,
                    bytes: tally.bytes,
                    young_bytes: tally.young_bytes,
                    blocked_reason: if tally.files == 0 { refused.clone() } else { None },
                    warning: if tally.files == 0 { None } else { refused },
                }
            }
        }
    }

    /// Starts the run for a plan from [`analyze`](Self::analyze). The plan is consumed.
    pub fn run(&self, plan_id: &str, ctx: CleanupContext) -> Result<(), AppError> {
        if self.inner.running.compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire).is_err() {
            return Err(AppError::Refused("A cleanup is already running".to_owned()));
        }
        let started = self.start(plan_id, ctx);
        if started.is_err() {
            self.inner.running.store(false, Ordering::Release);
        }
        started
    }

    fn start(&self, plan_id: &str, ctx: CleanupContext) -> Result<(), AppError> {
        let plan = lock(&self.inner.plans)
            .remove(plan_id)
            .ok_or_else(|| AppError::NotFound("That plan has expired or was already used; analyze again".to_owned()))?;
        if plan.expires_at <= core_types::unix_now() {
            return Err(AppError::Refused("That plan has expired; analyze again".to_owned()));
        }
        let items: Vec<CleanupPreviewItem> = plan.items.into_iter().filter(|i| i.blocked_reason.is_none()).collect();
        if items.is_empty() {
            return Err(AppError::Refused("Nothing in this plan can be cleaned".to_owned()));
        }

        // The run row is written before anything is deleted; if it can't be, nothing happens.
        let detail = items
            .iter()
            .map(|i| format!("{}: {} files, {} bytes", i.id, i.files, i.bytes))
            .collect::<Vec<_>>()
            .join("; ");
        let run_row = self
            .inner
            .store
            .lock()
            .map_err(internal)?
            .journal_begin(core_types::unix_now(), "cleanup.run", plan_id, &detail)
            .map_err(|e| AppError::Internal(format!("could not record the cleanup, so nothing was deleted: {e}")))?;

        self.inner.cancel.store(false, Ordering::Relaxed);
        self.inner.live_files.store(0, Ordering::Relaxed);
        self.inner.live_bytes.store(0, Ordering::Relaxed);
        *lock(&self.inner.progress) = CleanupProgress {
            state: CleanupState::Running,
            plan_id: Some(plan_id.to_owned()),
            ..idle()
        };

        let inner = Arc::clone(&self.inner);
        let spawned = std::thread::Builder::new()
            .name("cleanup".to_owned())
            .spawn(move || {
                let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| execute(&inner, &items, ctx, run_row)));
                if outcome.is_err() {
                    let mut p = lock(&inner.progress);
                    p.state = CleanupState::Failed;
                    p.error = Some("The cleanup stopped unexpectedly".to_owned());
                    p.current = None;
                    if let Ok(store) = inner.store.lock() {
                        let _ = store.journal_finish(run_row, core_types::unix_now(), false, "the cleanup stopped unexpectedly");
                    }
                }
                inner.running.store(false, Ordering::Release);
            });
        if let Err(e) = spawned {
            // Nothing ran: put the UI back to idle and close the history row as failed.
            *lock(&self.inner.progress) = idle();
            if let Ok(store) = self.inner.store.lock() {
                let _ = store.journal_finish(run_row, core_types::unix_now(), false, "the cleanup thread could not start");
            }
            return Err(AppError::Internal(format!("couldn't start the cleanup thread: {e}")));
        }
        Ok(())
    }

    pub fn status(&self) -> CleanupProgress {
        let mut p = lock(&self.inner.progress).clone();
        if p.state == CleanupState::Running {
            p.files_deleted = self.inner.live_files.load(Ordering::Relaxed);
            p.bytes_freed = self.inner.live_bytes.load(Ordering::Relaxed);
        }
        p
    }

    pub fn cancel(&self) {
        self.inner.cancel.store(true, Ordering::Relaxed);
    }

    /// Most recent cleanup history, newest first.
    pub fn recent(&self, limit: u32) -> Result<Vec<JournalEntry>, AppError> {
        let rows = self.inner.store.lock().map_err(internal)?.journal_recent("cleanup.", limit).map_err(internal)?;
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

fn summary(r: &CleanupCategoryResult) -> String {
    format!(
        "{} files, {} bytes freed; skipped: {} in use, {} denied, {} too new, {} special, {} other{}",
        r.files_deleted,
        r.bytes_freed,
        r.skipped_in_use,
        r.skipped_denied,
        r.skipped_young,
        r.skipped_special,
        r.skipped_other,
        r.stopped.as_ref().map(|s| format!("; stopped: {s}")).unwrap_or_default()
    )
}

fn execute(inner: &Inner, items: &[CleanupPreviewItem], ctx: CleanupContext, run_row: i64) {
    // Everything is re-resolved here; nothing from planning time is trusted except consent.
    let env = (inner.env)();
    let mut results: Vec<CleanupCategoryResult> = Vec::new();
    let mut cancelled = false;

    for item in items {
        if inner.cancel.load(Ordering::Relaxed) {
            cancelled = true;
            break;
        }
        lock(&inner.progress).current = Some(item.id.clone());
        let result = match inner.cats.iter().find(|c| c.id == item.id) {
            Some(cat) => run_category(inner, cat, item, ctx, &env),
            None => CleanupCategoryResult {
                id: item.id.clone(),
                stopped: Some("unknown category".to_owned()),
                ..CleanupCategoryResult::default()
            },
        };
        {
            let mut p = lock(&inner.progress);
            p.results.push(result.clone());
        }
        results.push(result);
    }

    let freed: u64 = results.iter().map(|r| r.bytes_freed).sum();
    let files: u64 = results.iter().map(|r| r.files_deleted).sum();
    cancelled |= inner.cancel.load(Ordering::Relaxed);
    {
        let mut p = lock(&inner.progress);
        p.state = if cancelled { CleanupState::Cancelled } else { CleanupState::Done };
        p.current = None;
        p.files_deleted = files;
        p.bytes_freed = freed;
    }
    if let Ok(store) = inner.store.lock() {
        let stopped_early = results.iter().filter(|r| r.stopped.is_some()).count();
        let mut message = format!("{files} files, {freed} bytes freed");
        if cancelled {
            message.push_str("; cancelled");
        }
        if stopped_early > 0 {
            message.push_str(&format!("; {stopped_early} categories stopped early"));
        }
        let _ = store.journal_finish(run_row, core_types::unix_now(), stopped_early == 0 && !cancelled, &message);
    }
}

fn run_category(
    inner: &Inner,
    cat: &'static Category,
    preview: &CleanupPreviewItem,
    ctx: CleanupContext,
    env: &Result<Env, String>,
) -> CleanupCategoryResult {
    let stopped = |why: String| CleanupCategoryResult {
        id: cat.id.to_owned(),
        stopped: Some(why),
        ..CleanupCategoryResult::default()
    };
    if let Some(why) = unavailable(cat, ctx, env) {
        return stopped(why);
    }
    let Ok(env) = env else { return stopped("Folders could not be located".to_owned()) };

    let detail = format!("previewed {} files, {} bytes", preview.files, preview.bytes);
    let row = match inner.store.lock().map(|s| s.journal_begin(core_types::unix_now(), "cleanup.category", cat.id, &detail)) {
        Ok(Ok(id)) => id,
        _ => return stopped("could not record this step, so it was skipped".to_owned()),
    };

    let mut result = CleanupCategoryResult { id: cat.id.to_owned(), ..CleanupCategoryResult::default() };
    match cat.source {
        Source::RecycleBin => {
            // Report what was really in the bin when it was emptied.
            // The bin can't be emptied partially, so refuse if it now holds clearly more than the
            // user was shown (something was deleted since the preview) or can't be read.
            match inner.bin.query() {
                Err(e) => result.stopped = Some(format!("the Recycle Bin could not be read: {e}")),
                Ok(now) if now.bytes > preview.bytes.saturating_mul(5) / 4 + CAP_SLACK_BYTES => {
                    result.stopped =
                        Some("the Recycle Bin holds more than when you analyzed it; analyze again".to_owned());
                }
                Ok(now) => match inner.bin.empty() {
                    Ok(()) => {
                        result.files_deleted = now.items;
                        result.bytes_freed = now.bytes;
                        inner.live_files.fetch_add(now.items, Ordering::Relaxed);
                        inner.live_bytes.fetch_add(now.bytes, Ordering::Relaxed);
                    }
                    Err(e) => result.stopped = Some(e),
                },
            }
        }
        Source::Handler(spec) => {
            // The handler measures what it holds before purging and refuses (before `Purge` is
            // called) if that exceeds the same cap the other sources use.
            let cap = preview.bytes.saturating_mul(5) / 4 + CAP_SLACK_BYTES;
            match inner.vols.purge(spec, env, &inner.cancel, cap) {
                Ok(outcome) => {
                    let freed = outcome.bytes_before.saturating_sub(outcome.bytes_after);
                    result.bytes_freed = freed;
                    inner.live_bytes.fetch_add(freed, Ordering::Relaxed);
                }
                Err(e) => result.stopped = Some(e),
            }
        }
        Source::Dirs(roots) => {
            let guard = match env.guard() {
                Ok(g) => g,
                Err(e) => {
                    result.stopped = Some(format!("safety rules could not be set up: {e}"));
                    finish_row(inner, row, &result);
                    return result;
                }
            };
            let cap = preview.bytes.saturating_mul(5) / 4 + CAP_SLACK_BYTES;
            let on_delete = |bytes: u64| {
                inner.live_files.fetch_add(1, Ordering::Relaxed);
                inner.live_bytes.fetch_add(bytes, Ordering::Relaxed);
            };
            let settings = Settings {
                mode: Mode::Delete,
                now_ticks: exec::now_ticks(),
                min_age_secs: cat.min_age_secs,
                cancel: &inner.cancel,
                byte_cap: Some(cap),
                on_delete: &on_delete,
            };
            let mut tally = Tally::default();
            for root in roots(env) {
                let path = root.to_string_lossy().into_owned();
                if let Err(denied) = guard.check_root(&path) {
                    result.stopped = Some(format!("{path} is {denied}"));
                    break;
                }
                match exec::clean_root(&path, &settings, &mut tally) {
                    Ok(None) | Err(RootError::Missing) => {}
                    Ok(Some(why)) => {
                        result.stopped = Some(why);
                        break;
                    }
                    Err(RootError::Refused(why)) => {
                        result.stopped = Some(why);
                        break;
                    }
                }
            }
            result.files_deleted = tally.files;
            result.bytes_freed = tally.bytes;
            result.skipped_in_use = tally.in_use;
            result.skipped_denied = tally.denied;
            result.skipped_young = tally.young_files;
            result.skipped_special = tally.special;
            result.skipped_other = tally.other;
        }
    }
    finish_row(inner, row, &result);
    result
}

fn finish_row(inner: &Inner, row: i64, result: &CleanupCategoryResult) {
    if let Ok(store) = inner.store.lock() {
        let _ = store.journal_finish(row, core_types::unix_now(), result.stopped.is_none(), &summary(result));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cleanup::catalog::{DOSVC, HandlerSpec, THUMBS};
    use crate::cleanup::recycle::BinInfo;
    use crate::cleanup::volcache::HandlerOutcome;
    use std::fs;
    use std::path::{Path, PathBuf};
    use std::sync::atomic::AtomicU8;
    use std::sync::mpsc;
    use std::time::Duration;
    use store::Store;

    /// 0 = idle, 1 = busy, 2 = cannot tell. Only `t_pre` reads it, and only one test writes it.
    static PRE: AtomicU8 = AtomicU8::new(0);

    fn pre_check(_: &Env) -> Option<String> {
        match PRE.load(Ordering::SeqCst) {
            0 => None,
            1 => Some("Windows Update is running.".to_owned()),
            _ => Some("Couldn't confirm Windows Update is idle: boom".to_owned()),
        }
    }

    static TEST_CATS: [Category; 8] = [
        Category {
            id: "t_two",
            name: "two roots",
            description: "",
            needs_admin: false,
            per_user: true,
            min_age_secs: 0,
            source: Source::Dirs(|e| vec![e.local_app_data.join("Temp"), e.profile.join("Documents")]),
            precondition: None,
        },
        Category {
            id: "t_old",
            name: "old",
            description: "",
            needs_admin: false,
            per_user: true,
            min_age_secs: 0,
            source: Source::Dirs(|e| vec![e.local_app_data.join("Temp")]),
            precondition: None,
        },
        Category {
            id: "t_gated",
            name: "gated",
            description: "",
            needs_admin: false,
            per_user: true,
            min_age_secs: 86_400,
            source: Source::Dirs(|e| vec![e.local_app_data.join("Gated")]),
            precondition: None,
        },
        Category {
            id: "t_admin",
            name: "admin",
            description: "",
            needs_admin: true,
            per_user: false,
            min_age_secs: 0,
            source: Source::Dirs(|e| vec![e.system_root.join("Temp")]),
            precondition: None,
        },
        Category {
            id: "t_bin",
            name: "bin",
            description: "",
            needs_admin: false,
            per_user: true,
            min_age_secs: 0,
            source: Source::RecycleBin,
            precondition: None,
        },
        Category {
            id: "t_hand",
            name: "handler",
            description: "",
            needs_admin: false,
            per_user: true,
            min_age_secs: 0,
            source: Source::Handler(&THUMBS),
            precondition: None,
        },
        Category {
            id: "t_hand_admin",
            name: "admin handler",
            description: "",
            needs_admin: true,
            per_user: false,
            min_age_secs: 0,
            source: Source::Handler(&DOSVC),
            precondition: None,
        },
        Category {
            id: "t_pre",
            name: "pre",
            description: "",
            needs_admin: false,
            per_user: true,
            min_age_secs: 0,
            source: Source::Dirs(|e| vec![e.local_app_data.join("Pre")]),
            precondition: Some(pre_check),
        },
    ];

    struct FakeVols {
        bytes: Mutex<u64>,
        after: Mutex<u64>,
        fail: Mutex<Option<String>>,
        space_calls: AtomicU64,
        purge_calls: AtomicU64,
        /// Purges that got past the cap check.
        purged: AtomicU64,
    }

    impl FakeVols {
        fn new(bytes: u64) -> Arc<Self> {
            Arc::new(Self {
                bytes: Mutex::new(bytes),
                after: Mutex::new(0),
                fail: Mutex::new(None),
                space_calls: AtomicU64::new(0),
                purge_calls: AtomicU64::new(0),
                purged: AtomicU64::new(0),
            })
        }
    }

    impl VolumeCaches for FakeVols {
        fn space_used(&self, _: &'static HandlerSpec, _: &Env, _: &AtomicBool) -> Result<u64, String> {
            self.space_calls.fetch_add(1, Ordering::SeqCst);
            match lock(&self.fail).clone() {
                Some(e) => Err(e),
                None => Ok(*lock(&self.bytes)),
            }
        }

        fn purge(&self, _: &'static HandlerSpec, _: &Env, _: &AtomicBool, max: u64) -> Result<HandlerOutcome, String> {
            self.purge_calls.fetch_add(1, Ordering::SeqCst);
            if let Some(e) = lock(&self.fail).clone() {
                return Err(e);
            }
            let before = *lock(&self.bytes);
            if before > max {
                return Err("it holds more than when you analyzed it; analyze again".to_owned());
            }
            self.purged.fetch_add(1, Ordering::SeqCst);
            Ok(HandlerOutcome { bytes_before: before, bytes_after: *lock(&self.after) })
        }
    }

    struct FakeBin {
        state: Mutex<BinInfo>,
        /// When set, `empty` waits for a message first (to hold a run open).
        gate: Mutex<Option<mpsc::Receiver<()>>>,
        on_empty: Mutex<Option<Box<dyn Fn() + Send>>>,
    }

    impl FakeBin {
        fn new(items: u64, bytes: u64) -> Arc<Self> {
            Arc::new(Self {
                state: Mutex::new(BinInfo { bytes, items }),
                gate: Mutex::new(None),
                on_empty: Mutex::new(None),
            })
        }
    }

    impl Bin for FakeBin {
        fn query(&self) -> Result<BinInfo, String> {
            Ok(*lock(&self.state))
        }

        fn empty(&self) -> Result<(), String> {
            if let Some(hook) = lock(&self.on_empty).as_ref() {
                hook();
            }
            if let Some(rx) = lock(&self.gate).take() {
                let _ = rx.recv_timeout(Duration::from_secs(10));
            }
            *lock(&self.state) = BinInfo { bytes: 0, items: 0 };
            Ok(())
        }
    }

    struct Fixture {
        base: PathBuf,
        env: Env,
    }

    impl Fixture {
        fn new(tag: &str) -> Self {
            let canon = fs::canonicalize(std::env::temp_dir()).unwrap();
            let canon = PathBuf::from(canon.to_string_lossy().trim_start_matches(r"\\?\"));
            let base = canon.join(format!("optimizer-svc-cleanup-{tag}-{}", std::process::id()));
            let _ = fs::remove_dir_all(&base);
            let profile = base.join("Users").join("Me");
            let env = Env {
                local_app_data: profile.join("AppData").join("Local"),
                profile,
                program_data: base.join("ProgramData"),
                system_root: base.join("Windows"),
                system32: base.join("Windows").join("System32"),
                program_files: vec![base.join("Program Files")],
                user_data: vec![base.join("Users").join("Me").join("Documents")],
                redirected: false,
            };
            for dir in [env.local_app_data.join("Temp"), env.local_app_data.join("Gated"), env.system_root.join("Temp")] {
                fs::create_dir_all(dir).unwrap();
            }
            fs::create_dir_all(base.join("Users").join("Me").join("Documents")).unwrap();
            fs::write(base.join("Users").join("Me").join("Documents").join("thesis.docx"), b"precious").unwrap();
            Self { base, env }
        }

        fn service(&self, bin: Arc<FakeBin>, store: SharedStore) -> CleanupService {
            self.service_with(bin, FakeVols::new(0), store)
        }

        fn service_with(&self, bin: Arc<FakeBin>, vols: Arc<FakeVols>, store: SharedStore) -> CleanupService {
            let env = self.env.clone();
            CleanupService::with_parts(store, Box::new(move || Ok(env.clone())), &TEST_CATS, bin, vols)
        }

        fn temp(&self) -> PathBuf {
            self.env.local_app_data.join("Temp")
        }
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.base);
        }
    }

    fn store() -> SharedStore {
        Arc::new(Mutex::new(Store::open_in_memory().unwrap()))
    }

    const ADMIN: CleanupContext = CleanupContext { elevated: true, other_account: false };

    fn ids(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| (*s).to_owned()).collect()
    }

    fn wait_finished(svc: &CleanupService) -> CleanupProgress {
        for _ in 0..400 {
            let p = svc.status();
            if !matches!(p.state, CleanupState::Running) {
                return p;
            }
            std::thread::sleep(Duration::from_millis(25));
        }
        panic!("cleanup did not finish");
    }

    fn write(path: &Path, bytes: usize) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, vec![1u8; bytes]).unwrap();
    }

    #[test]
    fn analyze_then_run_cleans_exactly_what_was_shown() {
        let fx = Fixture::new("flow");
        write(&fx.temp().join("a.tmp"), 10_000);
        write(&fx.temp().join("sub").join("b.tmp"), 20_000);
        write(&fx.env.system_root.join("Temp").join("sys.tmp"), 5_000);
        let bin = FakeBin::new(3, 4096);
        let svc = fx.service(bin.clone(), store());

        let plan = svc.analyze(&ids(&["t_old", "t_admin", "t_bin"]), ADMIN).unwrap();
        assert_eq!(plan.items.len(), 3);
        assert!(plan.items.iter().all(|i| i.blocked_reason.is_none()), "{:?}", plan.items);
        let old = plan.items.iter().find(|i| i.id == "t_old").unwrap();
        assert_eq!(old.files, 2);
        assert_eq!(plan.total_files, 2 + 1 + 3);
        assert_eq!(plan.total_bytes, old.bytes + plan.items[1].bytes + 4096);
        assert!(fx.temp().join("a.tmp").exists(), "analysis must not delete");

        svc.run(&plan.plan_id, ADMIN).unwrap();
        let done = wait_finished(&svc);
        assert_eq!(done.state, CleanupState::Done, "{done:?}");
        assert_eq!(done.results.len(), 3);
        assert_eq!(done.bytes_freed, plan.total_bytes);
        assert!(done.results.iter().all(|r| r.stopped.is_none()));

        assert!(fx.temp().is_dir() && fs::read_dir(fx.temp()).unwrap().next().is_none());
        assert!(fx.env.system_root.join("Temp").is_dir());
        assert_eq!(bin.query().unwrap().items, 0);
        assert!(fx.base.join("Users").join("Me").join("Documents").join("thesis.docx").exists());

        let history = svc.recent(10).unwrap();
        let kinds: Vec<_> = history.iter().map(|h| (h.kind.as_str(), h.status.as_str())).collect();
        assert!(kinds.contains(&("cleanup.run", "ok")), "{kinds:?}");
        assert_eq!(kinds.iter().filter(|(k, s)| *k == "cleanup.category" && *s == "ok").count(), 3);
    }

    #[test]
    fn plans_are_single_use_and_expire() {
        let fx = Fixture::new("plans");
        write(&fx.temp().join("a.tmp"), 100);
        let svc = fx.service(FakeBin::new(0, 0), store());

        let plan = svc.analyze(&ids(&["t_old"]), ADMIN).unwrap();
        svc.run(&plan.plan_id, ADMIN).unwrap();
        wait_finished(&svc);
        assert!(matches!(svc.run(&plan.plan_id, ADMIN), Err(AppError::NotFound(_))), "second use");
        assert!(matches!(svc.run("0123456789abcdef", ADMIN), Err(AppError::NotFound(_))), "made-up id");

        write(&fx.temp().join("b.tmp"), 100);
        let plan = svc.analyze(&ids(&["t_old"]), ADMIN).unwrap();
        lock(&svc.inner.plans).get_mut(&plan.plan_id).unwrap().expires_at = 1;
        assert!(matches!(svc.run(&plan.plan_id, ADMIN), Err(AppError::Refused(_))), "expired");
        assert!(fx.temp().join("b.tmp").exists());
    }

    #[test]
    fn blocked_categories_are_reported_and_never_run() {
        let fx = Fixture::new("blocked");
        write(&fx.temp().join("a.tmp"), 100);
        write(&fx.env.system_root.join("Temp").join("s.tmp"), 100);
        let svc = fx.service(FakeBin::new(1, 10), store());

        let standard = CleanupContext { elevated: false, other_account: false };
        let plan = svc.analyze(&ids(&["t_old", "t_admin"]), standard).unwrap();
        let admin = plan.items.iter().find(|i| i.id == "t_admin").unwrap();
        assert!(admin.blocked_reason.as_deref().unwrap().contains("administrator"));
        assert_eq!((admin.files, admin.bytes), (0, 0));
        svc.run(&plan.plan_id, standard).unwrap();
        wait_finished(&svc);
        assert!(fx.env.system_root.join("Temp").join("s.tmp").exists(), "blocked category untouched");
        assert!(!fx.temp().join("a.tmp").exists());

        let other = CleanupContext { elevated: true, other_account: true };
        let plan = svc.analyze(&ids(&["t_old", "t_bin"]), other).unwrap();
        assert!(plan.items.iter().all(|i| i.blocked_reason.is_some()));
        assert!(matches!(svc.run(&plan.plan_id, other), Err(AppError::Refused(_))), "nothing left to run");

        let infos = svc.categories(standard);
        assert!(infos.iter().find(|c| c.id == "t_admin").is_some_and(|c| !c.available));
        assert!(infos.iter().find(|c| c.id == "t_old").is_some_and(|c| c.available));
    }

    #[test]
    fn a_refused_root_is_a_warning_when_other_roots_have_files() {
        let fx = Fixture::new("warn");
        write(&fx.temp().join("a.tmp"), 100);
        let svc = fx.service(FakeBin::new(0, 0), store());
        let plan = svc.analyze(&ids(&["t_two"]), ADMIN).unwrap();
        let item = &plan.items[0];
        assert!(item.blocked_reason.is_none() && item.files == 1, "{item:?}");
        assert!(item.warning.as_deref().is_some_and(|w| w.contains("Documents") || w.contains("documents")), "{item:?}");
        svc.run(&plan.plan_id, ADMIN).unwrap();
        let done = wait_finished(&svc);
        assert!(done.results[0].stopped.is_some() || !fx.temp().join("a.tmp").exists());
        assert!(fx.base.join("Users").join("Me").join("Documents").join("thesis.docx").exists());
        let rows = svc.recent(5).unwrap();
        assert!(rows.iter().any(|r| r.kind == "cleanup.run" && r.status == "failed"), "an incomplete run is not logged as ok");
    }

    #[test]
    fn a_recycle_bin_that_grew_since_the_preview_is_not_emptied() {
        let fx = Fixture::new("bingrew");
        let bin = FakeBin::new(2, 1000);
        let svc = fx.service(bin.clone(), store());
        let plan = svc.analyze(&ids(&["t_bin"]), ADMIN).unwrap();
        *lock(&bin.state) = BinInfo { bytes: 5 << 30, items: 900 };
        svc.run(&plan.plan_id, ADMIN).unwrap();
        let done = wait_finished(&svc);
        assert!(done.results[0].stopped.as_deref().unwrap().contains("analyze again"));
        assert_eq!(bin.query().unwrap().items, 900, "bin untouched");
    }

    #[test]
    fn bad_requests_are_refused() {
        let fx = Fixture::new("bad");
        let svc = fx.service(FakeBin::new(0, 0), store());
        assert!(matches!(svc.analyze(&[], ADMIN), Err(AppError::Refused(_))));
        assert!(matches!(svc.analyze(&ids(&["nope"]), ADMIN), Err(AppError::NotFound(_))));
        assert!(matches!(svc.analyze(&ids(&["t_old", "..\\..\\Windows"]), ADMIN), Err(AppError::NotFound(_))));
        let plan = svc.analyze(&ids(&["t_old", "t_old"]), ADMIN).unwrap();
        assert_eq!(plan.items.len(), 1, "duplicates collapse");
    }

    #[test]
    fn a_redirected_profile_blocks_user_categories_only() {
        let mut fx = Fixture::new("redirect");
        fx.env.redirected = true;
        write(&fx.temp().join("a.tmp"), 100);
        write(&fx.env.system_root.join("Temp").join("s.tmp"), 100);
        let svc = fx.service(FakeBin::new(0, 0), store());
        let plan = svc.analyze(&ids(&["t_old", "t_admin"]), ADMIN).unwrap();
        assert!(plan.items[0].blocked_reason.as_deref().unwrap().contains("redirected"));
        assert!(plan.items[1].blocked_reason.is_none());
    }

    #[test]
    fn the_journal_row_exists_before_anything_is_deleted() {
        let fx = Fixture::new("journal");
        write(&fx.temp().join("a.tmp"), 100);
        let shared = store();
        let bin = FakeBin::new(2, 50);
        let seen = Arc::new(Mutex::new(Vec::<(String, String)>::new()));
        {
            let (shared, seen) = (Arc::clone(&shared), Arc::clone(&seen));
            *lock(&bin.on_empty) = Some(Box::new(move || {
                let rows = shared.lock().unwrap().journal_recent("cleanup.", 10).unwrap();
                *lock(&seen) = rows.into_iter().map(|r| (r.kind, r.status)).collect();
            }));
        }
        let svc = fx.service(bin, Arc::clone(&shared));
        let plan = svc.analyze(&ids(&["t_old", "t_bin"]), ADMIN).unwrap();
        svc.run(&plan.plan_id, ADMIN).unwrap();
        wait_finished(&svc);

        // When the bin was emptied (the last step) the run row was pending and t_old's category
        // row had been written and finished; this step's own row was pending.
        let seen = lock(&seen).clone();
        assert!(seen.contains(&("cleanup.run".to_owned(), "pending".to_owned())), "{seen:?}");
        assert!(seen.contains(&("cleanup.category".to_owned(), "pending".to_owned())), "{seen:?}");
        assert!(seen.contains(&("cleanup.category".to_owned(), "ok".to_owned())), "{seen:?}");
        let after = shared.lock().unwrap().journal_recent("cleanup.", 10).unwrap();
        assert!(after.iter().all(|r| r.status == "ok"), "{after:?}");
        assert!(shared.lock().unwrap().journal_recent("startup.", 10).unwrap().is_empty());
    }

    #[test]
    fn a_second_run_while_one_is_active_is_refused_and_cancel_stops_the_rest() {
        let fx = Fixture::new("busy");
        write(&fx.temp().join("a.tmp"), 100);
        let bin = FakeBin::new(1, 10);
        let (release, gate) = mpsc::channel();
        *lock(&bin.gate) = Some(gate);
        let (entered_tx, entered) = mpsc::channel();
        *lock(&bin.on_empty) = Some(Box::new(move || {
            let _ = entered_tx.send(());
        }));
        let svc = fx.service(bin, store());

        // t_bin comes first so the run is parked inside it.
        let plan = svc.analyze(&ids(&["t_bin", "t_old"]), ADMIN).unwrap();
        svc.run(&plan.plan_id, ADMIN).unwrap();
        assert_eq!(svc.status().state, CleanupState::Running);
        let second = svc.analyze(&ids(&["t_old"]), ADMIN).unwrap();
        assert!(matches!(svc.run(&second.plan_id, ADMIN), Err(AppError::Refused(_))));
        // Cancel only once the worker is parked inside t_bin; earlier, it would skip t_bin too.
        entered.recv_timeout(Duration::from_secs(10)).expect("run never reached t_bin");
        svc.cancel();
        release.send(()).unwrap();
        let done = wait_finished(&svc);
        assert_eq!(done.state, CleanupState::Cancelled);
        assert_eq!(done.results.len(), 1, "t_old never started");
        assert!(fx.temp().join("a.tmp").exists());
    }

    #[test]
    fn user_documents_are_never_reachable_even_if_a_category_pointed_at_them() {
        static EVIL: [Category; 1] = [Category {
            id: "evil",
            name: "evil",
            description: "",
            needs_admin: false,
            per_user: true,
            min_age_secs: 0,
            source: Source::Dirs(|e| vec![e.profile.join("Documents"), e.local_app_data.clone()]),
            precondition: None,
        }];
        let fx = Fixture::new("evil");
        let env = fx.env.clone();
        let svc = CleanupService::with_parts(
            store(),
            Box::new(move || Ok(env.clone())),
            &EVIL,
            FakeBin::new(0, 0),
            FakeVols::new(0),
        );
        let plan = svc.analyze(&ids(&["evil"]), ADMIN).unwrap();
        // Documents is refused outright; local app data itself is inside the allowed zone, but it
        // holds Temp etc., so the guard accepts it: the point is Documents is blocked.
        let thesis = fx.base.join("Users").join("Me").join("Documents").join("thesis.docx");
        svc.run(&plan.plan_id, ADMIN).ok();
        wait_finished(&svc);
        assert!(thesis.exists(), "user documents must survive");
    }

    #[test]
    fn handler_preview_uses_space_used_and_run_reports_freed_bytes() {
        let fx = Fixture::new("hand");
        let vols = FakeVols::new(10_000);
        *lock(&vols.after) = 1_000;
        let svc = fx.service_with(FakeBin::new(0, 0), vols.clone(), store());

        let plan = svc.analyze(&ids(&["t_hand"]), ADMIN).unwrap();
        let item = &plan.items[0];
        assert_eq!((item.files, item.bytes), (0, 10_000));
        assert!(item.blocked_reason.is_none(), "{item:?}");
        assert_eq!(vols.space_calls.load(Ordering::SeqCst), 1);
        assert_eq!(vols.purge_calls.load(Ordering::SeqCst), 0, "analysis must not purge");

        svc.run(&plan.plan_id, ADMIN).unwrap();
        let done = wait_finished(&svc);
        assert_eq!(done.state, CleanupState::Done, "{done:?}");
        assert_eq!(vols.purged.load(Ordering::SeqCst), 1);
        assert_eq!((done.results[0].bytes_freed, done.results[0].files_deleted), (9_000, 0));
        assert_eq!((done.bytes_freed, done.files_deleted), (9_000, 0));

        let infos = svc.categories(ADMIN);
        assert!(infos.iter().find(|c| c.id == "t_hand").is_some_and(|c| !c.reports_files));
        assert!(infos.iter().find(|c| c.id == "t_old").is_some_and(|c| c.reports_files));
        assert!(infos.iter().find(|c| c.id == "t_bin").is_some_and(|c| c.reports_files));
    }

    #[test]
    fn a_handler_that_grew_since_the_preview_is_refused_before_purging() {
        let fx = Fixture::new("handgrew");
        let vols = FakeVols::new(1_000);
        let svc = fx.service_with(FakeBin::new(0, 0), vols.clone(), store());
        let plan = svc.analyze(&ids(&["t_hand"]), ADMIN).unwrap();
        *lock(&vols.bytes) = 5 << 30;
        svc.run(&plan.plan_id, ADMIN).unwrap();
        let done = wait_finished(&svc);
        assert!(done.results[0].stopped.as_deref().unwrap().contains("analyze again"), "{done:?}");
        assert_eq!(done.results[0].bytes_freed, 0);
        assert_eq!(vols.purged.load(Ordering::SeqCst), 0, "the handler's Purge must not run");
    }

    #[test]
    fn handler_failures_and_cancellation_are_reported() {
        let fx = Fixture::new("handfail");
        let vols = FakeVols::new(500);
        let svc = fx.service_with(FakeBin::new(0, 0), vols.clone(), store());
        let plan = svc.analyze(&ids(&["t_hand"]), ADMIN).unwrap();
        *lock(&vols.fail) = Some("cancelled".to_owned());
        svc.run(&plan.plan_id, ADMIN).unwrap();
        let done = wait_finished(&svc);
        assert_eq!(done.results[0].stopped.as_deref(), Some("cancelled"));

        let blocked = svc.analyze(&ids(&["t_hand"]), ADMIN).unwrap();
        assert!(blocked.items[0].blocked_reason.is_some(), "a measuring failure blocks the category");
    }

    #[test]
    fn handler_categories_follow_the_admin_and_account_rules() {
        let fx = Fixture::new("handrules");
        let vols = FakeVols::new(500);
        let svc = fx.service_with(FakeBin::new(0, 0), vols.clone(), store());

        let other = CleanupContext { elevated: true, other_account: true };
        let plan = svc.analyze(&ids(&["t_hand", "t_hand_admin"]), other).unwrap();
        assert!(plan.items[0].blocked_reason.is_some(), "per-user handler under another account");
        assert!(plan.items[1].blocked_reason.is_none(), "machine-wide handler is unaffected");

        let standard = CleanupContext { elevated: false, other_account: false };
        let plan = svc.analyze(&ids(&["t_hand", "t_hand_admin"]), standard).unwrap();
        assert!(plan.items[0].blocked_reason.is_none());
        assert!(plan.items[1].blocked_reason.as_deref().unwrap().contains("administrator"));
        assert_eq!(vols.space_calls.load(Ordering::SeqCst), 2, "blocked categories are never measured");
        assert_eq!(vols.purge_calls.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn a_precondition_blocks_at_analyze_and_again_at_run() {
        let fx = Fixture::new("pre");
        let victim = fx.env.local_app_data.join("Pre").join("x.tmp");
        write(&victim, 100);
        let svc = fx.service(FakeBin::new(0, 0), store());

        // Cannot tell: fail closed at analyze time.
        PRE.store(2, Ordering::SeqCst);
        let plan = svc.analyze(&ids(&["t_pre"]), ADMIN).unwrap();
        assert!(plan.items[0].blocked_reason.as_deref().unwrap().starts_with("Couldn't confirm"));
        assert!(!svc.categories(ADMIN).iter().find(|c| c.id == "t_pre").unwrap().available);

        // Busy at analyze time.
        PRE.store(1, Ordering::SeqCst);
        let plan = svc.analyze(&ids(&["t_pre"]), ADMIN).unwrap();
        assert_eq!(plan.items[0].blocked_reason.as_deref(), Some("Windows Update is running."));
        assert!(matches!(svc.run(&plan.plan_id, ADMIN), Err(AppError::Refused(_))));

        // Idle at analyze time, busy by the time the run reaches the category.
        PRE.store(0, Ordering::SeqCst);
        let plan = svc.analyze(&ids(&["t_pre"]), ADMIN).unwrap();
        assert!(plan.items[0].blocked_reason.is_none(), "{:?}", plan.items);
        PRE.store(1, Ordering::SeqCst);
        svc.run(&plan.plan_id, ADMIN).unwrap();
        let done = wait_finished(&svc);
        PRE.store(0, Ordering::SeqCst);
        assert_eq!(done.results[0].stopped.as_deref(), Some("Windows Update is running."), "{done:?}");
        assert_eq!(done.results[0].files_deleted, 0);
        assert!(victim.exists(), "the executor must not run when the precondition blocks");
    }
}

