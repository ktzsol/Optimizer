//! Read-only state detection: what each tweak's targets hold now, compared with what it sets.

use std::collections::HashMap;

use core_types::{TradeoffHint, TweakInfo, TweakOpInfo, TweakStatus};
use store::{BaselineRow, RestoredRow};

use crate::backend::Backend;
use crate::model::{Op, Original, PLAN_ULTIMATE, PlanValue, PowerCurrent, PowerLine, PowerScope, RegCurrent, SchemeCurrent, Tweak, Val, fmt_reg_current, satisfies};
use crate::service::TweaksContext;

pub const NEEDS_ADMIN: &str = "Needs administrator. Restart the app as administrator.";
pub const OTHER_ACCOUNT: &str = "This app is running as a different account than the signed-in user, so per-user settings would change that account instead.";
pub const NOTHING_TO_REVERT: &str = "Nothing to revert.";
const NO_TARGETS: &str = "None of this tweak's services or tasks exist on this PC";
const NO_DISPLAY: &str = "No external display on this PC can change its refresh rate";
const NO_AUDIO: &str = "No audio device on this PC has this setting";
const NO_STARTUP: &str = "No startup items on this PC fit the profile.";
const NO_SYSMAIN: &str = "Needs SysMain, which is turned off or missing on this PC.";
const NO_ADAPTER: &str = "No wired network adapter on this PC offers this setting";
const BASELINE_UNREADABLE: &str = "Saved original value is unreadable";

/// The detected state of one tweak, with the raw values the plan and run steps need.
#[derive(Debug, Clone)]
pub struct Detection {
    pub info: TweakInfo,
    /// Per op, in catalog order: the current value, or why it couldn't be read.
    pub current: Vec<Result<Val, String>>,
    /// Per op: the usable saved original, if this app saved one.
    pub originals: Vec<Option<Original>>,
    /// Per op: the value a "Restore Windows default" by this app replaced, if saved and readable.
    pub restored: Vec<Option<Original>>,
    /// Per op: whether a baseline row exists (readable or not).
    pub has_baseline: Vec<bool>,
    /// Per op: the Windows default (per power plan for a power value), same order as `current`.
    pub defaults: Vec<Val>,
}

/// The Windows default for `op` given its current read. A power value gets each read plan's own default
/// (`Backend::read_power_default`, falling back to the op's `default` on None or Err); every other op, or a
/// power read with no plans, gets `op.default_val()`.
pub fn default_val_for(backend: &dyn Backend, op: &Op, current: &Val) -> Val {
    match (op, current) {
        (Op::PowerValue { subgroup, setting, line, default, .. }, Val::PowerPlans(list)) if !list.is_empty() => Val::PowerPlans(
            list.iter()
                .map(|p| PlanValue {
                    scheme: p.scheme,
                    value: backend.read_power_default(p.scheme, *subgroup, *setting, *line).ok().flatten().unwrap_or(*default),
                })
                .collect(),
        ),
        _ => op.default_val(),
    }
}

/// Baseline rows by target key.
pub type Baselines = HashMap<String, BaselineRow>;

pub fn read_val(backend: &dyn Backend, op: &Op) -> Result<Val, String> {
    read_val_at(backend, op, None)
}

/// The plans a power value op covers right now: the active one, or every installed plan.
pub fn scope_schemes(backend: &dyn Backend, plans: PowerScope) -> Result<Vec<u128>, String> {
    match plans {
        PowerScope::Active => Ok(vec![backend.active_scheme()?]),
        PowerScope::All => backend.schemes(),
    }
}

/// The setting's value in each of `schemes` that has it.
fn read_plans(backend: &dyn Backend, schemes: &[u128], subgroup: u128, setting: u128, line: PowerLine) -> Result<Vec<PlanValue>, String> {
    let mut list = Vec::new();
    for &scheme in schemes {
        if let PowerCurrent::Value(value) = backend.read_power(scheme, subgroup, setting, line)? {
            list.push(PlanValue { scheme, value });
        }
    }
    Ok(list)
}

/// `schemes` only matters for a power value: `None` reads the plans the op covers right now, `Some`
/// reads those plans (a plan that no longer exists is left out).
pub fn read_val_at(backend: &dyn Backend, op: &Op, schemes: Option<&[u128]>) -> Result<Val, String> {
    match *op {
        Op::Reg { hive, path, name, .. } => backend.read_reg(hive, path, name).map(Val::Reg),
        Op::Service { name, .. } => backend.read_service(name).map(Val::Service),
        Op::MmAgent { .. } => backend.read_mmagent().map(Val::MmAgent),
        Op::Task { path, .. } => backend.read_task(path).map(Val::Task),
        Op::PowerValue { subgroup, setting, line, plans, .. } => {
            let schemes = match schemes {
                Some(list) => {
                    let installed = backend.schemes()?;
                    list.iter().copied().filter(|s| installed.contains(s)).collect()
                }
                None => scope_schemes(backend, plans)?,
            };
            read_plans(backend, &schemes, subgroup, setting, line).map(Val::PowerPlans)
        }
        Op::PowerPlan { set, .. } => {
            let active = backend.active_scheme()?;
            // While the Ultimate Performance plan an older version could add is active, every plan op stays readable so its saved original can still be reverted.
            let available = active == set.guid() || active == PLAN_ULTIMATE || backend.scheme_exists(set.guid())?;
            Ok(Val::Scheme(if available { SchemeCurrent::Active(active) } else { SchemeCurrent::Unavailable }))
        }
        Op::Hibernation { .. } => backend.read_hibernation().map(Val::Hibernation),
        Op::Feature { name, .. } => backend.read_feature(name).map(Val::Feature),
        Op::Capability { name, .. } => backend.read_capability(name).map(Val::Capability),
        Op::Dns { .. } => backend.read_dns().map(Val::DnsAdapters),
        Op::SpiBool { get, .. } => backend.read_spi_bool(get).map(Val::Spi),
        Op::DisplayWcg { .. } => backend.read_wcg().map(Val::Wcg),
        Op::AppxRemove { packages } => backend.read_appx(packages).map(Val::Appx),
        Op::Nic { keyword, set } => backend.read_nic(keyword, set).map(Val::NicAdapters),
        Op::DisplayRefreshMax => backend.read_display_modes().map(Val::DisplayModes),
        Op::AudioFx { effect } => backend.read_audio(effect).map(|list| Val::AudioEndpoints { effect, list }),
        Op::StartupProfile => backend.read_startup_profile_fresh().map(Val::StartupItems),
        Op::UserRight { right, .. } => backend.read_user_right(right).map(|r| r.map_or(Val::UserRightUnknown, Val::UserRight)),
        Op::RegListItem { hive, path, name, key, .. } => match backend.read_reg(hive, path, name)? {
            RegCurrent::Absent => Ok(Val::ListItem(None)),
            RegCurrent::Sz(s) => Ok(Val::ListItem(crate::reglist::list_get(Some(&s), key))),
            _ => Err("the registry value isn't a text value, so it was left alone".to_owned()),
        },
    }
}

pub fn build_reason(tweak: &Tweak, build: u32) -> Option<String> {
    if build < tweak.builds.min {
        Some(format!("Needs Windows build {} or later", tweak.builds.min))
    } else if tweak.builds.max.is_some_and(|max| build > max) {
        Some(format!("Not available after build {}", tweak.builds.max.unwrap_or(0)))
    } else {
        None
    }
}

/// Restored-default rows by target key.
pub type Restoreds = HashMap<String, RestoredRow>;

pub fn detect(backend: &dyn Backend, tweak: &Tweak, baselines: &Baselines, ctx: &TweaksContext) -> Detection {
    detect_with(backend, tweak, baselines, &Restoreds::new(), ctx)
}

/// Detection for listing and planning: the startup profile may come from a recent read.
pub fn detect_with(
    backend: &dyn Backend,
    tweak: &Tweak,
    baselines: &Baselines,
    restoreds: &Restoreds,
    ctx: &TweaksContext,
) -> Detection {
    detect_inner(backend, tweak, baselines, restoreds, ctx, false)
}

/// Detection for a run: every read is fresh.
pub fn detect_with_fresh(
    backend: &dyn Backend,
    tweak: &Tweak,
    baselines: &Baselines,
    restoreds: &Restoreds,
    ctx: &TweaksContext,
) -> Detection {
    detect_inner(backend, tweak, baselines, restoreds, ctx, true)
}

/// The op's value can't be read right now (SysMain is stopped, or LSA refuses the read without administrator
/// rights), so neither "set" nor "default" can be told.
fn is_indeterminate(read: &Result<Val, String>) -> bool {
    matches!(read, Ok(Val::MmAgent(crate::model::MmAgentCurrent::NotRunning) | Val::UserRightUnknown))
}

fn detect_inner(
    backend: &dyn Backend,
    tweak: &Tweak,
    baselines: &Baselines,
    restoreds: &Restoreds,
    ctx: &TweaksContext,
    fresh: bool,
) -> Detection {
    let mut restored: Vec<Option<Original>> = Vec::with_capacity(tweak.ops.len());
    let mut ops = Vec::with_capacity(tweak.ops.len());
    let mut current = Vec::with_capacity(tweak.ops.len());
    let mut originals = Vec::with_capacity(tweak.ops.len());
    let mut has_baseline = Vec::with_capacity(tweak.ops.len());
    let mut defaults: Vec<Val> = Vec::with_capacity(tweak.ops.len());
    let (mut changed_by_app, mut drifted, mut set_outside) = (false, false, false);

    for op in tweak.ops {
        let saved = baselines.get(&op.key()).map(|row| Original::from_json(&row.original));
        has_baseline.push(saved.is_some());
        let (original, saved_unreadable) = match saved {
            Some(Ok(o)) => (Some(o), false),
            Some(Err(_)) => (None, true),
            None => (None, false),
        };
        let read = match op {
            Op::StartupProfile if !fresh => backend.read_startup_profile().map(Val::StartupItems),
            _ => read_val(backend, op),
        };
        let default = match &read {
            Ok(v) => default_val_for(backend, op, v),
            Err(_) => op.default_val(),
        };
        let present = read.as_ref().map_or(true, Val::is_present);
        // The memory-manager components are unreadable until SysMain runs; the stored setting is unchanged.
        // Applied by the app means still set (nothing else can change it without starting SysMain).
        let indeterminate = is_indeterminate(&read);
        let matches = if indeterminate { original.is_some() } else { present && read.as_ref().is_ok_and(|v| satisfies(v, &op.set_val())) };
        let error = match &read {
            Err(e) => Some(e.clone()),
            Ok(_) if saved_unreadable => Some(BASELINE_UNREADABLE.to_owned()),
            Ok(_) => None,
        };

        if original.is_some() {
            changed_by_app = true;
            drifted |= present && !matches && !indeterminate;
        } else if matches {
            set_outside = true;
        }

        ops.push(TweakOpInfo {
            kind: op.kind(),
            target_label: op.label(),
            current: match &read {
                Ok(v) => v.display(),
                Err(_) => "unreadable".to_owned(),
            },
            applied: op.set_val().display(),
            windows_default: default.display(),
            saved_original: original.as_ref().map(Original::display),
            matches,
            present,
            needs_admin: op.needs_admin(),
            per_user: op.per_user(),
            error,
        });
        restored.push(restoreds.get(&op.key()).and_then(|r| Original::from_json(&r.previous).ok()));
        current.push(read);
        originals.push(original);
        defaults.push(default);
    }

    let default_differs = current.iter().zip(&defaults).any(|(cur, def)| {
        !is_indeterminate(cur) && matches!(cur, Ok(v) if v.is_present() && !satisfies(v, def))
    });
    let restored_valid = restored.iter().any(Option::is_some)
        && current.iter().zip(&defaults).zip(&restored).all(|((cur, def), res)| {
            // An indeterminate op satisfies the default: apply's saved_previous_values re-checks with SysMain running.
            res.is_none() || is_indeterminate(cur) || matches!(cur, Ok(v) if satisfies(v, def))
        });
    let restored_default = restored_valid && !changed_by_app;

    let present_ops: Vec<&TweakOpInfo> = ops.iter().filter(|o| o.present).collect();
    let (status, not_applicable_reason) = if let Some(reason) = build_reason(tweak, ctx.build) {
        (TweakStatus::NotApplicable, Some(reason))
    } else if present_ops.is_empty() {
        let reason = if tweak.ops.iter().all(|op| matches!(op, Op::DisplayRefreshMax)) {
            NO_DISPLAY
        } else if tweak.ops.iter().all(|op| matches!(op, Op::Nic { .. })) {
            NO_ADAPTER
        } else if tweak.ops.iter().all(|op| matches!(op, Op::AudioFx { .. })) {
            NO_AUDIO
        } else if tweak.ops.iter().all(|op| matches!(op, Op::MmAgent { .. })) {
            NO_SYSMAIN
        } else if tweak.ops.iter().all(|op| matches!(op, Op::StartupProfile)) {
            NO_STARTUP
        } else {
            NO_TARGETS
        };
        (TweakStatus::NotApplicable, Some(reason.to_owned()))
    } else if present_ops.iter().all(|o| o.matches) {
        (TweakStatus::Applied, None)
    } else if present_ops.iter().any(|o| o.matches) {
        (TweakStatus::Partial, None)
    } else {
        (TweakStatus::NotApplied, None)
    };

    let policy_override = tweak.overrides.iter().find_map(|r| {
        if baselines.contains_key(&r.key()) {
            return None;
        }
        match backend.read_reg(r.hive, r.path, r.name) {
            Ok(crate::model::RegCurrent::Absent) | Err(_) => None,
            Ok(v) => Some(format!("{} = {}", r.label(), fmt_reg_current(&v))),
        }
    });

    let access_block = if tweak.ops.iter().any(|op| op.needs_admin()) && !ctx.elevated {
        Some(NEEDS_ADMIN.to_owned())
    } else if tweak.ops.iter().any(|op| op.per_user()) && ctx.other_account {
        Some(OTHER_ACCOUNT.to_owned())
    } else {
        None
    };
    let apply_blocked = not_applicable_reason.clone().or_else(|| access_block.clone());
    let revert_blocked = access_block.or_else(|| {
        (matches!(status, TweakStatus::NotApplied | TweakStatus::NotApplicable) && !changed_by_app)
            .then(|| NOTHING_TO_REVERT.to_owned())
    });

    Detection {
        info: TweakInfo {
            id: tweak.id.to_owned(),
            category: tweak.category,
            title: tweak.title.to_owned(),
            effect: tweak.effect.to_owned(),
            risk: tweak.risk,
            tradeoff: tweak.tradeoff.map(|text| TradeoffHint { text: text.to_owned() }),
            note: tweak.note.map(str::to_owned),
            restart: tweak.restart,
            source: tweak.source,
            status,
            not_applicable_reason,
            changed_by_app,
            drifted,
            set_outside,
            policy_override,
            apply_blocked,
            revert_blocked,
            default_differs,
            restored_default,
            sets_policy: tweak.ops.iter().any(Op::is_policy),
            conflicts_with: crate::catalog::conflicts_of(tweak.id).map(str::to_owned).collect(),
            ops,
        },
        current,
        originals,
        restored,
        has_baseline,
        defaults,
    }
}

#[cfg(test)]
mod tests {
    use core_types::TweakStatus;
    use store::BaselineRow;

    use super::*;
    use crate::backend::fake::{FakeBackend, test_dword, test_tweak};
    use crate::model::{
        BuildRange, Hive, PLAN_BALANCED, PLAN_HIGH, PLAN_ULTIMATE, PowerLine, PowerPlan, PowerScope, RegCurrent, RegData, RegRef,
        ServiceCurrent, StartType, TaskCurrent,
    };

    const CTX: TweaksContext = TweaksContext { elevated: true, other_account: false, build: 26100 };

    fn run(fake: &FakeBackend, tweak: &Tweak, baselines: &Baselines, ctx: &TweaksContext) -> Detection {
        detect(fake, tweak, baselines, ctx)
    }

    fn row(op: &Op, original: &Original) -> (String, BaselineRow) {
        let key = op.key();
        (key.clone(), BaselineRow { target: key, tweak_id: "t.x".into(), original: original.to_json(), captured_at: 1 })
    }

    fn two_ops() -> Tweak {
        test_tweak("ui.t", vec![test_dword("P", "A", 1, None), test_dword("P", "B", 1, None)])
    }

    #[test]
    fn status_is_applied_not_applied_or_partial() {
        let fake = FakeBackend::default();
        let t = two_ops();
        let none = Baselines::new();
        assert_eq!(run(&fake, &t, &none, &CTX).info.status, TweakStatus::NotApplied);
        fake.set_reg(Hive::Hkcu, "P", "A", RegCurrent::Dword(1));
        assert_eq!(run(&fake, &t, &none, &CTX).info.status, TweakStatus::Partial);
        fake.set_reg(Hive::Hkcu, "P", "B", RegCurrent::Dword(1));
        let applied = run(&fake, &t, &none, &CTX);
        assert_eq!(applied.info.status, TweakStatus::Applied);
        assert!(applied.info.ops.iter().all(|o| o.matches && o.present));
        assert_eq!(applied.info.ops[0].applied, "1");
        assert_eq!(applied.info.ops[0].windows_default, "not set");
        assert_eq!(applied.info.ops[0].target_label, r"HKCU\P\A");
        // A different type never matches.
        fake.set_reg(Hive::Hkcu, "P", "B", RegCurrent::Sz("1".into()));
        assert_eq!(run(&fake, &t, &none, &CTX).info.status, TweakStatus::Partial);
    }

    #[test]
    fn build_range_makes_a_tweak_not_applicable_but_still_reads() {
        let fake = FakeBackend::default();
        fake.set_reg(Hive::Hkcu, "P", "A", RegCurrent::Dword(1));
        let t = test_tweak("ui.t", vec![test_dword("P", "A", 1, None)]);
        let ranged = Tweak { builds: BuildRange { min: 22000, max: Some(22631) }, ..t };
        let none = Baselines::new();
        let low = run(&fake, &ranged, &none, &TweaksContext { build: 19045, ..CTX });
        assert_eq!(low.info.status, TweakStatus::NotApplicable);
        assert_eq!(low.info.not_applicable_reason.as_deref(), Some("Needs Windows build 22000 or later"));
        assert_eq!(low.info.apply_blocked, low.info.not_applicable_reason);
        assert_eq!(low.info.ops[0].current, "1", "still read for display");
        let high = run(&fake, &ranged, &none, &TweaksContext { build: 26100, ..CTX });
        assert_eq!(high.info.not_applicable_reason.as_deref(), Some("Not available after build 22631"));
        assert_eq!(run(&fake, &ranged, &none, &TweaksContext { build: 22631, ..CTX }).info.status, TweakStatus::Applied);
        assert_eq!(run(&fake, &ranged, &none, &TweaksContext { build: 22000, ..CTX }).info.status, TweakStatus::Applied);
    }

    #[test]
    fn missing_services_and_tasks_are_excluded_or_not_applicable() {
        let fake = FakeBackend::default();
        let svc = Op::Service { name: "Svc", set: StartType::Disabled, default: StartType::Auto };
        let task = Op::Task { path: r"\T\One", set: false, default: true };
        let t = test_tweak("ui.t", vec![svc, task]);
        let none = Baselines::new();
        let gone = run(&fake, &t, &none, &CTX);
        assert_eq!(gone.info.status, TweakStatus::NotApplicable);
        assert_eq!(
            gone.info.not_applicable_reason.as_deref(),
            Some("None of this tweak's services or tasks exist on this PC")
        );
        assert!(gone.info.ops.iter().all(|o| !o.present && !o.matches));
        assert_eq!(gone.info.ops[0].current, "not installed");
        assert_eq!(gone.info.ops[1].current, "not present");

        fake.set_service("Svc", ServiceCurrent::Start(StartType::Disabled));
        assert_eq!(run(&fake, &t, &none, &CTX).info.status, TweakStatus::Applied, "the missing task is ignored");
        fake.set_service("Svc", ServiceCurrent::Other(1));
        let boot = run(&fake, &t, &none, &CTX);
        assert_eq!(boot.info.status, TweakStatus::NotApplied);
        assert_eq!(boot.info.ops[0].current, "System");
        fake.set_task(r"\T\One", TaskCurrent::Enabled(false));
        assert_eq!(run(&fake, &t, &none, &CTX).info.status, TweakStatus::Partial);
    }

    #[test]
    fn set_outside_and_drifted_flags() {
        let fake = FakeBackend::default();
        let t = test_tweak("ui.t", vec![test_dword("P", "A", 1, None)]);
        let op = t.ops[0];
        fake.set_reg(Hive::Hkcu, "P", "A", RegCurrent::Dword(1));
        let outside = run(&fake, &t, &Baselines::new(), &CTX).info;
        assert!(outside.set_outside && !outside.changed_by_app && !outside.drifted);

        let original = Original::Reg { value: RegCurrent::Absent, created_keys: vec![] };
        let baselines: Baselines = [row(&op, &original)].into();
        let ours = run(&fake, &t, &baselines, &CTX).info;
        assert!(ours.changed_by_app && !ours.drifted && !ours.set_outside);
        assert_eq!(ours.ops[0].saved_original.as_deref(), Some("not set"));

        fake.set_reg(Hive::Hkcu, "P", "A", RegCurrent::Dword(5));
        let drift = run(&fake, &t, &baselines, &CTX).info;
        assert!(drift.drifted && drift.changed_by_app && !drift.set_outside);
        assert_eq!(drift.status, TweakStatus::NotApplied);
        assert_eq!(drift.revert_blocked, None);
    }

    #[test]
    fn policy_override_is_reported_unless_the_app_wrote_it() {
        let fake = FakeBackend::default();
        static OVERRIDES: [RegRef; 1] = [RegRef { hive: Hive::Hklm, path: r"SOFTWARE\Policies\X", name: "Pol" }];
        let t = Tweak { overrides: &OVERRIDES, ..test_tweak("ui.t", vec![test_dword("P", "A", 1, None)]) };
        let none = Baselines::new();
        assert_eq!(run(&fake, &t, &none, &CTX).info.policy_override, None);
        fake.set_reg(Hive::Hklm, r"SOFTWARE\Policies\X", "Pol", RegCurrent::Dword(0x1_0000));
        assert_eq!(
            run(&fake, &t, &none, &CTX).info.policy_override.as_deref(),
            Some(r"HKLM\SOFTWARE\Policies\X\Pol = 0x00010000")
        );
        let written = Op::Reg {
            hive: Hive::Hklm,
            path: r"SOFTWARE\Policies\X",
            name: "Pol",
            set: RegData::Dword(1),
            default: RegData::Absent,
        };
        let saved = Original::Reg { value: RegCurrent::Absent, created_keys: vec![] };
        let baselines: Baselines = [row(&written, &saved)].into();
        assert_eq!(run(&fake, &t, &baselines, &CTX).info.policy_override, None);
    }

    #[test]
    fn blocked_reasons_for_admin_and_other_account() {
        let fake = FakeBackend::default();
        let machine = Op::Reg { hive: Hive::Hklm, path: "M", name: "A", set: RegData::Dword(1), default: RegData::Absent };
        let t = test_tweak("ui.t", vec![machine]);
        let none = Baselines::new();
        let standard = run(&fake, &t, &none, &TweaksContext { elevated: false, ..CTX }).info;
        assert_eq!(standard.apply_blocked.as_deref(), Some("Needs administrator. Restart the app as administrator."));
        assert_eq!(standard.revert_blocked, standard.apply_blocked);
        assert!(standard.ops[0].needs_admin && !standard.ops[0].per_user);
        assert_eq!(run(&fake, &t, &none, &CTX).info.apply_blocked, None);

        let user = test_tweak("ui.u", vec![test_dword("P", "A", 1, None)]);
        let other = run(&fake, &user, &none, &TweaksContext { other_account: true, ..CTX }).info;
        assert!(other.apply_blocked.as_deref().is_some_and(|m| m.contains("different account")));
        assert!(other.ops[0].per_user && !other.ops[0].needs_admin);
        assert_eq!(run(&fake, &user, &none, &CTX).info.apply_blocked, None);
        // Without admin rights a per-user tweak is fine.
        assert_eq!(run(&fake, &user, &none, &TweaksContext { elevated: false, ..CTX }).info.apply_blocked, None);
        // Nothing to revert when untouched.
        assert_eq!(run(&fake, &user, &none, &CTX).info.revert_blocked.as_deref(), Some("Nothing to revert."));
    }

    #[test]
    fn an_unreadable_saved_original_is_reported_and_ignored() {
        let fake = FakeBackend::default();
        let t = test_tweak("ui.t", vec![test_dword("P", "A", 1, None)]);
        let key = t.ops[0].key();
        let bad = BaselineRow { target: key.clone(), tweak_id: "ui.t".into(), original: "{nonsense".into(), captured_at: 1 };
        let baselines: Baselines = [(key, bad)].into();
        let d = run(&fake, &t, &baselines, &CTX);
        assert_eq!(d.info.ops[0].error.as_deref(), Some("Saved original value is unreadable"));
        assert!(!d.info.changed_by_app && d.originals[0].is_none());
    }

    #[test]
    fn power_settings_and_plans_are_detected() {
        let fake = FakeBackend::default();
        fake.set_active(PLAN_BALANCED);
        let none = Baselines::new();
        let setting = Op::PowerValue {
            name: "USB selective suspend",
            subgroup: 0x11,
            setting: 0x22,
            line: PowerLine::Ac,
            plans: PowerScope::Active,
            set: 0,
            default: 1,
        };
        let t = test_tweak("performance.t", vec![setting]);
        // A setting this PC doesn't have makes the tweak not applicable.
        let missing = run(&fake, &t, &none, &CTX);
        assert_eq!(missing.info.status, TweakStatus::NotApplicable);
        assert_eq!(missing.info.not_applicable_reason.as_deref(), Some("None of this tweak's services or tasks exist on this PC"));
        assert_eq!((missing.info.ops[0].current.as_str(), missing.info.ops[0].present), ("not available", false));
        assert!(!missing.info.ops[0].needs_admin);

        fake.set_power(PLAN_BALANCED, 0x11, 0x22, PowerLine::Ac, 1);
        let on = run(&fake, &t, &none, &CTX);
        assert_eq!((on.info.status, on.info.ops[0].current.as_str()), (TweakStatus::NotApplied, "Balanced: 1"));
        assert_eq!(on.info.ops[0].kind, core_types::TweakOpKind::Power);
        fake.set_power(PLAN_BALANCED, 0x11, 0x22, PowerLine::Ac, 0);
        assert_eq!(run(&fake, &t, &none, &CTX).info.status, TweakStatus::Applied);
        // The value is read from whichever plan is active.
        fake.set_active(PLAN_HIGH);
        assert_eq!(run(&fake, &t, &none, &CTX).info.status, TweakStatus::NotApplicable);

        // An every-plan value is applied only when every plan that has the setting holds it.
        let every = test_tweak("performance.t", vec![Op::PowerValue { name: "USB selective suspend", subgroup: 0x11, setting: 0x22, line: PowerLine::Ac, plans: PowerScope::All, set: 0, default: 1 }]);
        let d = run(&fake, &every, &none, &CTX);
        assert_eq!((d.info.status, d.info.ops[0].current.as_str()), (TweakStatus::Applied, "Balanced: 0"));
        assert_eq!(d.info.ops[0].target_label, "Every power plan: USB selective suspend (plugged in)");
        fake.set_power(PLAN_HIGH, 0x11, 0x22, PowerLine::Ac, 1);
        assert_eq!(run(&fake, &every, &none, &CTX).info.status, TweakStatus::NotApplied);
    }

    #[test]
    fn plans_that_are_not_installed_are_not_applicable() {
        let fake = FakeBackend::default();
        fake.set_active(PLAN_BALANCED);
        let none = Baselines::new();
        let plan = |set| test_tweak("performance.p", vec![Op::PowerPlan { set, default: PowerPlan::Balanced }]);

        let high = run(&fake, &plan(PowerPlan::HighPerformance), &none, &CTX);
        assert_eq!(high.info.status, TweakStatus::NotApplicable);
        assert_eq!((high.info.ops[0].current.as_str(), high.info.ops[0].present), ("not available", false));
        assert_eq!(high.info.ops[0].applied, "High performance");
        assert_eq!(high.info.ops[0].windows_default, "Balanced");
        fake.add_scheme(PLAN_HIGH);
        let high = run(&fake, &plan(PowerPlan::HighPerformance), &none, &CTX);
        assert_eq!((high.info.status, high.info.ops[0].current.as_str()), (TweakStatus::NotApplied, "Balanced"));

        fake.set_active(PLAN_HIGH);
        assert_eq!(run(&fake, &plan(PowerPlan::HighPerformance), &none, &CTX).info.status, TweakStatus::Applied);
        fake.set_active(0xabcd);
        let other = run(&fake, &plan(PowerPlan::HighPerformance), &none, &CTX);
        assert_eq!(other.info.ops[0].current, "another plan (00000000-0000-0000-0000-00000000abcd)");
    }

    #[test]
    fn plan_ops_stay_readable_while_the_ultimate_plan_is_active() {
        let fake = FakeBackend::default();
        fake.add_scheme(PLAN_BALANCED);
        fake.set_active(PLAN_ULTIMATE);
        let t = test_tweak("performance.p", vec![Op::PowerPlan { set: PowerPlan::HighPerformance, default: PowerPlan::Balanced }]);
        let none = Baselines::new();
        let d = run(&fake, &t, &none, &CTX);
        assert_eq!((d.info.status, d.info.ops[0].current.as_str()), (TweakStatus::NotApplied, "Ultimate Performance"));

        let saved = Original::Scheme { value: PLAN_BALANCED, created: vec![PLAN_ULTIMATE] };
        let (key, mut old_row) = row(&t.ops[0], &saved);
        old_row.tweak_id = "performance.ultimate_performance_plan".into();
        let baselines: Baselines = [(key, old_row)].into();
        let d = run(&fake, &t, &baselines, &CTX);
        assert_eq!(d.info.status, TweakStatus::NotApplied);
        assert_eq!(d.info.revert_blocked, None);
    }

    #[test]
    fn default_differs_and_restored_default_flags() {
        let fake = FakeBackend::default();
        let t = test_tweak("ui.t", vec![test_dword("P", "A", 0, Some(1))]);
        let none = Baselines::new();
        let key = t.ops[0].key();
        let restored_row = |prev: u32| -> Restoreds {
            let o = Original::Reg { value: RegCurrent::Dword(prev), created_keys: vec![] };
            [(key.clone(), RestoredRow { target: key.clone(), tweak_id: "ui.t".into(), previous: o.to_json(), restored_at: 1 })].into()
        };

        // Current == default: restoring changes nothing.
        fake.set_reg(Hive::Hkcu, "P", "A", RegCurrent::Dword(1));
        let d = detect_with(&fake, &t, &none, &Restoreds::new(), &CTX).info;
        assert!(!d.default_differs && !d.restored_default);
        // Set outside: restoring would change it.
        fake.set_reg(Hive::Hkcu, "P", "A", RegCurrent::Dword(0));
        assert!(detect_with(&fake, &t, &none, &Restoreds::new(), &CTX).info.default_differs);

        // Restored row is valid only while the value still equals the default.
        fake.set_reg(Hive::Hkcu, "P", "A", RegCurrent::Dword(1));
        let valid = detect_with(&fake, &t, &none, &restored_row(0), &CTX);
        assert!(valid.info.restored_default);
        assert_eq!(valid.restored[0], Some(Original::Reg { value: RegCurrent::Dword(0), created_keys: vec![] }));
        fake.set_reg(Hive::Hkcu, "P", "A", RegCurrent::Dword(7));
        assert!(!detect_with(&fake, &t, &none, &restored_row(0), &CTX).info.restored_default);
    }

    fn mm_tweak() -> Tweak {
        let set = crate::model::MmAgentSet { memory_compression: false, prelaunch: true, page_combining: false };
        test_tweak("ui.mm", vec![Op::MmAgent { set, default: crate::model::MMAGENT_WINDOWS_DEFAULT }])
    }

    fn sysmain_stopped() -> FakeBackend {
        let fake = FakeBackend::default();
        fake.set_service("SysMain", ServiceCurrent::Start(StartType::Manual));
        fake.set_sysmain_running(false);
        fake
    }

    #[test]
    fn a_stopped_sysmain_keeps_an_applied_memory_tweak_applied() {
        let fake = sysmain_stopped();
        let t = mm_tweak();
        let original = Original::MmAgent(crate::model::MMAGENT_WINDOWS_DEFAULT);
        let baselines: Baselines = [row(&t.ops[0], &original)].into();
        let d = detect_with(&fake, &t, &baselines, &Restoreds::new(), &CTX);
        assert_eq!(d.info.status, TweakStatus::Applied);
        assert!(!d.info.drifted);
        assert_eq!(d.info.ops[0].current, "SysMain not running");
        assert!(!d.info.default_differs);
    }

    #[test]
    fn a_stopped_sysmain_without_a_baseline_is_not_applied_and_offers_no_restore() {
        let fake = sysmain_stopped();
        let t = mm_tweak();
        let d = detect_with(&fake, &t, &Baselines::new(), &Restoreds::new(), &CTX);
        assert_eq!(d.info.status, TweakStatus::NotApplied);
        assert!(!d.info.default_differs);
        assert!(!d.info.drifted);
    }

    #[test]
    fn a_stopped_sysmain_keeps_a_restored_default_valid() {
        let fake = sysmain_stopped();
        let t = mm_tweak();
        let key = t.ops[0].key();
        let o = Original::MmAgent(crate::model::MmAgentSet { memory_compression: true, prelaunch: false, page_combining: true });
        let restoreds: Restoreds = [(key.clone(), RestoredRow { target: key, tweak_id: "ui.mm".into(), previous: o.to_json(), restored_at: 1 })].into();
        let d = detect_with(&fake, &t, &Baselines::new(), &restoreds, &CTX);
        assert!(d.info.restored_default);
    }

    #[test]
    fn hibernation_is_detected_and_needs_admin() {
        let fake = FakeBackend::default();
        fake.set_hibernation(true);
        let t = test_tweak("performance.h", vec![Op::Hibernation { set: false, default: true }]);
        let none = Baselines::new();
        let d = run(&fake, &t, &none, &CTX);
        assert_eq!((d.info.status, d.info.ops[0].current.as_str(), d.info.ops[0].applied.as_str()), (TweakStatus::NotApplied, "on", "off"));
        assert!(d.info.ops[0].needs_admin);
        assert_eq!(run(&fake, &t, &none, &TweaksContext { elevated: false, ..CTX }).info.apply_blocked.as_deref(), Some(NEEDS_ADMIN));
        fake.set_hibernation(false);
        assert_eq!(run(&fake, &t, &none, &CTX).info.status, TweakStatus::Applied);
    }

    fn user_right_tweak() -> Tweak {
        test_tweak("performance.ur", vec![Op::UserRight { right: "SeLockMemoryPrivilege", set: true, default: false }])
    }

    #[test]
    fn a_user_right_needs_admin_and_the_signed_in_account() {
        let fake = FakeBackend::default();
        let t = user_right_tweak();
        let none = Baselines::new();
        let d = run(&fake, &t, &none, &CTX);
        assert_eq!((d.info.status, d.info.ops[0].current.as_str(), d.info.ops[0].applied.as_str()), (TweakStatus::NotApplied, "not granted", "granted"));
        assert!(d.info.ops[0].needs_admin && d.info.ops[0].per_user);
        assert_eq!(run(&fake, &t, &none, &TweaksContext { elevated: false, ..CTX }).info.apply_blocked.as_deref(), Some(NEEDS_ADMIN));
        assert_eq!(run(&fake, &t, &none, &TweaksContext { other_account: true, ..CTX }).info.apply_blocked.as_deref(), Some(OTHER_ACCOUNT));
        fake.set_user_right("SeLockMemoryPrivilege", true);
        assert_eq!(run(&fake, &t, &none, &CTX).info.status, TweakStatus::Applied);
    }

    #[test]
    fn an_unreadable_user_right_is_indeterminate() {
        let fake = FakeBackend::default();
        fake.set_user_rights_unreadable(true);
        let t = user_right_tweak();
        let original = Original::UserRight(false);
        let baselines: Baselines = [row(&t.ops[0], &original)].into();
        let d = run(&fake, &t, &baselines, &CTX);
        assert_eq!(d.info.status, TweakStatus::Applied);
        assert!(!d.info.drifted);
        assert_eq!(d.info.ops[0].current, "needs administrator to read");
        assert_eq!(d.info.ops[0].error, None);
        let d = run(&fake, &t, &Baselines::new(), &CTX);
        assert_eq!(d.info.status, TweakStatus::NotApplied);
        assert!(!d.info.default_differs);
        assert_eq!(d.info.ops[0].error, None);
    }

    #[test]
    fn an_audio_tweak_without_endpoints_is_not_applicable() {
        use crate::model::AudioEffect;
        let fake = FakeBackend::default();
        let t = test_tweak("performance.t", vec![Op::AudioFx { effect: AudioEffect::OutputEnhancements }]);
        let none = run(&fake, &t, &Baselines::new(), &CTX);
        assert_eq!(none.info.status, TweakStatus::NotApplicable);
        assert_eq!(none.info.not_applicable_reason.as_deref(), Some("No audio device on this PC has this setting"));
        fake.add_audio(AudioEffect::OutputEnhancements, "{00000000-0000-0000-0000-0000000000A1}", "Speakers", RegCurrent::Absent);
        assert_eq!(run(&fake, &t, &Baselines::new(), &CTX).info.status, TweakStatus::NotApplied);
        fake.add_audio(AudioEffect::OutputEnhancements, "{00000000-0000-0000-0000-0000000000B2}", "Headphones", RegCurrent::Dword(1));
        // One op that is on for only some endpoints is not applied.
        assert_eq!(run(&fake, &t, &Baselines::new(), &CTX).info.status, TweakStatus::NotApplied);
    }

    #[test]
    fn a_startup_profile_tweak_without_items_is_not_applicable() {
        let fake = FakeBackend::default();
        let t = test_tweak("performance.t", vec![Op::StartupProfile]);
        let none = run(&fake, &t, &Baselines::new(), &CTX);
        assert_eq!(none.info.status, TweakStatus::NotApplicable);
        assert_eq!(none.info.not_applicable_reason.as_deref(), Some("No startup items on this PC fit the profile."));
        fake.add_startup("00000000000000a1", "DiagTrack", true);
        fake.add_startup("00000000000000b2", "Fax", false);
        let d = run(&fake, &t, &Baselines::new(), &CTX);
        assert_eq!((d.info.status, d.info.ops[0].current.as_str()), (TweakStatus::NotApplied, "1 of 2 off"));
        fake.set_startup_enabled("00000000000000a1", false);
        assert_eq!(run(&fake, &t, &Baselines::new(), &CTX).info.status, TweakStatus::Applied);
    }
}
