//! Applies or reverts one tweak. Journal first, baseline before each write, roll back on failure.
//!
//! The store lock is taken only around single store calls, never across a backend call.

use serde_json::json;
use store::{BaselineRow, RestoredRow, SharedStore, Store};

use crate::backend::Backend;
use crate::detect::{default_val_for, read_val, read_val_at, scope_schemes};
use crate::model::{
    AppxCurrent, MmAgentCurrent, ServiceCurrent, SYSMAIN_OFF, AudioEffect, AudioEndpoint, CapabilityCurrent, DisplaySaved, FeatureCurrent, Hive, MAX_SAVED_PLANS, NicSaved, NicValue, Op, Original, PLAN_ULTIMATE, PlanValue, PowerCurrent, RegCurrent, SchemeCurrent, TaskCurrent, WcgCurrent,
    StartupItem, StartType, Tweak, Val, fmt_service, plan_schemes, satisfies,
};

/// A user right can only be read with administrator rights; without them nothing is saved or written.
const USER_RIGHT_UNREADABLE: &str = "Can't read this account's user rights. Restart the app as administrator.";

/// What happened to one tweak.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunOutcome {
    pub ok: bool,
    /// At least one target was written.
    pub changed: bool,
    pub message: String,
    /// A written registry path was under a `Policies` key.
    pub wrote_policy: bool,
    /// Non-fatal follow-ups on an ok run (a leftover that couldn't be cleaned up, a plan that is gone).
    pub notes: Vec<String>,
}

impl RunOutcome {
    fn failed(message: String) -> Self {
        Self { ok: false, changed: false, message, wrote_policy: false, notes: Vec::new() }
    }

    fn unchanged(message: &str) -> Self {
        Self { ok: true, changed: false, message: message.to_owned(), wrote_policy: false, notes: Vec::new() }
    }
}

fn with_store<T>(store: &SharedStore, f: impl FnOnce(&Store) -> store::Result<T>) -> Result<T, String> {
    let guard = core_types::lock(store);
    f(&guard).map_err(|e| e.to_string())
}

pub fn write_val(backend: &dyn Backend, op: &Op, value: &Val) -> Result<(), String> {
    match (op, value) {
        (Op::Reg { hive, path, name, .. }, Val::Reg(v)) => backend.write_reg(*hive, path, name, v),
        (Op::Service { name, .. }, Val::Service(s)) => {
            backend.write_service(name, s)?;
            // Windows can accept a service change and not apply it: what it reports now must be what was asked.
            let actual = backend.read_service(name)?;
            if actual == *s {
                Ok(())
            } else {
                Err(format!("Windows didn't change the start type; it reads {}", fmt_service(actual)))
            }
        }
        (Op::MmAgent { .. }, Val::MmAgent(MmAgentCurrent::Set(s))) => backend.write_mmagent(*s),
        (Op::Task { path, .. }, Val::Task(TaskCurrent::Enabled(enabled))) => backend.write_task(path, *enabled),
        // Every plan the op covers that has the setting and doesn't hold the value yet.
        (Op::PowerValue { subgroup, setting, line, plans, .. }, Val::PowerSet(v)) => {
            for scheme in scope_schemes(backend, *plans)? {
                if let PowerCurrent::Value(current) = backend.read_power(scheme, *subgroup, *setting, *line)?
                    && current != *v
                {
                    backend.write_power(scheme, *subgroup, *setting, *line, *v)?;
                }
            }
            Ok(())
        }
        // Each listed plan gets its own value back; a plan that no longer exists is skipped.
        (Op::PowerValue { subgroup, setting, line, .. }, Val::PowerPlans(list)) => {
            let installed = backend.schemes()?;
            for p in list.iter().filter(|p| installed.contains(&p.scheme)) {
                backend.write_power(p.scheme, *subgroup, *setting, *line, p.value)?;
            }
            Ok(())
        }
        (Op::PowerPlan { .. }, Val::Scheme(SchemeCurrent::Active(plan))) => {
            backend.set_active_scheme(*plan)
        }
        (Op::Hibernation { .. }, Val::Hibernation(on)) => backend.write_hibernation(*on),
        (Op::UserRight { right, .. }, Val::UserRight(on)) => backend.write_user_right(right, *on),
        (Op::Feature { name, .. }, Val::Feature(v @ (FeatureCurrent::Enabled | FeatureCurrent::Disabled))) => {
            backend.write_feature(name, *v == FeatureCurrent::Enabled)
        }
        (Op::Capability { name, .. }, Val::Capability(v @ (CapabilityCurrent::Installed | CapabilityCurrent::NotInstalled))) => {
            backend.write_capability(name, *v == CapabilityCurrent::Installed)
        }
        (Op::Dns { .. }, Val::DnsAll { v4, v6, doh }) => backend.write_dns_all(v4, v6, *doh),
        (Op::Dns { .. }, Val::DnsAdapters(list)) => backend.write_dns_adapters(list),
        (Op::SpiBool { get, set_action, .. }, Val::Spi(on)) => {
            backend.write_spi_bool(*set_action, *on)?;
            // Verified with the op's own read code, not one derived from the write code.
            if backend.read_spi_bool(*get)? == *on { Ok(()) } else { Err("Windows didn't change the setting".to_owned()) }
        }
        // No strict read-back: a listed display may be disconnected.
        (Op::DisplayWcg { .. }, Val::Wcg(WcgCurrent::Mixed(keys))) => backend.write_wcg_displays(keys),
        (Op::DisplayWcg { .. }, Val::Wcg(v @ (WcgCurrent::On | WcgCurrent::Off))) => {
            let on = *v == WcgCurrent::On;
            backend.write_wcg(on)?;
            // No eligible display left after the write is fine; otherwise it must read back as asked.
            match backend.read_wcg()? {
                WcgCurrent::NoDisplay => Ok(()),
                WcgCurrent::On if on => Ok(()),
                WcgCurrent::Off if !on => Ok(()),
                // Includes a mixed read-back: some display kept its old state.
                _ => Err("Windows didn't change the setting".to_owned()),
            }
        }
        (Op::RegListItem { hive, path, name, key, .. }, Val::ListItem(item)) => {
            let current = match backend.read_reg(*hive, path, name)? {
                RegCurrent::Absent => None,
                RegCurrent::Sz(s) => Some(s),
                _ => return Err("the registry value isn't a text value, so it was left alone".to_owned()),
            };
            match crate::reglist::list_set(current.as_deref(), key, item.as_deref()) {
                Some(text) => backend.write_reg(*hive, path, name, &RegCurrent::Sz(text)),
                None if current.is_none() => Ok(()),
                None => backend.write_reg(*hive, path, name, &RegCurrent::Absent),
            }
        }
        (Op::AppxRemove { packages }, Val::Appx(AppxCurrent::Removed)) => backend.remove_appx(packages),
        (Op::AppxRemove { packages }, Val::Appx(AppxCurrent::Present(_))) => backend.allow_appx(packages),
        (Op::Nic { keyword, set }, Val::NicAll(target)) => backend.write_nic_all(keyword, *set, *target),
        (Op::Nic { keyword, .. }, Val::NicSaved(list)) => backend.write_nic_saved(keyword, list),
        // The roll-back path: what was read before the write goes back.
        (Op::Nic { keyword, .. }, Val::NicAdapters(list)) => {
            let saved: Vec<NicSaved> = list
                .iter()
                .map(|a| NicSaved { guid: a.guid.clone(), name: a.name.clone(), subkey: a.subkey.clone(), value: a.value.clone() })
                .collect();
            backend.write_nic_saved(keyword, &saved)
        }
        (Op::DisplayRefreshMax, Val::RefreshMax) => backend.write_display_max(),
        (Op::DisplayRefreshMax, Val::DisplaySaved(list)) => backend.write_display_saved(list),
        // The roll-back path: what was read before the write goes back.
        (Op::DisplayRefreshMax, Val::DisplayModes(list)) => {
            let saved: Vec<DisplaySaved> = list.iter().map(|m| m.saved()).collect();
            backend.write_display_saved(&saved)
        }
        (Op::AudioFx { effect }, Val::AudioAll { effect: e2, target }) if effect == e2 => backend.write_audio_all(*effect, *target),
        // A revert, and the roll-back of what was read before the write.
        (Op::AudioFx { effect }, Val::AudioEndpoints { effect: e2, list }) if effect == e2 => backend.write_audio_saved(*effect, list),
        (Op::StartupProfile, Val::StartupAll { enabled }) => {
            let current = backend.read_startup_profile_fresh()?;
            let ids: Vec<String> = current.iter().filter(|i| i.enabled != *enabled).map(|i| i.id.clone()).collect();
            write_startup_ids(backend, &current, &ids, *enabled, !*enabled)
        }
        // A revert, and the roll-back of what was read before the write: only items listed as enabled are
        // switched on, and only when they are off now. Everything else is never touched.
        (Op::StartupProfile, Val::StartupItems(list)) => {
            let current = backend.read_startup_profile_fresh()?;
            let ids: Vec<String> = list
                .iter()
                .filter(|t| t.enabled && current.iter().any(|c| c.id == t.id && !c.enabled))
                .map(|t| t.id.clone())
                .collect();
            write_startup_ids(backend, &current, &ids, true, false)
        }
        _ => Err("internal error: value doesn't fit the target".to_owned()),
    }
}

/// Switches the startup items `ids` to `enabled`. Every id is tried; a failure is returned only after the whole
/// batch ran, as "name: error" lines. With `undo_on_failure`, the ids this call switched are then put back.
fn write_startup_ids(backend: &dyn Backend, current: &[StartupItem], ids: &[String], enabled: bool, undo_on_failure: bool) -> Result<(), String> {
    if ids.is_empty() {
        return Ok(());
    }
    let name_of = |id: &str| current.iter().find(|i| i.id == id).map_or_else(|| id.to_owned(), |i| i.name.clone());
    let results = backend.write_startup_profile(ids, enabled)?;
    let mut failed: Vec<String> = Vec::new();
    let mut switched: Vec<String> = Vec::new();
    for id in ids {
        match results.iter().find(|(r, _)| r == id) {
            Some((_, Ok(()))) => switched.push(id.clone()),
            Some((_, Err(e))) => failed.push(format!("{}: {e}", name_of(id))),
            None => failed.push(format!("{}: no result", name_of(id))),
        }
    }
    // Windows can report a switch done and not keep it: check what the Startup service reads now.
    if failed.is_empty() {
        let fresh = backend.read_startup_profile_fresh()?;
        let mut kept: Vec<String> = Vec::new();
        for id in switched {
            if fresh.iter().any(|i| i.id == id && i.enabled != enabled) {
                failed.push(format!("{}: Windows didn't change it", name_of(&id)));
            } else {
                kept.push(id);
            }
        }
        switched = kept;
    }
    if failed.is_empty() {
        return Ok(());
    }
    if undo_on_failure && !switched.is_empty() {
        match backend.write_startup_profile(&switched, !enabled) {
            Ok(back) => {
                for (id, r) in back {
                    if let Err(e) = r {
                        failed.push(format!("{}: could not be put back: {e}", name_of(&id)));
                    }
                }
            }
            Err(e) => failed.push(format!("the items already changed could not be put back: {e}")),
        }
    }
    Err(failed.join("; "))
}

fn same_kind(a: &Val, b: &Val) -> bool {
    matches!((a, b), (Val::DnsAll { .. } | Val::DnsAdapters(_), Val::DnsAll { .. } | Val::DnsAdapters(_)))
        || matches!(
            (a, b),
            (
                Val::NicAll(_) | Val::NicAdapters(_) | Val::NicSaved(_),
                Val::NicAll(_) | Val::NicAdapters(_) | Val::NicSaved(_)
            )
        )
        || matches!(
            (a, b),
            (
                Val::RefreshMax | Val::DisplayModes(_) | Val::DisplaySaved(_),
                Val::RefreshMax | Val::DisplayModes(_) | Val::DisplaySaved(_)
            )
        )
        || matches!(
            (a, b),
            (Val::AudioAll { .. } | Val::AudioEndpoints { .. }, Val::AudioAll { .. } | Val::AudioEndpoints { .. })
        )
        || matches!(
            (a, b),
            (Val::StartupAll { .. } | Val::StartupItems(_), Val::StartupAll { .. } | Val::StartupItems(_))
        )
        || matches!((a, b), (Val::PowerSet(_) | Val::PowerPlans(_), Val::PowerSet(_) | Val::PowerPlans(_)))
        || std::mem::discriminant(a) == std::mem::discriminant(b)
}

/// The value a revert restores for one op, and whether it came from a saved original.
pub fn revert_target(op: &Op, original: Option<&Original>) -> (Val, bool) {
    revert_target_with(op, original, op.default_val())
}

/// `revert_target` with an explicit default (from `default_val_for`) used when no usable original is saved.
pub fn revert_target_with(op: &Op, original: Option<&Original>, default: Val) -> (Val, bool) {
    match original.map(Original::val) {
        Some(v) if same_kind(&v, &op.default_val()) => (v, true),
        _ => (default, false),
    }
}

/// Largest registry payload or list text a saved original may hold.
const MAX_SAVED_PAYLOAD: usize = 64 * 1024;

fn op_reg_path(op: &Op) -> Option<&'static str> {
    match op {
        Op::Reg { path, .. } | Op::RegListItem { path, .. } => Some(path),
        _ => None,
    }
}

/// Keeps only keys that are the op's own path or one of its ancestors (whole `\` segments,
/// case-insensitive, no empty or `..` segments). Anything else read from the database is dropped.
fn valid_created_keys(op: &Op, keys: &[String]) -> Vec<String> {
    let Some(path) = op_reg_path(op) else { return Vec::new() };
    let path = path.to_ascii_lowercase();
    keys.iter()
        .filter(|k| {
            if k.is_empty() || k.split('\\').any(|seg| seg.is_empty() || seg == "..") {
                return false;
            }
            let key = k.to_ascii_lowercase();
            path == key || path.strip_prefix(&key).is_some_and(|rest| rest.starts_with('\\'))
        })
        .cloned()
        .collect()
}

fn looks_like_guid(s: &str) -> bool {
    let inner = match s.strip_prefix('{').and_then(|r| r.strip_suffix('}')) {
        Some(i) => i,
        None => return false,
    };
    let parts: Vec<&str> = inner.split('-').collect();
    parts.len() == 5
        && parts.iter().zip([8usize, 4, 4, 4, 12]).all(|(p, n)| p.len() == n && p.bytes().all(|b| b.is_ascii_hexdigit()))
}

/// A link-local server may carry a zone index (`fe80::1%12`), which `Ipv6Addr` doesn't parse.
fn unscoped(s: &str) -> &str {
    s.split_once('%').map_or(s, |(addr, _)| addr)
}

fn sane_dns(list: &[crate::model::AdapterDns]) -> bool {
    use std::net::{Ipv4Addr, Ipv6Addr};
    list.iter().all(|a| {
        looks_like_guid(&a.guid)
            && a.v4.iter().all(|s| s.parse::<Ipv4Addr>().is_ok())
            && a.v6.as_ref().is_none_or(|l| l.iter().all(|s| unscoped(s).parse::<Ipv6Addr>().is_ok()))
            && a.doh.iter().all(|(s, _)| unscoped(s).parse::<std::net::IpAddr>().is_ok())
    })
}

/// Most monitors a saved display original may list.
const MAX_SAVED_DISPLAYS: usize = 32;

fn sane_display(list: &[DisplaySaved]) -> bool {
    (1..=MAX_SAVED_DISPLAYS).contains(&list.len())
        && list.iter().all(|d| {
            !d.key.is_empty()
                && d.key.chars().count() <= 512
                && !d.key.chars().any(char::is_control)
                && (1..=16384).contains(&d.width)
                && (1..=16384).contains(&d.height)
                && matches!(d.bpp, 8 | 16 | 24 | 32)
                && (2..=1000).contains(&d.hz)
        })
}

/// Most adapters a saved NIC original may list.
const MAX_SAVED_ADAPTERS: usize = 64;

fn sane_nic(list: &[NicSaved]) -> bool {
    list.len() <= MAX_SAVED_ADAPTERS
        && list.iter().all(|a| {
            looks_like_guid(&a.guid)
                && a.name.chars().count() <= 256
                && a.subkey.len() == 4
                && a.subkey.bytes().all(|b| b.is_ascii_digit())
                && match &a.value {
                    RegCurrent::Absent | RegCurrent::Dword(_) => true,
                    RegCurrent::Sz(s) => s.chars().count() <= 256 && !s.contains('\0'),
                    RegCurrent::Raw { .. } => false,
                }
        })
}

/// Most endpoints a saved audio original may list.
const MAX_SAVED_AUDIO: usize = 512;

fn sane_audio(want: AudioEffect, effect: AudioEffect, list: &[AudioEndpoint]) -> bool {
    effect == want
        && (1..=MAX_SAVED_AUDIO).contains(&list.len())
        && list.iter().all(|e| {
            crate::audio::valid_endpoint_guid(&e.guid)
                && e.name.chars().count() <= 256
                && !e.name.chars().any(char::is_control)
                && matches!(e.value, RegCurrent::Absent | RegCurrent::Dword(_))
        })
}

/// Most items a saved startup original may list.
const MAX_SAVED_STARTUP: usize = 512;

fn sane_startup(list: &[StartupItem]) -> bool {
    (1..=MAX_SAVED_STARTUP).contains(&list.len())
        && list.iter().enumerate().all(|(n, i)| {
            i.enabled
                && i.id.len() == 16
                && i.id.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
                && i.name.chars().count() <= 260
                && !i.name.chars().any(char::is_control)
                && !list[..n].iter().any(|o| o.id == i.id)
        })
}

/// A value read back from the database, checked and cleaned before it is written to the system.
/// `None` = treat as no saved original (the catalog default is used).
fn sane_original(op: &Op, original: Original) -> Option<Original> {
    let reg_ok = |v: &RegCurrent| match v {
        RegCurrent::Sz(s) => s.len() <= MAX_SAVED_PAYLOAD,
        RegCurrent::Raw { vtype, bytes } => *vtype <= 11 && bytes.len() <= MAX_SAVED_PAYLOAD,
        _ => true,
    };
    match original {
        Original::Reg { value, created_keys } => {
            reg_ok(&value).then(|| Original::Reg { value, created_keys: valid_created_keys(op, &created_keys) })
        }
        Original::ListItem(Some(s)) if s.len() > MAX_SAVED_PAYLOAD => None,
        Original::ListItemCreated { value, created_keys } => {
            if value.as_ref().is_some_and(|s| s.len() > MAX_SAVED_PAYLOAD) {
                return None;
            }
            Some(Original::ListItemCreated { value, created_keys: valid_created_keys(op, &created_keys) })
        }
        Original::Scheme { value, created } => {
            Some(Original::Scheme { value, created: created.into_iter().filter(|p| *p == PLAN_ULTIMATE).collect() })
        }
        Original::Dns(list) => sane_dns(&list).then_some(Original::Dns(list)),
        Original::Power(list) => match op {
            Op::PowerValue { .. } => {
                // A plan listed twice keeps its first (oldest) value.
                let mut unique: Vec<PlanValue> = Vec::with_capacity(list.len());
                for p in list {
                    if !unique.iter().any(|u| u.scheme == p.scheme) {
                        unique.push(p);
                    }
                }
                (1..=MAX_SAVED_PLANS).contains(&unique.len()).then_some(Original::Power(unique))
            }
            _ => None,
        },
        Original::Nic(list) => sane_nic(&list).then_some(Original::Nic(list)),
        Original::Display(list) => sane_display(&list).then_some(Original::Display(list)),
        Original::StartupItems(list) => match op {
            Op::StartupProfile => sane_startup(&list).then_some(Original::StartupItems(list)),
            _ => None,
        },
        Original::Audio { effect, list } => match op {
            Op::AudioFx { effect: want } => {
                // Rows saved by an older build may hold a value that can't be written back: those endpoints are left out.
                let list: Vec<AudioEndpoint> = list.into_iter().filter(|e| crate::audio::restorable(&e.value)).collect();
                sane_audio(*want, effect, &list).then_some(Original::Audio { effect, list })
            }
            _ => None,
        },
        other => Some(other),
    }
}

/// Names of the endpoints in a raw saved audio original whose value can't be written back.
fn dropped_audio_names(op: &Op, original: &Original) -> Vec<String> {
    match (op, original) {
        (Op::AudioFx { .. }, Original::Audio { list, .. }) => {
            list.iter().filter(|e| !crate::audio::restorable(&e.value)).map(|e| e.name.clone()).collect()
        }
        _ => Vec::new(),
    }
}

fn damaged_note(op: &Op) -> String {
    format!("The saved original for {} looked damaged and was ignored; the Windows default was used.", op.label())
}

fn detail_json(ops: &[(&Op, &Val, &Val)]) -> String {
    let list: Vec<_> = ops
        .iter()
        .map(|(op, from, to)| json!({"target": op.label(), "from": from.display(), "to": to.display()}))
        .collect();
    json!({ "ops": list }).to_string()
}

/// One write made (or attempted) in this run, with what is needed to undo it.
struct Undo<'a> {
    op: &'a Op,
    before: Val,
    created_keys: Vec<String>,
    /// The baseline row was inserted by this run.
    baseline_inserted: bool,
    wrote: bool,
    /// The saved original this run overwrote because the value had drifted; rolling back puts it back.
    replaced_original: Option<Original>,
}

/// Records `undo` (so a rollback sees it even when the write fails), writes `to`, then marks it written.
fn write_step<'a>(backend: &dyn Backend, done: &mut Vec<Undo<'a>>, undo: Undo<'a>, to: &Val) -> Result<(), String> {
    let op = undo.op;
    done.push(undo);
    write_val(backend, op, to).map_err(|e| format!("{}: {e}", op.label()))?;
    if let Some(last) = done.last_mut() {
        last.wrote = true;
    }
    Ok(())
}

fn hive_of(op: &Op) -> Option<Hive> {
    match op {
        Op::Reg { hive, .. } | Op::RegListItem { hive, .. } => Some(*hive),
        _ => None,
    }
}

/// Undoes this run's writes in reverse. Baseline rows inserted by the run go too, except where
/// the value couldn't be restored (the row is then the only record of the original).
fn roll_back(backend: &dyn Backend, store: &SharedStore, done: &[Undo<'_>], drop_baselines: bool) -> Result<(), String> {
    let mut problems = Vec::new();
    for undo in done.iter().rev() {
        let mut restored = true;
        // A multi-step write (a service's start type, then its delayed flag) can fail half-way, so
        // a write that returned an error may still have changed something: check, and restore.
        let must_check = !undo.wrote && !matches!(undo.op, Op::Reg { .. } | Op::RegListItem { .. } | Op::SpiBool { .. });
        let needs_write = if undo.wrote {
            true
        } else if must_check {
            // A power value is checked in the plans it was read from.
            let schemes = plan_schemes(&undo.before);
            !matches!(read_val_at(backend, undo.op, schemes.as_deref()), Ok(current) if satisfies(&current, &undo.before))
        } else {
            false
        };
        if needs_write
            && let Err(e) = write_val(backend, undo.op, &undo.before)
        {
            restored = false;
            problems.push(format!("{}: {e}", undo.op.label()));
        }
        if restored && let Some(hive) = hive_of(undo.op) {
            for key in &undo.created_keys {
                // Best effort: a key that gained content in the meantime is left alone anyway.
                let _ = backend.remove_key_if_empty(hive, key);
            }
        }
        if let Some(old) = &undo.replaced_original {
            let target = undo.op.key();
            let json = old.to_json();
            if let Err(e) = with_store(store, |s| s.baseline_replace_original(&target, &json)) {
                problems.push(format!("saved original for {}: {e}", undo.op.label()));
            }
        }
        if restored && drop_baselines && undo.baseline_inserted {
            let target = undo.op.key();
            if let Err(e) = with_store(store, |s| s.baseline_remove(&target)) {
                problems.push(format!("saved original for {}: {e}", undo.op.label()));
            }
        }
    }
    if problems.is_empty() { Ok(()) } else { Err(problems.join("; ")) }
}

/// Deletes a plan this app added, but never the one in use.
fn delete_plan_unless_active(backend: &dyn Backend, plan: u128) -> Result<(), String> {
    if backend.active_scheme()? == plan {
        return Ok(());
    }
    backend.delete_scheme(plan)
}

fn finish(store: &SharedStore, journal_id: i64, now: u64, outcome: &RunOutcome) {
    // A journal row we can't finish stays `pending` and is flagged on the next start.
    let _ = with_store(store, |s| s.journal_finish(journal_id, now, outcome.ok, &outcome.message));
}

fn failure_message(first: &str, rolled_back: Result<(), String>) -> String {
    match rolled_back {
        Ok(()) => format!("{first}; rolled back"),
        Err(e) => format!("{first}; rollback failed: {e}"),
    }
}

/// Runs `inner`, then stops SysMain again when the tweak uses the memory manager and SysMain was stopped before
/// (reading or writing the components starts it).
fn stopping_sysmain_again(backend: &dyn Backend, tweak: &Tweak, inner: impl FnOnce() -> RunOutcome) -> RunOutcome {
    let uses_mm = tweak.ops.iter().any(|op| matches!(op, Op::MmAgent { .. }));
    let stop_after = uses_mm && backend.sysmain_running() == Ok(false);
    let mut outcome = inner();
    if stop_after
        && backend.sysmain_running() == Ok(true)
        && let Err(e) = backend.stop_sysmain()
    {
        outcome.notes.push(format!("Couldn't stop SysMain again: {e}"));
    }
    outcome
}

/// The services the tweak sets to Disabled.
fn disabled_service_names(tweak: &Tweak) -> impl Iterator<Item = &'static str> {
    tweak.ops.iter().filter_map(|op| match op {
        Op::Service { name, set: StartType::Disabled, .. } => Some(*name),
        _ => None,
    })
}

/// Every service the tweak holds, whatever it sets.
fn service_names(tweak: &Tweak) -> impl Iterator<Item = &'static str> {
    tweak.ops.iter().filter_map(|op| match op {
        Op::Service { name, .. } => Some(*name),
        _ => None,
    })
}

/// Runs `inner`, then stops every service the tweak sets to Disabled that is disabled now but still running.
/// It acts on a changed run and on "Already applied." alike. A service that won't stop is a note, not a failure.
fn stopping_disabled_services(backend: &dyn Backend, tweak: &Tweak, inner: impl FnOnce() -> RunOutcome) -> RunOutcome {
    let mut outcome = inner();
    if !outcome.ok {
        return outcome;
    }
    for name in disabled_service_names(tweak) {
        if backend.read_service(name) == Ok(ServiceCurrent::Start(StartType::Disabled))
            && backend.service_running(name) == Ok(true)
            && let Err(e) = backend.stop_service(name)
        {
            outcome.notes.push(format!("{name} is disabled but still running until the next restart: {e}"));
        }
    }
    outcome
}

/// Runs `inner`, then starts again every service of the tweak whose start type this run changed to an automatic one
/// (apply stops a service it disables, and a Manual one stops at the next restart, so undoing should bring it back).
/// A service this run didn't change, or that isn't automatic now, is left as it is: an automatic service can be
/// stopped on purpose.
fn starting_enabled_services(backend: &dyn Backend, tweak: &Tweak, inner: impl FnOnce() -> RunOutcome) -> RunOutcome {
    let before: Vec<(&'static str, Option<ServiceCurrent>)> = service_names(tweak).map(|name| (name, backend.read_service(name).ok())).collect();
    let mut outcome = inner();
    if !outcome.ok {
        return outcome;
    }
    for (name, pre) in before {
        let now = backend.read_service(name).ok();
        if pre.is_some()
            && pre != now
            && matches!(now, Some(ServiceCurrent::Start(StartType::Auto | StartType::AutoDelayed)))
            && backend.service_running(name) == Ok(false)
            && let Err(e) = backend.start_service(name)
        {
            outcome.notes.push(format!("{name} couldn't be started now; it starts at the next restart: {e}"));
        }
    }
    outcome
}

pub fn apply(backend: &dyn Backend, store: &SharedStore, tweak: &Tweak, now: u64) -> RunOutcome {
    stopping_disabled_services(backend, tweak, || {
        stopping_sysmain_again(backend, tweak, || apply_inner(backend, store, tweak, now))
    })
}

fn apply_inner(backend: &dyn Backend, store: &SharedStore, tweak: &Tweak, now: u64) -> RunOutcome {
    match saved_previous_values(backend, store, tweak) {
        Err(e) => return RunOutcome::failed(e),
        Ok(Some(previous)) => return put_back(backend, store, tweak, &previous, now),
        Ok(None) => {}
    }
    let mut outcome = apply_normal(backend, store, tweak, now);
    if outcome.ok && outcome.changed {
        // Defensive: a normal apply makes any earlier "restored" record meaningless.
        if let Err(e) = clear_restored(store, tweak) {
            outcome.notes.push(format!("could not clear the restored values: {e}"));
        }
    }
    outcome
}

fn clear_restored(store: &SharedStore, tweak: &Tweak) -> Result<(), String> {
    for op in tweak.ops {
        let key = op.key();
        with_store(store, |s| s.restored_remove(&key))?;
    }
    Ok(())
}

/// The values a "Restore Windows default" replaced, per op, when they can still be put back.
/// `None` when there are none, or when they are stale (then they are deleted).
fn saved_previous_values(
    backend: &dyn Backend,
    store: &SharedStore,
    tweak: &Tweak,
) -> Result<Option<Vec<Option<Original>>>, String> {
    let mut rows: Vec<Option<RestoredRow>> = Vec::with_capacity(tweak.ops.len());
    for op in tweak.ops {
        let key = op.key();
        rows.push(with_store(store, |s| s.restored_get(&key)).map_err(|e| format!("{}: {e}", op.label()))?);
    }
    if rows.iter().all(Option::is_none) {
        return Ok(None);
    }
    let mut previous: Vec<Option<Original>> = Vec::with_capacity(rows.len());
    let mut valid = true;
    for (op, row) in tweak.ops.iter().zip(&rows) {
        let Some(row) = row else {
            previous.push(None);
            continue;
        };
        let saved = Original::from_json(&row.previous).ok().and_then(|o| sane_original(op, o));
        // The components only read while SysMain runs; a disabled SysMain must not clear the saved row.
        if matches!(op, Op::MmAgent { .. }) {
            backend.ensure_sysmain_running().map_err(|e| format!("{}: {e}", op.label()))?;
        }
        // Still exactly what the restore wrote?
        let current = read_val(backend, op);
        // An unreadable user right must not clear the saved row (nor be treated as changed).
        if matches!(current, Ok(Val::UserRightUnknown)) {
            return Err(format!("{}: {USER_RIGHT_UNREADABLE}", op.label()));
        }
        valid &= saved.is_some() && matches!(current, Ok(v) if satisfies(&v, &default_val_for(backend, op, &v)));
        previous.push(saved);
    }
    if valid {
        return Ok(Some(previous));
    }
    clear_restored(store, tweak)?;
    Ok(None)
}

/// Writes back the values a "Restore Windows default" replaced. No saved originals are recorded.
fn put_back(backend: &dyn Backend, store: &SharedStore, tweak: &Tweak, previous: &[Option<Original>], now: u64) -> RunOutcome {
    struct Item<'a> {
        op: &'a Op,
        before: Val,
        to: Val,
    }
    let mut items: Vec<Item<'_>> = Vec::new();
    for (op, prev) in tweak.ops.iter().zip(previous) {
        let Some(prev) = prev else { continue };
        // A power value is read from the plans it is put back to.
        let to = prev.val();
        let schemes = plan_schemes(&to);
        let before = match read_val_at(backend, op, schemes.as_deref()) {
            Ok(v) => v,
            Err(e) => return RunOutcome::failed(format!("{}: {e}", op.label())),
        };
        if before == Val::UserRightUnknown {
            return RunOutcome::failed(USER_RIGHT_UNREADABLE.to_owned());
        }
        if !before.is_present() {
            continue;
        }
        if !satisfies(&before, &to) {
            items.push(Item { op, before, to });
        }
    }
    if items.is_empty() {
        return match clear_restored(store, tweak) {
            Ok(()) => RunOutcome::unchanged("Nothing to put back."),
            Err(e) => RunOutcome::failed(e),
        };
    }

    let detail = detail_json(&items.iter().map(|i| (i.op, &i.before, &i.to)).collect::<Vec<_>>());
    let journal_id = match with_store(store, |s| s.journal_begin(now, "tweaks.apply", tweak.id, &detail)) {
        Ok(id) => id,
        Err(e) => return RunOutcome::failed(format!("Could not record the change in the journal: {e}")),
    };

    let mut done: Vec<Undo<'_>> = Vec::new();
    let mut error = None;
    for item in &items {
        let undo = Undo {
            op: item.op,
            before: item.before.clone(),
            created_keys: Vec::new(),
            baseline_inserted: false,
            wrote: false,
            replaced_original: None,
        };
        if let Err(e) = write_step(backend, &mut done, undo, &item.to) {
            error = Some(e);
            break;
        }
    }

    let outcome = match error {
        // The restored rows stay: the previous values are still what a later apply puts back.
        Some(first) => {
            let rolled_back = roll_back(backend, store, &done, false);
            RunOutcome::failed(failure_message(&first, rolled_back))
        }
        None => {
            let mut notes = Vec::new();
            if let Err(e) = clear_restored(store, tweak) {
                notes.push(format!("could not clear the restored values: {e}"));
            }
            RunOutcome {
                ok: true,
                changed: true,
                message: format!("put back {} previous value(s)", items.len()),
                wrote_policy: items.iter().any(|i| i.op.is_policy()),
                notes,
            }
        }
    };
    finish(store, journal_id, now, &outcome);
    outcome
}

fn apply_normal(backend: &dyn Backend, store: &SharedStore, tweak: &Tweak, now: u64) -> RunOutcome {
    let mut todo: Vec<(&Op, Val)> = Vec::new();
    for op in tweak.ops {
        match read_val(backend, op) {
            Err(e) => return RunOutcome::failed(format!("{}: {e}", op.label())),
            Ok(Val::UserRightUnknown) => return RunOutcome::failed(USER_RIGHT_UNREADABLE.to_owned()),
            // Without SysMain the memory-manager tweak can't run; that is an error, not a silent skip.
            Ok(v) if !v.is_present() && matches!(op, Op::MmAgent { .. }) => {
                return RunOutcome::failed(format!("{}: {SYSMAIN_OFF}", op.label()));
            }
            Ok(v) if !v.is_present() || satisfies(&v, &op.set_val()) => {}
            Ok(v) => todo.push((op, v)),
        }
    }
    if todo.is_empty() {
        return RunOutcome::unchanged("Already applied.");
    }

    let sets: Vec<Val> = todo.iter().map(|(op, _)| op.set_val()).collect();
    let detail = detail_json(&todo.iter().zip(&sets).map(|((op, from), to)| (*op, from, to)).collect::<Vec<_>>());
    let journal_id = match with_store(store, |s| s.journal_begin(now, "tweaks.apply", tweak.id, &detail)) {
        Ok(id) => id,
        Err(e) => return RunOutcome::failed(format!("Could not record the change in the journal: {e}")),
    };

    let mut done: Vec<Undo<'_>> = Vec::new();
    let mut error = None;
    for (op, _) in &todo {
        if let Err(e) = apply_one(backend, store, tweak, op, now, &mut done) {
            error = Some(e);
            break;
        }
    }

    let outcome = match error {
        None => RunOutcome {
            ok: true,
            changed: true,
            message: format!("applied {} change(s)", done.iter().filter(|u| u.wrote).count()),
            wrote_policy: done.iter().any(|u| u.op.is_policy()),
            notes: Vec::new(),
        },
        Some(first) => {
            let rolled_back = roll_back(backend, store, &done, true);
            RunOutcome::failed(failure_message(&first, rolled_back))
        }
    };
    finish(store, journal_id, now, &outcome);
    outcome
}

fn apply_one<'a>(
    backend: &dyn Backend,
    store: &SharedStore,
    tweak: &Tweak,
    op: &'a Op,
    now: u64,
    done: &mut Vec<Undo<'a>>,
) -> Result<(), String> {
    let label = op.label();
    // The components can only be read (and so captured as the original) while SysMain runs.
    if matches!(op, Op::MmAgent { .. }) {
        backend.ensure_sysmain_running().map_err(|e| format!("{label}: {e}"))?;
    }
    let before = read_val(backend, op).map_err(|e| format!("{label}: {e}"))?;
    if before == Val::UserRightUnknown {
        return Err(USER_RIGHT_UNREADABLE.to_owned());
    }
    if !before.is_present() {
        // A memory-manager tweak without SysMain is an error, not a silent skip.
        if matches!(op, Op::MmAgent { .. }) {
            return Err(format!("{label}: {SYSMAIN_OFF}"));
        }
        return Ok(());
    }
    if let Val::PowerPlans(list) = &before
        && list.len() > MAX_SAVED_PLANS
    {
        return Err(format!("{label}: more than {MAX_SAVED_PLANS} power plans"));
    }
    let created_keys = match op {
        Op::Reg { hive, path, .. } | Op::RegListItem { hive, path, .. } => backend.missing_keys(*hive, path).map_err(|e| format!("{label}: {e}"))?,
        _ => Vec::new(),
    };
    let original = match (op, &before) {
        (Op::PowerPlan { .. }, _) => Original::from_val(&before, Vec::new()),
        _ => Original::from_val(&before, created_keys.clone()),
    }
    .ok_or_else(|| format!("{label}: nothing to save"))?;
    let row = BaselineRow { target: op.key(), tweak_id: tweak.id.to_owned(), original: original.to_json(), captured_at: now };
    let baseline_inserted =
        with_store(store, |s| s.baseline_insert_if_absent(&row)).map_err(|e| format!("{label}: could not save the original: {e}"))?;
    let mut replaced_original = None;
    if !baseline_inserted && matches!(op, Op::DisplayRefreshMax) {
        merge_display_baseline(store, op, &before).map_err(|e| format!("{label}: could not save the original: {e}"))?;
    } else if !baseline_inserted && matches!(op, Op::AudioFx { .. }) {
        merge_audio_baseline(store, op, &before).map_err(|e| format!("{label}: could not save the original: {e}"))?;
    } else if !baseline_inserted && matches!(op, Op::Nic { .. }) {
        merge_nic_baseline(store, op, &before).map_err(|e| format!("{label}: could not save the original: {e}"))?;
    } else if !baseline_inserted && matches!(op, Op::PowerValue { .. }) {
        merge_power_baseline(store, op, &before).map_err(|e| format!("{label}: could not save the original: {e}"))?;
    } else if !baseline_inserted
        && !matches!(op, Op::PowerPlan { .. } | Op::Dns { .. } | Op::Nic { .. } | Op::DisplayRefreshMax | Op::AudioFx { .. } | Op::StartupProfile)
    {
        replaced_original =
            recapture_if_drifted(store, op, &before, &created_keys).map_err(|e| format!("{label}: could not save the original: {e}"))?;
    }

    // Recorded before the write so a failed or half-done write is still cleaned up.
    // The startup baseline is merged only after the write returned Ok: a failed (self-undone) write must leave the row alone.
    let startup_before = (!baseline_inserted && matches!(op, Op::StartupProfile)).then(|| before.clone());
    // A power value is written to exactly the plans it was read from, so the saved original covers every plan changed.
    let to = match (op, &before) {
        (Op::PowerValue { set, .. }, Val::PowerPlans(list)) => {
            Val::PowerPlans(list.iter().map(|p| PlanValue { scheme: p.scheme, value: *set }).collect())
        }
        _ => op.set_val(),
    };
    let undo = Undo { op, before, created_keys, baseline_inserted, wrote: false, replaced_original };
    write_step(backend, done, undo, &to)?;
    if let Some(before) = startup_before {
        merge_startup_baseline(store, op, &before).map_err(|e| format!("{label}: could not save the original: {e}"))?;
    }
    Ok(())
}

/// A saved original no longer reproduces the value found now (something else changed it since):
/// the current value becomes the saved original, keeping the keys recorded as created. Returns the
/// original it replaced, or `None` when nothing was replaced.
fn recapture_if_drifted(store: &SharedStore, op: &Op, before: &Val, created_keys: &[String]) -> Result<Option<Original>, String> {
    let target = op.key();
    let Some(row) = with_store(store, |s| s.baseline_get(&target))? else { return Ok(None) };
    let Ok(raw) = Original::from_json(&row.original) else { return Ok(None) };
    let Some(saved) = sane_original(op, raw.clone()) else { return Ok(None) };
    if satisfies(before, &op.set_val()) || satisfies(before, &revert_target(op, Some(&saved)).0) {
        return Ok(None);
    }
    let mut keys = match &saved {
        Original::Reg { created_keys, .. } | Original::ListItemCreated { created_keys, .. } => created_keys.clone(),
        _ => Vec::new(),
    };
    for key in created_keys {
        if !keys.contains(key) {
            keys.push(key.clone());
        }
    }
    let Some(new) = Original::from_val(before, keys) else { return Ok(None) };
    let json = new.to_json();
    with_store(store, |s| s.baseline_replace_original(&target, &json))?;
    Ok(Some(raw))
}

/// A monitor connected (or a resolution changed) after the first apply must also be undone to its own
/// pre-apply rate: its current rate is appended to the saved original. Saved entries are never overwritten
/// (they hold the oldest original). An unreadable row or one of another kind is left alone.
fn merge_display_baseline(store: &SharedStore, op: &Op, before: &Val) -> Result<(), String> {
    let target = op.key();
    let Some(row) = with_store(store, |s| s.baseline_get(&target))? else { return Ok(()) };
    let Ok(Original::Display(mut saved)) = Original::from_json(&row.original) else { return Ok(()) };
    let Val::DisplayModes(now) = before else { return Ok(()) };
    let before_len = saved.len();
    for m in now {
        if saved.len() >= MAX_SAVED_DISPLAYS {
            break;
        }
        if !saved.iter().any(|s| crate::model::same_monitor(m, s)) {
            saved.push(m.saved());
        }
    }
    if saved.len() == before_len {
        return Ok(());
    }
    let json = Original::Display(saved).to_json();
    with_store(store, |s| s.baseline_replace_original(&target, &json)).map(|_| ())
}

/// An endpoint that appeared after the first apply must also be undone to its own pre-apply value: it is
/// appended to the saved original. Saved entries are never overwritten (they hold the oldest original).
/// An unreadable or insane row, one of another kind, or a merge past the cap leaves the row alone.
fn merge_audio_baseline(store: &SharedStore, op: &Op, before: &Val) -> Result<(), String> {
    let target = op.key();
    let Some(row) = with_store(store, |s| s.baseline_get(&target))? else { return Ok(()) };
    let Ok(raw) = Original::from_json(&row.original) else { return Ok(()) };
    // Merge into the RAW list so legacy entries dropped by sane_original stay in the row (and keep their note).
    let Original::Audio { list: mut saved, .. } = raw.clone() else { return Ok(()) };
    let Some(Original::Audio { effect, .. }) = sane_original(op, raw) else { return Ok(()) };
    let Val::AudioEndpoints { effect: now_effect, list: now } = before else { return Ok(()) };
    if *now_effect != effect {
        return Ok(());
    }
    let new: Vec<&AudioEndpoint> = now.iter().filter(|n| !saved.iter().any(|s| s.guid.eq_ignore_ascii_case(&n.guid))).collect();
    if new.is_empty() || saved.len() + new.len() > MAX_SAVED_AUDIO {
        return Ok(());
    }
    saved.extend(new.into_iter().cloned());
    let json = Original::Audio { effect, list: saved }.to_json();
    with_store(store, |s| s.baseline_replace_original(&target, &json)).map(|_| ())
}

/// Items this run switched off (enabled before it) that the saved original doesn't list yet are appended, so a
/// revert re-enables them too. Saved entries are never overwritten, and an item that was already off before the run
/// (so not tweak-disabled) is never added. An unreadable or insane row, one of another kind, or a merge past the cap
/// leaves the row alone.
fn merge_startup_baseline(store: &SharedStore, op: &Op, before: &Val) -> Result<(), String> {
    let target = op.key();
    let Some(row) = with_store(store, |s| s.baseline_get(&target))? else { return Ok(()) };
    let Ok(raw) = Original::from_json(&row.original) else { return Ok(()) };
    let Some(Original::StartupItems(mut saved)) = sane_original(op, raw) else { return Ok(()) };
    let Val::StartupItems(now) = before else { return Ok(()) };
    let new: Vec<&StartupItem> = now.iter().filter(|n| n.enabled && !saved.iter().any(|s| s.id == n.id)).collect();
    if new.is_empty() || saved.len() + new.len() > MAX_SAVED_STARTUP {
        return Ok(());
    }
    saved.extend(new.into_iter().cloned());
    let json = Original::StartupItems(saved).to_json();
    with_store(store, |s| s.baseline_replace_original(&target, &json)).map(|_| ())
}

/// An adapter that appeared after the first apply must also be undone to its own pre-apply value: it is
/// appended to the saved original. Saved entries are never overwritten (they hold the oldest original).
/// An unreadable or insane row, one of another kind, or a merge past the cap leaves the row alone.
fn merge_nic_baseline(store: &SharedStore, op: &Op, before: &Val) -> Result<(), String> {
    let target = op.key();
    let Some(row) = with_store(store, |s| s.baseline_get(&target))? else { return Ok(()) };
    let Ok(raw) = Original::from_json(&row.original) else { return Ok(()) };
    let Some(Original::Nic(mut saved)) = sane_original(op, raw) else { return Ok(()) };
    let Val::NicAdapters(now) = before else { return Ok(()) };
    let new: Vec<&NicValue> = now.iter().filter(|n| !saved.iter().any(|s| s.guid.eq_ignore_ascii_case(&n.guid))).collect();
    if new.is_empty() || saved.len() + new.len() > MAX_SAVED_ADAPTERS {
        return Ok(());
    }
    saved.extend(
        new.into_iter().map(|a| NicSaved { guid: a.guid.clone(), name: a.name.clone(), subkey: a.subkey.clone(), value: a.value.clone() }),
    );
    let json = Original::Nic(saved).to_json();
    with_store(store, |s| s.baseline_replace_original(&target, &json)).map(|_| ())
}

/// A plan changed after the first apply (another active plan, or a plan added since) must also be undone to its own
/// pre-apply value: it is appended to the saved original. Saved entries are never overwritten (they hold the oldest
/// original). An unreadable or insane row, one of another kind, or a merge past the cap leaves the row alone.
fn merge_power_baseline(store: &SharedStore, op: &Op, before: &Val) -> Result<(), String> {
    let target = op.key();
    let Some(row) = with_store(store, |s| s.baseline_get(&target))? else { return Ok(()) };
    let Ok(raw) = Original::from_json(&row.original) else { return Ok(()) };
    let Some(Original::Power(mut saved)) = sane_original(op, raw) else { return Ok(()) };
    let Val::PowerPlans(now) = before else { return Ok(()) };
    let new: Vec<PlanValue> = now.iter().filter(|n| !saved.iter().any(|s| s.scheme == n.scheme)).copied().collect();
    if new.is_empty() {
        return Ok(());
    }
    if saved.len() + new.len() > MAX_SAVED_PLANS {
        return Err(format!("more than {MAX_SAVED_PLANS} power plans to save"));
    }
    saved.extend(new);
    let json = Original::Power(saved).to_json();
    with_store(store, |s| s.baseline_replace_original(&target, &json)).map(|_| ())
}

pub fn revert(backend: &dyn Backend, store: &SharedStore, tweak: &Tweak, now: u64) -> RunOutcome {
    starting_enabled_services(backend, tweak, || {
        stopping_sysmain_again(backend, tweak, || revert_inner(backend, store, tweak, now))
    })
}

fn revert_inner(backend: &dyn Backend, store: &SharedStore, tweak: &Tweak, now: u64) -> RunOutcome {
    struct Step<'a> {
        op: &'a Op,
        before: Val,
        target: Val,
    }
    let mut steps: Vec<Step<'_>> = Vec::new();
    let mut originals: Vec<Option<Original>> = Vec::new();
    let mut notes: Vec<String> = Vec::new();

    // Read every row first: a baseline removed mid-loop must not change which ops count as unsaved.
    let mut rows: Vec<Option<BaselineRow>> = Vec::with_capacity(tweak.ops.len());
    for op in tweak.ops {
        let key = op.key();
        match with_store(store, |s| s.baseline_get(&key)) {
            Ok(row) => rows.push(row),
            Err(e) => return RunOutcome::failed(format!("{}: {e}", op.label())),
        }
    }
    let had_baseline = rows.iter().any(Option::is_some);

    for (i, op) in tweak.ops.iter().enumerate() {
        let key = op.key();
        let row = rows[i].take();
        // The app never changed an op without a row when the tweak has others: leave it alone.
        if had_baseline && row.is_none() {
            originals.push(None);
            continue;
        }
        // An unreadable saved value is treated as missing; clearing it at the end repairs the row.
        let original = row.and_then(|r| Original::from_json(&r.original).ok());
        let mut original = match original {
            Some(o) => {
                let dropped = dropped_audio_names(op, &o);
                let sane = sane_original(op, o);
                if sane.is_none() {
                    notes.push(damaged_note(op));
                } else {
                    for name in dropped {
                        notes.push(format!("{name}: its original value wasn't a number, so it was left as it is."));
                    }
                }
                sane
            }
            None => None,
        };

        // A power value goes back to the plans it was read from (those that still exist), else to the plans it covers now.
        let mut schemes: Option<Vec<u128>> = None;
        if let (Op::PowerValue { .. }, Some(Original::Power(list))) = (op, &original) {
            let installed = match backend.schemes() {
                Ok(list) => list,
                Err(e) => return RunOutcome::failed(format!("{}: {e}", op.label())),
            };
            let (kept, gone): (Vec<PlanValue>, Vec<PlanValue>) = list.iter().partition(|p| installed.contains(&p.scheme));
            if kept.is_empty() {
                if let Err(e) = with_store(store, |st| st.baseline_remove(&key)) {
                    return RunOutcome::failed(format!("{}: {e}", op.label()));
                }
                let what = if gone.len() == 1 { "the power plan it was changed on no longer exists" } else { "the power plans it was changed on no longer exist" };
                notes.push(format!("{}: {what}", op.label()));
                originals.push(None);
                continue;
            }
            if !gone.is_empty() {
                notes.push(format!("{}: {} of the power plans it was changed on no longer exist", op.label(), gone.len()));
            }
            schemes = Some(kept.iter().map(|p| p.scheme).collect());
            original = Some(Original::Power(kept));
        }
        // A disabled SysMain would read as "not present", end with no step and drop the saved original: stop first.
        if matches!(op, Op::MmAgent { .. })
            && let Err(e) = backend.ensure_sysmain_running()
        {
            return RunOutcome::failed(format!("{}: {e}", op.label()));
        }
        let before = match read_val_at(backend, op, schemes.as_deref()) {
            Ok(v) => v,
            Err(e) => return RunOutcome::failed(format!("{}: {e}", op.label())),
        };
        if before == Val::UserRightUnknown {
            return RunOutcome::failed(USER_RIGHT_UNREADABLE.to_owned());
        }
        if before.is_present() {
            let (mut target, from_saved) = revert_target_with(op, original.as_ref(), default_val_for(backend, op, &before));
            // A plan that was active before may have been deleted since: fall back to the default.
            if let (true, Op::PowerPlan { .. }, Val::Scheme(SchemeCurrent::Active(plan))) = (from_saved, op, &target) {
                match backend.scheme_exists(*plan) {
                    Ok(true) => {}
                    Ok(false) => target = op.default_val(),
                    Err(e) => return RunOutcome::failed(format!("{}: {e}", op.label())),
                }
            }
            if !satisfies(&before, &target) {
                steps.push(Step { op, before, target });
            }
        }
        originals.push(original);
    }

    if steps.is_empty() {
        if !had_baseline {
            return RunOutcome::unchanged("Nothing to revert.");
        }
        // The plan may already be back while an Ultimate plan an older version added still lingers.
        remove_created_plans(backend, tweak, &originals, &mut notes);
        return match clear_baselines(store, tweak) {
            Ok(()) => RunOutcome { notes, ..RunOutcome::unchanged("Already at the original value.") },
            Err(e) => RunOutcome::failed(e),
        };
    }

    let targets: Vec<&Val> = steps.iter().map(|s| &s.target).collect();
    let detail = detail_json(&steps.iter().zip(&targets).map(|(s, to)| (s.op, &s.before, *to)).collect::<Vec<_>>());
    let journal_id = match with_store(store, |s| s.journal_begin(now, "tweaks.revert", tweak.id, &detail)) {
        Ok(id) => id,
        Err(e) => return RunOutcome::failed(format!("Could not record the change in the journal: {e}")),
    };

    // Set outside this app: keep what is about to be replaced so a later Apply can put it back.
    let mut put_keys: Vec<String> = Vec::new();
    if !had_baseline {
        // Older rows for ops outside this run must not survive a second restore.
        if let Err(e) = clear_restored(store, tweak) {
            let outcome = RunOutcome::failed(e);
            finish(store, journal_id, now, &outcome);
            return outcome;
        }
        let mut problem = None;
        for step in &steps {
            let previous = Original::from_val(&step.before, Vec::new());
            // Every startup item is off now, so there is nothing a later apply could put back: no row is kept.
            if previous.is_none() && matches!(step.op, Op::StartupProfile) {
                continue;
            }
            let Some(previous) = previous else {
                problem = Some(format!(
                    "{}: its current value can't be saved, so restoring the default couldn't be undone; nothing was changed",
                    step.op.label()
                ));
                break;
            };
            let row = RestoredRow {
                target: step.op.key(),
                tweak_id: tweak.id.to_owned(),
                previous: previous.to_json(),
                restored_at: now,
            };
            if with_store(store, |s| s.restored_put(&row)).is_err() {
                problem = Some("could not save the current values".to_owned());
                break;
            }
            put_keys.push(row.target);
        }
        if let Some(message) = problem {
            for key in &put_keys {
                let _ = with_store(store, |s| s.restored_remove(key));
            }
            let outcome = RunOutcome::failed(message);
            finish(store, journal_id, now, &outcome);
            return outcome;
        }
    }

    let mut done: Vec<Undo<'_>> = Vec::new();
    let mut error = None;
    for step in &steps {
        let undo = Undo {
            op: step.op,
            before: step.before.clone(),
            created_keys: Vec::new(),
            baseline_inserted: false,
            wrote: false,
            replaced_original: None,
        };
        if let Err(e) = write_step(backend, &mut done, undo, &step.target) {
            error = Some(e);
            break;
        }
    }

    let outcome = match error {
        Some(first) => {
            // Baseline rows stay: the original is still what a later revert must restore.
            let rolled_back = roll_back(backend, store, &done, false);
            for key in &put_keys {
                let _ = with_store(store, |s| s.restored_remove(key));
            }
            RunOutcome::failed(failure_message(&first, rolled_back))
        }
        None => {
            if !had_baseline {
                notes.push("Apply puts the previous values back.".to_owned());
            }
            remove_created_keys(backend, tweak, &originals, &mut notes);
            remove_created_plans(backend, tweak, &originals, &mut notes);
            if let Err(e) = clear_baselines(store, tweak) {
                notes.push(format!("could not clear the saved original: {e}"));
            }
            RunOutcome {
                ok: true,
                changed: true,
                message: format!("reverted {} change(s)", steps.len()),
                wrote_policy: steps.iter().any(|s| s.op.is_policy()),
                notes,
            }
        }
    };
    finish(store, journal_id, now, &outcome);
    outcome
}

/// Removes the registry keys this app created, deepest first, but only those that are empty now.
fn remove_created_keys(backend: &dyn Backend, tweak: &Tweak, originals: &[Option<Original>], notes: &mut Vec<String>) {
    let mut keys: Vec<(Hive, String)> = Vec::new();
    for (op, original) in tweak.ops.iter().zip(originals) {
        let created_keys = match original {
            Some(Original::Reg { value: crate::model::RegCurrent::Absent, created_keys })
            | Some(Original::ListItemCreated { created_keys, .. }) => created_keys,
            _ => continue,
        };
        if let Some(hive) = hive_of(op) {
            for key in created_keys {
                if !keys.iter().any(|(h, k)| *h == hive && k.eq_ignore_ascii_case(key)) {
                    keys.push((hive, key.clone()));
                }
            }
        }
    }
    keys.sort_by_key(|(_, key)| std::cmp::Reverse(key.matches('\\').count()));
    for (hive, key) in keys {
        if let Err(e) = backend.remove_key_if_empty(hive, &key) {
            notes.push(format!("couldn't remove the empty key {key}: {e}"));
        }
    }
}

/// Removes the power plans this app added, except the one in use now.
fn remove_created_plans(backend: &dyn Backend, tweak: &Tweak, originals: &[Option<Original>], notes: &mut Vec<String>) {
    let mut plans: Vec<u128> = Vec::new();
    for (op, original) in tweak.ops.iter().zip(originals) {
        if let (Op::PowerPlan { .. }, Some(Original::Scheme { created, .. })) = (op, original) {
            for plan in created {
                if !plans.contains(plan) {
                    plans.push(*plan);
                }
            }
        }
    }
    for plan in plans {
        if let Err(e) = delete_plan_unless_active(backend, plan) {
            notes.push(format!("couldn't remove the power plan this app added: {e}"));
        }
    }
}

fn clear_baselines(store: &SharedStore, tweak: &Tweak) -> Result<(), String> {
    for op in tweak.ops {
        let key = op.key();
        with_store(store, |s| s.baseline_remove(&key))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use store::JournalRow;

    use super::*;
    use crate::backend::fake::{FakeBackend, test_dword, test_tweak};
    use crate::model::{fmt_guid, CapabilityCurrent, FeatureCurrent, PLAN_BALANCED, PLAN_HIGH, PowerLine, PowerPlan, PowerScope, RegCurrent, ServiceCurrent, StartType};

    const HKCU: Hive = Hive::Hkcu;

    fn new_store() -> SharedStore {
        Arc::new(Mutex::new(Store::open_in_memory().unwrap()))
    }

    fn saved(store: &SharedStore, op: &Op) -> Option<Original> {
        let row = store.lock().unwrap().baseline_get(&op.key()).unwrap()?;
        Some(Original::from_json(&row.original).unwrap())
    }

    fn journal(store: &SharedStore) -> Vec<JournalRow> {
        store.lock().unwrap().journal_recent("tweaks.", 20).unwrap()
    }

    fn one(path: &'static str, name: &'static str) -> Tweak {
        test_tweak("ui.t", vec![test_dword(path, name, 1, None)])
    }

    #[test]
    fn list_item_round_trip_touches_only_its_own_entry() {
        let (fake, store) = (FakeBackend::default(), new_store());
        let item = |key: &'static str| Op::RegListItem {
            hive: HKCU,
            path: r"D\U",
            name: "G",
            key,
            set: "1",
            default: None,
        };
        let t = test_tweak("gaming.w", vec![item("SwapEffectUpgradeEnable"), item("VRROptimizeEnable")]);
        fake.set_reg(HKCU, r"D\U", "G", RegCurrent::Sz("AutoHDREnable=1;".into()));
        let out = apply(&fake, &store, &t, 100);
        assert!(out.ok && out.changed, "{}", out.message);
        assert_eq!(
            fake.reg(HKCU, r"D\U", "G"),
            RegCurrent::Sz("AutoHDREnable=1;SwapEffectUpgradeEnable=1;VRROptimizeEnable=1;".into())
        );
        assert_eq!(saved(&store, &t.ops[0]), Some(Original::ListItem(None)));
        // Another app changes an unrelated entry meanwhile.
        fake.set_reg(HKCU, r"D\U", "G", RegCurrent::Sz("AutoHDREnable=0;SwapEffectUpgradeEnable=1;VRROptimizeEnable=1;".into()));
        let back = revert(&fake, &store, &t, 101);
        assert!(back.ok && back.changed, "{}", back.message);
        assert_eq!(fake.reg(HKCU, r"D\U", "G"), RegCurrent::Sz("AutoHDREnable=0;".into()));

        // A non-text value is never overwritten.
        fake.set_reg(HKCU, r"D\U", "G", RegCurrent::Dword(5));
        assert!(!apply(&fake, &store, &t, 102).ok);
        assert_eq!(fake.reg(HKCU, r"D\U", "G"), RegCurrent::Dword(5));
    }

    #[test]
    fn spi_bool_round_trip_restores_the_saved_value() {
        let (fake, store) = (FakeBackend::default(), new_store());
        let t = test_tweak(
            "ui.s",
            vec![
                Op::SpiBool { name: "MenuAnimation", get: 0x1002, set_action: 0x1003, set: false, default: true },
                Op::SpiBool { name: "TooltipAnimation", get: 0x1016, set_action: 0x1017, set: false, default: true },
            ],
        );
        fake.set_spi(0x1016, false);
        let out = apply(&fake, &store, &t, 100);
        assert!(out.ok && out.changed, "{}", out.message);
        assert!(!fake.spi(0x1002) && !fake.spi(0x1016));
        assert_eq!(saved(&store, &t.ops[0]), Some(Original::Spi(true)));
        let back = revert(&fake, &store, &t, 101);
        assert!(back.ok && back.changed, "{}", back.message);
        assert!(fake.spi(0x1002));
        assert!(!fake.spi(0x1016), "a setting that was already off stays off");
    }

    const APPS: &[&str] = &["Microsoft.Todos", "Microsoft.BingNews", "MSTeams", "Microsoft.Copilot"];

    fn appx_tweak() -> Tweak {
        test_tweak("features.apps", vec![Op::AppxRemove { packages: APPS }])
    }

    #[test]
    fn appx_apply_removes_the_listed_apps_saves_a_baseline_and_revert_allows_them() {
        let (fake, store) = (FakeBackend::default(), new_store());
        let t = appx_tweak();
        fake.set_appx(&["Microsoft.Todos", "MSTeams", "Microsoft.WindowsStore"]);
        let out = apply(&fake, &store, &t, 100);
        assert!(out.ok && out.changed, "{}", out.message);
        assert_eq!(fake.appx(), vec!["Microsoft.WindowsStore".to_owned()]);
        assert_eq!(read_val(&fake, &t.ops[0]), Ok(Val::Appx(AppxCurrent::Removed)));
        assert_eq!(
            saved(&store, &t.ops[0]),
            Some(Original::Appx(vec!["MSTeams".to_owned(), "Microsoft.Todos".to_owned()]))
        );
        assert!(!fake.appx_allowed());
        let back = revert(&fake, &store, &t, 101);
        assert!(back.ok && back.changed, "{}", back.message);
        assert!(fake.appx_allowed());
        // Reverting reinstalls nothing.
        assert_eq!(fake.appx(), vec!["Microsoft.WindowsStore".to_owned()]);
    }

    #[test]
    fn appx_apply_on_a_clean_pc_changes_nothing() {
        let (fake, store) = (FakeBackend::default(), new_store());
        let t = appx_tweak();
        fake.set_appx(&["Microsoft.WindowsStore"]);
        let out = apply(&fake, &store, &t, 100);
        assert!(out.ok && !out.changed, "{}", out.message);
        assert!(fake.calls().iter().all(|c| !c.starts_with("remove_appx")));
    }

    #[test]
    fn appx_failing_write_fails_the_tweak() {
        let (fake, store) = (FakeBackend::default(), new_store());
        let t = appx_tweak();
        fake.set_appx(&["Microsoft.Todos"]);
        fake.fail_writes_to("appx");
        let out = apply(&fake, &store, &t, 100);
        assert!(!out.ok, "{}", out.message);
        assert_eq!(fake.appx(), vec!["Microsoft.Todos".to_owned()]);
    }

    #[test]
    fn spi_original_round_trips_through_json() {
        for b in [true, false] {
            assert_eq!(Original::from_json(&Original::Spi(b).to_json()), Ok(Original::Spi(b)));
        }
        assert_eq!(Original::Spi(false).to_json(), r#"{"spi":false}"#);
    }

    #[test]
    fn wcg_mixed_original_round_trips_and_reverts_per_display() {
        for o in [Original::WcgMixed(vec!["a".to_owned(), "b".to_owned()]), Original::Wcg(true), Original::Wcg(false)] {
            assert_eq!(Original::from_json(&o.to_json()), Ok(o));
        }
        assert_eq!(Original::from_json(r#"{"wcg":true}"#), Ok(Original::Wcg(true)));
        assert!(Original::from_json(r#"{"wcg":{"on":[]}}"#).is_err());
        assert!(Original::from_json(r#"{"wcg":{"on":[1]}}"#).is_err());
        assert!(Original::from_json(r#"{"wcg":{"on":["a
b"]}}"#).is_err());

        let fake = FakeBackend::default();
        fake.set_wcg(Some(false));
        let op = Op::DisplayWcg { set: false, default: false };
        let orig = Original::WcgMixed(vec!["a".to_owned()]);
        let (target, from_saved) = revert_target(&op, Some(&orig));
        assert!(from_saved);
        write_val(&fake, &op, &target).unwrap();
        let calls = fake.calls();
        assert!(calls.contains(&"write_wcg_displays a".to_owned()), "{calls:?}");
        assert!(!calls.iter().any(|c| c == "write_wcg true"), "{calls:?}");
    }

    #[test]
    fn apply_saves_an_absent_original_with_the_keys_it_created() {
        let (fake, store) = (FakeBackend::default(), new_store());
        let t = one(r"A\B", "V");
        let out = apply(&fake, &store, &t, 100);
        assert_eq!((out.ok, out.changed), (true, true), "{}", out.message);
        assert_eq!(out.message, "applied 1 change(s)");
        assert_eq!(fake.reg(HKCU, r"A\B", "V"), RegCurrent::Dword(1));
        assert_eq!(
            saved(&store, &t.ops[0]),
            Some(Original::Reg { value: RegCurrent::Absent, created_keys: vec![r"A\B".into(), "A".into()] })
        );
        let rows = journal(&store);
        assert_eq!(rows.len(), 1);
        assert_eq!((rows[0].kind.as_str(), rows[0].status.as_str(), rows[0].target_id.as_str()), ("tweaks.apply", "ok", "ui.t"));
        assert!(rows[0].detail.contains(r#""target":"HKCU\\A\\B\\V""#) && rows[0].detail.contains(r#""to":"1""#), "{}", rows[0].detail);

        // Applying again changes nothing and journals nothing.
        let again = apply(&fake, &store, &t, 101);
        assert_eq!((again.ok, again.changed, again.message.as_str()), (true, false, "Already applied."));
        assert_eq!(journal(&store).len(), 1);
    }

    #[test]
    fn a_second_apply_after_outside_drift_recaptures_the_original() {
        let (fake, store) = (FakeBackend::default(), new_store());
        let t = one("P", "V");
        fake.set_reg(HKCU, "P", "V", RegCurrent::Dword(7));
        assert!(apply(&fake, &store, &t, 1).ok);
        fake.set_reg(HKCU, "P", "V", RegCurrent::Dword(9));
        assert!(apply(&fake, &store, &t, 2).ok);
        assert_eq!(fake.reg(HKCU, "P", "V"), RegCurrent::Dword(1));
        assert_eq!(saved(&store, &t.ops[0]), Some(Original::Reg { value: RegCurrent::Dword(9), created_keys: vec![] }));
        let out = revert(&fake, &store, &t, 3);
        assert!(out.ok && out.changed, "{}", out.message);
        assert_eq!(fake.reg(HKCU, "P", "V"), RegCurrent::Dword(9));
        assert_eq!(saved(&store, &t.ops[0]), None);
    }

    #[test]
    fn drift_back_to_the_original_keeps_the_saved_original() {
        let (fake, store) = (FakeBackend::default(), new_store());
        let t = one("P", "V");
        fake.set_reg(HKCU, "P", "V", RegCurrent::Dword(7));
        assert!(apply(&fake, &store, &t, 1).ok);
        fake.set_reg(HKCU, "P", "V", RegCurrent::Dword(7));
        assert!(apply(&fake, &store, &t, 2).ok);
        assert_eq!(saved(&store, &t.ops[0]), Some(Original::Reg { value: RegCurrent::Dword(7), created_keys: vec![] }));
    }

    #[test]
    fn a_failed_recapturing_apply_restores_the_old_saved_original() {
        let (fake, store) = (FakeBackend::default(), new_store());
        let t = one("P", "V");
        fake.set_reg(HKCU, "P", "V", RegCurrent::Dword(7));
        assert!(apply(&fake, &store, &t, 1).ok);
        fake.set_reg(HKCU, "P", "V", RegCurrent::Dword(9));
        fake.fail_writes_to("V");
        assert!(!apply(&fake, &store, &t, 2).ok);
        assert_eq!(saved(&store, &t.ops[0]), Some(Original::Reg { value: RegCurrent::Dword(7), created_keys: vec![] }));
    }

    #[test]
    fn a_recapture_keeps_the_keys_the_first_apply_created() {
        let (fake, store) = (FakeBackend::default(), new_store());
        let t = one(r"A\B", "V");
        assert!(apply(&fake, &store, &t, 1).ok);
        fake.set_reg(HKCU, r"A\B", "V", RegCurrent::Dword(9));
        assert!(apply(&fake, &store, &t, 2).ok);
        assert_eq!(
            saved(&store, &t.ops[0]),
            Some(Original::Reg { value: RegCurrent::Dword(9), created_keys: vec![r"A\B".into(), "A".into()] })
        );
    }

    #[test]
    fn revert_restores_the_exact_original() {
        let originals = [
            RegCurrent::Absent,
            RegCurrent::Dword(7),
            RegCurrent::Dword(0xFFFF_FFFF),
            RegCurrent::Sz("506".into()),
            RegCurrent::Sz(String::new()),
            RegCurrent::Raw { vtype: 11, bytes: vec![1, 2, 3, 4, 5, 6, 7, 8] },
            RegCurrent::Raw { vtype: 4, bytes: vec![1, 0] },
        ];
        for original in originals {
            let (fake, store) = (FakeBackend::default(), new_store());
            let t = one("P", "V");
            fake.set_reg(HKCU, "P", "V", original.clone());
            assert!(apply(&fake, &store, &t, 1).ok);
            assert_eq!(fake.reg(HKCU, "P", "V"), RegCurrent::Dword(1));
            let out = revert(&fake, &store, &t, 2);
            assert!(out.ok && out.changed, "{original:?}: {}", out.message);
            assert_eq!(fake.reg(HKCU, "P", "V"), original);
            assert_eq!(store.lock().unwrap().baseline_all().unwrap().len(), 0, "{original:?}");
            let rows = journal(&store);
            assert_eq!((rows[0].kind.as_str(), rows[0].status.as_str()), ("tweaks.revert", "ok"));
        }
    }

    #[test]
    fn created_keys_are_removed_only_when_empty() {
        // Nothing else added: both keys go.
        let (fake, store) = (FakeBackend::default(), new_store());
        let t = one(r"A\B", "V");
        assert!(apply(&fake, &store, &t, 1).ok);
        assert!(revert(&fake, &store, &t, 2).ok);
        assert!(!fake.has_key(HKCU, r"A\B") && !fake.has_key(HKCU, "A"));
        assert_eq!(fake.reg(HKCU, r"A\B", "V"), RegCurrent::Absent);

        // The leaf gained another value: it survives, and so does its parent.
        let (fake, store) = (FakeBackend::default(), new_store());
        assert!(apply(&fake, &store, &t, 1).ok);
        fake.set_reg(HKCU, r"A\B", "Other", RegCurrent::Dword(3));
        assert!(revert(&fake, &store, &t, 2).ok);
        assert!(fake.has_key(HKCU, r"A\B") && fake.has_key(HKCU, "A"));
        assert_eq!(fake.reg(HKCU, r"A\B", "Other"), RegCurrent::Dword(3));
        assert_eq!(fake.reg(HKCU, r"A\B", "V"), RegCurrent::Absent);

        // Only the parent gained a value: the leaf goes, the parent stays.
        let (fake, store) = (FakeBackend::default(), new_store());
        assert!(apply(&fake, &store, &t, 1).ok);
        fake.set_reg(HKCU, "A", "Other", RegCurrent::Dword(3));
        assert!(revert(&fake, &store, &t, 2).ok);
        assert!(!fake.has_key(HKCU, r"A\B") && fake.has_key(HKCU, "A"));
    }

    #[test]
    fn keys_shared_by_several_ops_are_removed_after_the_last_value_goes() {
        let (fake, store) = (FakeBackend::default(), new_store());
        let t = test_tweak("ui.t", vec![test_dword(r"A\B", "X", 1, None), test_dword(r"A\B", "Y", 1, None)]);
        assert!(apply(&fake, &store, &t, 1).ok);
        assert!(revert(&fake, &store, &t, 2).ok);
        assert!(!fake.has_key(HKCU, r"A\B") && !fake.has_key(HKCU, "A"));
    }

    #[test]
    fn revert_without_a_saved_original_writes_the_catalog_default() {
        let (fake, store) = (FakeBackend::default(), new_store());
        let t = test_tweak("ui.t", vec![test_dword("P", "V", 0, Some(1))]);
        fake.set_reg(HKCU, "P", "V", RegCurrent::Dword(0));
        let out = revert(&fake, &store, &t, 5);
        assert!(out.ok && out.changed, "{}", out.message);
        assert_eq!(fake.reg(HKCU, "P", "V"), RegCurrent::Dword(1));
        // Nothing to do when it already is the default and nothing was saved.
        let again = revert(&fake, &store, &t, 6);
        assert_eq!((again.ok, again.changed, again.message.as_str()), (true, false, "Nothing to revert."));
    }

    #[test]
    fn revert_leaves_ops_the_app_never_changed() {
        let (fake, store) = (FakeBackend::default(), new_store());
        let t = test_tweak("ui.t", vec![test_dword("P", "X", 0, Some(1)), test_dword("P", "Y", 0, Some(1))]);
        fake.set_reg(HKCU, "P", "X", RegCurrent::Dword(1));
        fake.set_reg(HKCU, "P", "Y", RegCurrent::Dword(0)); // already tweaked, outside the app
        assert!(apply(&fake, &store, &t, 1).ok);
        assert!(saved(&store, &t.ops[0]).is_some() && saved(&store, &t.ops[1]).is_none());
        let out = revert(&fake, &store, &t, 2);
        assert!(out.ok && out.changed, "{}", out.message);
        assert_eq!(fake.reg(HKCU, "P", "X"), RegCurrent::Dword(1));
        assert_eq!(fake.reg(HKCU, "P", "Y"), RegCurrent::Dword(0));
        assert!(store.lock().unwrap().baseline_all().unwrap().is_empty());
    }

    #[test]
    fn a_failed_write_rolls_back_earlier_ones_and_only_this_runs_baselines() {
        let (fake, store) = (FakeBackend::default(), new_store());
        let t = test_tweak("ui.t", vec![test_dword("P", "A", 1, None), test_dword("P", "B", 1, None)]);
        fake.set_reg(HKCU, "P", "A", RegCurrent::Dword(4));
        fake.fail_writes_to("B");
        let out = apply(&fake, &store, &t, 10);
        assert!(!out.ok && !out.changed);
        assert!(out.message.starts_with(r"HKCU\P\B: Access is denied"), "{}", out.message);
        assert!(out.message.ends_with("; rolled back"), "{}", out.message);
        assert_eq!(fake.reg(HKCU, "P", "A"), RegCurrent::Dword(4));
        assert_eq!(fake.reg(HKCU, "P", "B"), RegCurrent::Absent);
        assert!(store.lock().unwrap().baseline_all().unwrap().is_empty());
        let rows = journal(&store);
        assert_eq!((rows[0].kind.as_str(), rows[0].status.as_str()), ("tweaks.apply", "failed"));
        assert!(rows[0].message.as_deref().unwrap().contains("rolled back"));

        // Baselines from an earlier successful run survive a later failed run.
        let (fake, store) = (FakeBackend::default(), new_store());
        assert!(apply(&fake, &store, &t, 1).ok);
        fake.set_reg(HKCU, "P", "A", RegCurrent::Dword(9));
        fake.set_reg(HKCU, "P", "B", RegCurrent::Absent);
        fake.fail_writes_to("B");
        assert!(!apply(&fake, &store, &t, 2).ok);
        assert_eq!(fake.reg(HKCU, "P", "A"), RegCurrent::Dword(9), "rolled back to the value before this run");
        assert_eq!(store.lock().unwrap().baseline_all().unwrap().len(), 2);
    }

    #[test]
    fn a_failed_first_write_cleans_up_the_keys_it_created() {
        let (fake, store) = (FakeBackend::default(), new_store());
        let t = one(r"A\B", "V");
        fake.fail_writes_to("V");
        let out = apply(&fake, &store, &t, 1);
        assert!(!out.ok);
        assert!(store.lock().unwrap().baseline_all().unwrap().is_empty());
        assert!(!fake.has_key(HKCU, "A"));
    }

    #[test]
    fn a_failed_revert_rolls_back_and_keeps_the_saved_originals() {
        let (fake, store) = (FakeBackend::default(), new_store());
        let t = test_tweak("ui.t", vec![test_dword("P", "A", 1, None), test_dword("P", "B", 1, None)]);
        assert!(apply(&fake, &store, &t, 1).ok);
        fake.fail_writes_to("B");
        let out = revert(&fake, &store, &t, 2);
        assert!(!out.ok);
        assert!(out.message.ends_with("; rolled back"), "{}", out.message);
        assert_eq!(fake.reg(HKCU, "P", "A"), RegCurrent::Dword(1), "A is put back to the applied value");
        assert_eq!(store.lock().unwrap().baseline_all().unwrap().len(), 2);
        assert_eq!(journal(&store)[0].status, "failed");
    }

    fn restored_count(store: &SharedStore) -> usize {
        store.lock().unwrap().restored_all().unwrap().len()
    }

    fn outside_set_tweak() -> Tweak {
        test_tweak("ui.t", vec![test_dword("P", "A", 0, Some(1)), test_dword("P", "B", 0, Some(1))])
    }

    #[test]
    fn restoring_a_value_set_outside_can_be_undone_by_apply() {
        let (fake, store) = (FakeBackend::default(), new_store());
        let t = outside_set_tweak();
        fake.set_reg(HKCU, "P", "A", RegCurrent::Dword(0));
        fake.set_reg(HKCU, "P", "B", RegCurrent::Dword(0));
        let out = revert(&fake, &store, &t, 1);
        assert!(out.ok && out.changed, "{}", out.message);
        assert_eq!(out.message, "reverted 2 change(s)");
        assert!(out.notes.iter().any(|n| n.contains("Apply puts the previous values back")));
        assert_eq!(fake.reg(HKCU, "P", "A"), RegCurrent::Dword(1));
        assert_eq!(restored_count(&store), 2);
        assert_eq!(baseline_count(&store), 0);

        let back = apply(&fake, &store, &t, 2);
        assert!(back.ok && back.changed, "{}", back.message);
        assert_eq!(back.message, "put back 2 previous value(s)");
        assert_eq!(fake.reg(HKCU, "P", "A"), RegCurrent::Dword(0));
        assert_eq!(fake.reg(HKCU, "P", "B"), RegCurrent::Dword(0));
        assert_eq!(baseline_count(&store), 0, "no baselines on the put-back path");
        assert_eq!(restored_count(&store), 0);
    }

    #[test]
    fn a_second_restore_replaces_older_restored_rows() {
        let (fake, store) = (FakeBackend::default(), new_store());
        let t = outside_set_tweak();
        fake.set_reg(HKCU, "P", "A", RegCurrent::Dword(0));
        fake.set_reg(HKCU, "P", "B", RegCurrent::Dword(0));
        assert!(revert(&fake, &store, &t, 1).ok);
        assert_eq!(restored_count(&store), 2);
        fake.set_reg(HKCU, "P", "A", RegCurrent::Dword(0));
        assert_eq!(fake.reg(HKCU, "P", "B"), RegCurrent::Dword(1));
        assert!(revert(&fake, &store, &t, 2).ok);
        assert_eq!(restored_count(&store), 1);
        let back = apply(&fake, &store, &t, 3);
        assert!(back.ok && back.changed, "{}", back.message);
        assert_eq!(fake.reg(HKCU, "P", "A"), RegCurrent::Dword(0));
        assert_eq!(fake.reg(HKCU, "P", "B"), RegCurrent::Dword(1));
        assert_eq!(restored_count(&store), 0);
    }

    #[test]
    fn stale_restored_values_are_dropped_and_apply_is_normal() {
        let (fake, store) = (FakeBackend::default(), new_store());
        let t = outside_set_tweak();
        fake.set_reg(HKCU, "P", "A", RegCurrent::Dword(0));
        fake.set_reg(HKCU, "P", "B", RegCurrent::Dword(0));
        assert!(revert(&fake, &store, &t, 1).ok);
        fake.set_reg(HKCU, "P", "B", RegCurrent::Dword(5));
        let out = apply(&fake, &store, &t, 2);
        assert!(out.ok && out.changed, "{}", out.message);
        assert_eq!(out.message, "applied 2 change(s)");
        assert_eq!(fake.reg(HKCU, "P", "A"), RegCurrent::Dword(0));
        assert_eq!(baseline_count(&store), 2);
        assert_eq!(restored_count(&store), 0);
    }

    #[test]
    fn a_failed_restore_rolls_back_and_leaves_no_restored_rows() {
        let (fake, store) = (FakeBackend::default(), new_store());
        let t = outside_set_tweak();
        fake.set_reg(HKCU, "P", "A", RegCurrent::Dword(0));
        fake.set_reg(HKCU, "P", "B", RegCurrent::Dword(0));
        fake.fail_writes_to("B");
        let out = revert(&fake, &store, &t, 1);
        assert!(!out.ok);
        assert_eq!(fake.reg(HKCU, "P", "A"), RegCurrent::Dword(0));
        assert_eq!(restored_count(&store), 0);
        assert_eq!(baseline_count(&store), 0);
    }

    #[test]
    fn reverting_a_tweak_with_baselines_never_writes_restored_rows() {
        let (fake, store) = (FakeBackend::default(), new_store());
        let t = outside_set_tweak();
        fake.set_reg(HKCU, "P", "A", RegCurrent::Dword(1));
        fake.set_reg(HKCU, "P", "B", RegCurrent::Dword(0)); // outside, no row
        assert!(apply(&fake, &store, &t, 1).ok);
        assert!(revert(&fake, &store, &t, 2).ok);
        assert_eq!(restored_count(&store), 0);
    }

    #[test]
    fn half_applied_service_write_is_restored_by_the_rollback() {
        let (fake, store) = (FakeBackend::default(), new_store());
        let svc = Op::Service { name: "Svc", set: StartType::Disabled, default: StartType::Auto };
        let t = test_tweak("ui.t", vec![svc]);
        fake.set_service("Svc", ServiceCurrent::Start(StartType::Manual));
        fake.fail_writes_to("svc");
        // The first write changes the state and then errors (as if the delayed flag failed); the
        // rollback write that follows goes through.
        let (probe, first) = (fake.clone(), std::sync::atomic::AtomicBool::new(true));
        fake.on_write(move || {
            if first.swap(false, std::sync::atomic::Ordering::SeqCst) {
                probe.set_service("Svc", ServiceCurrent::Start(StartType::Disabled));
            } else {
                probe.fail_writes_to("other");
            }
        });
        let out = apply(&fake, &store, &t, 1);
        assert!(!out.ok && out.message.ends_with("rolled back"), "{}", out.message);
        assert_eq!(fake.service("Svc"), ServiceCurrent::Start(StartType::Manual));
        assert_eq!(saved(&store, &t.ops[0]), None);
    }

    #[test]
    fn list_item_revert_removes_the_keys_the_app_created() {
        let (fake, store) = (FakeBackend::default(), new_store());
        let t = test_tweak(
            "gaming.w",
            vec![Op::RegListItem { hive: HKCU, path: r"D\U\New", name: "G", key: "K", set: "1", default: None }],
        );
        let out = apply(&fake, &store, &t, 100);
        assert!(out.ok && out.changed, "{}", out.message);
        assert!(matches!(saved(&store, &t.ops[0]), Some(Original::ListItemCreated { .. })));
        let back = revert(&fake, &store, &t, 101);
        assert!(back.ok && back.changed, "{}", back.message);
        assert!(!fake.has_key(HKCU, r"D\U\New"));
    }

    #[test]
    fn the_journal_row_exists_before_the_first_write() {
        let (fake, store) = (FakeBackend::default(), new_store());
        let t = one("P", "V");
        let seen: Arc<Mutex<Vec<(String, String)>>> = Arc::default();
        let (probe_store, probe_seen) = (Arc::clone(&store), Arc::clone(&seen));
        // Locking the store from inside a write also proves the engine doesn't hold it across backend calls.
        fake.on_write(move || {
            let rows = probe_store.lock().unwrap().journal_recent("tweaks.", 5).unwrap();
            probe_seen.lock().unwrap().extend(rows.into_iter().map(|r| (r.kind, r.status)));
        });
        assert!(apply(&fake, &store, &t, 1).ok);
        assert_eq!(*seen.lock().unwrap(), vec![("tweaks.apply".to_owned(), "pending".to_owned())]);
    }

    #[test]
    fn missing_services_are_skipped_silently() {
        let (fake, store) = (FakeBackend::default(), new_store());
        let svc = Op::Service { name: "Gone", set: StartType::Disabled, default: StartType::Auto };
        let t = test_tweak("ui.t", vec![svc, test_dword("P", "V", 1, None)]);
        let out = apply(&fake, &store, &t, 1);
        assert!(out.ok && out.changed, "{}", out.message);
        assert!(fake.calls().iter().all(|c| !c.starts_with("write_service")));
        assert_eq!(fake.service("Gone"), ServiceCurrent::NotPresent);
        assert_eq!(saved(&store, &svc), None);
        let back = revert(&fake, &store, &t, 2);
        assert!(back.ok, "{}", back.message);
        assert!(fake.calls().iter().all(|c| !c.starts_with("write_service")));
    }

    #[test]
    fn services_and_tasks_return_to_their_exact_start_state() {
        let (fake, store) = (FakeBackend::default(), new_store());
        let svc = Op::Service { name: "Svc", set: StartType::Disabled, default: StartType::Auto };
        let task = Op::Task { path: r"\T\One", set: false, default: true };
        let t = test_tweak("ui.t", vec![svc, task]);
        fake.set_service("Svc", ServiceCurrent::Start(StartType::AutoDelayed));
        fake.set_task(r"\T\One", crate::model::TaskCurrent::Enabled(true));
        assert!(apply(&fake, &store, &t, 1).ok);
        assert_eq!(fake.service("Svc"), ServiceCurrent::Start(StartType::Disabled));
        assert_eq!(fake.task(r"\T\One"), crate::model::TaskCurrent::Enabled(false));
        assert_eq!(saved(&store, &svc), Some(Original::Service(ServiceCurrent::Start(StartType::AutoDelayed))));
        assert_eq!(saved(&store, &task), Some(Original::Task(true)));
        assert!(revert(&fake, &store, &t, 2).ok);
        assert_eq!(fake.service("Svc"), ServiceCurrent::Start(StartType::AutoDelayed));
        assert_eq!(fake.task(r"\T\One"), crate::model::TaskCurrent::Enabled(true));
    }

    fn svc_tweak() -> Tweak {
        test_tweak("ui.t", vec![Op::Service { name: "Svc", set: StartType::Disabled, default: StartType::Auto }])
    }

    #[test]
    fn service_write_that_windows_does_not_take_fails_and_rolls_back() {
        let (fake, store) = (FakeBackend::default(), new_store());
        let svc = Op::Service { name: "Svc", set: StartType::Disabled, default: StartType::Auto };
        let t = test_tweak("ui.t", vec![test_dword("P", "V", 1, None), svc]);
        fake.set_reg(HKCU, "P", "V", RegCurrent::Dword(0));
        fake.set_service("Svc", ServiceCurrent::Start(StartType::Manual));
        fake.ignore_service_writes("Svc");
        let out = apply(&fake, &store, &t, 1);
        assert!(!out.ok, "{}", out.message);
        assert!(out.message.contains("didn't change the start type"), "{}", out.message);
        assert!(out.message.ends_with("rolled back"), "{}", out.message);
        assert_eq!(fake.reg(HKCU, "P", "V"), RegCurrent::Dword(0));
        assert_eq!(fake.service("Svc"), ServiceCurrent::Start(StartType::Manual));
        assert_eq!(saved(&store, &t.ops[0]), None);
        assert_eq!(saved(&store, &t.ops[1]), None);
        assert_eq!(baseline_count(&store), 0);
    }

    #[test]
    fn disabling_a_running_service_stops_it() {
        let (fake, store) = (FakeBackend::default(), new_store());
        fake.set_service("Svc", ServiceCurrent::Start(StartType::Manual));
        fake.set_service_running("Svc", true);
        let out = apply(&fake, &store, &svc_tweak(), 1);
        assert!(out.ok && out.changed, "{}", out.message);
        assert_eq!(fake.service("Svc"), ServiceCurrent::Start(StartType::Disabled));
        assert!(!fake.service_is_running("Svc"));
        assert!(fake.calls().iter().any(|c| c == "stop_service:Svc"), "{:?}", fake.calls());
        assert!(out.notes.is_empty(), "{:?}", out.notes);
    }

    #[test]
    fn a_service_that_will_not_stop_is_a_note_not_a_failure() {
        let (fake, store) = (FakeBackend::default(), new_store());
        fake.set_service("Svc", ServiceCurrent::Start(StartType::Manual));
        fake.set_service_running("Svc", true);
        fake.fail_service_stop("Svc");
        let out = apply(&fake, &store, &svc_tweak(), 1);
        assert!(out.ok, "{}", out.message);
        assert_eq!(fake.service("Svc"), ServiceCurrent::Start(StartType::Disabled));
        assert!(out.notes.iter().any(|n| n.contains("still running until the next restart")), "{:?}", out.notes);
    }

    #[test]
    fn reapplying_stops_a_disabled_service_that_still_runs() {
        let (fake, store) = (FakeBackend::default(), new_store());
        fake.set_service("Svc", ServiceCurrent::Start(StartType::Disabled));
        fake.set_service_running("Svc", true);
        let out = apply(&fake, &store, &svc_tweak(), 1);
        assert_eq!((out.ok, out.changed, out.message.as_str()), (true, false, "Already applied."));
        assert!(!fake.service_is_running("Svc"));
    }

    #[test]
    fn a_missing_service_is_not_stopped() {
        let (fake, store) = (FakeBackend::default(), new_store());
        let out = apply(&fake, &store, &svc_tweak(), 1);
        assert!(out.ok && out.notes.is_empty(), "{} {:?}", out.message, out.notes);
        assert!(fake.calls().iter().all(|c| !c.starts_with("stop_service")));
    }

    #[test]
    fn revert_starts_an_automatic_service_again() {
        let (fake, store) = (FakeBackend::default(), new_store());
        fake.set_service("Svc", ServiceCurrent::Start(StartType::Auto));
        fake.set_service_running("Svc", true);
        assert!(apply(&fake, &store, &svc_tweak(), 1).ok);
        assert!(!fake.service_is_running("Svc"));
        let back = revert(&fake, &store, &svc_tweak(), 2);
        assert!(back.ok && back.changed, "{}", back.message);
        assert_eq!(fake.service("Svc"), ServiceCurrent::Start(StartType::Auto));
        assert!(fake.service_is_running("Svc"));
        assert!(fake.calls().iter().any(|c| c == "start_service:Svc"));

        // A service that was Manual is not started by the revert.
        let (fake, store) = (FakeBackend::default(), new_store());
        fake.set_service("Svc", ServiceCurrent::Start(StartType::Manual));
        fake.set_service_running("Svc", true);
        assert!(apply(&fake, &store, &svc_tweak(), 1).ok);
        assert!(revert(&fake, &store, &svc_tweak(), 2).ok);
        assert_eq!(fake.service("Svc"), ServiceCurrent::Start(StartType::Manual));
        assert!(!fake.service_is_running("Svc"));
        assert!(fake.calls().iter().all(|c| !c.starts_with("start_service")), "{:?}", fake.calls());

        // An automatic service that is stopped and that this revert didn't change stays stopped.
        let (fake, store) = (FakeBackend::default(), new_store());
        fake.set_service("Svc", ServiceCurrent::Start(StartType::Auto));
        fake.set_service_running("Svc", false);
        assert!(revert(&fake, &store, &svc_tweak(), 1).ok);
        assert!(!fake.service_is_running("Svc"));
        assert!(fake.calls().iter().all(|c| !c.starts_with("start_service")), "{:?}", fake.calls());
    }

    #[test]
    fn revert_starts_a_manual_tier_service_that_went_back_to_automatic() {
        let manual_tweak = || test_tweak("ui.t", vec![Op::Service { name: "Svc", set: StartType::Manual, default: StartType::Auto }]);
        let (fake, store) = (FakeBackend::default(), new_store());
        fake.set_service("Svc", ServiceCurrent::Start(StartType::Auto));
        fake.set_service_running("Svc", true);
        let out = apply(&fake, &store, &manual_tweak(), 1);
        assert!(out.ok && out.changed, "{}", out.message);
        // Apply leaves a Manual-tier service running; it stops at the next restart.
        assert_eq!(fake.service("Svc"), ServiceCurrent::Start(StartType::Manual));
        assert!(fake.service_is_running("Svc"));
        assert!(fake.calls().iter().all(|c| !c.starts_with("stop_service")), "{:?}", fake.calls());
        fake.set_service_running("Svc", false);
        let back = revert(&fake, &store, &manual_tweak(), 2);
        assert!(back.ok && back.changed, "{}", back.message);
        assert_eq!(fake.service("Svc"), ServiceCurrent::Start(StartType::Auto));
        assert!(fake.service_is_running("Svc"));
        assert!(fake.calls().iter().any(|c| c == "start_service:Svc"));

        // An automatic, stopped service that this revert didn't change stays stopped.
        let (fake, store) = (FakeBackend::default(), new_store());
        fake.set_service("Svc", ServiceCurrent::Start(StartType::Auto));
        fake.set_service_running("Svc", false);
        assert!(revert(&fake, &store, &manual_tweak(), 1).ok);
        assert!(!fake.service_is_running("Svc"));
        assert!(fake.calls().iter().all(|c| !c.starts_with("start_service")), "{:?}", fake.calls());
    }

    #[test]
    fn a_revert_that_windows_does_not_take_is_an_error() {
        let (fake, store) = (FakeBackend::default(), new_store());
        fake.set_service("Svc", ServiceCurrent::Start(StartType::Auto));
        assert!(apply(&fake, &store, &svc_tweak(), 1).ok);
        fake.ignore_service_writes("Svc");
        let back = revert(&fake, &store, &svc_tweak(), 2);
        assert!(!back.ok && back.message.contains("didn't change the start type"), "{}", back.message);
        assert_eq!(fake.service("Svc"), ServiceCurrent::Start(StartType::Disabled));
    }

    #[test]
    fn policy_writes_are_flagged() {
        let (fake, store) = (FakeBackend::default(), new_store());
        let policy = Op::Reg {
            hive: Hive::Hklm,
            path: r"SOFTWARE\Policies\X",
            name: "V",
            set: crate::model::RegData::Dword(1),
            default: crate::model::RegData::Absent,
        };
        assert!(apply(&fake, &store, &test_tweak("ui.p", vec![policy]), 1).wrote_policy);
        assert!(!apply(&fake, &store, &one("P", "V"), 1).wrote_policy);
    }

    // ---- power values, plans and hibernation ----

    const PLAN_A: u128 = PLAN_BALANCED;
    const PLAN_B: u128 = 0xb0b0_b0b0_0000_0000_0000_0000_0000_00b2;
    const SUB: u128 = 0x1111;
    const SET: u128 = 0x2222;

    fn usb(line: PowerLine, set: u32, default: u32) -> Op {
        Op::PowerValue { name: "USB selective suspend", subgroup: SUB, setting: SET, line, plans: PowerScope::Active, set, default }
    }

    fn usb_all(line: PowerLine, set: u32, default: u32) -> Op {
        Op::PowerValue { name: "USB selective suspend", subgroup: SUB, setting: SET, line, plans: PowerScope::All, set, default }
    }

    fn pv(scheme: u128, value: u32) -> PlanValue {
        PlanValue { scheme, value }
    }

    const POWER_CTX: crate::service::TweaksContext = crate::service::TweaksContext { elevated: true, other_account: false, build: 26100 };

    fn baselines_of(store: &SharedStore) -> crate::detect::Baselines {
        store.lock().unwrap().baseline_all().unwrap().into_iter().map(|r| (r.target.clone(), r)).collect()
    }

    fn plan_tweak(id: &'static str, set: PowerPlan) -> Tweak {
        test_tweak(id, vec![Op::PowerPlan { set, default: PowerPlan::Balanced }])
    }

    fn baseline_count(store: &SharedStore) -> usize {
        store.lock().unwrap().baseline_all().unwrap().len()
    }

    #[test]
    fn a_power_value_goes_back_to_the_plan_it_was_read_from() {
        let (fake, store) = (FakeBackend::default(), new_store());
        fake.set_active(PLAN_A);
        fake.add_scheme(PLAN_B);
        fake.set_power(PLAN_A, SUB, SET, PowerLine::Ac, 1);
        fake.set_power(PLAN_B, SUB, SET, PowerLine::Ac, 7);
        let t = test_tweak("performance.t", vec![usb(PowerLine::Ac, 0, 1)]);

        let out = apply(&fake, &store, &t, 1);
        assert!(out.ok && out.changed, "{}", out.message);
        assert_eq!(fake.power(PLAN_A, SUB, SET, PowerLine::Ac), PowerCurrent::Value(0));
        assert_eq!(saved(&store, &t.ops[0]), Some(Original::Power(vec![pv(PLAN_A, 1)])));

        // The user switches plans; the undo must still land on plan A.
        fake.set_active(PLAN_B);
        let out = revert(&fake, &store, &t, 2);
        assert!(out.ok && out.changed && out.notes.is_empty(), "{out:?}");
        assert_eq!(fake.power(PLAN_A, SUB, SET, PowerLine::Ac), PowerCurrent::Value(1));
        assert_eq!(fake.power(PLAN_B, SUB, SET, PowerLine::Ac), PowerCurrent::Value(7), "the other plan is untouched");
        assert_eq!(baseline_count(&store), 0);
        assert!(fake.calls().iter().all(|c| !c.contains("0000b2")), "{:?}", fake.calls());
    }

    #[test]
    fn reapplying_on_another_active_plan_adds_that_plan_to_the_saved_original() {
        let (fake, store) = (FakeBackend::default(), new_store());
        fake.set_active(PLAN_A);
        fake.add_scheme(PLAN_B);
        fake.set_power(PLAN_A, SUB, SET, PowerLine::Ac, 1);
        fake.set_power(PLAN_B, SUB, SET, PowerLine::Ac, 7);
        let t = test_tweak("performance.t", vec![usb(PowerLine::Ac, 0, 1)]);
        assert!(apply(&fake, &store, &t, 1).ok);

        // On plan B the tweak isn't applied; applying it again must record B's own original.
        fake.set_active(PLAN_B);
        let out = apply(&fake, &store, &t, 2);
        assert!(out.ok && out.changed, "{out:?}");
        assert_eq!(fake.power(PLAN_B, SUB, SET, PowerLine::Ac), PowerCurrent::Value(0));
        assert_eq!(saved(&store, &t.ops[0]), Some(Original::Power(vec![pv(PLAN_A, 1), pv(PLAN_B, 7)])));

        // Even when the active plan was already put back by hand, the revert restores the other plan.
        fake.set_active(PLAN_A);
        fake.set_power(PLAN_A, SUB, SET, PowerLine::Ac, 1);
        let out = revert(&fake, &store, &t, 3);
        assert!(out.ok && out.changed, "{out:?}");
        assert_eq!(fake.power(PLAN_A, SUB, SET, PowerLine::Ac), PowerCurrent::Value(1));
        assert_eq!(fake.power(PLAN_B, SUB, SET, PowerLine::Ac), PowerCurrent::Value(7));
        assert_eq!(baseline_count(&store), 0);
    }

    #[test]
    fn an_every_plan_value_is_set_and_reverted_in_each_plan() {
        let (fake, store) = (FakeBackend::default(), new_store());
        fake.set_active(PLAN_A);
        fake.add_scheme(PLAN_B);
        fake.add_scheme(PLAN_HIGH);
        fake.set_power(PLAN_A, SUB, SET, PowerLine::Ac, 1);
        fake.set_power(PLAN_B, SUB, SET, PowerLine::Ac, 2);
        fake.set_power(PLAN_HIGH, SUB, SET, PowerLine::Ac, 0);
        let t = test_tweak("performance.t", vec![usb_all(PowerLine::Ac, 0, 1)]);
        let status = |fake: &FakeBackend| crate::detect::detect(fake, &t, &crate::detect::Baselines::new(), &POWER_CTX).info.status;
        assert_eq!(status(&fake), core_types::TweakStatus::NotApplied);

        let out = apply(&fake, &store, &t, 1);
        assert!(out.ok && out.changed, "{out:?}");
        for plan in [PLAN_A, PLAN_B, PLAN_HIGH] {
            assert_eq!(fake.power(plan, SUB, SET, PowerLine::Ac), PowerCurrent::Value(0), "{}", fmt_guid(plan));
        }
        assert_eq!(status(&fake), core_types::TweakStatus::Applied);
        let Some(Original::Power(mut list)) = saved(&store, &t.ops[0]) else { panic!("no per-plan original") };
        list.sort_by_key(|p| p.scheme);
        let mut want = vec![pv(PLAN_A, 1), pv(PLAN_B, 2), pv(PLAN_HIGH, 0)];
        want.sort_by_key(|p| p.scheme);
        assert_eq!(list, want);

        // A plan that drifts back makes the tweak not applied again.
        fake.set_power(PLAN_B, SUB, SET, PowerLine::Ac, 2);
        assert_eq!(status(&fake), core_types::TweakStatus::NotApplied);
        fake.set_power(PLAN_B, SUB, SET, PowerLine::Ac, 0);

        let out = revert(&fake, &store, &t, 2);
        assert!(out.ok && out.changed && out.notes.is_empty(), "{out:?}");
        assert_eq!(fake.power(PLAN_A, SUB, SET, PowerLine::Ac), PowerCurrent::Value(1));
        assert_eq!(fake.power(PLAN_B, SUB, SET, PowerLine::Ac), PowerCurrent::Value(2));
        assert_eq!(fake.power(PLAN_HIGH, SUB, SET, PowerLine::Ac), PowerCurrent::Value(0));
        assert_eq!(baseline_count(&store), 0);
    }

    #[test]
    fn a_plan_without_the_setting_is_left_out_of_an_every_plan_value() {
        let (fake, store) = (FakeBackend::default(), new_store());
        fake.set_active(PLAN_A);
        fake.add_scheme(PLAN_B);
        fake.set_power(PLAN_A, SUB, SET, PowerLine::Ac, 1);
        let t = test_tweak("performance.t", vec![usb_all(PowerLine::Ac, 0, 1)]);
        assert!(apply(&fake, &store, &t, 1).ok);
        assert_eq!(fake.power(PLAN_B, SUB, SET, PowerLine::Ac), PowerCurrent::NotPresent);
        assert_eq!(saved(&store, &t.ops[0]), Some(Original::Power(vec![pv(PLAN_A, 1)])));
        assert_eq!(crate::detect::detect(&fake, &t, &crate::detect::Baselines::new(), &POWER_CTX).info.status, core_types::TweakStatus::Applied);
    }

    #[test]
    fn a_plan_added_after_the_apply_is_covered_by_applying_again() {
        let (fake, store) = (FakeBackend::default(), new_store());
        fake.set_active(PLAN_A);
        fake.set_power(PLAN_A, SUB, SET, PowerLine::Ac, 1);
        let t = test_tweak("performance.t", vec![usb_all(PowerLine::Ac, 0, 1)]);
        assert!(apply(&fake, &store, &t, 1).ok);

        fake.add_scheme(PLAN_B);
        fake.set_power(PLAN_B, SUB, SET, PowerLine::Ac, 3);
        let baselines = baselines_of(&store);
        let d = crate::detect::detect(&fake, &t, &baselines, &POWER_CTX);
        assert_eq!(d.info.status, core_types::TweakStatus::NotApplied);
        assert!(d.info.drifted);

        let out = apply(&fake, &store, &t, 2);
        assert!(out.ok && out.changed, "{out:?}");
        assert_eq!(fake.power(PLAN_B, SUB, SET, PowerLine::Ac), PowerCurrent::Value(0));
        assert_eq!(saved(&store, &t.ops[0]), Some(Original::Power(vec![pv(PLAN_A, 1), pv(PLAN_B, 3)])));

        assert!(revert(&fake, &store, &t, 3).ok);
        assert_eq!(fake.power(PLAN_A, SUB, SET, PowerLine::Ac), PowerCurrent::Value(1));
        assert_eq!(fake.power(PLAN_B, SUB, SET, PowerLine::Ac), PowerCurrent::Value(3));
    }

    #[test]
    fn a_power_write_that_fails_part_way_rolls_back_every_plan() {
        let (fake, store) = (FakeBackend::default(), new_store());
        fake.set_active(PLAN_A);
        fake.add_scheme(PLAN_B);
        fake.set_power(PLAN_A, SUB, SET, PowerLine::Ac, 1);
        fake.set_power(PLAN_B, SUB, SET, PowerLine::Ac, 2);
        let t = test_tweak("performance.t", vec![usb_all(PowerLine::Ac, 0, 1)]);
        // The first plan's write goes through, the second fails, the roll-back writes go through.
        let (probe, count) = (fake.clone(), std::sync::atomic::AtomicUsize::new(0));
        fake.on_write(move || match count.fetch_add(1, std::sync::atomic::Ordering::SeqCst) {
            1 => probe.fail_writes_to("power"),
            _ => probe.fail_writes_to("other"),
        });
        let out = apply(&fake, &store, &t, 1);
        assert!(!out.ok && out.message.ends_with("rolled back"), "{}", out.message);
        assert_eq!(fake.power(PLAN_A, SUB, SET, PowerLine::Ac), PowerCurrent::Value(1));
        assert_eq!(fake.power(PLAN_B, SUB, SET, PowerLine::Ac), PowerCurrent::Value(2));
        assert_eq!(baseline_count(&store), 0);
    }

    #[test]
    fn a_saved_original_from_an_older_version_still_reverts() {
        let (fake, store) = (FakeBackend::default(), new_store());
        fake.set_active(PLAN_B);
        fake.add_scheme(PLAN_A);
        fake.set_power(PLAN_A, SUB, SET, PowerLine::Ac, 0);
        fake.set_power(PLAN_B, SUB, SET, PowerLine::Ac, 0);
        let t = test_tweak("performance.t", vec![usb_all(PowerLine::Ac, 0, 1)]);
        let legacy = format!(r#"{{"power":{{"scheme":"{}","value":1}}}}"#, fmt_guid(PLAN_A));
        let row = BaselineRow { target: t.ops[0].key(), tweak_id: t.id.to_owned(), original: legacy, captured_at: 1 };
        assert!(store.lock().unwrap().baseline_insert_if_absent(&row).unwrap());

        let out = revert(&fake, &store, &t, 2);
        assert!(out.ok && out.changed, "{out:?}");
        assert_eq!(fake.power(PLAN_A, SUB, SET, PowerLine::Ac), PowerCurrent::Value(1));
        assert_eq!(fake.power(PLAN_B, SUB, SET, PowerLine::Ac), PowerCurrent::Value(0), "a plan the old row doesn't list is left alone");
        assert_eq!(baseline_count(&store), 0);
    }

    #[test]
    fn restoring_the_default_of_an_every_plan_value_then_applying_puts_each_plan_back() {
        let (fake, store) = (FakeBackend::default(), new_store());
        fake.set_active(PLAN_A);
        fake.add_scheme(PLAN_B);
        fake.set_power(PLAN_A, SUB, SET, PowerLine::Ac, 0);
        fake.set_power(PLAN_B, SUB, SET, PowerLine::Ac, 3);
        let t = test_tweak("performance.t", vec![usb_all(PowerLine::Ac, 0, 1)]);

        let out = revert(&fake, &store, &t, 1);
        assert!(out.ok && out.changed, "{out:?}");
        assert_eq!(fake.power(PLAN_A, SUB, SET, PowerLine::Ac), PowerCurrent::Value(1));
        assert_eq!(fake.power(PLAN_B, SUB, SET, PowerLine::Ac), PowerCurrent::Value(1));

        let out = apply(&fake, &store, &t, 2);
        assert!(out.ok && out.changed, "{out:?}");
        assert_eq!(fake.power(PLAN_A, SUB, SET, PowerLine::Ac), PowerCurrent::Value(0));
        assert_eq!(fake.power(PLAN_B, SUB, SET, PowerLine::Ac), PowerCurrent::Value(3));
    }

    #[test]
    fn each_plan_reverts_to_its_own_windows_default() {
        let (fake, store) = (FakeBackend::default(), new_store());
        fake.set_active(PLAN_A);
        fake.add_scheme(PLAN_HIGH);
        fake.set_power(PLAN_A, SUB, SET, PowerLine::Ac, 1);
        fake.set_power(PLAN_HIGH, SUB, SET, PowerLine::Ac, 0);
        fake.set_power_default(PLAN_A, SUB, SET, PowerLine::Ac, 1);
        fake.set_power_default(PLAN_HIGH, SUB, SET, PowerLine::Ac, 0);
        let t = test_tweak("performance.t", vec![usb_all(PowerLine::Ac, 0, 1)]);
        let detect = || crate::detect::detect(&fake, &t, &crate::detect::Baselines::new(), &POWER_CTX);

        let d = detect();
        assert!(!d.info.default_differs);
        let shown = &d.info.ops[0].windows_default;
        assert_eq!(shown, &Val::PowerPlans(vec![pv(PLAN_A, 1), pv(PLAN_HIGH, 0)]).display());
        assert!(shown.contains("High performance"), "{shown}");
        assert_eq!(d.defaults[0], Val::PowerPlans(vec![pv(PLAN_A, 1), pv(PLAN_HIGH, 0)]));

        fake.set_power(PLAN_A, SUB, SET, PowerLine::Ac, 0);
        assert!(detect().info.default_differs);

        let out = revert(&fake, &store, &t, 1);
        assert!(out.ok && out.changed, "{out:?}");
        assert_eq!(fake.power(PLAN_A, SUB, SET, PowerLine::Ac), PowerCurrent::Value(1));
        assert_eq!(fake.power(PLAN_HIGH, SUB, SET, PowerLine::Ac), PowerCurrent::Value(0));

        let out = apply(&fake, &store, &t, 2);
        assert!(out.ok && out.changed, "{out:?}");
        assert_eq!(fake.power(PLAN_A, SUB, SET, PowerLine::Ac), PowerCurrent::Value(0));
    }

    #[test]
    fn a_default_that_cannot_be_read_falls_back_to_the_ops_default() {
        let (fake, store) = (FakeBackend::default(), new_store());
        fake.set_active(PLAN_A);
        fake.add_scheme(PLAN_HIGH);
        fake.set_power(PLAN_A, SUB, SET, PowerLine::Ac, 0);
        fake.set_power(PLAN_HIGH, SUB, SET, PowerLine::Ac, 0);
        fake.set_power_default(PLAN_A, SUB, SET, PowerLine::Ac, 3);
        let t = test_tweak("performance.t", vec![usb_all(PowerLine::Ac, 0, 1)]);
        let out = revert(&fake, &store, &t, 1);
        assert!(out.ok && out.changed, "{out:?}");
        assert_eq!(fake.power(PLAN_A, SUB, SET, PowerLine::Ac), PowerCurrent::Value(3));
        assert_eq!(fake.power(PLAN_HIGH, SUB, SET, PowerLine::Ac), PowerCurrent::Value(1), "no known default: the op's own");
    }

    #[test]
    fn an_active_plan_value_reverts_to_that_plans_default() {
        let (fake, store) = (FakeBackend::default(), new_store());
        fake.set_active(PLAN_HIGH);
        fake.set_power(PLAN_HIGH, SUB, SET, PowerLine::Ac, 0);
        fake.set_power_default(PLAN_HIGH, SUB, SET, PowerLine::Ac, 80);
        let t = test_tweak("performance.t", vec![usb(PowerLine::Ac, 100, 5)]);
        let out = revert(&fake, &store, &t, 1);
        assert!(out.ok && out.changed, "{out:?}");
        assert_eq!(fake.power(PLAN_HIGH, SUB, SET, PowerLine::Ac), PowerCurrent::Value(80));
    }

    #[test]
    fn more_than_the_saved_plan_cap_fails_before_any_write() {
        let (fake, store) = (FakeBackend::default(), new_store());
        fake.set_active(0x1000);
        for i in 0..=MAX_SAVED_PLANS as u128 {
            fake.add_scheme(0x1000 + i);
            fake.set_power(0x1000 + i, SUB, SET, PowerLine::Ac, 1);
        }
        let t = test_tweak("performance.t", vec![usb_all(PowerLine::Ac, 0, 1)]);
        let out = apply(&fake, &store, &t, 1);
        assert!(!out.ok && out.message.contains("more than 64 power plans"), "{out:?}");
        assert!(fake.calls().iter().all(|c| !c.starts_with("write_power")), "{:?}", fake.calls());
        assert_eq!(baseline_count(&store), 0);
    }

    #[test]
    fn a_full_saved_row_makes_apply_fail_instead_of_writing_an_unsaved_plan() {
        let (fake, store) = (FakeBackend::default(), new_store());
        let t = test_tweak("performance.t", vec![usb_all(PowerLine::Ac, 0, 1)]);
        let full: Vec<PlanValue> = (0..MAX_SAVED_PLANS as u128).map(|i| pv(0x1000 + i, 1)).collect();
        let row = BaselineRow {
            target: t.ops[0].key(),
            tweak_id: t.id.to_owned(),
            original: Original::Power(full.clone()).to_json(),
            captured_at: 1,
        };
        assert!(store.lock().unwrap().baseline_insert_if_absent(&row).unwrap());
        fake.set_active(PLAN_A);
        fake.set_power(PLAN_A, SUB, SET, PowerLine::Ac, 1);

        let out = apply(&fake, &store, &t, 2);
        assert!(!out.ok && out.message.contains("more than 64 power plans to save"), "{out:?}");
        assert_eq!(fake.power(PLAN_A, SUB, SET, PowerLine::Ac), PowerCurrent::Value(1));
        assert!(fake.calls().iter().all(|c| !c.starts_with("write_power")), "{:?}", fake.calls());
        assert_eq!(saved(&store, &t.ops[0]), Some(Original::Power(full)));
    }

    #[test]
    fn some_deleted_plans_are_skipped_and_the_rest_reverted() {
        let (fake, store) = (FakeBackend::default(), new_store());
        fake.set_active(PLAN_A);
        fake.add_scheme(PLAN_B);
        fake.set_power(PLAN_A, SUB, SET, PowerLine::Ac, 1);
        fake.set_power(PLAN_B, SUB, SET, PowerLine::Ac, 2);
        let t = test_tweak("performance.t", vec![usb_all(PowerLine::Ac, 0, 1)]);
        assert!(apply(&fake, &store, &t, 1).ok);
        fake.delete_scheme(PLAN_B).unwrap();

        let out = revert(&fake, &store, &t, 2);
        assert!(out.ok && out.changed, "{out:?}");
        assert_eq!(out.notes, vec!["Every power plan: USB selective suspend (plugged in): 1 of the power plans it was changed on no longer exist".to_owned()]);
        assert_eq!(fake.power(PLAN_A, SUB, SET, PowerLine::Ac), PowerCurrent::Value(1));
        assert_eq!(baseline_count(&store), 0);
    }

    #[test]
    fn a_failed_power_write_rolls_back_to_the_same_plan() {
        let (fake, store) = (FakeBackend::default(), new_store());
        fake.set_active(PLAN_A);
        fake.set_power(PLAN_A, SUB, SET, PowerLine::Ac, 1);
        fake.set_power(PLAN_A, SUB, SET, PowerLine::Dc, 1);
        let t = test_tweak("performance.t", vec![usb(PowerLine::Ac, 0, 1), usb(PowerLine::Dc, 0, 1)]);
        fake.fail_writes_to("power");
        let out = apply(&fake, &store, &t, 1);
        assert!(!out.ok, "{}", out.message);
        assert_eq!(fake.power(PLAN_A, SUB, SET, PowerLine::Ac), PowerCurrent::Value(1));
        assert_eq!(baseline_count(&store), 0);
    }

    #[test]
    fn a_power_value_whose_plan_was_deleted_is_skipped_and_its_row_dropped() {
        let (fake, store) = (FakeBackend::default(), new_store());
        fake.set_active(PLAN_A);
        fake.add_scheme(PLAN_B);
        fake.set_power(PLAN_A, SUB, SET, PowerLine::Ac, 1);
        fake.set_power(PLAN_B, SUB, SET, PowerLine::Ac, 7);
        let t = test_tweak("performance.t", vec![usb(PowerLine::Ac, 0, 1)]);
        assert!(apply(&fake, &store, &t, 1).ok);
        fake.set_active(PLAN_B);
        fake.delete_scheme(PLAN_A).unwrap();

        let out = revert(&fake, &store, &t, 2);
        assert!(out.ok && !out.changed, "{out:?}");
        assert_eq!(out.notes.len(), 1);
        assert!(out.notes[0].contains("no longer exists"), "{:?}", out.notes);
        assert_eq!(fake.power(PLAN_B, SUB, SET, PowerLine::Ac), PowerCurrent::Value(7), "never written to another plan");
        assert_eq!(baseline_count(&store), 0);
        assert!(fake.calls().iter().all(|c| !c.starts_with("write_power") || c.contains(&fmt_guid(PLAN_A))));
    }

    #[test]
    fn a_missing_power_setting_is_ignored() {
        let (fake, store) = (FakeBackend::default(), new_store());
        fake.set_active(PLAN_A);
        let t = test_tweak("performance.t", vec![usb(PowerLine::Ac, 0, 1)]);
        let out = apply(&fake, &store, &t, 1);
        assert_eq!((out.ok, out.changed, out.message.as_str()), (true, false, "Already applied."));
        assert!(fake.calls().is_empty());
        assert_eq!(baseline_count(&store), 0);
        assert_eq!(revert(&fake, &store, &t, 2).message, "Nothing to revert.");
    }

    /// A baseline row an older version wrote when it added the Ultimate plan: it records the previous plan and
    /// the Ultimate plan as created by the app, on the target all plan tweaks share.
    fn seed_ultimate_baseline(store: &SharedStore, tweak: &Tweak, previous: u128) {
        let original = Original::Scheme { value: previous, created: vec![PLAN_ULTIMATE] };
        let row = BaselineRow { target: tweak.ops[0].key(), tweak_id: "performance.ultimate_performance_plan".to_owned(), original: original.to_json(), captured_at: 1 };
        assert!(store.lock().unwrap().baseline_insert_if_absent(&row).unwrap());
    }

    #[test]
    fn a_plan_an_older_version_added_is_removed_when_the_plan_tweak_is_reverted() {
        let (fake, store) = (FakeBackend::default(), new_store());
        fake.add_scheme(PLAN_A);
        fake.add_scheme(PLAN_HIGH);
        fake.set_active(PLAN_ULTIMATE);
        let t = plan_tweak("performance.high", PowerPlan::HighPerformance);
        seed_ultimate_baseline(&store, &t, PLAN_A);

        let out = revert(&fake, &store, &t, 2);
        assert!(out.ok && out.changed && out.notes.is_empty(), "{out:?}");
        assert_eq!(fake.active(), PLAN_A);
        assert!(!fake.has_scheme(PLAN_ULTIMATE), "the plan an older version added is gone");
        assert!(fake.has_scheme(PLAN_HIGH));
        assert!(fake.calls().contains(&format!("delete_scheme {}", fmt_guid(PLAN_ULTIMATE))));
        assert_eq!(baseline_count(&store), 0);
    }

    #[test]
    fn an_older_ultimate_plan_is_reverted_even_when_the_high_plan_is_not_installed() {
        let (fake, store) = (FakeBackend::default(), new_store());
        fake.add_scheme(PLAN_A);
        fake.set_active(PLAN_ULTIMATE);
        let t = plan_tweak("performance.high", PowerPlan::HighPerformance);
        seed_ultimate_baseline(&store, &t, PLAN_A);

        let out = revert(&fake, &store, &t, 2);
        assert!(out.ok && out.changed, "{out:?}");
        assert_eq!(fake.active(), PLAN_A);
        assert!(!fake.has_scheme(PLAN_ULTIMATE));
        assert_eq!(baseline_count(&store), 0);
    }

    #[test]
    fn applying_a_missing_plan_while_ultimate_is_active_rolls_back() {
        let (fake, store) = (FakeBackend::default(), new_store());
        fake.add_scheme(PLAN_A);
        fake.set_active(PLAN_ULTIMATE);
        let t = plan_tweak("performance.high", PowerPlan::HighPerformance);
        let out = apply(&fake, &store, &t, 1);
        assert!(!out.ok, "{out:?}");
        assert!(out.message.ends_with("; rolled back"), "{}", out.message);
        assert_eq!(baseline_count(&store), 0);
        assert_eq!(fake.active(), PLAN_ULTIMATE);
        assert!(fake.has_scheme(PLAN_ULTIMATE));
    }

    #[test]
    fn a_plan_tweak_applied_now_never_records_a_created_plan() {
        let (fake, store) = (FakeBackend::default(), new_store());
        fake.set_active(PLAN_A);
        fake.add_scheme(PLAN_HIGH);
        let t = plan_tweak("performance.high", PowerPlan::HighPerformance);
        assert!(apply(&fake, &store, &t, 1).ok);
        assert_eq!(fake.active(), PLAN_HIGH);
        assert_eq!(saved(&store, &t.ops[0]), Some(Original::Scheme { value: PLAN_A, created: vec![] }));
        assert!(revert(&fake, &store, &t, 2).ok);
        assert_eq!(fake.active(), PLAN_A);
        assert_eq!(baseline_count(&store), 0);

        let ctx = crate::service::TweaksContext { elevated: true, other_account: false, build: 26100 };
        let d = crate::detect::detect(&fake, &t, &crate::detect::Baselines::new(), &ctx);
        assert_eq!(d.info.status, core_types::TweakStatus::NotApplied);
        assert_eq!(d.info.revert_blocked.as_deref(), Some("Nothing to revert."));
        assert_eq!(revert(&fake, &store, &t, 4).message, "Nothing to revert.");
    }

    #[test]
    fn a_leftover_ultimate_plan_is_removed_even_when_the_original_is_already_back() {
        let (fake, store) = (FakeBackend::default(), new_store());
        fake.add_scheme(PLAN_ULTIMATE);
        fake.add_scheme(PLAN_HIGH);
        fake.set_active(PLAN_A); // switched back outside the app
        let t = plan_tweak("performance.high", PowerPlan::HighPerformance);
        seed_ultimate_baseline(&store, &t, PLAN_A);

        let out = revert(&fake, &store, &t, 2);
        assert!(out.ok && !out.changed, "{out:?}");
        assert_eq!(out.message, "Already at the original value.");
        assert!(!fake.has_scheme(PLAN_ULTIMATE));
        assert_eq!(baseline_count(&store), 0);
    }

    #[test]
    fn a_plan_that_failed_to_activate_leaves_nothing_behind() {
        let (fake, store) = (FakeBackend::default(), new_store());
        fake.set_active(PLAN_A);
        fake.add_scheme(PLAN_HIGH);
        let t = plan_tweak("performance.high", PowerPlan::HighPerformance);
        fake.fail_writes_to("plan");
        let out = apply(&fake, &store, &t, 1);
        assert!(!out.ok && !out.changed, "{out:?}");
        assert!(out.message.ends_with("; rolled back"), "{}", out.message);
        assert_eq!(fake.active(), PLAN_A);
        assert_eq!(baseline_count(&store), 0);
        assert_eq!(journal(&store)[0].status, "failed");
    }

    #[test]
    fn a_saved_plan_that_no_longer_exists_falls_back_to_balanced() {
        let (fake, store) = (FakeBackend::default(), new_store());
        fake.set_active(PLAN_B);
        fake.add_scheme(PLAN_BALANCED);
        fake.add_scheme(PLAN_HIGH);
        let t = plan_tweak("performance.high", PowerPlan::HighPerformance);
        assert!(apply(&fake, &store, &t, 1).ok);
        fake.delete_scheme(PLAN_B).unwrap();
        let out = revert(&fake, &store, &t, 2);
        assert!(out.ok && out.changed, "{out:?}");
        assert_eq!(fake.active(), PLAN_BALANCED);
    }

    #[test]
    fn hibernation_is_saved_and_restored() {
        let (fake, store) = (FakeBackend::default(), new_store());
        fake.set_hibernation(true);
        let t = test_tweak("performance.hib", vec![Op::Hibernation { set: false, default: true }]);
        let out = apply(&fake, &store, &t, 1);
        assert!(out.ok && out.changed, "{}", out.message);
        assert!(!fake.hibernation());
        assert_eq!(saved(&store, &t.ops[0]), Some(Original::Hibernation(true)));
        let out = revert(&fake, &store, &t, 2);
        assert!(out.ok && out.changed, "{}", out.message);
        assert!(fake.hibernation());
        assert_eq!(baseline_count(&store), 0);

        // Already off: nothing to do, nothing saved.
        fake.set_hibernation(false);
        assert_eq!(apply(&fake, &store, &t, 3).message, "Already applied.");

        // A failed switch leaves the state and the baselines as they were.
        fake.set_hibernation(true);
        fake.fail_writes_to("hibernation");
        let out = apply(&fake, &store, &t, 4);
        assert!(!out.ok);
        assert!(fake.hibernation());
        assert_eq!(baseline_count(&store), 0);
    }

    fn user_right_tweak() -> Tweak {
        test_tweak("performance.ur", vec![Op::UserRight { right: "SeLockMemoryPrivilege", set: true, default: false }])
    }

    fn user_right_writes(fake: &FakeBackend) -> usize {
        fake.calls().iter().filter(|c| c.starts_with("write_user_right")).count()
    }

    #[test]
    fn user_right_is_saved_and_restored() {
        let (fake, store) = (FakeBackend::default(), new_store());
        let t = user_right_tweak();
        let out = apply(&fake, &store, &t, 1);
        assert!(out.ok && out.changed, "{}", out.message);
        assert!(fake.user_right("SeLockMemoryPrivilege"));
        assert_eq!(saved(&store, &t.ops[0]), Some(Original::UserRight(false)));
        let out = revert(&fake, &store, &t, 2);
        assert!(out.ok && out.changed, "{}", out.message);
        assert!(!fake.user_right("SeLockMemoryPrivilege"));
        assert_eq!(baseline_count(&store), 0);

        assert!(apply(&fake, &store, &t, 3).ok);
        assert_eq!(apply(&fake, &store, &t, 4).message, "Already applied.");
        assert!(revert(&fake, &store, &t, 5).ok);

        // A failed grant leaves the state and the baselines as they were.
        fake.fail_writes_to("userright");
        let out = apply(&fake, &store, &t, 6);
        assert!(!out.ok);
        assert!(!fake.user_right("SeLockMemoryPrivilege"));
        assert_eq!(baseline_count(&store), 0);
    }

    #[test]
    fn user_right_held_before_apply_is_removed_by_undo() {
        let (fake, store) = (FakeBackend::default(), new_store());
        let t = user_right_tweak();
        fake.set_user_right("SeLockMemoryPrivilege", true);
        let out = apply(&fake, &store, &t, 1);
        assert_eq!(out.message, "Already applied.");
        assert!(out.ok && !out.changed);
        assert_eq!(baseline_count(&store), 0);
        assert_eq!(user_right_writes(&fake), 0);
        let out = revert(&fake, &store, &t, 2);
        assert!(out.ok, "{}", out.message);
        assert!(!fake.user_right("SeLockMemoryPrivilege"));
        assert_eq!(baseline_count(&store), 0);
    }

    #[test]
    fn user_right_unreadable_never_writes() {
        let (fake, store) = (FakeBackend::default(), new_store());
        let t = user_right_tweak();
        fake.set_user_rights_unreadable(true);
        let out = apply(&fake, &store, &t, 1);
        assert!(!out.ok);
        assert_eq!(out.message, USER_RIGHT_UNREADABLE);
        assert_eq!(user_right_writes(&fake), 0);
        assert_eq!(baseline_count(&store), 0);

        fake.set_user_rights_unreadable(false);
        assert!(apply(&fake, &store, &t, 2).ok);
        let writes = user_right_writes(&fake);
        fake.set_user_rights_unreadable(true);
        let out = revert(&fake, &store, &t, 3);
        assert!(!out.ok);
        assert_eq!(out.message, USER_RIGHT_UNREADABLE);
        assert_eq!(user_right_writes(&fake), writes);
        assert_eq!(baseline_count(&store), 1);
        fake.set_user_rights_unreadable(false);
        assert!(fake.user_right("SeLockMemoryPrivilege"));
    }

    // ---- Windows features and capabilities ----

    #[test]
    fn a_feature_is_saved_and_restored() {
        let (fake, store) = (FakeBackend::default(), new_store());
        fake.set_feature("WorkFolders-Client", FeatureCurrent::Enabled);
        let t = test_tweak("features.wf", vec![Op::Feature { name: "WorkFolders-Client", set: false, default: true }]);
        let out = apply(&fake, &store, &t, 1);
        assert!(out.ok && out.changed, "{}", out.message);
        assert_eq!(fake.feature("WorkFolders-Client"), FeatureCurrent::Disabled);
        assert_eq!(saved(&store, &t.ops[0]), Some(Original::Feature(true)));
        let row = store.lock().unwrap().baseline_get(&t.ops[0].key()).unwrap().unwrap();
        assert_eq!(row.original, r#"{"feature":true}"#);
        let out = revert(&fake, &store, &t, 2);
        assert!(out.ok && out.changed, "{}", out.message);
        assert_eq!(fake.feature("WorkFolders-Client"), FeatureCurrent::Enabled);
        assert_eq!(baseline_count(&store), 0);
    }

    #[test]
    fn a_capability_is_removed_and_reinstalled() {
        let (fake, store) = (FakeBackend::default(), new_store());
        fake.set_capability("MathRecognizer", CapabilityCurrent::Installed);
        let t = test_tweak("features.math", vec![Op::Capability { name: "MathRecognizer", set: false, default: true }]);
        let out = apply(&fake, &store, &t, 1);
        assert!(out.ok && out.changed, "{}", out.message);
        assert_eq!(fake.capability("MathRecognizer"), CapabilityCurrent::NotInstalled);
        assert_eq!(saved(&store, &t.ops[0]), Some(Original::Capability(true)));
        let out = revert(&fake, &store, &t, 2);
        assert!(out.ok && out.changed, "{}", out.message);
        assert_eq!(fake.capability("MathRecognizer"), CapabilityCurrent::Installed);
        assert_eq!(baseline_count(&store), 0);
    }

    #[test]
    fn a_missing_feature_is_left_alone() {
        let (fake, store) = (FakeBackend::default(), new_store());
        let t = test_tweak("features.gone", vec![Op::Feature { name: "Recall", set: false, default: true }]);
        let out = apply(&fake, &store, &t, 1);
        assert!(!out.changed, "{}", out.message);
        assert_eq!(fake.feature("Recall"), FeatureCurrent::Missing);
        assert!(fake.calls().iter().all(|c| !c.starts_with("write_feature")));
        assert_eq!(baseline_count(&store), 0);
    }

    #[test]
    fn a_failed_capability_write_rolls_the_feature_back() {
        let (fake, store) = (FakeBackend::default(), new_store());
        fake.set_feature("TFTP", FeatureCurrent::Enabled);
        fake.set_capability("MathRecognizer", CapabilityCurrent::Installed);
        let t = test_tweak(
            "features.two",
            vec![
                Op::Feature { name: "TFTP", set: false, default: true },
                Op::Capability { name: "MathRecognizer", set: false, default: true },
            ],
        );
        fake.fail_writes_to("capability");
        let out = apply(&fake, &store, &t, 1);
        assert!(!out.ok, "{}", out.message);
        assert_eq!(fake.feature("TFTP"), FeatureCurrent::Enabled);
        assert_eq!(fake.capability("MathRecognizer"), CapabilityCurrent::Installed);
        assert_eq!(baseline_count(&store), 0);
    }

    #[test]
    fn created_keys_outside_the_op_path_are_dropped() {
        let (fake, store) = (FakeBackend::default(), new_store());
        let t = one(r"A\B", "V");
        assert!(apply(&fake, &store, &t, 1).ok);
        let bad = Original::Reg {
            value: RegCurrent::Absent,
            created_keys: vec![r"A\B".into(), "Other".into(), r"A\..\Other".into(), r"a\c".into(), r"A\B".into(), "A".into()],
        };
        store.lock().unwrap().baseline_replace_original(&t.ops[0].key(), &bad.to_json()).unwrap();
        let out = revert(&fake, &store, &t, 2);
        assert!(out.ok, "{}", out.message);
        let removed: Vec<String> = fake.calls().into_iter().filter(|c| c.starts_with("remove_key")).collect();
        assert_eq!(removed.len(), 2, "{removed:?}");
        assert!(removed.iter().all(|c| !c.to_ascii_lowercase().contains("other") && !c.contains("..")), "{removed:?}");
        assert!(!fake.has_key(HKCU, r"A\B") && !fake.has_key(HKCU, "A"));
    }

    #[test]
    fn an_oversize_saved_text_original_falls_back_to_the_default() {
        let (fake, store) = (FakeBackend::default(), new_store());
        let t = one("P", "V");
        fake.set_reg(HKCU, "P", "V", RegCurrent::Dword(7));
        assert!(apply(&fake, &store, &t, 1).ok);
        let huge = Original::Reg { value: RegCurrent::Sz("x".repeat(65 * 1024)), created_keys: vec![] };
        store.lock().unwrap().baseline_replace_original(&t.ops[0].key(), &huge.to_json()).unwrap();
        let out = revert(&fake, &store, &t, 2);
        assert!(out.ok && out.changed, "{}", out.message);
        assert_eq!(fake.reg(HKCU, "P", "V"), RegCurrent::Absent, "the catalog default, not the saved value");
        assert!(out.notes.iter().any(|n| n.contains("looked damaged") && n.contains("the Windows default was used")), "{:?}", out.notes);
        assert!(sane_original(&t.ops[0], Original::Reg { value: RegCurrent::Raw { vtype: 12, bytes: vec![] }, created_keys: vec![] }).is_none());
    }

    #[test]
    fn a_foreign_plan_in_the_saved_created_list_is_not_deleted() {
        let (fake, store) = (FakeBackend::default(), new_store());
        const FOREIGN: u128 = 0xf0f0_f0f0_0000_0000_0000_0000_0000_00f1;
        fake.set_active(PLAN_A);
        fake.add_scheme(PLAN_B);
        fake.add_scheme(FOREIGN);
        let t = plan_tweak("performance.p", PowerPlan::HighPerformance);
        fake.add_scheme(PLAN_HIGH);
        assert!(apply(&fake, &store, &t, 1).ok);
        let bad = Original::Scheme { value: PLAN_A, created: vec![FOREIGN, PLAN_B] };
        store.lock().unwrap().baseline_replace_original(&t.ops[0].key(), &bad.to_json()).unwrap();
        let out = revert(&fake, &store, &t, 2);
        assert!(out.ok, "{}", out.message);
        assert!(fake.has_scheme(FOREIGN) && fake.has_scheme(PLAN_B));
    }

    mod dns {
        use core_types::TweakStatus;

        use super::*;
        use crate::catalog;
        use crate::detect::{Baselines, detect};
        use crate::model::AdapterDns;
        use crate::service::TweaksContext;

        const CTX: TweaksContext = TweaksContext { elevated: true, other_account: false, build: 26100 };

        fn strs(l: &[&str]) -> Vec<String> {
            l.iter().map(|s| (*s).to_owned()).collect()
        }

        fn adapter(guid: &str, name: &str, v4: &[&str], v6: Option<&[&str]>) -> AdapterDns {
            AdapterDns { guid: guid.into(), name: name.into(), v4: strs(v4), v6: v6.map(strs), doh: vec![] }
        }

        fn eth() -> AdapterDns {
            adapter("{00000000-0000-0000-0000-00000000000E}", "Ethernet", &[], Some(&[]))
        }

        fn wifi() -> AdapterDns {
            adapter("{00000000-0000-0000-0000-00000000000A}", "Wi-Fi", &["192.168.1.1"], None)
        }

        fn tweak(id: &str) -> &'static Tweak {
            catalog::find(id).unwrap()
        }

        fn status(fake: &FakeBackend, store: &SharedStore, id: &str) -> core_types::TweakInfo {
            let rows = store.lock().unwrap().baseline_all().unwrap();
            let baselines: Baselines = rows.into_iter().map(|r| (r.target.clone(), r)).collect();
            detect(fake, tweak(id), &baselines, &CTX).info
        }

        const CF4: [&str; 2] = ["1.1.1.1", "1.0.0.1"];
        const CF6: [&str; 2] = ["2606:4700:4700::1111", "2606:4700:4700::1001"];

        #[test]
        fn apply_sets_every_adapter_and_keeps_the_first_original() {
            let (fake, store) = (FakeBackend::default(), new_store());
            let before = vec![eth(), wifi()];
            fake.set_dns(before.clone());
            let cf = tweak("network.dns_cloudflare");

            let out = apply(&fake, &store, cf, 1);
            assert!(out.ok && out.changed, "{}", out.message);
            let now = fake.dns();
            assert_eq!(now[0].v4, strs(&CF4));
            assert_eq!(now[0].v6, Some(strs(&CF6)));
            assert_eq!((now[1].v4.clone(), now[1].v6.clone()), (strs(&CF4), None));
            assert_eq!(saved(&store, &cf.ops[0]), Some(Original::Dns(before.clone())));
            assert_eq!(status(&fake, &store, "network.dns_cloudflare").status, TweakStatus::Applied);

            let google = tweak("network.dns_google");
            assert!(apply(&fake, &store, google, 2).ok);
            assert_eq!(fake.dns()[0].v4, strs(&["8.8.8.8", "8.8.4.4"]));
            assert_eq!(saved(&store, &google.ops[0]), Some(Original::Dns(before)), "the pre-Cloudflare original is kept");

            let out = revert(&fake, &store, google, 3);
            assert!(out.ok && out.changed, "{}", out.message);
            let now = fake.dns();
            assert_eq!((now[0].v4.clone(), now[0].v6.clone()), (vec![], Some(vec![])));
            assert_eq!((now[1].v4.clone(), now[1].v6.clone()), (strs(&["192.168.1.1"]), None));
            assert_eq!(baseline_count(&store), 0);
        }

        fn doh(list: &[(&str, u64)]) -> Vec<(String, u64)> {
            list.iter().map(|(s, f)| ((*s).to_owned(), *f)).collect()
        }

        #[test]
        fn apply_turns_doh_on_and_revert_restores_it() {
            let (fake, store) = (FakeBackend::default(), new_store());
            fake.set_dns(vec![eth(), wifi()]);
            let cf = tweak("network.dns_cloudflare");
            let out = apply(&fake, &store, cf, 1);
            assert!(out.ok && out.changed, "{}", out.message);
            let now = fake.dns();
            let mut want_eth: Vec<(String, u64)> = CF4.iter().chain(CF6.iter()).map(|s| ((*s).to_owned(), 5)).collect();
            want_eth.sort();
            assert_eq!(now[0].doh, want_eth);
            assert_eq!(now[0].doh.len(), 4);
            assert_eq!(now[1].doh, doh(&[("1.0.0.1", 5), ("1.1.1.1", 5)]));
            assert_eq!(status(&fake, &store, "network.dns_cloudflare").status, TweakStatus::Applied);

            let out = revert(&fake, &store, cf, 2);
            assert!(out.ok && out.changed, "{}", out.message);
            assert!(fake.dns().iter().all(|a| a.doh.is_empty()));
            assert_eq!(baseline_count(&store), 0);
        }

        #[test]
        fn an_original_doh_entry_is_restored() {
            let (fake, store) = (FakeBackend::default(), new_store());
            let original = AdapterDns { doh: doh(&[("9.9.9.9", 5)]), ..adapter("{00000000-0000-0000-0000-00000000000E}", "Ethernet", &["9.9.9.9"], Some(&[])) };
            fake.set_dns(vec![original.clone()]);
            let google = tweak("network.dns_google");
            assert!(apply(&fake, &store, google, 1).ok);
            assert_eq!(fake.dns()[0].doh.len(), 4);
            assert!(revert(&fake, &store, google, 2).ok);
            assert_eq!(fake.dns(), vec![original]);
        }

        #[test]
        fn matching_servers_without_doh_still_write() {
            let (fake, store) = (FakeBackend::default(), new_store());
            fake.set_dns(vec![adapter("{00000000-0000-0000-0000-00000000000E}", "Ethernet", &CF4, Some(&CF6))]);
            assert_ne!(status(&fake, &store, "network.dns_cloudflare").status, TweakStatus::Applied);
            let out = apply(&fake, &store, tweak("network.dns_cloudflare"), 1);
            assert!(out.ok && out.changed, "{}", out.message);
            assert_eq!(fake.dns()[0].doh.len(), 4);
        }

        #[test]
        fn revert_skips_an_adapter_that_is_gone() {
            let (fake, store) = (FakeBackend::default(), new_store());
            fake.set_dns(vec![eth(), wifi()]);
            let cf = tweak("network.dns_cloudflare");
            assert!(apply(&fake, &store, cf, 1).ok);
            fake.set_dns(fake.dns().into_iter().filter(|a| a.guid != "{00000000-0000-0000-0000-00000000000A}").collect());
            let out = revert(&fake, &store, cf, 2);
            assert!(out.ok, "{}", out.message);
            assert_eq!(fake.dns(), vec![eth()]);
            assert_eq!(baseline_count(&store), 0);
        }

        #[test]
        fn no_adapters_means_not_applicable_and_no_write() {
            let (fake, store) = (FakeBackend::default(), new_store());
            for id in ["network.dns_cloudflare", "network.dns_google", "network.dns_quad9", "network.dns_automatic"] {
                assert_eq!(status(&fake, &store, id).status, TweakStatus::NotApplicable, "{id}");
                let out = apply(&fake, &store, tweak(id), 1);
                assert!(out.ok && !out.changed, "{id}: {}", out.message);
            }
            assert!(fake.calls().is_empty());
        }

        #[test]
        fn automatic_on_an_automatic_pc_is_already_applied() {
            let (fake, store) = (FakeBackend::default(), new_store());
            fake.set_dns(vec![eth(), adapter("{00000000-0000-0000-0000-00000000000A}", "Wi-Fi", &[], None)]);
            let info = status(&fake, &store, "network.dns_automatic");
            assert_eq!(info.status, TweakStatus::Applied);
            assert!(info.set_outside && !info.changed_by_app);
            let out = apply(&fake, &store, tweak("network.dns_automatic"), 1);
            assert!(out.ok && !out.changed);
            assert!(fake.calls().is_empty());
            assert_eq!(baseline_count(&store), 0);
        }

        #[test]
        fn a_failed_write_changes_nothing_and_keeps_no_baseline() {
            let (fake, store) = (FakeBackend::default(), new_store());
            fake.set_dns(vec![eth(), wifi()]);
            fake.fail_writes_to("dns");
            let out = apply(&fake, &store, tweak("network.dns_cloudflare"), 1);
            assert!(!out.ok, "{}", out.message);
            assert_eq!(fake.dns(), vec![eth(), wifi()]);
            assert_eq!(baseline_count(&store), 0);
        }

        #[test]
        fn a_saved_dns_original_with_a_bad_address_is_ignored() {
            let (fake, store) = (FakeBackend::default(), new_store());
            fake.set_dns(vec![eth(), wifi()]);
            let cf = tweak("network.dns_cloudflare");
            assert!(apply(&fake, &store, cf, 1).ok);
            let bad = Original::Dns(vec![adapter("{00000000-0000-0000-0000-00000000000E}", "Ethernet", &["not-an-ip"], Some(&[]))]);
            store.lock().unwrap().baseline_replace_original(&cf.ops[0].key(), &bad.to_json()).unwrap();
            let out = revert(&fake, &store, cf, 2);
            assert!(out.ok, "{}", out.message);
            assert!(out.notes.iter().any(|n| n.contains("looked damaged")), "{:?}", out.notes);
            assert!(fake.dns().iter().all(|a| a.v4.is_empty()), "the automatic default was used");
            let bad_guid = Original::Dns(vec![adapter("{E}", "Ethernet", &[], None)]);
            assert!(sane_original(&cf.ops[0], bad_guid).is_none());
        }
    }

    mod nic {
        use core_types::TweakStatus;

        use super::*;
        use crate::catalog;
        use crate::detect::{Baselines, detect};
        use crate::model::{NicParams, NicSaved, NicSet};
        use crate::service::TweaksContext;

        const CTX: TweaksContext = TweaksContext { elevated: true, other_account: false, build: 26100 };
        const A: &str = "{00000000-0000-0000-0000-0000000000A1}";
        const B: &str = "{00000000-0000-0000-0000-0000000000B2}";
        const C: &str = "{00000000-0000-0000-0000-0000000000C3}";
        const BUF: &str = "*ReceiveBuffers";
        const TX: &str = "*TransmitBuffers";
        const EEE: &str = "*EEE";

        fn sz(s: &str) -> RegCurrent {
            RegCurrent::Sz(s.to_owned())
        }

        fn buffers() -> NicParams {
            NicParams::Int { min: 32, max: 4096, step: 8, default: Some("256".into()) }
        }

        fn onoff(default: Option<&str>) -> NicParams {
            NicParams::Enum { values: vec![("0".into(), "Disabled".into()), ("1".into(), "Enabled".into())], default: default.map(str::to_owned) }
        }

        fn op(keyword: &'static str, set: NicSet) -> Op {
            Op::Nic { keyword, set }
        }

        fn buffer_tweak() -> Tweak {
            test_tweak("network.test_nic", vec![op(BUF, NicSet::Max)])
        }

        fn saved(guid: &str, value: RegCurrent) -> NicSaved {
            NicSaved { guid: guid.into(), name: "n".into(), subkey: "0001".into(), value }
        }

        /// A offers the buffer keywords; B has no driver params for them.
        fn two_adapters() -> FakeBackend {
            let fake = FakeBackend::default();
            fake.add_nic(A, "Adapter A", 4, &[(BUF, buffers(), sz("256")), (TX, buffers(), sz("128"))]);
            fake.add_nic(B, "Adapter B", 4, &[]);
            fake
        }

        #[test]
        fn apply_writes_only_the_adapter_that_offers_the_keyword_and_revert_restores_it() {
            let (fake, store) = (two_adapters(), new_store());
            let t = buffer_tweak();
            let out = apply(&fake, &store, &t, 1);
            assert!(out.ok && out.changed, "{}", out.message);
            assert_eq!(fake.nic_value(A, BUF), sz("4096"));
            assert_eq!(fake.nic_value(B, BUF), RegCurrent::Absent);
            assert_eq!(baseline_count(&store), 1);
            let Some(Original::Nic(list)) = saved_original(&store, &t.ops[0]) else { panic!("no saved NIC original") };
            assert_eq!(list.iter().map(|s| s.guid.as_str()).collect::<Vec<_>>(), [A]);

            assert!(apply(&fake, &store, &t, 2).ok, "a second apply is a no-op");
            let out = revert(&fake, &store, &t, 3);
            assert!(out.ok && out.changed, "{}", out.message);
            assert_eq!(fake.nic_value(A, BUF), sz("256"));
            assert_eq!(fake.nic_value(B, BUF), RegCurrent::Absent);
            assert_eq!(baseline_count(&store), 0);
        }

        fn saved_original(store: &SharedStore, op: &Op) -> Option<Original> {
            let row = store.lock().unwrap().baseline_get(&op.key()).unwrap()?;
            Some(Original::from_json(&row.original).unwrap())
        }

        #[test]
        fn revert_deletes_a_value_that_was_absent_before() {
            let (fake, store) = (FakeBackend::default(), new_store());
            fake.add_nic(A, "Adapter A", 2, &[(EEE, onoff(Some("1")), RegCurrent::Absent)]);
            let t = test_tweak("network.test_nic", vec![op(EEE, NicSet::Off)]);
            assert!(apply(&fake, &store, &t, 1).changed);
            assert_eq!(fake.nic_value(A, EEE), sz("0"));
            assert!(revert(&fake, &store, &t, 2).ok);
            assert_eq!(fake.nic_value(A, EEE), RegCurrent::Absent, "deleted, not set to the driver default");
            assert_eq!(baseline_count(&store), 0);
        }

        #[test]
        fn a_second_apply_after_outside_drift_keeps_the_first_original() {
            let (fake, store) = (two_adapters(), new_store());
            let t = buffer_tweak();
            assert!(apply(&fake, &store, &t, 1).ok);
            fake.set_nic_value(A, BUF, sz("512"));
            let out = apply(&fake, &store, &t, 2);
            assert!(out.ok && out.changed, "{}", out.message);
            assert_eq!(fake.nic_value(A, BUF), sz("4096"));
            assert!(revert(&fake, &store, &t, 3).ok);
            assert_eq!(fake.nic_value(A, BUF), sz("256"), "the value before the first apply, not the drifted one");
        }

        #[test]
        fn a_re_apply_after_an_adapter_appeared_saves_its_original_too() {
            let (fake, store) = (two_adapters(), new_store());
            let t = buffer_tweak();
            assert!(apply(&fake, &store, &t, 1).ok);
            fake.add_nic(C, "Adapter C", 4, &[(BUF, buffers(), sz("512"))]);
            let out = apply(&fake, &store, &t, 2);
            assert!(out.ok && out.changed, "{}", out.message);
            assert_eq!(fake.nic_value(C, BUF), sz("4096"));
            let Some(Original::Nic(list)) = saved_original(&store, &t.ops[0]) else { panic!("no saved NIC original") };
            assert_eq!(list.iter().map(|s| s.guid.as_str()).collect::<Vec<_>>(), [A, C], "the oldest original is kept");
            assert!(revert(&fake, &store, &t, 3).ok);
            assert_eq!(fake.nic_value(A, BUF), sz("256"));
            assert_eq!(fake.nic_value(C, BUF), sz("512"));
            assert_eq!(baseline_count(&store), 0);
        }

        #[test]
        fn a_failed_write_rolls_back_and_keeps_no_baseline() {
            let (fake, store) = (two_adapters(), new_store());
            let t = test_tweak("network.test_nic", vec![op(BUF, NicSet::Max), op(TX, NicSet::Max)]);
            fake.fail_writes_to(TX);
            let out = apply(&fake, &store, &t, 1);
            assert!(!out.ok && out.message.contains("rolled back"), "{}", out.message);
            assert_eq!(fake.nic_value(A, BUF), sz("256"));
            assert_eq!(fake.nic_value(A, TX), sz("128"));
            assert_eq!(baseline_count(&store), 0);
        }

        #[test]
        fn no_adapter_offering_any_op_is_not_applicable() {
            let (fake, store) = (FakeBackend::default(), new_store());
            fake.add_nic(B, "Adapter B", 4, &[]);
            let t = catalog::find("network.nic_buffers_max").unwrap();
            let d = detect(&fake, t, &Baselines::new(), &CTX).info;
            assert_eq!(d.status, TweakStatus::NotApplicable);
            assert_eq!(d.not_applicable_reason.as_deref(), Some("No wired network adapter on this PC offers this setting"));
            let out = apply(&fake, &store, t, 1);
            assert!(out.ok && !out.changed, "{}", out.message);
            assert_eq!(baseline_count(&store), 0);
        }

        #[test]
        fn revert_without_a_baseline_goes_to_the_driver_default_and_skips_excluded_adapters() {
            let (fake, store) = (FakeBackend::default(), new_store());
            let flipped = NicParams::Enum { values: vec![("0".into(), "Enabled".into()), ("1".into(), "Disabled".into())], default: Some("0".into()) };
            fake.add_nic(A, "Adapter A", 2, &[(EEE, onoff(Some("1")), sz("0")), ("PnPCapabilities", NicParams::Bits, RegCurrent::Dword(24))]);
            fake.add_nic(C, "Adapter C", 2, &[(EEE, flipped, sz("1")), ("PnPCapabilities", NicParams::Bits, RegCurrent::Dword(24))]);
            let t = test_tweak("network.test_nic", vec![op(EEE, NicSet::Off), op("PnPCapabilities", NicSet::OrBits(0x18))]);
            let out = revert(&fake, &store, &t, 1);
            assert!(out.ok && out.changed, "{}", out.message);
            assert_eq!(fake.nic_value(A, EEE), sz("1"), "the driver default");
            assert_eq!(fake.nic_value(C, EEE), sz("1"), "excluded by the op's guard: untouched");
            assert_eq!(fake.nic_value(A, "PnPCapabilities"), RegCurrent::Absent, "flags deleted");
            assert_eq!(fake.nic_value(C, "PnPCapabilities"), RegCurrent::Absent);
        }

        #[test]
        fn or_bits_keeps_other_flags_and_reverts_exactly() {
            let (fake, store) = (FakeBackend::default(), new_store());
            fake.add_nic(A, "Adapter A", 2, &[("PnPCapabilities", NicParams::Bits, RegCurrent::Dword(0x100))]);
            fake.add_nic(B, "Adapter B", 2, &[("PnPCapabilities", NicParams::Bits, RegCurrent::Absent)]);
            let t = test_tweak("network.test_nic", vec![op("PnPCapabilities", NicSet::OrBits(0x18))]);
            assert!(apply(&fake, &store, &t, 1).changed);
            assert_eq!(fake.nic_value(A, "PnPCapabilities"), RegCurrent::Dword(0x118));
            assert_eq!(fake.nic_value(B, "PnPCapabilities"), RegCurrent::Dword(0x18));
            assert!(revert(&fake, &store, &t, 2).ok);
            assert_eq!(fake.nic_value(A, "PnPCapabilities"), RegCurrent::Dword(0x100));
            assert_eq!(fake.nic_value(B, "PnPCapabilities"), RegCurrent::Absent);
        }

        #[test]
        fn an_adapter_that_is_gone_is_skipped_on_revert() {
            let (fake, store) = (two_adapters(), new_store());
            let t = buffer_tweak();
            assert!(apply(&fake, &store, &t, 1).ok);
            let other = FakeBackend::default();
            other.add_nic(B, "Adapter B", 4, &[]);
            let out = revert(&other, &store, &t, 2);
            assert!(out.ok, "{}", out.message);
            assert_eq!(baseline_count(&store), 0);
        }

        #[test]
        fn a_saved_nic_original_is_checked_before_use() {
            let t = buffer_tweak();
            let op = &t.ops[0];
            let good = vec![saved(A, sz("256")), saved(B, RegCurrent::Dword(3)), saved(C, RegCurrent::Absent)];
            assert!(sane_original(op, Original::Nic(good.clone())).is_some());
            let mut bad_guid = good.clone();
            bad_guid[0].guid = "A1".into();
            assert!(sane_original(op, Original::Nic(bad_guid)).is_none());
            let mut bad_subkey = good.clone();
            bad_subkey[0].subkey = "..".into();
            assert!(sane_original(op, Original::Nic(bad_subkey)).is_none());
            let raw = vec![saved(A, RegCurrent::Raw { vtype: 3, bytes: vec![1] })];
            assert!(sane_original(op, Original::Nic(raw)).is_none());
            let long = vec![saved(A, sz(&"x".repeat(257)))];
            assert!(sane_original(op, Original::Nic(long)).is_none());
            let nul = vec![saved(A, sz("a\0b"))];
            assert!(sane_original(op, Original::Nic(nul)).is_none());
            let many = vec![saved(A, sz("1")); 65];
            assert!(sane_original(op, Original::Nic(many)).is_none());
            let max = vec![saved(A, sz("1")); 64];
            assert!(sane_original(op, Original::Nic(max)).is_some());
        }

        #[test]
        fn a_damaged_saved_original_falls_back_to_the_driver_default() {
            let (fake, store) = (two_adapters(), new_store());
            let t = buffer_tweak();
            assert!(apply(&fake, &store, &t, 1).ok);
            let bad = Original::Nic(vec![saved("not-a-guid", sz("1"))]);
            store.lock().unwrap().baseline_replace_original(&t.ops[0].key(), &bad.to_json()).unwrap();
            let out = revert(&fake, &store, &t, 2);
            assert!(out.ok, "{}", out.message);
            assert!(out.notes.iter().any(|n| n.contains("looked damaged")), "{:?}", out.notes);
            assert_eq!(fake.nic_value(A, BUF), sz("256"), "the driver default");
        }
    }

    mod display_refresh {
        use super::*;
        use crate::model::{DisplayMode, DisplaySaved};

        fn mon(key: &str, hz: u32, max_hz: u32) -> DisplayMode {
            DisplayMode { key: key.into(), name: format!("Mon {key}"), width: 1920, height: 1080, bpp: 32, hz, max_hz }
        }

        fn tweak() -> Tweak {
            test_tweak("gaming.refresh_rate_max", vec![Op::DisplayRefreshMax])
        }

        fn hz(fake: &FakeBackend) -> Vec<u32> {
            fake.displays().iter().map(|d| d.hz).collect()
        }

        fn saved_list(store: &SharedStore) -> Vec<DisplaySaved> {
            let Some(Original::Display(list)) = saved(store, &Op::DisplayRefreshMax) else { panic!("no saved display original") };
            list
        }

        #[test]
        fn apply_then_revert_restores_the_original_rate() {
            let (fake, store) = (FakeBackend::default(), new_store());
            fake.set_displays(vec![mon("a", 60, 144)]);
            let out = apply(&fake, &store, &tweak(), 1);
            assert!(out.ok && out.changed, "{}", out.message);
            assert_eq!(hz(&fake), [144]);
            assert_eq!(saved_list(&store).iter().map(|s| s.hz).collect::<Vec<_>>(), [60]);
            assert!(!apply(&fake, &store, &tweak(), 2).changed, "a second apply is a no-op");
            let out = revert(&fake, &store, &tweak(), 3);
            assert!(out.ok && out.changed, "{}", out.message);
            assert_eq!(hz(&fake), [60]);
            assert!(saved(&store, &Op::DisplayRefreshMax).is_none(), "the baseline is gone");
        }

        #[test]
        fn revert_without_a_saved_original_changes_nothing() {
            let (fake, store) = (FakeBackend::default(), new_store());
            fake.set_displays(vec![mon("a", 144, 144), mon("b", 75, 144)]);
            let out = revert(&fake, &store, &tweak(), 1);
            assert_eq!((out.ok, out.changed, out.message.as_str()), (true, false, "Nothing to revert."));
            assert_eq!(hz(&fake), [144, 75]);
            assert!(fake.calls().is_empty(), "{:?}", fake.calls());
        }

        #[test]
        fn a_monitor_added_later_is_undone_to_its_own_rate_and_the_first_entry_is_kept() {
            let (fake, store) = (FakeBackend::default(), new_store());
            fake.set_displays(vec![mon("a", 60, 144)]);
            assert!(apply(&fake, &store, &tweak(), 1).ok);
            assert_eq!(hz(&fake), [144]);
            // A second monitor shows up below its maximum.
            fake.set_displays(vec![mon("a", 144, 144), mon("b", 75, 165)]);
            let out = apply(&fake, &store, &tweak(), 2);
            assert!(out.ok && out.changed, "{}", out.message);
            assert_eq!(hz(&fake), [144, 165]);
            let list = saved_list(&store);
            assert_eq!(list.iter().map(|s| (s.key.as_str(), s.hz)).collect::<Vec<_>>(), [("a", 60), ("b", 75)], "a keeps its oldest original");
            let out = revert(&fake, &store, &tweak(), 3);
            assert!(out.ok, "{}", out.message);
            assert_eq!(hz(&fake), [60, 75]);
        }

        #[test]
        fn a_failed_apply_puts_every_monitor_back() {
            let (fake, store) = (FakeBackend::default(), new_store());
            fake.set_displays(vec![mon("a", 60, 144), mon("b", 75, 165)]);
            fake.fail_display_max_after_first();
            let out = apply(&fake, &store, &tweak(), 1);
            assert!(!out.ok, "{}", out.message);
            assert_eq!(hz(&fake), [60, 75], "the first monitor was changed and then rolled back");
            assert!(saved(&store, &Op::DisplayRefreshMax).is_none(), "no baseline is left behind");
        }

        #[test]
        fn no_external_display_means_nothing_to_do() {
            let (fake, store) = (FakeBackend::default(), new_store());
            let out = apply(&fake, &store, &tweak(), 1);
            assert!(!out.changed, "{}", out.message);
            assert!(saved(&store, &Op::DisplayRefreshMax).is_none());
        }

        #[test]
        fn a_saved_display_original_is_checked_before_use() {
            let op = Op::DisplayRefreshMax;
            let good = DisplaySaved { key: "k".into(), width: 1920, height: 1080, bpp: 32, hz: 60 };
            let check = |f: &dyn Fn(&mut DisplaySaved)| {
                let mut d = good.clone();
                f(&mut d);
                sane_original(&op, Original::Display(vec![d])).is_some()
            };
            assert!(check(&|_| {}));
            assert!(!check(&|d| d.key = String::new()));
            assert!(!check(&|d| d.key = "x".repeat(513)));
            assert!(check(&|d| d.key = "x".repeat(512)));
            assert!(!check(&|d| d.key = "a
b".into()));
            assert!(!check(&|d| d.width = 0));
            assert!(!check(&|d| d.width = 16385));
            assert!(!check(&|d| d.height = 0));
            assert!(!check(&|d| d.height = 16385));
            assert!(check(&|d| d.height = 16384));
            for bpp in [0, 4, 15, 33] {
                assert!(!check(&|d| d.bpp = bpp), "bpp {bpp}");
            }
            for bpp in [8, 16, 24, 32] {
                assert!(check(&|d| d.bpp = bpp), "bpp {bpp}");
            }
            assert!(!check(&|d| d.hz = 1));
            assert!(check(&|d| d.hz = 2));
            assert!(check(&|d| d.hz = 1000));
            assert!(!check(&|d| d.hz = 1001));
            assert!(sane_original(&op, Original::Display(vec![])).is_none());
            assert!(sane_original(&op, Original::Display(vec![good.clone(); 33])).is_none());
            assert!(sane_original(&op, Original::Display(vec![good; 32])).is_some());
        }
    }
    mod audio {
        use super::*;
        use crate::model::{AudioEffect, AudioEndpoint};

        const A: &str = "{00000000-0000-0000-0000-0000000000A1}";
        const B: &str = "{00000000-0000-0000-0000-0000000000B2}";
        const OUT: Op = Op::AudioFx { effect: AudioEffect::OutputEnhancements };

        fn tweak() -> Tweak {
            test_tweak("performance.audio_enhancements_off", vec![OUT])
        }

        fn ep(guid: &str, value: RegCurrent) -> AudioEndpoint {
            AudioEndpoint { guid: guid.into(), name: format!("name {guid}"), value }
        }

        fn out_value(fake: &FakeBackend, guid: &str) -> RegCurrent {
            fake.audio_value(AudioEffect::OutputEnhancements, guid)
        }

        #[test]
        fn sane_original_keeps_only_a_matching_valid_original() {
            let ok = Original::Audio { effect: AudioEffect::OutputEnhancements, list: vec![ep(A, RegCurrent::Absent), ep(B, RegCurrent::Dword(0))] };
            assert_eq!(sane_original(&OUT, ok.clone()), Some(ok));
            let wrong_effect = Original::Audio { effect: AudioEffect::VoiceFocus, list: vec![ep(A, RegCurrent::Absent)] };
            assert_eq!(sane_original(&OUT, wrong_effect), None);
            let bad_guid = Original::Audio { effect: AudioEffect::OutputEnhancements, list: vec![ep(r"..\x", RegCurrent::Absent)] };
            assert_eq!(sane_original(&OUT, bad_guid), None);
            let raw = Original::Audio {
                effect: AudioEffect::OutputEnhancements,
                list: vec![ep(A, RegCurrent::Absent), ep(B, RegCurrent::Raw { vtype: 3, bytes: vec![1] })],
            };
            // An endpoint whose value can't be written back is dropped; the rest stays usable.
            let only_a = Original::Audio { effect: AudioEffect::OutputEnhancements, list: vec![ep(A, RegCurrent::Absent)] };
            assert_eq!(sane_original(&OUT, raw), Some(only_a));
            let sz = Original::Audio { effect: AudioEffect::OutputEnhancements, list: vec![ep(A, RegCurrent::Sz("1".into()))] };
            assert_eq!(sane_original(&OUT, sz), None, "nothing usable is left");
            let mixed = Original::Audio {
                effect: AudioEffect::OutputEnhancements,
                list: vec![ep(A, RegCurrent::Dword(0)), ep(B, RegCurrent::Sz("1".into()))],
            };
            let only_a0 = Original::Audio { effect: AudioEffect::OutputEnhancements, list: vec![ep(A, RegCurrent::Dword(0))] };
            assert_eq!(sane_original(&OUT, mixed), Some(only_a0));
            let empty = Original::Audio { effect: AudioEffect::OutputEnhancements, list: vec![] };
            assert_eq!(sane_original(&OUT, empty), None);
            let guid_n = |n: usize| format!("{{{n:08x}-0000-0000-0000-000000000000}}");
            let many = |n: usize| Original::Audio {
                effect: AudioEffect::OutputEnhancements,
                list: (0..n).map(|i| ep(&guid_n(i), RegCurrent::Absent)).collect(),
            };
            assert!(sane_original(&OUT, many(512)).is_some());
            assert_eq!(sane_original(&OUT, many(513)), None);
            let long = Original::Audio {
                effect: AudioEffect::OutputEnhancements,
                list: vec![AudioEndpoint { guid: A.into(), name: "x".repeat(257), value: RegCurrent::Absent }],
            };
            assert_eq!(sane_original(&OUT, long), None);
        }

        #[test]
        fn apply_then_revert_restores_each_endpoint() {
            let (fake, store) = (FakeBackend::default(), new_store());
            fake.add_audio(AudioEffect::OutputEnhancements, A, "A", RegCurrent::Absent);
            fake.add_audio(AudioEffect::OutputEnhancements, B, "B", RegCurrent::Dword(0));
            let out = apply(&fake, &store, &tweak(), 1);
            assert!(out.ok && out.changed, "{}", out.message);
            assert_eq!((out_value(&fake, A), out_value(&fake, B)), (RegCurrent::Dword(1), RegCurrent::Dword(1)));
            assert!(!apply(&fake, &store, &tweak(), 2).changed, "a second apply is a no-op");
            let out = revert(&fake, &store, &tweak(), 3);
            assert!(out.ok && out.changed, "{}", out.message);
            assert_eq!((out_value(&fake, A), out_value(&fake, B)), (RegCurrent::Absent, RegCurrent::Dword(0)));
            assert!(saved(&store, &OUT).is_none(), "the baseline is gone");
        }

        #[test]
        fn a_re_apply_after_a_new_endpoint_appeared_saves_its_original_too() {
            let (fake, store) = (FakeBackend::default(), new_store());
            fake.add_audio(AudioEffect::OutputEnhancements, A, "A", RegCurrent::Absent);
            assert!(apply(&fake, &store, &tweak(), 1).changed);
            fake.add_audio(AudioEffect::OutputEnhancements, B, "B", RegCurrent::Dword(0));
            let out = apply(&fake, &store, &tweak(), 2);
            assert!(out.ok && out.changed, "{}", out.message);
            let Some(Original::Audio { list, .. }) = saved(&store, &OUT) else { panic!("no saved audio original") };
            assert_eq!(list.len(), 2);
            assert_eq!(list[0].value, RegCurrent::Absent, "the oldest original is kept");
            assert!(revert(&fake, &store, &tweak(), 3).ok);
            assert_eq!((out_value(&fake, A), out_value(&fake, B)), (RegCurrent::Absent, RegCurrent::Dword(0)));
        }

        #[test]
        fn a_saved_original_with_a_non_numeric_endpoint_restores_the_rest_and_says_so() {
            let (fake, store) = (FakeBackend::default(), new_store());
            fake.add_audio(AudioEffect::OutputEnhancements, A, "A", RegCurrent::Dword(1));
            fake.add_audio(AudioEffect::OutputEnhancements, B, "B", RegCurrent::Sz("x".into()));
            let original = Original::Audio {
                effect: AudioEffect::OutputEnhancements,
                list: vec![ep(A, RegCurrent::Dword(0)), ep(B, RegCurrent::Sz("x".into()))],
            };
            let row = BaselineRow { target: OUT.key(), tweak_id: "performance.audio_enhancements_off".into(), original: original.to_json(), captured_at: 1 };
            assert!(store.lock().unwrap().baseline_insert_if_absent(&row).unwrap());
            let out = revert(&fake, &store, &tweak(), 2);
            assert!(out.ok && out.changed, "{}", out.message);
            assert_eq!(out_value(&fake, A), RegCurrent::Dword(0));
            assert_eq!(out_value(&fake, B), RegCurrent::Sz("x".into()), "left as it is");
            assert!(!out.notes.iter().any(|n| n.contains("looked damaged")), "{:?}", out.notes);
            let note = format!("name {B}: its original value wasn't a number, so it was left as it is.");
            assert!(out.notes.contains(&note), "{:?}", out.notes);
        }

        #[test]
        fn a_re_apply_keeps_a_legacy_non_numeric_entry_instead_of_re_adding_it() {
            let (fake, store) = (FakeBackend::default(), new_store());
            fake.add_audio(AudioEffect::OutputEnhancements, A, "A", RegCurrent::Dword(0));
            fake.add_audio(AudioEffect::OutputEnhancements, B, "B", RegCurrent::Sz("x".into()));
            let original = Original::Audio {
                effect: AudioEffect::OutputEnhancements,
                list: vec![ep(A, RegCurrent::Dword(0)), ep(B, RegCurrent::Sz("x".into()))],
            };
            let row = BaselineRow { target: OUT.key(), tweak_id: "performance.audio_enhancements_off".into(), original: original.to_json(), captured_at: 1 };
            assert!(store.lock().unwrap().baseline_insert_if_absent(&row).unwrap());
            let out = apply(&fake, &store, &tweak(), 2);
            assert!(out.ok, "{}", out.message);
            let raw = store.lock().unwrap().baseline_get(&OUT.key()).unwrap().expect("row");
            let Ok(Original::Audio { list, .. }) = Original::from_json(&raw.original) else { panic!("no saved audio original") };
            assert_eq!(list.len(), 2, "{list:?}");
            let b = list.iter().find(|e| e.guid.eq_ignore_ascii_case(B)).expect("B still listed");
            assert_eq!(b.value, RegCurrent::Sz("x".into()), "not re-added with the tweaked value");
            let out = revert(&fake, &store, &tweak(), 3);
            assert!(out.ok, "{}", out.message);
            let note = format!("name {B}: its original value wasn't a number, so it was left as it is.");
            assert!(out.notes.contains(&note), "{:?}", out.notes);
        }

        #[test]
        fn a_failed_write_changes_nothing_and_saves_nothing() {
            let (fake, store) = (FakeBackend::default(), new_store());
            fake.add_audio(AudioEffect::OutputEnhancements, A, "A", RegCurrent::Absent);
            fake.fail_writes_to("audio");
            let out = apply(&fake, &store, &tweak(), 1);
            assert!(!out.ok);
            assert_eq!(out_value(&fake, A), RegCurrent::Absent);
        }
    }
    mod startup_profile {
        use super::*;

        const A: &str = "00000000000000a1";
        const B: &str = "00000000000000b2";
        const C: &str = "00000000000000c3";
        const D: &str = "00000000000000d4";
        const OP: Op = Op::StartupProfile;

        fn tweak() -> Tweak {
            test_tweak("performance.startup_extras_off", vec![OP])
        }

        fn item(id: &str, enabled: bool) -> StartupItem {
            StartupItem { id: id.into(), name: format!("name {id}"), enabled }
        }

        /// The enabled flag of each known item among A..D, in that order.
        fn on(fake: &FakeBackend) -> Vec<bool> {
            let all = fake.read_startup_profile().unwrap();
            [A, B, C, D].iter().filter_map(|id| all.iter().find(|i| i.id == *id).map(|i| i.enabled)).collect()
        }

        fn saved_ids(store: &SharedStore) -> Vec<String> {
            match saved(store, &OP) {
                Some(Original::StartupItems(list)) => list.into_iter().map(|i| i.id).collect(),
                other => panic!("no saved startup original: {other:?}"),
            }
        }

        #[test]
        fn sane_original_checks_every_row() {
            let ok = |list: Vec<StartupItem>| sane_original(&OP, Original::StartupItems(list)).is_some();
            assert!(ok(vec![item(A, true), item(B, true)]));
            assert!(!ok(vec![]), "empty");
            assert!(!ok(vec![item(A, true), item(B, false)]), "a row that was off");
            assert!(!ok(vec![item(A, true), item(A, true)]), "duplicate id");
            assert!(!ok(vec![item("00000000000000A1", true)]), "uppercase id");
            assert!(!ok(vec![item("0000000000a1", true)]), "short id");
            assert!(!ok(vec![item("0000000000000g1a", true)]), "non-hex id");
            assert!(!ok(vec![item(r"..\..\x", true)]));
            let named = |n: usize| StartupItem { id: A.into(), name: "x".repeat(n), enabled: true };
            assert!(ok(vec![named(260)]));
            assert!(!ok(vec![named(261)]));
            let many = |n: usize| (0..n).map(|i| item(&format!("{i:016x}"), true)).collect::<Vec<_>>();
            assert!(ok(many(512)));
            assert!(!ok(many(513)));
            assert!(sane_original(&Op::Hibernation { set: false, default: true }, Original::StartupItems(vec![item(A, true)])).is_none());
        }

        #[test]
        fn startup_profile_write_that_does_not_stick_fails() {
            let (fake, store) = (FakeBackend::default(), new_store());
            fake.add_startup(A, "A", true);
            fake.add_startup(B, "B", true);
            fake.ignore_startup_writes();
            let out = apply(&fake, &store, &tweak(), 1);
            assert!(!out.ok, "{}", out.message);
            assert!(out.message.contains("A: Windows didn't change it"), "{}", out.message);
            assert!(out.message.contains("B: Windows didn't change it"), "{}", out.message);
            assert_eq!(on(&fake), [true, true]);
            assert_eq!(baseline_count(&store), 0);
        }

        #[test]
        fn apply_then_revert_touches_only_what_the_tweak_switched() {
            let (fake, store) = (FakeBackend::default(), new_store());
            fake.add_startup(A, "A", true);
            fake.add_startup(B, "B", false);
            fake.add_startup(C, "C", true);
            let out = apply(&fake, &store, &tweak(), 1);
            assert!(out.ok && out.changed, "{}", out.message);
            assert_eq!(on(&fake), [false, false, false]);
            assert_eq!(saved_ids(&store), [A, C], "only the items that were on");
            assert!(!apply(&fake, &store, &tweak(), 2).changed, "a second apply is a no-op");
            let out = revert(&fake, &store, &tweak(), 3);
            assert!(out.ok && out.changed, "{}", out.message);
            assert_eq!(on(&fake), [true, false, true], "the item that was already off stays off");
            assert!(saved(&store, &OP).is_none(), "the baseline is gone");
        }

        #[test]
        fn a_failed_first_apply_leaves_nothing_changed_and_no_baseline() {
            let (fake, store) = (FakeBackend::default(), new_store());
            fake.add_startup(A, "A", true);
            fake.add_startup(B, "B", false);
            fake.add_startup(C, "C", true);
            fake.add_startup(D, "D", true);
            fake.fail_startup(C);
            let out = apply(&fake, &store, &tweak(), 1);
            assert!(!out.ok, "{}", out.message);
            assert!(out.message.contains("C:"), "{}", out.message);
            assert_eq!(on(&fake), [true, false, true, true], "everything that was on is on, the off item is still off");
            assert!(saved(&store, &OP).is_none(), "no baseline row remains");
        }

        #[test]
        fn a_failed_re_apply_keeps_the_earlier_baseline_and_earlier_disabled_items() {
            let (fake, store) = (FakeBackend::default(), new_store());
            fake.add_startup(A, "A", true);
            fake.add_startup(B, "B", true);
            assert!(apply(&fake, &store, &tweak(), 1).changed);
            let before = saved_ids(&store);
            assert_eq!(before, [A, B]);
            fake.add_startup(C, "C", true);
            fake.fail_startup(C);
            let out = apply(&fake, &store, &tweak(), 2);
            assert!(!out.ok, "{}", out.message);
            assert_eq!(saved_ids(&store), before, "the baseline row is unchanged");
            assert_eq!(on(&fake), [false, false, true], "the earlier items stay disabled; the new one is still on");
            // Once the fault is gone the same run succeeds and the new item joins the baseline.
            fake.clear_startup_fail();
            assert!(apply(&fake, &store, &tweak(), 3).ok);
            assert_eq!(saved_ids(&store), [A, B, C]);
        }

        #[test]
        fn a_re_apply_saves_new_items_only_and_never_a_hand_disabled_one() {
            let (fake, store) = (FakeBackend::default(), new_store());
            fake.add_startup(A, "A", true);
            assert!(apply(&fake, &store, &tweak(), 1).changed);
            // B appears and the user turns it off by hand; C appears and stays on.
            fake.add_startup(B, "B", true);
            fake.set_startup_enabled(B, false);
            fake.add_startup(C, "C", true);
            let out = apply(&fake, &store, &tweak(), 2);
            assert!(out.ok && out.changed, "{}", out.message);
            assert_eq!(saved_ids(&store), [A, C], "B was not switched off by the tweak");
            let out = revert(&fake, &store, &tweak(), 3);
            assert!(out.ok && out.changed, "{}", out.message);
            assert_eq!(on(&fake), [true, false, true]);
        }

        #[test]
        fn a_revert_without_a_baseline_turns_every_item_back_on() {
            let (fake, store) = (FakeBackend::default(), new_store());
            fake.add_startup(A, "A", false);
            fake.add_startup(B, "B", true);
            let out = revert(&fake, &store, &tweak(), 1);
            assert!(out.ok && out.changed, "{}", out.message);
            assert_eq!(on(&fake), [true, true]);
        }

        #[test]
        fn a_revert_skips_items_already_on() {
            let (fake, store) = (FakeBackend::default(), new_store());
            fake.add_startup(A, "A", true);
            fake.add_startup(B, "B", true);
            assert!(apply(&fake, &store, &tweak(), 1).changed);
            fake.set_startup_enabled(A, true);
            let out = revert(&fake, &store, &tweak(), 2);
            assert!(out.ok, "{}", out.message);
            assert_eq!(on(&fake), [true, true]);
            assert!(saved(&store, &OP).is_none());
        }

        /// Every item already off and no saved original (switched off on the Startup page): a revert turns them all
        /// back on, like Restore does for a never-applied tweak, and an apply is a no-op, not an error.
        #[test]
        fn all_off_without_a_saved_original_reverts_to_all_on_and_applies_as_a_no_op() {
            let (fake, store) = (FakeBackend::default(), new_store());
            fake.add_startup(A, "A", false);
            fake.add_startup(B, "B", false);
            let ctx = crate::service::TweaksContext { elevated: true, other_account: false, build: 26100 };
            let d = crate::detect::detect(&fake, &tweak(), &crate::detect::Baselines::new(), &ctx);
            assert_eq!(d.info.status, core_types::TweakStatus::Applied);

            let out = apply(&fake, &store, &tweak(), 1);
            assert!(out.ok && !out.changed, "{}", out.message);
            assert_eq!(on(&fake), [false, false]);
            assert!(saved(&store, &OP).is_none());

            let out = revert(&fake, &store, &tweak(), 2);
            assert!(out.ok && out.changed, "{}", out.message);
            assert_eq!(on(&fake), [true, true]);
            assert!(saved(&store, &OP).is_none());
        }

        #[test]
        fn write_val_honours_each_items_enabled_flag() {
            let fake = FakeBackend::default();
            fake.add_startup(A, "A", false);
            fake.add_startup(B, "B", false);
            fake.add_startup(C, "C", false);
            // Only the listed item that is flagged on is switched on; unknown ids are ignored.
            write_val(&fake, &OP, &Val::StartupItems(vec![item(A, true), item(B, false), item(D, true)])).unwrap();
            assert_eq!(on(&fake), [true, false, false]);
        }
    }

    mod mmagent {
        use core_types::TweakStatus;

        use super::*;
        use crate::detect::{Baselines, Restoreds, detect, detect_with};
        use crate::model::{MMAGENT_WINDOWS_DEFAULT, MmAgentCurrent, MmAgentSet, SYSMAIN_OFF};
        use crate::service::TweaksContext;

        const CTX: TweaksContext = TweaksContext { elevated: true, other_account: false, build: 26100 };
        const KEY: &str = "mmagent:components";
        const SET: MmAgentSet = MmAgentSet { memory_compression: true, prelaunch: false, page_combining: false };
        const ODD: MmAgentSet = MmAgentSet { memory_compression: false, prelaunch: true, page_combining: true };

        fn keep() -> &'static Tweak {
            crate::catalog::find("performance.memory_compression_keep").unwrap()
        }

        fn sysmain_off() -> &'static Tweak {
            crate::catalog::find("performance.sysmain_off").unwrap()
        }

        fn baseline(store: &SharedStore) -> Option<Original> {
            let row = store.lock().unwrap().baseline_get(KEY).unwrap()?;
            Some(Original::from_json(&row.original).unwrap())
        }

        fn restored(store: &SharedStore) -> bool {
            store.lock().unwrap().restored_get(KEY).unwrap().is_some()
        }

        fn baselines(store: &SharedStore) -> Baselines {
            store.lock().unwrap().baseline_all().unwrap().into_iter().map(|r| (r.target.clone(), r)).collect()
        }

        fn setup(start: StartType) -> (FakeBackend, SharedStore) {
            let (fake, store) = (FakeBackend::default(), new_store());
            fake.set_service("SysMain", ServiceCurrent::Start(start));
            (fake, store)
        }

        #[test]
        fn apply_starts_a_stopped_sysmain_and_leaves_its_start_type() {
            let (fake, store) = setup(StartType::Manual);
            fake.set_sysmain_running(false);
            let out = apply(&fake, &store, keep(), 1);
            assert!(out.ok && out.changed, "{}", out.message);
            assert!(!fake.sysmain_running(), "stopped again, as it was before");
            fake.ensure_sysmain_running().unwrap();
            assert_eq!(fake.read_mmagent(), Ok(MmAgentCurrent::Set(SET)));
            assert_eq!(fake.mmagent(), SET);
            assert_eq!(fake.service("SysMain"), ServiceCurrent::Start(StartType::Manual));
            assert_eq!(baseline(&store), Some(Original::MmAgent(MMAGENT_WINDOWS_DEFAULT)));
            assert!(fake.calls().iter().all(|c| !c.starts_with("write_service")));
        }

        #[test]
        fn apply_and_revert_leave_a_stopped_sysmain_stopped_and_a_running_one_running() {
            let (fake, store) = setup(StartType::Manual);
            fake.set_sysmain_running(false);
            assert!(apply(&fake, &store, keep(), 1).ok);
            assert!(!fake.sysmain_running());
            let back = revert(&fake, &store, keep(), 2);
            assert!(back.ok && back.changed, "{}", back.message);
            assert!(!fake.sysmain_running());
            fake.ensure_sysmain_running().unwrap();
            assert_eq!(fake.mmagent(), MMAGENT_WINDOWS_DEFAULT);

            let (fake, store) = setup(StartType::Manual);
            assert!(fake.sysmain_running());
            assert!(apply(&fake, &store, keep(), 1).ok);
            assert!(fake.sysmain_running());
            assert!(revert(&fake, &store, keep(), 2).ok);
            assert!(fake.sysmain_running());
        }

        #[test]
        fn a_failed_write_still_stops_sysmain_again() {
            let (fake, store) = setup(StartType::Manual);
            fake.set_sysmain_running(false);
            fake.fail_writes_to("mmagent");
            let out = apply(&fake, &store, keep(), 1);
            assert!(!out.ok);
            assert!(!fake.sysmain_running());
        }

        #[test]
        fn revert_restores_the_captured_components() {
            let (fake, store) = setup(StartType::Manual);
            assert!(apply(&fake, &store, keep(), 1).ok);
            let back = revert(&fake, &store, keep(), 2);
            assert!(back.ok && back.changed, "{}", back.message);
            assert_eq!(fake.mmagent(), MMAGENT_WINDOWS_DEFAULT);
            assert_eq!(fake.service("SysMain"), ServiceCurrent::Start(StartType::Manual));
            assert_eq!(baseline(&store), None);
        }

        #[test]
        fn non_default_components_go_back_exactly() {
            let (fake, store) = setup(StartType::Auto);
            fake.set_mmagent(ODD);
            assert!(apply(&fake, &store, keep(), 1).ok);
            assert_eq!(fake.mmagent(), SET);
            assert_eq!(baseline(&store), Some(Original::MmAgent(ODD)));
            assert!(revert(&fake, &store, keep(), 2).ok);
            assert_eq!(fake.mmagent(), ODD);
            assert_eq!(baseline(&store), None);
        }

        #[test]
        fn a_disabled_sysmain_blocks_apply_without_writes_or_a_baseline() {
            let (fake, store) = setup(StartType::Disabled);
            let d = detect(&fake, keep(), &Baselines::new(), &CTX);
            assert_eq!(d.info.status, TweakStatus::NotApplicable);
            assert_eq!(d.info.not_applicable_reason.as_deref(), Some("Needs SysMain, which is turned off or missing on this PC."));
            let out = apply(&fake, &store, keep(), 1);
            assert!(!out.ok && out.message.contains(SYSMAIN_OFF), "{}", out.message);
            assert_eq!(fake.mmagent_writes(), 0);
            assert_eq!(baseline(&store), None);
        }

        #[test]
        fn an_unseeded_sysmain_reads_as_missing() {
            let (fake, store) = (FakeBackend::default(), new_store());
            assert_eq!(fake.read_mmagent(), Ok(MmAgentCurrent::Missing));
            let out = apply(&fake, &store, keep(), 1);
            assert!(!out.ok && out.message.contains(SYSMAIN_OFF), "{}", out.message);
            assert_eq!(fake.mmagent_writes(), 0);
        }

        #[test]
        fn interleaving_with_turn_off_sysmain_never_loses_the_original() {
            let (fake, store) = setup(StartType::Auto);
            assert!(apply(&fake, &store, keep(), 1).ok);
            assert!(apply(&fake, &store, sysmain_off(), 2).ok);
            assert_eq!(fake.service("SysMain"), ServiceCurrent::Start(StartType::Disabled));

            let d = detect(&fake, keep(), &baselines(&store), &CTX);
            assert_eq!(d.info.status, TweakStatus::NotApplicable);
            assert!(d.info.changed_by_app && d.info.revert_blocked.is_none(), "{:?}", d.info.revert_blocked);

            let writes = fake.mmagent_writes();
            let out = revert(&fake, &store, keep(), 3);
            assert!(!out.ok && out.message.contains(SYSMAIN_OFF), "{}", out.message);
            assert_eq!(fake.mmagent_writes(), writes);
            assert_eq!(baseline(&store), Some(Original::MmAgent(MMAGENT_WINDOWS_DEFAULT)));

            assert!(revert(&fake, &store, sysmain_off(), 4).ok);
            assert_eq!(fake.service("SysMain"), ServiceCurrent::Start(StartType::Auto));
            fake.set_sysmain_running(true); // a reboot
            let out = revert(&fake, &store, keep(), 5);
            assert!(out.ok && out.changed, "{}", out.message);
            assert_eq!(fake.mmagent(), MMAGENT_WINDOWS_DEFAULT);
            assert_eq!(fake.service("SysMain"), ServiceCurrent::Start(StartType::Auto));
            assert!(store.lock().unwrap().baseline_all().unwrap().is_empty());
        }

        #[test]
        fn turning_off_sysmain_stops_it_and_undoing_starts_it() {
            let (fake, store) = setup(StartType::Auto);
            assert!(fake.sysmain_running());
            let out = apply(&fake, &store, sysmain_off(), 1);
            assert!(out.ok && out.changed, "{}", out.message);
            assert_eq!(fake.service("SysMain"), ServiceCurrent::Start(StartType::Disabled));
            assert!(!fake.sysmain_running());
            assert!(fake.calls().iter().any(|c| c == "stop_service:SysMain"), "{:?}", fake.calls());
            let back = revert(&fake, &store, sysmain_off(), 2);
            assert!(back.ok && back.changed, "{}", back.message);
            assert_eq!(fake.service("SysMain"), ServiceCurrent::Start(StartType::Auto));
            assert!(fake.sysmain_running());
        }

        #[test]
        fn the_reverse_order_fails_cleanly() {
            let (fake, store) = setup(StartType::Auto);
            assert!(apply(&fake, &store, sysmain_off(), 1).ok);
            let out = apply(&fake, &store, keep(), 2);
            assert!(!out.ok && out.message.contains(SYSMAIN_OFF), "{}", out.message);
            assert_eq!(fake.mmagent_writes(), 0);
            assert_eq!(baseline(&store), None);
        }

        #[test]
        fn a_half_done_write_is_rolled_back() {
            let (fake, store) = setup(StartType::Auto);
            fake.set_mmagent(ODD);
            fake.fail_mmagent_after_enable(true);
            let out = apply(&fake, &store, keep(), 1);
            assert!(!out.ok, "{}", out.message);
            assert_eq!(fake.mmagent(), ODD);
            assert_eq!(baseline(&store), None);
        }

        #[test]
        fn a_failed_write_keeps_no_baseline() {
            let (fake, store) = setup(StartType::Auto);
            fake.fail_writes_to("mmagent");
            let out = apply(&fake, &store, keep(), 1);
            assert!(!out.ok, "{}", out.message);
            assert_eq!(fake.mmagent(), MMAGENT_WINDOWS_DEFAULT);
            assert_eq!(baseline(&store), None);
        }

        #[test]
        fn the_original_round_trips_through_json_and_the_values_display() {
            for set in [SET, ODD, MMAGENT_WINDOWS_DEFAULT] {
                let o = Original::MmAgent(set);
                assert_eq!(Original::from_json(&o.to_json()).unwrap(), o);
            }
            assert!(Original::from_json(r#"{"mmagent":{"prelaunch":true}}"#).is_err());
            let d = |c| Val::MmAgent(c).display();
            assert_eq!(d(MmAgentCurrent::Set(SET)), "Compression on, prelaunch off, page combining off");
            assert_eq!(d(MmAgentCurrent::NotRunning), "SysMain not running");
            assert_eq!(d(MmAgentCurrent::SysMainDisabled), "SysMain turned off");
            assert_eq!(d(MmAgentCurrent::Missing), "SysMain not found");
        }

        #[test]
        fn detection_follows_the_components() {
            let (fake, _) = setup(StartType::Auto);
            let status = |f: &FakeBackend| detect(f, keep(), &Baselines::new(), &CTX).info.status;
            assert_eq!(status(&fake), TweakStatus::NotApplied);
            fake.set_mmagent(SET);
            assert_eq!(status(&fake), TweakStatus::Applied);
            fake.set_mmagent(ODD);
            assert_eq!(status(&fake), TweakStatus::NotApplied);
            fake.set_sysmain_running(false);
            assert_eq!(status(&fake), TweakStatus::NotApplied);
        }

        #[test]
        fn restore_default_then_apply_puts_the_previous_value_back() {
            let (fake, store) = setup(StartType::Auto);
            fake.set_mmagent(SET);
            let out = revert(&fake, &store, keep(), 1);
            assert!(out.ok && out.changed, "{}", out.message);
            assert_eq!(fake.mmagent(), MMAGENT_WINDOWS_DEFAULT);
            assert!(restored(&store));
            assert_eq!(baseline(&store), None);
            let out = apply(&fake, &store, keep(), 2);
            assert!(out.ok && out.changed, "{}", out.message);
            assert_eq!(fake.mmagent(), SET);
            assert!(!restored(&store));
            let restoreds = Restoreds::new();
            assert_eq!(detect_with(&fake, keep(), &Baselines::new(), &restoreds, &CTX).info.status, TweakStatus::Applied);
        }

        #[test]
        fn restore_default_with_sysmain_disabled_fails_without_changes() {
            let (fake, store) = setup(StartType::Disabled);
            let out = revert(&fake, &store, keep(), 1);
            assert!(!out.ok && out.message.contains(SYSMAIN_OFF), "{}", out.message);
            assert_eq!(fake.mmagent_writes(), 0);
            assert!(!restored(&store));
            assert_eq!(baseline(&store), None);
        }
    }
}
