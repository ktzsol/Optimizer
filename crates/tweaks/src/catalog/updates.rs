//! Windows Update policy tweaks.

use core_types::{RestartNeed as N, TweakCategory as C, TweakRisk as R, TweakSource as S};

use super::{HKLM, dw};
use crate::model::{BuildRange, Tweak};

pub static TWEAKS: &[Tweak] = &[
    Tweak {
        id: "updates.exclude_drivers",
        category: C::Updates,
        title: "Don't get drivers from Windows Update",
        effect: "Windows Update stops offering driver updates alongside quality updates.",
        risk: R::Safe,
        tradeoff: Some(
            "Driver fixes arrive only when you install them yourself, for example from the vendor or the Updates page.",
        ),
        note: None,
        restart: N::None,
        source: S::Documented,
        builds: BuildRange::from(10240),
        ops: &[dw(HKLM, r"SOFTWARE\Policies\Microsoft\Windows\WindowsUpdate", "ExcludeWUDriversInQualityUpdate", 1, None)],
        overrides: &[],
        live: None,
    },
    Tweak {
        id: "updates.notify_before_download",
        category: C::Updates,
        title: "Ask before downloading updates",
        effect: "Windows Update tells you when updates are available instead of downloading and installing them on its own.",
        risk: R::Moderate,
        tradeoff: Some("Security fixes are installed only after you start them."),
        note: Some("Same as the \"Configure Automatic Updates: Notify for download and auto install\" group policy."),
        restart: N::None,
        source: S::Documented,
        builds: BuildRange::from(10240),
        ops: &[
            dw(HKLM, r"SOFTWARE\Policies\Microsoft\Windows\WindowsUpdate\AU", "NoAutoUpdate", 0, None),
            dw(HKLM, r"SOFTWARE\Policies\Microsoft\Windows\WindowsUpdate\AU", "AUOptions", 2, None),
        ],
        overrides: &[],
        live: None,
    },
    Tweak {
        id: "updates.delivery_optimization_p2p_off",
        category: C::Updates,
        title: "Turn off update sharing with other PCs",
        effect: "Downloads updates over HTTP only, with no peer upload to PCs on your network or the Internet.",
        risk: R::Safe,
        tradeoff: Some("Other PCs on your network can't fetch updates from this one, so slow connections may download more."),
        note: None,
        restart: N::None,
        source: S::Documented,
        builds: BuildRange::from(10240),
        ops: &[dw(HKLM, r"SOFTWARE\Policies\Microsoft\Windows\DeliveryOptimization", "DODownloadMode", 0, None)],
        overrides: &[],
        live: None,
    },
];
