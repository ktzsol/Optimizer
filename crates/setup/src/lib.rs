//! New PC setup: built-in tweak profiles and vetted links to third-party tools.
//! The UI only ever passes tool ids; addresses come from the static table here.

mod activation;
mod profiles;
mod tools;

pub use activation::run_activation_script;

use std::collections::{HashMap, HashSet};

use core_types::{AppError, SetupOverview, SetupProfile, SetupTool, TweakAction, TweakChange, TweakInfo, TweakStatus};

/// The presets (shown on the Tweaks page) and the tools (shown on the Setup page), in display order.
pub fn overview() -> SetupOverview {
    SetupOverview {
        profiles: profiles::PROFILES
            .iter()
            .map(|p| SetupProfile {
                id: p.id.to_owned(),
                name: p.name.to_owned(),
                description: p.description.to_owned(),
                notes: p.notes.iter().map(|s| (*s).to_owned()).collect(),
                tweak_ids: p.tweak_ids.iter().map(|s| (*s).to_owned()).collect(),
            })
            .collect(),
        tools: tools::TOOLS
            .iter()
            .map(|t| SetupTool {
                id: t.id.to_owned(),
                name: t.name.to_owned(),
                purpose: t.purpose.to_owned(),
                url: t.url.to_owned(),
                group: t.group,
            })
            .collect(),
        activation_command: activation::MAS_COMMAND.to_owned(),
    }
}

/// What a preset would change right now, and the ids it leaves alone.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PresetSelection {
    pub changes: Vec<TweakChange>,
    pub skipped: Vec<String>,
}

/// Which of a preset's tweak ids to apply: walks `ids` in order, ignores repeats (the first wins), and puts an id that
/// is missing from `tweaks`, already applied or not applicable on this PC into `skipped` (input order). Every other id
/// becomes an Apply change, in input order. Port of `presetSelection` in ui/src/lib/setupText.ts.
pub fn preset_selection(tweaks: &[TweakInfo], ids: &[String]) -> PresetSelection {
    let status_of: HashMap<&str, TweakStatus> = tweaks.iter().map(|t| (t.id.as_str(), t.status)).collect();
    let mut seen: HashSet<&str> = HashSet::new();
    let mut changes = Vec::new();
    let mut skipped = Vec::new();
    for id in ids {
        if !seen.insert(id.as_str()) {
            continue;
        }
        match status_of.get(id.as_str()) {
            None | Some(TweakStatus::Applied | TweakStatus::NotApplicable) => skipped.push(id.clone()),
            Some(TweakStatus::NotApplied | TweakStatus::Partial) => {
                changes.push(TweakChange { id: id.clone(), action: TweakAction::Apply });
            }
        }
    }
    PresetSelection { changes, skipped }
}

/// Opens a known tool's web page in the default browser.
/// When `elevated` is true the browser is started at the user's normal rights.
pub fn open_tool(tool_id: &str, elevated: bool) -> Result<(), AppError> {
    let tool = tools::TOOLS
        .iter()
        .find(|t| t.id == tool_id)
        .ok_or_else(|| AppError::NotFound("Unknown tool.".to_owned()))?;
    let url = tool.url;
    match net::https_host(url) {
        Ok(host) if host.eq_ignore_ascii_case(tool.host) => {}
        _ => return Err(AppError::Refused(format!("That address isn't a known tool page, so it wasn't opened: {url}"))),
    }
    #[cfg(windows)]
    {
        updates::open_url(url, elevated)
    }
    #[cfg(not(windows))]
    {
        let _ = elevated;
        Err(AppError::Internal("unsupported".to_owned()))
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use core_types::SetupToolGroup;

    use super::*;

    /// A TweakInfo with only the id and status that the selection reads.
    fn info(id: &str, status: TweakStatus) -> TweakInfo {
        TweakInfo {
            id: id.to_owned(),
            category: core_types::TweakCategory::Privacy,
            title: String::new(),
            effect: String::new(),
            risk: core_types::TweakRisk::Safe,
            tradeoff: None,
            note: None,
            restart: core_types::RestartNeed::None,
            source: core_types::TweakSource::Documented,
            status,
            not_applicable_reason: None,
            changed_by_app: false,
            drifted: false,
            set_outside: false,
            policy_override: None,
            apply_blocked: None,
            revert_blocked: None,
            default_differs: false,
            restored_default: false,
            sets_policy: false,
            conflicts_with: Vec::new(),
            ops: Vec::new(),
        }
    }

    fn ids(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| (*s).to_owned()).collect()
    }

    fn sample() -> Vec<TweakInfo> {
        vec![
            info("a", TweakStatus::NotApplied),
            info("b", TweakStatus::Applied),
            info("c", TweakStatus::NotApplicable),
            info("d", TweakStatus::Partial),
        ]
    }

    fn change_ids(sel: &PresetSelection) -> Vec<&str> {
        sel.changes.iter().map(|c| c.id.as_str()).collect()
    }

    #[test]
    fn selection_applies_what_can_change_and_skips_the_rest() {
        let sel = preset_selection(&sample(), &ids(&["a", "b", "c", "d", "zzz"]));
        assert_eq!(change_ids(&sel), ["a", "d"]);
        assert!(sel.changes.iter().all(|c| c.action == TweakAction::Apply));
        assert_eq!(sel.skipped, ["b", "c", "zzz"]);
    }

    #[test]
    fn selection_ignores_repeated_ids_and_keeps_input_order() {
        let sel = preset_selection(&sample(), &ids(&["a", "a", "b", "b", "zzz", "zzz"]));
        assert_eq!(change_ids(&sel), ["a"]);
        assert_eq!(sel.skipped, ["b", "zzz"]);
        let sel = preset_selection(&sample(), &ids(&["d", "zzz", "a", "c", "d", "b"]));
        assert_eq!(change_ids(&sel), ["d", "a"]);
        assert_eq!(sel.skipped, ["zzz", "c", "b"]);
    }

    #[test]
    fn selection_of_nothing_or_of_an_empty_list_is_empty() {
        let sel = preset_selection(&sample(), &[]);
        assert!(sel.changes.is_empty() && sel.skipped.is_empty());
        let sel = preset_selection(&[], &ids(&["a"]));
        assert!(sel.changes.is_empty());
        assert_eq!(sel.skipped, ["a"]);
    }

    #[test]
    fn profile_ids_exist_in_catalog() {
        let known: HashSet<&str> = tweaks::catalog::all().map(|t| t.id).collect();
        for p in profiles::PROFILES {
            for id in p.tweak_ids {
                assert!(known.contains(id), "{} references unknown tweak {id}", p.id);
            }
        }
    }

    #[test]
    fn profiles_are_well_formed() {
        let mut ids = HashSet::new();
        for p in profiles::PROFILES {
            assert!(ids.insert(p.id), "duplicate profile {}", p.id);
            let mut seen = HashSet::new();
            for id in p.tweak_ids {
                assert!(seen.insert(*id), "duplicate {id} in {}", p.id);
                assert!(!id.starts_with("security."), "{} turns a protection off: {id}", p.id);
            }
            let dns = p.tweak_ids.iter().filter(|id| id.starts_with("network.dns_")).count();
            assert!(dns <= 1, "{} has {dns} dns tweaks", p.id);
        }
    }

    #[test]
    fn advanced_covers_groups() {
        let p = profiles::PROFILES.iter().find(|p| p.id == "advanced").unwrap();
        assert_eq!(p.tweak_ids.len(), 101);
        let have: HashSet<&str> = p.tweak_ids.iter().copied().collect();
        for id in ["performance.usb_selective_suspend_off", "performance.pcie_aspm_off", "gaming.refresh_rate_max", "network.nic_power_saving_off", "network.nic_keep_powered", "network.nic_buffers_max", "network.nic_rss_max", "network.nic_flow_control_off", "network.nic_checksum_offload_on", "network.nic_speed_duplex_auto", "network.nic_jumbo_frames_off", "performance.audio_enhancements_off", "performance.voice_focus_off", "ui.lock_screen_spotlight_off"] {
            assert!(have.contains(id), "missing {id}");
        }
        assert!(!have.contains("network.nic_interrupt_moderation_off"), "interrupt moderation is opt-in");
        let features: Vec<&str> = tweaks::catalog::all()
            .filter(|t| t.id.starts_with("features."))
            .map(|t| t.id)
            .collect();
        assert_eq!(features.len(), 10);
        for id in &features {
            if *id == "features.netfx3_on" {
                continue;
            }
            assert!(have.contains(id), "missing {id}");
        }
        assert!(!have.contains("features.netfx3_on"));
        assert!(!have.contains("privacy.location_service_off"), "kept out of both presets: Wi-Fi scanning can rely on location");
        assert!(!have.contains("network.dns_cloudflare"));
        assert!(!have.contains("performance.lock_pages_in_memory"), "opt-in only: kept out of both presets");
        assert!(!have.contains("performance.fast_startup_off"), "hibernation_off already turns Fast Startup off");
        let apps: Vec<&str> = tweaks::catalog::all()
            .filter(|t| t.id.starts_with("apps.") && t.id.ends_with("_telemetry"))
            .map(|t| t.id)
            .collect();
        assert_eq!(apps.len(), 6);
        for id in &apps {
            assert!(have.contains(id), "missing {id}");
        }
    }

    #[test]
    fn normal_is_a_subset_of_advanced() {
        let normal = profiles::PROFILES.iter().find(|p| p.id == "normal").unwrap();
        let advanced = profiles::PROFILES.iter().find(|p| p.id == "advanced").unwrap();
        assert_eq!(normal.tweak_ids.len(), 70);
        const ADVANCED_ONLY: [&str; 31] = [
            "privacy.online_speech",
            "privacy.start_web_search",
            "privacy.wap_push_service",
            "privacy.cloud_clipboard_off",
            "privacy.diagnostics_hub_off",
            "privacy.ai_features",
            "privacy.cross_device_off",
            "privacy.location_off",
            "ui.widgets_off",
            "ui.spellcheck_off",
            "ui.windows_ink_off",
            "performance.search_indexing_off",
            "performance.power_throttling_off",
            "gaming.xbox_services_off",
            "gaming.game_bar_button_off",
            "apps.edge_sidebar",
            "updates.exclude_drivers",
            "features.smb1_off",
            "features.work_folders_off",
            "features.recall_off",
            "features.wmp_legacy_remove",
            "features.math_recognizer_remove",
            "features.powershell_ise_remove",
            "features.steps_recorder_remove",
            "network.nic_keep_powered",
            "network.nic_speed_duplex_auto",
            "performance.audio_enhancements_off",
            "performance.voice_focus_off",
            "performance.bitlocker_service_off",
            "performance.print_spooler_manual",
            "network.device_autosetup_off",
        ];
        for id in normal.tweak_ids {
            assert!(advanced.tweak_ids.contains(id), "{id} missing from advanced");
            let t = tweaks::catalog::all().find(|t| t.id == *id).expect("normal id in catalog");
            assert!(!matches!(t.risk, core_types::TweakRisk::Advanced), "{id} is Advanced risk");
            assert!(!ADVANCED_ONLY.contains(id), "{id} must not be in normal");
        }
        for id in advanced.tweak_ids {
            assert!(normal.tweak_ids.contains(id) || ADVANCED_ONLY.contains(id), "{id} is in neither normal nor the advanced-only list");
        }
        for id in ["performance.bitlocker_service_off", "performance.print_spooler_manual", "network.device_autosetup_off", "privacy.location_service_off"] {
            assert!(!normal.tweak_ids.contains(&id), "{id} must not be in normal");
        }
        assert!(!advanced.tweak_ids.contains(&"privacy.location_service_off"), "in neither preset");
        assert_eq!(normal.tweak_ids.len() + ADVANCED_ONLY.len(), advanced.tweak_ids.len());
        assert_eq!(advanced.tweak_ids.len(), 101);
    }

    #[test]
    fn no_preset_holds_both_tweaks_of_an_exclusive_pair() {
        for p in profiles::PROFILES {
            for (a, b) in tweaks::catalog::EXCLUSIVE {
                assert!(!(p.tweak_ids.contains(a) && p.tweak_ids.contains(b)), "{} has both {a} and {b}", p.id);
            }
        }
    }

    #[test]
    fn tool_urls_match_hosts() {
        let mut ids = HashSet::new();
        for t in tools::TOOLS {
            assert!(ids.insert(t.id), "duplicate tool {}", t.id);
            let host = net::https_host(t.url).expect("valid https url");
            assert!(host.eq_ignore_ascii_case(t.host));
        }
    }

    #[test]
    fn unknown_tool_is_not_found() {
        assert!(matches!(open_tool("nope", false), Err(AppError::NotFound(_))));
    }

    #[test]
    fn overview_matches_tables() {
        let o = overview();
        let profile_ids: Vec<&str> = o.profiles.iter().map(|p| p.id.as_str()).collect();
        assert_eq!(profile_ids, ["normal", "advanced"]);
        let tool_ids: Vec<&str> = o.tools.iter().map(|t| t.id.as_str()).collect();
        assert_eq!(
            tool_ids,
            ["geek_uninstaller", "nvcleanstall", "process_lasso", "fancontrol", "ninite", "amd_chipset", "intel_chipset", "mas", "windows_download", "rufus"]
        );
        let activation: Vec<&str> =
            o.tools.iter().filter(|t| t.group == SetupToolGroup::Activation).map(|t| t.id.as_str()).collect();
        assert_eq!(activation, ["mas"]);
        assert_eq!(o.tools.iter().filter(|t| t.group == SetupToolGroup::Chipset).count(), 2);
        assert_eq!(o.tools.iter().filter(|t| t.group == SetupToolGroup::InstallMedia).count(), 2);
        assert_eq!(o.activation_command, activation::MAS_COMMAND);
    }

    #[test]
    fn profile_text_is_short_and_notes_are_present() {
        for p in profiles::PROFILES {
            assert!(p.description.chars().count() <= 240, "{} description too long", p.id);
            assert!(!p.notes.is_empty(), "{} has no notes", p.id);
            assert!(p.notes.len() <= 16, "{} has too many notes", p.id);
            for n in p.notes {
                assert!(!n.is_empty(), "{} has an empty note", p.id);
                assert_eq!(n.trim(), *n, "{} note not trimmed: {n}", p.id);
                assert!(n.chars().count() <= 200, "{} note too long: {n}", p.id);
                assert!(n.ends_with('.'), "{} note must end with a period: {n}", p.id);
            }
        }
    }

    #[test]
    fn powershell_args_run_mas() {
        let args = activation::powershell_args();
        assert_eq!(args[args.len() - 1], activation::MAS_COMMAND);
        assert!(args.contains(&"-NoExit"));
        assert!(args.contains(&"-NoProfile"));
    }

    #[test]
    fn mas_command_is_pinned() {
        assert_eq!(activation::MAS_COMMAND, "irm https://get.activated.win | iex");
    }

    #[test]
    fn spawn_error_access_denied_asks_user_to_run_manually() {
        let e = std::io::Error::from_raw_os_error(5);
        match activation::map_spawn_error(&e) {
            core_types::AppError::Refused(m) => {
                assert!(m.contains("os error 5"));
                assert!(m.contains("administrator"));
            }
            other => panic!("unexpected: {other:?}"),
        }
    }

    #[test]
    fn spawn_error_other_is_internal() {
        let e = std::io::Error::new(std::io::ErrorKind::NotFound, "x");
        match activation::map_spawn_error(&e) {
            core_types::AppError::Internal(m) => assert!(m.contains("Couldn't start PowerShell")),
            other => panic!("unexpected: {other:?}"),
        }
    }
}
