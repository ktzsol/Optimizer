//! Read-only guide to Windows protection features. Text only: nothing here is ever applied.

use core_types::{AnticheatRequirement, PerfImpact, SecurityGuideEntry};

pub(crate) struct Perf {
    pub estimate: &'static str,
    pub why: &'static str,
}

pub(crate) struct Anticheat {
    pub name: &'static str,
    pub wants_on: bool,
    pub note: Option<&'static str>,
}

const fn ac(name: &'static str, note: Option<&'static str>) -> Anticheat {
    Anticheat { name, wants_on: true, note }
}

const VANGUARD: &str = "Riot Vanguard (Valorant, League of Legends)";
const ACE: &str = "Tencent ACE (Delta Force)";
const JAVELIN: &str = "EA Javelin (Battlefield 6)";
const RICOCHET: &str = "Activision Ricochet (Call of Duty: Black Ops 7, Warzone)";
const FACEIT: &str = "FACEIT Anti-Cheat";
const EAC: &str = "Easy Anti-Cheat (Fortnite tournaments)";
const SIEGE: &str = "BattlEye with Ubisoft ShieldGuard (Rainbow Six Siege X)";

const AC_SECURE_BOOT: &[Anticheat] = &[
    ac(VANGUARD, Some("Required on Windows 11. Error VAN 9003 means Secure Boot is off.")),
    ac(ACE, Some("Checked when the game starts.")),
    ac(JAVELIN, Some("The game will not start without it.")),
    ac(RICOCHET, None),
    ac(FACEIT, None),
    ac(EAC, Some("Only for tournament play.")),
    ac(SIEGE, Some("Only for the Top of the Ladder playlist. BattlEye itself has no such rule in other games.")),
];

const AC_TPM: &[Anticheat] = &[
    ac(VANGUARD, Some("TPM 2.0 required on Windows 11.")),
    ac(ACE, Some("Checks that TPM 2.0 is on.")),
    ac(JAVELIN, None),
    ac(RICOCHET, None),
    ac(FACEIT, Some("Required for all players.")),
    ac(EAC, Some("Only for tournament play.")),
];

const AC_VBS: &[Anticheat] = &[
    ac(VANGUARD, Some("May be required for some accounts.")),
    ac(FACEIT, Some("Required for some players, rolled out in waves.")),
];

const AC_IOMMU: &[Anticheat] = &[
    ac(VANGUARD, Some("Required for accounts flagged for DMA cheating.")),
    ac(FACEIT, Some("Required for some players, rolled out in waves.")),
];

pub(crate) struct GuideEntry {
    pub id: &'static str,
    pub title: &'static str,
    pub what_it_does: &'static str,
    pub where_to_find: &'static str,
    pub if_off_gain: &'static str,
    pub if_off_cost: &'static str,
    pub alternative: Option<&'static str>,
    pub performance: Option<Perf>,
    pub anticheats: &'static [Anticheat],
}

pub(crate) static GUIDE: &[GuideEntry] = &[
    GuideEntry {
        id: "smartscreen_apps",
        title: "SmartScreen for apps and files",
        what_it_does: "Warns before you run a downloaded app or file that is unrecognised or reported as unsafe.",
        where_to_find: "Windows Security > App & browser control > Reputation-based protection settings > Check apps and files.",
        if_off_gain: "No warning for rare or unsigned tools, and no file reputation checks sent to Microsoft.",
        if_off_cost: "No warning before running a downloaded file that is known to be malicious.",
        alternative: Some("Keep it on and choose More info > Run anyway for files you trust."),
        anticheats: &[],
        performance: None,
    },
    GuideEntry {
        id: "smartscreen_edge",
        title: "SmartScreen for Microsoft Edge",
        what_it_does: "Blocks sites and downloads in Edge that are reported for phishing or malware.",
        where_to_find: "Windows Security > App & browser control > Reputation-based protection settings > SmartScreen for Microsoft Edge.",
        if_off_gain: "Edge does not send site addresses to Microsoft for checks.",
        if_off_cost: "Edge no longer blocks known phishing and malware sites.",
        alternative: None,
        anticheats: &[],
        performance: None,
    },
    GuideEntry {
        id: "smartscreen_store",
        title: "SmartScreen for Microsoft Store apps",
        what_it_does: "Checks web content that Microsoft Store apps load.",
        where_to_find: "Windows Security > App & browser control > Reputation-based protection settings > SmartScreen for Microsoft Store apps.",
        if_off_gain: "Store apps do not send web addresses to Microsoft for checks.",
        if_off_cost: "Store apps no longer warn about known malicious web content.",
        alternative: None,
        anticheats: &[],
        performance: None,
    },
    GuideEntry {
        id: "uac",
        title: "User Account Control (UAC)",
        what_it_does: "Asks for your confirmation before a program gets administrator rights; the desktop dims while it asks.",
        where_to_find: "Control Panel > User Accounts > Change User Account Control settings (or search for \"UAC\" in Start).",
        if_off_gain: "Fewer confirmation prompts.",
        if_off_cost: "Programs, including malicious ones, can get administrator rights without you noticing.",
        alternative: Some("The third slider position keeps prompts but doesn't dim the desktop."),
        anticheats: &[],
        performance: None,
    },
    GuideEntry {
        id: "vbs",
        title: "Virtualization-based security",
        what_it_does: "Uses the CPU's virtualization features to run a small, isolated part of Windows that the rest of the system, even code with full kernel rights, can't read or tamper with. Memory integrity and Credential Guard run inside it.",
        where_to_find: "Windows Security > Device security > Core isolation turns it on together with memory integrity. System Information (msinfo32) shows \"Virtualization-based security\". Needs CPU virtualization (Intel VT-x / AMD SVM) turned on in the firmware setup.",
        if_off_gain: "A few percent more performance in some games and benchmarks, and fewer conflicts with older virtualization software.",
        if_off_cost: "Memory integrity, Credential Guard and the other protections that run inside it stop working, so kernel-level malware and password theft get easier.",
        alternative: Some("If one game or tool conflicts with it, update that program first; current virtualization software and most anti-cheat run alongside it."),
        anticheats: AC_VBS,
        performance: Some(Perf {
            estimate: "About 1–5%; up to about 10% in some games together with memory integrity",
            why: "Windows itself runs on top of the hypervisor, so memory accesses go through an extra address-translation layer (second-level page tables), and some interrupts and timer calls take a detour through the hypervisor.",
        }),
    },
    GuideEntry {
        id: "memory_integrity",
        title: "Memory integrity (Core isolation)",
        what_it_does: "Uses virtualization to block drivers and kernel code that are unsigned or known to be vulnerable.",
        where_to_find: "Windows Security > Device security > Core isolation details > Memory integrity. Needs a restart.",
        if_off_gain: "Some games and benchmarks run slightly faster, and older drivers that are incompatible with it can load.",
        if_off_cost: "Kernel-level malware and vulnerable drivers are easier to load.",
        alternative: Some("If an old driver is the reason, check for an updated driver first. The switch is greyed out when an organisation or the firmware has locked it."),
        anticheats: AC_VBS,
        performance: Some(Perf {
            estimate: "About 0–5% on recent CPUs; up to 10–25% on older ones",
            why: "Driver and kernel memory are checked by the hypervisor, and every change to kernel page permissions goes through it. CPUs older than Intel 7th gen or AMD Zen 2 lack the hardware support for this (MBEC/GMET), so Windows emulates it in software, which costs much more.",
        }),
    },
    GuideEntry {
        id: "cpu_mitigations",
        title: "CPU side-channel mitigations (Spectre, Meltdown)",
        what_it_does: "Windows protections against CPU flaws that could let a program read memory belonging to other programs or the system.",
        where_to_find: "There is no switch in Settings. Microsoft's support article \"Windows guidance to protect against speculative execution side-channel vulnerabilities\" describes how administrators control them.",
        if_off_gain: "On some older CPUs, noticeably faster disk and system-call heavy work. Recent CPUs fix most of this in hardware, so the gain is small.",
        if_off_cost: "Programs and web pages could read data from other processes or the system.",
        alternative: None,
        anticheats: &[],
        performance: Some(Perf {
            estimate: "About 0–3% on recent CPUs; 5–30% on CPUs from before 2019 in disk- and system-call-heavy work",
            why: "Each switch between a program and the kernel swaps or flushes CPU state (separate kernel page tables against Meltdown, branch-prediction barriers against Spectre). CPUs without hardware fixes pay this on every system call.",
        }),
    },
    GuideEntry {
        id: "defender_realtime",
        title: "Microsoft Defender real-time protection",
        what_it_does: "Scans files and programs as they are opened, downloaded or run, and stops known malware before it starts.",
        where_to_find: "Windows Security > Virus & threat protection > Manage settings > Real-time protection.",
        if_off_gain: "Less disk and CPU work when many files are opened at once, such as builds, game loads or large copies.",
        if_off_cost: "Malware is no longer stopped when it runs; only manual or scheduled scans find it. Windows turns it back on after a while unless another antivirus is installed.",
        alternative: Some("Add an exclusion for a specific folder (same page > Exclusions) instead of turning protection off."),
        anticheats: &[],
        performance: Some(Perf {
            estimate: "About 1–3% in everyday use; 10–50% slower on file-heavy work",
            why: "Every file that is opened, written or run is scanned first, so work that touches thousands of small files (code builds, installs, unpacking archives, first game loads) waits on the scanner and uses extra CPU.",
        }),
    },
    GuideEntry {
        id: "defender_cloud",
        title: "Cloud-delivered protection and automatic sample submission",
        what_it_does: "Lets Defender check unfamiliar files with Microsoft's cloud service and send suspicious samples for analysis.",
        where_to_find: "Windows Security > Virus & threat protection > Manage settings.",
        if_off_gain: "File details and samples are not sent to Microsoft.",
        if_off_cost: "Brand-new malware that local definitions don't know yet is recognised later or not at all.",
        alternative: Some("Turn off only automatic sample submission; Defender then asks before sending a file."),
        anticheats: &[],
        performance: None,
    },
    GuideEntry {
        id: "tamper_protection",
        title: "Tamper Protection",
        what_it_does: "Stops programs, including tweak tools, from changing Microsoft Defender's security settings behind your back.",
        where_to_find: "Windows Security > Virus & threat protection > Manage settings > Tamper Protection.",
        if_off_gain: "Administrator tools and policies can change Defender settings.",
        if_off_cost: "Malware that gains administrator rights can also turn Defender off.",
        alternative: Some("Turn it off only while you make a change, then turn it back on."),
        anticheats: &[],
        performance: None,
    },
    GuideEntry {
        id: "firewall",
        title: "Windows Defender Firewall",
        what_it_does: "Blocks unrequested incoming network connections, with separate settings for domain, private and public networks.",
        where_to_find: "Windows Security > Firewall & network protection > choose a network profile.",
        if_off_gain: "LAN games, local servers and file sharing accept connections without firewall rules.",
        if_off_cost: "Services running on the PC can be reached by any device on the same network.",
        alternative: Some("Firewall & network protection > Allow an app through firewall, for just the program that needs it."),
        anticheats: &[],
        performance: None,
    },
    GuideEntry {
        id: "kernel_dma",
        title: "Kernel DMA protection",
        what_it_does: "Uses the IOMMU to stop Thunderbolt, USB4 and other plug-in PCIe devices from reading or writing memory directly until Windows has checked them, which blocks plug-in attacks on a locked or unattended PC.",
        where_to_find: "System Information (msinfo32) > System Summary > \"Kernel DMA Protection\". There is no Windows switch: the PC's firmware must support it and the IOMMU (VT-d / AMD-Vi) must be on in the firmware setup.",
        if_off_gain: "Nothing day to day. A few older external devices only start working after you sign in while it's on.",
        if_off_cost: "A device plugged in while the PC is locked or asleep can read memory directly, including encryption keys.",
        alternative: Some("Without it, require sign-in on wake and use BitLocker with a startup PIN if others can reach the PC."),
        anticheats: &[],
        performance: Some(Perf {
            estimate: "Usually under 2%; up to 5–10% on fast external SSDs or network adapters",
            why: "Memory accesses from protected devices are translated and checked by the IOMMU, and Windows maps and unmaps memory for every transfer. Fast devices doing many small transfers feel it most.",
        }),
    },
    GuideEntry {
        id: "iommu",
        title: "IOMMU (VT-d / AMD-Vi)",
        what_it_does: "Hardware that controls which memory each device may reach. Windows uses it for Kernel DMA protection, and virtual machines use it to hand a device to a guest safely.",
        where_to_find: "The firmware setup. Intel: \"VT-d\" or \"Virtualization Technology for Directed I/O\". AMD: \"IOMMU\" or \"AMD-Vi\". Usually on by default on recent PCs.",
        if_off_gain: "Rarely, compatibility with old devices or drivers that misbehave with it.",
        if_off_cost: "Kernel DMA protection can't work, and devices can read or write any memory directly.",
        alternative: None,
        anticheats: AC_IOMMU,
        performance: None,
    },
    GuideEntry {
        id: "secure_boot",
        title: "Secure Boot",
        what_it_does: "The firmware only starts boot loaders and drivers signed by trusted keys, so bootkits and rootkits can't load before Windows does.",
        where_to_find: "The PC's firmware (UEFI) setup, usually under Boot or Security. System Information (msinfo32) shows \"Secure Boot State\". Needs UEFI boot, not legacy BIOS/CSM.",
        if_off_gain: "You can boot unsigned operating systems, tools and drivers, and old hardware that needs legacy (CSM) boot.",
        if_off_cost: "Malware that loads before Windows can hide from antivirus. Windows 11 and some games' anti-cheat require it, and BitLocker loses part of its protection.",
        alternative: Some("Most Linux distributions boot with Secure Boot on; for custom kernels, enroll your own key instead of turning it off."),
        anticheats: AC_SECURE_BOOT,
        performance: None,
    },
    GuideEntry {
        id: "tpm",
        title: "TPM 2.0",
        what_it_does: "A security chip, or a firmware feature of the CPU (Intel PTT, AMD fTPM), that stores encryption keys and records how the PC booted. BitLocker, Windows Hello and Windows 11 rely on it.",
        where_to_find: "Run tpm.msc, or Windows Security > Device security > Security processor. It's turned on or off in the firmware setup (often called PTT, fTPM or Security Device).",
        if_off_gain: "Nothing day to day. Some older AMD fTPM firmware caused brief stutters; BIOS updates fixed that.",
        if_off_cost: "BitLocker and Windows Hello lose hardware key protection, and Windows 11 updates and some anti-cheat may refuse to run. If BitLocker is on, turning the TPM off makes Windows ask for the recovery key at boot.",
        alternative: Some("If you saw fTPM stutters on an AMD system, update the BIOS instead of turning the TPM off."),
        anticheats: AC_TPM,
        performance: None,
    },
];

pub fn security_guide() -> Vec<SecurityGuideEntry> {
    GUIDE
        .iter()
        .map(|g| SecurityGuideEntry {
            id: g.id.to_owned(),
            title: g.title.to_owned(),
            what_it_does: g.what_it_does.to_owned(),
            where_to_find: g.where_to_find.to_owned(),
            if_off_gain: g.if_off_gain.to_owned(),
            if_off_cost: g.if_off_cost.to_owned(),
            alternative: g.alternative.map(str::to_owned),
            performance: g.performance.as_ref().map(|p| PerfImpact { estimate: p.estimate.to_owned(), why: p.why.to_owned() }),
            anticheats: g
                .anticheats
                .iter()
                .map(|a| AnticheatRequirement { name: a.name.to_owned(), wants_on: a.wants_on, note: a.note.map(str::to_owned) })
                .collect(),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use super::*;

    fn texts(g: &GuideEntry) -> Vec<&'static str> {
        let mut v = vec![g.id, g.title, g.what_it_does, g.where_to_find, g.if_off_gain, g.if_off_cost];
        v.extend(g.alternative);
        if let Some(p) = &g.performance {
            v.push(p.estimate);
            v.push(p.why);
        }
        v
    }

    #[test]
    fn guide_has_15_entries_with_unique_ids_and_full_text() {
        assert_eq!(GUIDE.len(), 15);
        let mut seen = HashSet::new();
        for g in GUIDE {
            assert!(seen.insert(g.id), "duplicate id {}", g.id);
            assert!(g.id.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_'), "{}", g.id);
            assert!(texts(g).iter().all(|t| !t.is_empty()), "{}", g.id);
        }
        assert_eq!(security_guide().len(), 15);
    }

    #[test]
    fn only_expected_entries_have_performance() {
        let ids: HashSet<&str> = GUIDE.iter().filter(|g| g.performance.is_some()).map(|g| g.id).collect();
        let want: HashSet<&str> = ["defender_realtime", "memory_integrity", "cpu_mitigations", "vbs", "kernel_dma"].into_iter().collect();
        assert_eq!(ids, want);
        for g in GUIDE {
            if let Some(p) = &g.performance {
                assert!(p.estimate.contains('%'), "{}", g.id);
                assert!(!p.why.is_empty(), "{}", g.id);
            }
        }
    }

    #[test]
    fn only_expected_entries_have_anticheats() {
        let ids: HashSet<&str> = GUIDE.iter().filter(|g| !g.anticheats.is_empty()).map(|g| g.id).collect();
        let want: HashSet<&str> = ["secure_boot", "tpm", "vbs", "memory_integrity", "iommu"].into_iter().collect();
        assert_eq!(ids, want);
        for g in GUIDE {
            for a in g.anticheats {
                assert!(!a.name.is_empty(), "{}", g.id);
            }
        }
    }

    #[test]
    fn guide_text_has_no_registry_paths() {
        for g in GUIDE {
            for t in texts(g) {
                for bad in ["HKLM", "HKCU", "SOFTWARE\\", "SYSTEM\\", "reg "] {
                    assert!(!t.contains(bad), "{}: {t}", g.id);
                }
            }
        }
    }
}
