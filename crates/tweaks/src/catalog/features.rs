//! Windows optional features and capabilities.

use core_types::{RestartNeed as N, TweakCategory as C, TweakRisk as R, TweakSource as S};

use super::{HKLM, capability, dw, feature};
use crate::model::{BuildRange, Op, Tweak};

const REINSTALL_NOTE: &str = "Undo reinstalls it from Windows Update, which needs an internet connection.";

/// Inbox Appx package names removed by `features.preinstalled_apps_remove`.
pub const PREINSTALLED_APPS: &[&str] = &[
    "Microsoft.MicrosoftSolitaireCollection",
    "Microsoft.Copilot",
    "Microsoft.MicrosoftOfficeHub",
    "MSTeams",
    "Microsoft.OutlookForWindows",
    "Clipchamp.Clipchamp",
    "Microsoft.BingNews",
    "Microsoft.BingWeather",
    "Microsoft.BingSearch",
    "Microsoft.Todos",
    "Microsoft.PowerAutomateDesktop",
    "Microsoft.Windows.DevHome",
    "MicrosoftCorporationII.MicrosoftFamily",
    "Microsoft.WindowsFeedbackHub",
    "Microsoft.Getstarted",
    "7EE7776C.LinkedInforWindows",
    "microsoft.windowscommunicationsapps",
    "Microsoft.People",
    "Microsoft.WindowsMaps",
    "Microsoft.ZuneVideo",
    "Microsoft.549981C3F5F10",
    "Microsoft.SkypeApp",
    "Microsoft.Microsoft3DViewer",
    "Microsoft.MSPaint",
    "Microsoft.MixedReality.Portal",
    "Microsoft.Office.OneNote",
    "MicrosoftWindows.Client.WebExperience",
    "Microsoft.StartExperiencesApp",
    "Microsoft.YourPhone",
    "MicrosoftWindows.CrossDevice",
    "MicrosoftCorporationII.QuickAssist",
];

pub static TWEAKS: &[Tweak] = &[
    Tweak {
        id: "features.smb1_off",
        category: C::Features,
        title: "Turn off SMB 1.0 file sharing",
        effect: "Removes the old SMB 1.0 protocol, which modern Windows file sharing doesn't need.",
        risk: R::Safe,
        tradeoff: Some("Very old NAS boxes and devices that only speak SMB 1.0 can no longer share files with this PC."),
        note: None,
        restart: N::Reboot,
        source: S::Documented,
        builds: BuildRange::from(22000),
        ops: &[feature("SMB1Protocol", false, false)],
        overrides: &[],
        live: None,
    },
    Tweak {
        id: "features.work_folders_off",
        category: C::Features,
        title: "Remove Work Folders",
        effect: "Turns off the Work Folders client, used only to sync files with a company Work Folders server.",
        risk: R::Safe,
        tradeoff: None,
        note: None,
        restart: N::Reboot,
        source: S::Documented,
        builds: BuildRange::from(22000),
        ops: &[feature("WorkFolders-Client", false, true)],
        overrides: &[],
        live: None,
    },
    Tweak {
        id: "features.recall_off",
        category: C::Features,
        title: "Remove Recall",
        effect: "Turns off the Recall feature, which saves snapshots of your screen to search later. Only on Copilot+ PCs.",
        risk: R::Safe,
        tradeoff: Some("Recall's timeline and screen search are no longer available."),
        note: None,
        restart: N::Reboot,
        source: S::Documented,
        builds: BuildRange::from(22000),
        ops: &[feature("Recall", false, true)],
        overrides: &[],
        live: None,
    },
    Tweak {
        id: "features.netfx3_on",
        category: C::Features,
        title: "Install .NET Framework 3.5",
        effect: "Adds .NET Framework 3.5, which some older games and tools need to start.",
        risk: R::Safe,
        tradeoff: None,
        note: Some("Downloaded from Windows Update; this can take several minutes."),
        restart: N::None,
        source: S::Documented,
        builds: BuildRange::from(22000),
        ops: &[feature("NetFx3", true, false)],
        overrides: &[],
        live: None,
    },
    Tweak {
        id: "features.wmp_legacy_remove",
        category: C::Features,
        title: "Remove Windows Media Player Legacy",
        effect: "Uninstalls the old Windows Media Player. The newer Media Player app is not affected.",
        risk: R::Moderate,
        tradeoff: Some("Programs that open media through the old player stop doing so."),
        note: Some(REINSTALL_NOTE),
        restart: N::Reboot,
        source: S::Documented,
        builds: BuildRange::from(22000),
        ops: &[capability("Media.WindowsMediaPlayer", false, true)],
        overrides: &[],
        live: None,
    },
    Tweak {
        id: "features.math_recognizer_remove",
        category: C::Features,
        title: "Remove Math Input Panel",
        effect: "Uninstalls the Math Input Panel handwriting recogniser.",
        risk: R::Safe,
        tradeoff: None,
        note: Some(REINSTALL_NOTE),
        restart: N::None,
        source: S::Documented,
        builds: BuildRange::from(22000),
        ops: &[capability("MathRecognizer", false, true)],
        overrides: &[],
        live: None,
    },
    Tweak {
        id: "features.powershell_ise_remove",
        category: C::Features,
        title: "Remove PowerShell ISE",
        effect: "Uninstalls the legacy PowerShell ISE editor. PowerShell itself stays.",
        risk: R::Safe,
        tradeoff: None,
        note: Some(REINSTALL_NOTE),
        restart: N::None,
        source: S::Documented,
        builds: BuildRange::from(22000),
        ops: &[capability("Microsoft.Windows.PowerShell.ISE", false, true)],
        overrides: &[],
        live: None,
    },
    Tweak {
        id: "features.steps_recorder_remove",
        category: C::Features,
        title: "Remove Steps Recorder",
        effect: "Uninstalls Steps Recorder, a deprecated tool that records clicks for support requests.",
        risk: R::Safe,
        tradeoff: None,
        note: Some(REINSTALL_NOTE),
        restart: N::None,
        source: S::Documented,
        builds: BuildRange::from(22000),
        ops: &[capability("App.StepsRecorder", false, true)],
        overrides: &[],
        live: None,
    },
    Tweak {
        id: "features.preinstalled_apps_remove",
        category: C::Features,
        title: "Remove preinstalled apps",
        effect: "Uninstalls apps most people never open: Copilot, Teams, new Outlook, Solitaire, Clipchamp, News, Weather, Phone Link and more. New accounts won't get them.",
        risk: R::Safe,
        tradeoff: Some("Can't be undone from here: get an app back from the Microsoft Store. Widgets and Phone Link stop working until they are reinstalled."),
        note: Some("Keeps the Store, Xbox, Calculator, Notepad, Paint, Photos, OneDrive and Edge. Reverting only lets Windows bring the apps back; it doesn't reinstall them."),
        restart: N::None,
        source: S::Community,
        builds: BuildRange::from(19041),
        ops: &[Op::AppxRemove { packages: PREINSTALLED_APPS }],
        overrides: &[],
        live: None,
    },
    Tweak {
        id: "features.long_paths",
        category: C::Features,
        title: "Allow file paths longer than 260 characters",
        effect: "Apps that support long paths can open files with paths over 260 characters.",
        risk: R::Safe,
        tradeoff: None,
        note: Some("Apps pick this up the next time they start. File Explorer keeps the old limit."),
        restart: N::None,
        source: S::Documented,
        builds: BuildRange::from(10240),
        ops: &[
            dw(HKLM, r"SYSTEM\CurrentControlSet\Control\FileSystem", "LongPathsEnabled", 1, Some(0)),
        ],
        overrides: &[],
        live: None,
    },
];

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use super::PREINSTALLED_APPS;

    #[test]
    fn the_preinstalled_app_list_is_31_unique_names_and_spares_what_must_stay() {
        assert_eq!(PREINSTALLED_APPS.len(), 31);
        let unique: HashSet<String> = PREINSTALLED_APPS.iter().map(|n| n.to_ascii_lowercase()).collect();
        assert_eq!(unique.len(), 31);
        let keep = [
            "Microsoft.WindowsStore",
            "Microsoft.StorePurchaseApp",
            "Microsoft.DesktopAppInstaller",
            "Microsoft.SecHealthUI",
            "Microsoft.GamingApp",
            "Microsoft.XboxGamingOverlay",
            "Microsoft.XboxIdentityProvider",
            "Microsoft.Xbox.TCUI",
            "Microsoft.XboxSpeechToTextOverlay",
            "Microsoft.WindowsCalculator",
            "Microsoft.WindowsNotepad",
            "Microsoft.Paint",
            "Microsoft.Windows.Photos",
            "Microsoft.ScreenSketch",
            "Microsoft.ZuneMusic",
            "Microsoft.WindowsCamera",
            "Microsoft.WindowsAlarms",
            "Microsoft.WindowsSoundRecorder",
            "Microsoft.MicrosoftStickyNotes",
            "Microsoft.WindowsTerminal",
            "Microsoft.GetHelp",
            "Microsoft.MicrosoftEdge.Stable",
        ];
        for name in PREINSTALLED_APPS {
            assert!(!keep.iter().any(|k| k.eq_ignore_ascii_case(name)), "{name} must stay installed");
            for part in ["VCLibs", "NET.Native", "UI.Xaml", "WindowsAppRuntime", "Extension"] {
                assert!(!name.contains(part), "{name} looks like a framework or extension");
            }
        }
    }
}
