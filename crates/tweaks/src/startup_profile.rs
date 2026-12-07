//! The "safe startup items" tweak's link to the Startup page's service. The app registers its one
//! `StartupService` at start; reads and writes of `Op::StartupProfile` go through it, so every change is
//! journaled on the Startup page and serialised with that page's own toggles.
//!
//! Caching rule: a scan takes about half a second, and the tweak list is read by several pages, so
//! [`read`] (used only to detect and list) reuses its last result while the startup service's generation is
//! unchanged AND the result is under 30 s old. Any toggle or scan through the service bumps the generation, and
//! [`write`] and [`invalidate`] clear the cache. Anything that decides what to change or what to save (the
//! before-write baseline, the engine's write paths, verification) calls [`read_fresh`], which never touches the
//! cache: a stale read could record an item the user switched off on the Startup page as "switched off by this tweak".

use std::collections::hash_map::Entry;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use core_types::AppError;
use startup::StartupService;
use startup::service::Owners;
use startup::profile::{ProfileExclusions, TargetKey};

use crate::backend::ItemResults;
use crate::model::{Op, StartupItem};

static SERVICE: OnceLock<(Arc<StartupService>, bool)> = OnceLock::new();

/// How long a cached read may be reused.
const CACHE_TTL: Duration = Duration::from_secs(30);

struct Cached {
    generation: u64,
    at: Instant,
    items: Vec<StartupItem>,
}

static CACHE: Mutex<Option<Cached>> = Mutex::new(None);

/// Whether a read taken at `at` under `cached_generation` may still be reused at `now` under `generation`.
fn cache_usable(cached_generation: u64, at: Instant, generation: u64, now: Instant) -> bool {
    cached_generation == generation && now.checked_duration_since(at).is_some_and(|age| age < CACHE_TTL)
}

fn cache_lock() -> std::sync::MutexGuard<'static, Option<Cached>> {
    CACHE.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// Drops the cached read; the next [`read`] scans.
pub(crate) fn invalidate() {
    *cache_lock() = None;
}

const UNAVAILABLE: &str = "The startup service isn't available.";

/// Registers the process-wide startup service and whether the process is elevated. A second call is ignored.
pub fn register_startup_service(service: Arc<StartupService>, elevated: bool) {
    service.set_owners(owners());
    let _ = SERVICE.set((service, elevated));
}

/// Every service name and task path a catalog tweak changes, lowercased, with that tweak's title, in catalog order.
fn catalog_targets() -> impl Iterator<Item = (Target, String, &'static str)> {
    crate::catalog::all().flat_map(|tweak| {
        tweak.ops.iter().filter_map(move |op| match op {
            Op::Service { name, .. } => Some((Target::Service, name.to_lowercase(), tweak.title)),
            Op::Task { path, .. } => Some((Target::Task, path.to_lowercase(), tweak.title)),
            _ => None,
        })
    })
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Target {
    Service,
    Task,
}

/// Who owns each service and task the catalog changes: lowercase key -> the owning tweak's title (several owners are
/// joined with ", " in catalog order). Same keys as [`exclusions`].
pub(crate) fn owners() -> Owners {
    let mut out = Owners::default();
    for (kind, key, title) in catalog_targets() {
        let map = if kind == Target::Service { &mut out.services } else { &mut out.tasks };
        match map.entry(key) {
            Entry::Vacant(v) => {
                v.insert(title.to_owned());
            }
            Entry::Occupied(mut o) => {
                if !o.get().split(", ").any(|t| t == title) {
                    o.get_mut().push_str(", ");
                    o.get_mut().push_str(title);
                }
            }
        }
    }
    out.applied = Some(Arc::new(|store, key| store.baseline_get(&baseline_key(key)).ok().flatten().is_some()));
    out
}

/// The tweak baseline key of a startup target; equals `model::target_key` of the matching `Op`.
fn baseline_key(key: &TargetKey) -> String {
    match key {
        TargetKey::Service(n) => format!("svc:{n}"),
        TargetKey::Task(p) => format!("task:{p}"),
    }
}

/// Every service name and task path another catalog tweak changes, lowercased: (services, task paths).
pub(crate) fn exclusions() -> (Vec<String>, Vec<String>) {
    let mut services = Vec::new();
    let mut tasks = Vec::new();
    for (kind, key, _) in catalog_targets() {
        if kind == Target::Service { services.push(key) } else { tasks.push(key) }
    }
    services.sort();
    services.dedup();
    tasks.sort();
    tasks.dedup();
    (services, tasks)
}

fn message(e: AppError) -> String {
    match e {
        AppError::NotElevated(m) | AppError::Refused(m) | AppError::NotFound(m) | AppError::Os(m) | AppError::Internal(m) => m,
    }
}

/// The profile items for detection and listing: the cached read if still valid, else a fresh scan (which is cached).
pub(crate) fn read() -> Result<Vec<StartupItem>, String> {
    let (service, _) = SERVICE.get().ok_or_else(|| UNAVAILABLE.to_owned())?;
    // Sampled before the scan: a toggle that lands during it leaves the cached entry with an older generation.
    let generation = service.generation();
    if let Some(c) = cache_lock().as_ref().filter(|c| cache_usable(c.generation, c.at, generation, Instant::now())) {
        return Ok(c.items.clone());
    }
    let items = read_fresh()?;
    *cache_lock() = Some(Cached { generation, at: Instant::now(), items: items.clone() });
    Ok(items)
}

/// The profile items now, always from a scan; never reads or fills the cache.
pub(crate) fn read_fresh() -> Result<Vec<StartupItem>, String> {
    let (service, _) = SERVICE.get().ok_or_else(|| UNAVAILABLE.to_owned())?;
    let (services, task_paths) = exclusions();
    let items = service.profile_items(&ProfileExclusions { services: &services, task_paths: &task_paths }).map_err(message)?;
    Ok(items.into_iter().map(|i| StartupItem { id: i.id, name: i.name, enabled: i.enabled }).collect())
}

/// Switches the given items; the per-id outcome is returned.
pub(crate) fn write(ids: &[String], enabled: bool) -> ItemResults {
    let (service, elevated) = SERVICE.get().ok_or_else(|| UNAVAILABLE.to_owned())?;
    write_via(service, *elevated, ids, enabled)
}

fn write_via(service: &StartupService, elevated: bool, ids: &[String], enabled: bool) -> ItemResults {
    let (services, task_paths) = exclusions();
    invalidate();
    let results = service.profile_set(ids, enabled, elevated, &ProfileExclusions { services: &services, task_paths: &task_paths });
    invalidate();
    let results = results.map_err(message)?;
    Ok(results
        .into_iter()
        .map(|r| {
            let outcome = if r.ok { Ok(()) } else { Err(r.error.unwrap_or_else(|| "failed".to_owned())) };
            (r.id, outcome)
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use startup::allowlist::{builtin_task_note, safe_service_note, updater_task_note};
    use startup::profile::fits_profile;
    use startup::raw::ToggleTarget;

    use super::*;

    fn task_target(path: &str) -> ToggleTarget {
        ToggleTarget::Task { path: path.to_owned(), user_owned: false }
    }

    fn allowlisted_task(path: &str) -> bool {
        let lower = path.to_lowercase();
        builtin_task_note(&lower).is_some() || updater_task_note(lower.rsplit('\\').next().unwrap_or(&lower)).is_some()
    }

    #[test]
    fn owners_name_the_owning_tweak_and_match_the_exclusion_keys() {
        let owned = owners();
        assert_eq!(owned.services.get("sysmain").map(String::as_str), Some("Turn off SysMain (Superfetch)"));
        let (services, tasks) = exclusions();
        let mut svc_keys: Vec<&String> = owned.services.keys().collect();
        let mut task_keys: Vec<&String> = owned.tasks.keys().collect();
        svc_keys.sort();
        task_keys.sort();
        assert_eq!(svc_keys, services.iter().collect::<Vec<_>>());
        assert_eq!(task_keys, tasks.iter().collect::<Vec<_>>());
    }

    #[test]
    fn baseline_key_equals_the_engines_key_for_every_catalog_service_and_task() {
        let mut seen = 0;
        for tweak in crate::catalog::all() {
            for op in tweak.ops {
                let key = match op {
                    Op::Service { name, .. } => TargetKey::Service(name.to_lowercase()),
                    Op::Task { path, .. } => TargetKey::Task(path.to_lowercase()),
                    _ => continue,
                };
                assert_eq!(baseline_key(&key), crate::model::target_key(op), "{}", tweak.id);
                seen += 1;
            }
        }
        assert!(seen > 20, "only {seen} service/task ops found");
    }

    #[test]
    fn applied_follows_the_owning_tweaks_saved_original() {
        use crate::backend::fake::FakeBackend;
        use crate::model::{ServiceCurrent, StartType};

        let store: store::SharedStore = Arc::new(Mutex::new(store::Store::open_in_memory().unwrap()));
        let fake = FakeBackend::default();
        fake.set_service("SysMain", ServiceCurrent::Start(StartType::Auto));
        let tweak = crate::catalog::find("performance.sysmain_off").unwrap();
        let key = TargetKey::Service("sysmain".into());
        let applied = owners().applied.unwrap();
        let check = |store: &store::SharedStore| applied(&store.lock().unwrap(), &key);

        assert!(!check(&store), "not applied yet");
        assert!(crate::engine::apply(&fake, &store, tweak, 1).ok);
        assert!(check(&store), "applied");
        assert!(crate::engine::revert(&fake, &store, tweak, 2).ok);
        assert!(!check(&store), "reverted");
    }

    #[test]
    fn exclusions_are_lowercase_and_cover_the_catalog() {
        let (services, tasks) = exclusions();
        assert!(services.iter().all(|s| *s == s.to_lowercase()));
        assert!(tasks.iter().all(|t| *t == t.to_lowercase() && t.starts_with('\\')));
        assert!(services.contains(&"sysmain".to_owned()));
        assert!(tasks.iter().any(|t| t.contains("consolidator")));
    }

    /// Every catalog task or service another tweak owns must drop out of the profile, in the exact shape the
    /// Startup scan produces (full task path with its leading backslash, any case).
    #[test]
    fn what_other_tweaks_own_never_fits_the_profile() {
        let (services, task_paths) = exclusions();
        let ex = ProfileExclusions { services: &services, task_paths: &task_paths };
        let none = ProfileExclusions { services: &[], task_paths: &[] };
        let (mut tasks_seen, mut services_seen) = (0, 0);
        for tweak in crate::catalog::all() {
            for op in tweak.ops {
                match op {
                    Op::Task { path, .. } if allowlisted_task(path) => {
                        tasks_seen += 1;
                        assert!(fits_profile(&task_target(path), &none), "{path} would not fit even without exclusions");
                        for shape in [(*path).to_owned(), path.to_uppercase(), path.to_lowercase()] {
                            assert!(!fits_profile(&task_target(&shape), &ex), "{} owns {shape}", tweak.id);
                        }
                    }
                    Op::Service { name, .. } if safe_service_note(name).is_some() => {
                        services_seen += 1;
                        for shape in [(*name).to_owned(), name.to_uppercase(), name.to_lowercase()] {
                            assert!(!fits_profile(&ToggleTarget::Service { name: shape.clone() }, &ex), "{} owns {shape}", tweak.id);
                        }
                    }
                    _ => {}
                }
            }
        }
        assert!(tasks_seen >= 14, "only {tasks_seen} allowlisted catalog tasks found");
        assert!(services_seen >= 11, "only {services_seen} allowlisted catalog services found");
    }

    #[test]
    fn unregistered_service_reads_and_writes_fail_closed() {
        // The test process never registers a service.
        assert_eq!(read().unwrap_err(), UNAVAILABLE);
        assert_eq!(write(&["0000000000000001".to_owned()], false).unwrap_err(), UNAVAILABLE);
        assert_eq!(read_fresh().unwrap_err(), UNAVAILABLE);
    }

    #[test]
    fn cache_is_reused_only_for_the_same_generation_within_the_ttl() {
        let t0 = Instant::now();
        let soon = t0 + Duration::from_secs(29);
        assert!(cache_usable(5, t0, 5, t0), "a hit with the generation unchanged");
        assert!(cache_usable(5, t0, 5, soon));
        assert!(!cache_usable(5, t0, 6, t0), "a miss after a generation bump");
        assert!(!cache_usable(5, t0, 5, t0 + Duration::from_secs(30)), "a miss at 30 s");
        assert!(!cache_usable(5, t0 + Duration::from_secs(1), 5, t0), "a clock that went backwards is a miss");
    }

    #[test]
    fn invalidate_and_writes_clear_the_cache() {
        let put = || *cache_lock() = Some(Cached { generation: 1, at: Instant::now(), items: Vec::new() });
        put();
        invalidate();
        assert!(cache_lock().is_none(), "invalidate clears it");
        put();
        // No ids: the service scans (read-only) and toggles nothing.
        let store = std::sync::Arc::new(std::sync::Mutex::new(store::Store::open_in_memory().unwrap()));
        let service = StartupService::with_store(store);
        let before = service.generation();
        write_via(&service, false, &[], false).unwrap();
        assert!(cache_lock().is_none(), "a write clears it");
        assert!(service.generation() > before, "and the service's generation moved");
    }
}
