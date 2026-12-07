//! Switches for the Security page. Applying one turns a Windows protection off; reverting puts back the
//! value saved before. Each id is `security.` plus the id of the guide entry (tile) it belongs to.
//! Shown only on the Security page, never in the Tweaks list or a Setup profile.

use core_types::{RestartNeed as N, TweakCategory as C, TweakRisk as R, TweakSource as S};

use super::{HKCU, HKLM, dw, reg_ref, reg_sz};
use crate::model::{BuildRange, Tweak};

const UAC: &str = r"SOFTWARE\Microsoft\Windows\CurrentVersion\Policies\System";
const DEVICE_GUARD: &str = r"SYSTEM\CurrentControlSet\Control\DeviceGuard";
const DEVICE_GUARD_POLICY: &str = r"SOFTWARE\Policies\Microsoft\Windows\DeviceGuard";
const MEMORY_MANAGEMENT: &str = r"SYSTEM\CurrentControlSet\Control\Session Manager\Memory Management";

pub static TWEAKS: &[Tweak] = &[
    Tweak {
        id: "security.smartscreen_apps",
        category: C::Security,
        title: "Turn off SmartScreen for apps and files",
        effect: "Windows stops checking downloaded apps and files against Microsoft's reputation service before they run.",
        risk: R::Advanced,
        tradeoff: Some("Unrecognised or known-bad downloads run without a warning."),
        note: None,
        restart: N::None,
        source: S::Documented,
        builds: BuildRange::from(10240),
        ops: &[reg_sz(HKLM, r"SOFTWARE\Microsoft\Windows\CurrentVersion\Explorer", "SmartScreenEnabled", "Off", Some("Warn"))],
        overrides: &[reg_ref(HKLM, r"SOFTWARE\Policies\Microsoft\Windows\System", "EnableSmartScreen")],
        live: None,
    },
    Tweak {
        id: "security.smartscreen_edge",
        category: C::Security,
        title: "Turn off SmartScreen in Microsoft Edge",
        effect: "Edge stops checking sites and downloads against Microsoft's list of phishing and malware pages.",
        risk: R::Advanced,
        tradeoff: Some("Edge shows \"Managed by your organization\" while this is off."),
        note: None,
        restart: N::None,
        source: S::Documented,
        builds: BuildRange::from(10240),
        ops: &[dw(HKCU, r"Software\Policies\Microsoft\Edge", "SmartScreenEnabled", 0, None)],
        overrides: &[reg_ref(HKLM, r"SOFTWARE\Policies\Microsoft\Edge", "SmartScreenEnabled")],
        live: None,
    },
    Tweak {
        id: "security.smartscreen_store",
        category: C::Security,
        title: "Turn off SmartScreen for Microsoft Store apps",
        effect: "Windows stops checking the web content that Microsoft Store apps open.",
        risk: R::Advanced,
        tradeoff: Some("Store apps can load known-bad web content without a warning."),
        note: None,
        restart: N::None,
        source: S::Documented,
        builds: BuildRange::from(10240),
        ops: &[dw(HKCU, r"Software\Microsoft\Windows\CurrentVersion\AppHost", "EnableWebContentEvaluation", 0, Some(1))],
        overrides: &[],
        live: None,
    },
    // EnableLUA is deliberately left alone: turning it off breaks Store apps and needs a restart.
    Tweak {
        id: "security.uac",
        category: C::Security,
        title: "Set User Account Control to never notify",
        effect: "Apps that ask for administrator rights get them without a prompt.",
        risk: R::Advanced,
        tradeoff: Some("Anything you run can make system-wide changes without asking first."),
        note: None,
        restart: N::None,
        source: S::Documented,
        builds: BuildRange::from(10240),
        ops: &[dw(HKLM, UAC, "ConsentPromptBehaviorAdmin", 0, Some(5)), dw(HKLM, UAC, "PromptOnSecureDesktop", 0, Some(1))],
        overrides: &[],
        live: None,
    },
    Tweak {
        id: "security.vbs",
        category: C::Security,
        title: "Turn off virtualization-based security",
        effect: "Windows stops running its isolated security environment, and the features that depend on it, from the next restart.",
        risk: R::Advanced,
        tradeoff: Some("Memory integrity and Credential Guard stop working with it."),
        note: Some("Stays on when firmware or your organization enforces it."),
        restart: N::Reboot,
        source: S::Documented,
        builds: BuildRange::from(10240),
        ops: &[dw(HKLM, DEVICE_GUARD, "EnableVirtualizationBasedSecurity", 0, None)],
        overrides: &[reg_ref(HKLM, DEVICE_GUARD_POLICY, "EnableVirtualizationBasedSecurity")],
        live: None,
    },
    Tweak {
        id: "security.memory_integrity",
        category: C::Security,
        title: "Turn off memory integrity",
        effect: "Windows stops verifying drivers and kernel code inside the isolated security environment from the next restart.",
        risk: R::Advanced,
        tradeoff: Some("A malicious or vulnerable driver can change kernel memory."),
        note: None,
        restart: N::Reboot,
        source: S::Documented,
        builds: BuildRange::from(10240),
        ops: &[dw(HKLM, r"SYSTEM\CurrentControlSet\Control\DeviceGuard\Scenarios\HypervisorEnforcedCodeIntegrity", "Enabled", 0, Some(1))],
        overrides: &[reg_ref(HKLM, DEVICE_GUARD_POLICY, "HypervisorEnforcedCodeIntegrity")],
        live: None,
    },
    Tweak {
        id: "security.cpu_mitigations",
        category: C::Security,
        title: "Turn off Spectre and Meltdown mitigations",
        effect: "Windows stops applying its Spectre v2 and Meltdown protections from the next restart.",
        risk: R::Advanced,
        tradeoff: Some("Code running on this PC, including in a browser, may be able to read memory it shouldn't."),
        note: None,
        restart: N::Reboot,
        source: S::Documented,
        builds: BuildRange::from(10240),
        ops: &[dw(HKLM, MEMORY_MANAGEMENT, "FeatureSettingsOverride", 3, None), dw(HKLM, MEMORY_MANAGEMENT, "FeatureSettingsOverrideMask", 3, None)],
        overrides: &[],
        live: None,
    },
];

#[cfg(test)]
mod tests {
    use super::*;
    use crate::catalog::security_guide;
    use crate::model::Op;

    #[test]
    fn the_seven_switches_in_order() {
        let got: Vec<(&str, N)> = TWEAKS.iter().map(|t| (t.id, t.restart)).collect();
        assert_eq!(
            got,
            [
                ("security.smartscreen_apps", N::None),
                ("security.smartscreen_edge", N::None),
                ("security.smartscreen_store", N::None),
                ("security.uac", N::None),
                ("security.vbs", N::Reboot),
                ("security.memory_integrity", N::Reboot),
                ("security.cpu_mitigations", N::Reboot),
            ]
        );
        assert!(TWEAKS.iter().all(|t| t.category == C::Security && t.risk == R::Advanced && t.live.is_none()));
    }

    #[test]
    fn every_switch_belongs_to_a_guide_entry() {
        let guide = security_guide();
        for t in TWEAKS {
            let tile = t.id.strip_prefix("security.").expect("security. prefix");
            assert!(guide.iter().any(|g| g.id == tile), "{} has no guide entry", t.id);
        }
    }

    #[test]
    fn switches_lead_the_guide_in_order() {
        let guide = security_guide();
        let want: Vec<&str> = TWEAKS.iter().map(|t| t.id.strip_prefix("security.").expect("security. prefix")).collect();
        let got: Vec<&str> = guide.iter().take(TWEAKS.len()).map(|g| g.id.as_str()).collect();
        assert_eq!(got, want);
    }

    #[test]
    fn only_registry_values_and_never_enable_lua() {
        for t in TWEAKS {
            for op in t.ops {
                match op {
                    Op::Reg { name, .. } => assert!(!name.eq_ignore_ascii_case("EnableLUA"), "{}", t.id),
                    other => panic!("{}: non-registry op {}", t.id, other.label()),
                }
            }
        }
    }

    #[test]
    fn no_other_category_is_security() {
        let n = crate::catalog::all().filter(|t| t.category == C::Security).count();
        assert_eq!(n, TWEAKS.len());
    }
}
