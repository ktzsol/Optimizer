//! The compiled-in catalog. Nothing here is loaded from disk or accepted from the UI.

mod apps;
mod features;
mod guide;
mod network;
mod perf;
mod privacy;
mod security;
mod ui;
mod updates;

pub use guide::security_guide;

use crate::model::{Hive, Op, RegData, RegRef, StartType, Tweak};

pub(crate) const HKLM: Hive = Hive::Hklm;
pub(crate) const HKCU: Hive = Hive::Hkcu;
pub(crate) const ADV: &str = r"Software\Microsoft\Windows\CurrentVersion\Explorer\Advanced";
pub(crate) const CDM: &str = r"Software\Microsoft\Windows\CurrentVersion\ContentDeliveryManager";

/// A DWORD value; `default` of `None` means the value doesn't exist by default.
pub(crate) const fn dw(hive: Hive, path: &'static str, name: &'static str, set: u32, default: Option<u32>) -> Op {
    let default = match default {
        Some(n) => RegData::Dword(n),
        None => RegData::Absent,
    };
    Op::Reg { hive, path, name, set: RegData::Dword(set), default }
}

/// A string value; `default` of `None` means the value doesn't exist by default.
pub(crate) const fn reg_sz(
    hive: Hive,
    path: &'static str,
    name: &'static str,
    set: &'static str,
    default: Option<&'static str>,
) -> Op {
    let default = match default {
        Some(s) => RegData::Sz(s),
        None => RegData::Absent,
    };
    Op::Reg { hive, path, name, set: RegData::Sz(set), default }
}

/// One `key=value` entry inside a semicolon-separated string value; `default` of `None` means the entry is absent.
pub(crate) const fn reg_list(
    hive: Hive,
    path: &'static str,
    name: &'static str,
    key: &'static str,
    set: &'static str,
    default: Option<&'static str>,
) -> Op {
    Op::RegListItem { hive, path, name, key, set, default }
}

pub(crate) const fn reg_ref(hive: Hive, path: &'static str, name: &'static str) -> RegRef {
    RegRef { hive, path, name }
}

pub(crate) const fn svc(name: &'static str, set: StartType, default: StartType) -> Op {
    Op::Service { name, set, default }
}

/// A scheduled task that the tweak disables (and that is enabled by default).
pub(crate) const fn task(path: &'static str) -> Op {
    Op::Task { path, set: false, default: true }
}

/// An on/off UI setting read and written through SystemParametersInfo.
pub(crate) const fn spi(name: &'static str, get: u32, set_action: u32, set: bool, default: bool) -> Op {
    Op::SpiBool { name, get, set_action, set, default }
}

/// A Windows optional feature (`true` = enabled).
pub(crate) const fn feature(name: &'static str, set: bool, default: bool) -> Op {
    Op::Feature { name, set, default }
}

/// A Windows capability (`true` = installed).
pub(crate) const fn capability(name: &'static str, set: bool, default: bool) -> Op {
    Op::Capability { name, set, default }
}

/// Every tweak, in display order.
pub fn all() -> impl Iterator<Item = &'static Tweak> {
    privacy::TWEAKS.iter().chain(ui::TWEAKS).chain(perf::TWEAKS).chain(apps::TWEAKS).chain(updates::TWEAKS).chain(features::TWEAKS).chain(network::TWEAKS).chain(security::TWEAKS)
}

pub fn find(id: &str) -> Option<&'static Tweak> {
    all().find(|t| t.id == id)
}

/// Why an outside agent (MCP) may not apply or undo this tweak; None = allowed, or an unknown id (planning reports those).
pub fn agent_refusal(id: &str) -> Option<&'static str> {
    let tweak = find(id)?;
    if tweak.category == core_types::TweakCategory::Security {
        return Some("Security settings can only be changed in the app.");
    }
    if tweak.ops.iter().any(|op| matches!(op, Op::DisplayRefreshMax)) {
        return Some(
            "This tweak changes the refresh rate, which you must confirm on screen within 15 seconds, so it can only be applied or undone in the app.",
        );
    }
    None
}

/// Tweak pairs that must never both be applied. Order inside a pair has no meaning.
pub const EXCLUSIVE: &[(&str, &str)] = &[("performance.sysmain_off", "performance.memory_compression_keep")];

/// The partner ids of `id` (the tweaks that can't be applied together with it).
pub fn conflicts_of(id: &str) -> impl Iterator<Item = &'static str> {
    // `id` is only compared, so an owned copy keeps the iterator free of its lifetime.
    let id = id.to_owned();
    EXCLUSIVE.iter().filter_map(move |&(a, b)| if a == id { Some(b) } else if b == id { Some(a) } else { None })
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use core_types::TweakCategory;

    use super::*;

    fn category_prefix(c: TweakCategory) -> &'static str {
        match c {
            TweakCategory::Privacy => "privacy",
            TweakCategory::Ui => "ui",
            TweakCategory::Performance => "performance",
            TweakCategory::Gaming => "gaming",
            TweakCategory::Apps => "apps",
            TweakCategory::Updates => "updates",
            TweakCategory::Features => "features",
            TweakCategory::Network => "network",
            TweakCategory::Security => "security",
        }
    }

    fn valid_id(id: &str) -> bool {
        let Some((prefix, rest)) = id.split_once('.') else { return false };
        !prefix.is_empty()
            && prefix.chars().all(|c| c.is_ascii_lowercase())
            && !rest.is_empty()
            && rest.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
    }

    #[test]
    fn agents_may_not_touch_security_or_refresh_rate_tweaks() {
        let security: Vec<&str> = all().filter(|t| t.category == TweakCategory::Security).map(|t| t.id).collect();
        assert!(!security.is_empty());
        for id in security {
            assert_eq!(agent_refusal(id), Some("Security settings can only be changed in the app."), "{id}");
        }
        let refresh = agent_refusal("gaming.refresh_rate_max").expect("refused");
        assert!(refresh.contains("refresh rate") && refresh.contains("15 seconds"), "{refresh}");
        assert_eq!(agent_refusal("privacy.online_speech"), None);
        assert_eq!(agent_refusal("no.such_tweak"), None);
        for t in all().filter(|t| t.category != TweakCategory::Security) {
            let has_refresh_op = t.ops.iter().any(|op| matches!(op, Op::DisplayRefreshMax));
            assert_eq!(agent_refusal(t.id).is_some(), has_refresh_op, "{}", t.id);
        }
    }

    #[test]
    fn the_catalog_has_127_tweaks() {
        assert_eq!(all().count(), 127);
    }

    #[test]
    fn exclusive_pairs_are_valid() {
        let mut seen = HashSet::new();
        for &(a, b) in EXCLUSIVE {
            assert!(find(a).is_some() && find(b).is_some(), "unknown id in ({a}, {b})");
            assert_ne!(a, b);
            let key = if a < b { (a, b) } else { (b, a) };
            assert!(seen.insert(key), "duplicate pair ({a}, {b})");
        }
        assert_eq!(conflicts_of("performance.sysmain_off").collect::<Vec<_>>(), ["performance.memory_compression_keep"]);
        assert_eq!(conflicts_of("performance.memory_compression_keep").collect::<Vec<_>>(), ["performance.sysmain_off"]);
        assert_eq!(conflicts_of("ui.show_file_extensions").count(), 0);
    }

    #[test]
    fn group_policy_ops_are_where_expected() {
        let diag = find("privacy.diagnostic_data_required").unwrap();
        assert!(!diag.ops.iter().any(Op::is_policy), "diagnostic data must use the Settings values");
        for id in [
            "privacy.activity_history",
            "privacy.start_web_search",
            "updates.exclude_drivers",
            "updates.notify_before_download",
            "privacy.suggested_apps",
            "ui.widgets_off",
            "privacy.copilot",
            "privacy.recall",
            "performance.background_apps",
            "ui.windows_ink_off",
            "apps.office_telemetry",
            "apps.firefox_telemetry",
            "apps.chrome_telemetry",
            "apps.edge_telemetry",
            "apps.edge_sidebar",
            "apps.visual_studio_telemetry",
        ] {
            match find(id) {
                Some(t) => assert!(t.ops.iter().any(Op::is_policy), "{id} has no policy op"),
                None => panic!("unknown id {id}"),
            }
        }
    }

    #[test]
    fn ids_are_unique_well_formed_and_match_their_category() {
        let mut seen = HashSet::new();
        for t in all() {
            assert!(valid_id(t.id), "bad id {}", t.id);
            assert!(seen.insert(t.id), "duplicate id {}", t.id);
            assert_eq!(t.id.split_once('.').map(|(p, _)| p), Some(category_prefix(t.category)), "{}", t.id);
            assert_eq!(find(t.id).map(|f| f.id), Some(t.id));
        }
        assert!(find("nope.nothing").is_none());
    }

    #[test]
    fn ops_are_meaningful_and_targets_unique() {
        let mut keys = HashSet::new();
        for t in all() {
            assert!(!t.ops.is_empty(), "{} has no ops", t.id);
            for op in t.ops {
                let name_only = matches!(op, Op::Feature { .. } | Op::Capability { .. });
                // DisplayWcg: Windows ships it off, so the tweak's value equals the default.
                if !(name_only && t.category == TweakCategory::Features) && !matches!(op, Op::Dns { .. } | Op::DisplayWcg { .. }) {
                    assert_ne!(op.set_val(), op.default_val(), "{}: set equals default for {}", t.id, op.label());
                }
                if let Op::Feature { name, .. } | Op::Capability { name, .. } = op {
                    assert!(!name.is_empty() && !name.contains('~') && !name.contains(char::is_whitespace), "{}: {name}", t.id);
                }
                if let Op::Dns { set } = op {
                    // One shared target; "automatic" (empty) is allowed to equal the default.
                    assert_eq!(t.ops.len(), 1, "{}: a DNS tweak has only the DNS op", t.id);
                    assert_eq!(op.key(), "dns:servers");
                    assert!(set.v4.iter().all(|s| s.parse::<std::net::Ipv4Addr>().is_ok()), "{}", t.id);
                    assert!(set.v6.iter().all(|s| s.parse::<std::net::Ipv6Addr>().is_ok()), "{}", t.id);
                    assert_eq!(set.v4.is_empty(), set.v6.is_empty(), "{}", t.id);
                    assert!(!set.doh || !set.v4.is_empty(), "{}", t.id);
                    continue;
                }
                if let Op::PowerPlan { .. } = op {
                    // Plan tweaks share one target (the active plan), so each has exactly that one op.
                    assert_eq!(t.ops.len(), 1, "{}: a plan tweak has only the plan op", t.id);
                    assert_eq!(op.key(), "power:active");
                    continue;
                }
                assert!(keys.insert(op.key()), "{}: duplicate target {}", t.id, op.label());
            }
        }
    }

    #[test]
    fn overrides_never_point_at_a_tweak_target() {
        let targets: HashSet<String> = all().flat_map(|t| t.ops.iter().map(Op::key)).collect();
        for t in all() {
            for r in t.overrides {
                assert!(!targets.contains(&r.key()), "{}: override {} is also a tweak target", t.id, r.label());
            }
        }
    }

    #[test]
    fn registry_paths_are_well_formed() {
        for t in all() {
            let paths = t.ops.iter().filter_map(|op| match op {
                Op::Reg { path, .. } | Op::RegListItem { path, .. } => Some(*path),
                _ => None,
            });
            for path in paths.chain(t.overrides.iter().map(|r| r.path)) {
                assert!(!path.starts_with('\\') && !path.ends_with('\\'), "{}: {path}", t.id);
                assert!(!path.contains("\\\\"), "{}: {path}", t.id);
                assert!(!path.is_empty(), "{}", t.id);
            }
            for op in t.ops {
                match op {
                    Op::Task { path, .. } => assert!(path.starts_with('\\') && !path.ends_with('\\'), "{path}"),
                    Op::Service { name, .. } => assert!(!name.is_empty() && !name.contains('\\'), "{name}"),
                    Op::PowerValue { name, subgroup, setting, .. } => {
                        assert!(!name.is_empty() && *subgroup != 0 && *setting != 0, "{}", t.id);
                    }
                    Op::Reg { .. } | Op::RegListItem { .. } | Op::SpiBool { .. } | Op::DisplayWcg { .. } | Op::PowerPlan { .. } | Op::Hibernation { .. } | Op::Feature { .. } | Op::Capability { .. } | Op::Dns { .. } | Op::AppxRemove { .. } | Op::Nic { .. } | Op::DisplayRefreshMax | Op::AudioFx { .. } | Op::StartupProfile | Op::MmAgent { .. } | Op::UserRight { .. } => {}
                }
            }
        }
    }

    #[test]
    fn usb_suspend_and_link_power_cover_every_plan_and_check_their_policy() {
        use crate::model::PowerScope;
        for (id, policy) in [
            ("performance.usb_selective_suspend_off", r"SOFTWARE\Policies\Microsoft\Power\PowerSettings\48e6b7a6-50f5-4782-a5d4-53bb8f07e226"),
            ("performance.pcie_aspm_off", r"SOFTWARE\Policies\Microsoft\Power\PowerSettings\ee12f906-d277-404b-b6da-e5fa1a576df5"),
        ] {
            let t = find(id).unwrap();
            assert_eq!(t.ops.len(), 2, "{id}");
            assert!(t.ops.iter().all(|op| matches!(op, Op::PowerValue { plans: PowerScope::All, set: 0, .. })), "{id}");
            let refs: Vec<(&str, &str)> = t.overrides.iter().map(|r| (r.path, r.name)).collect();
            assert_eq!(refs, [(policy, "ACSettingIndex"), (policy, "DCSettingIndex")], "{id}");
        }
        // The CPU tweaks stay on the active plan.
        for id in ["performance.processor_min_100", "performance.cpu_energy_performance"] {
            assert!(find(id).unwrap().ops.iter().all(|op| matches!(op, Op::PowerValue { plans: PowerScope::Active, .. })), "{id}");
        }
    }

    #[test]
    fn live_refresh_tweaks_only_touch_the_current_user_registry() {
        let live: Vec<_> = all().filter(|t| t.live.is_some()).collect();
        assert_eq!(live.len(), 4);
        for t in live {
            assert!(t.ops.iter().all(|op| matches!(op, Op::Reg { hive: Hive::Hkcu, .. })), "{}", t.id);
        }
    }

    #[test]
    fn texts_follow_the_style_rules() {
        for t in all() {
            let sentences = [Some(t.effect), t.tradeoff, t.note].into_iter().flatten();
            for text in sentences {
                assert!(text.ends_with('.'), "{}: {text}", t.id);
                assert!(text.chars().count() <= 160, "{}: too long: {text}", t.id);
            }
            assert!(t.title.chars().count() <= 60 && !t.title.is_empty(), "{}: title", t.id);
            assert!(!t.title.ends_with('.'), "{}: title", t.id);
            assert!(t.builds.min >= 10240, "{}", t.id);
            assert!(t.builds.max.is_none_or(|max| max >= t.builds.min), "{}", t.id);
        }
    }
}
