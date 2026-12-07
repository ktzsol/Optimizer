//! What may be toggled beyond plain third-party entries. Pure data plus lookups, all compared
//! case-insensitively. Nothing outside these lists (and non-Microsoft third-party items) becomes
//! toggleable; `NEVER_SERVICES` is a hard denylist that wins over everything.

const EDGE_NOTE: &str = "Microsoft Edge automatic updates. To stop Edge updating, also turn off the MicrosoftEdgeUpdateTask… scheduled tasks; Edge then updates only when you open edge://settings/help.";

/// Microsoft services that are safe to set to manual: (service name, note).
pub const SAFE_MS_SERVICES: &[(&str, &str)] = &[
    ("DiagTrack", "Sends usage and diagnostic data to Microsoft. Safe to turn off."),
    ("dmwappushservice", "Routes device-management push messages, used for telemetry. Safe to turn off on a home PC."),
    ("MapsBroker", "Downloads offline maps. Safe to turn off."),
    ("SysMain", "Preloads often-used apps. Turning it off can slow app launches on hard drives."),
    ("WSearch", "Builds the search index. Turning it off makes Start and File Explorer search slower."),
    ("edgeupdate", EDGE_NOTE),
    ("edgeupdatem", EDGE_NOTE),
    ("MicrosoftEdgeElevationService", "Helps Edge install updates and features. Safe to set to manual."),
    ("Spooler", "Printing. Printing and PDF printers stop working while it's off."),
    ("WerSvc", "Windows Error Reporting."),
    ("lfsvc", "Location for apps."),
    ("RetailDemo", "Store demo mode. Never needed at home."),
    ("Fax", "Fax."),
    ("RemoteRegistry", "Lets other PCs read this PC's registry. Safe to turn off."),
    ("TrkWks", "Tracks moved shortcut targets on network drives. Safe to turn off."),
    ("PcaSvc", "Program Compatibility Assistant prompts."),
    ("WMPNetworkSvc", "Windows Media Player network sharing."),
    ("XblAuthManager", "Xbox Live sign-in. Xbox app and Game Pass sign-in need it."),
    ("XblGameSave", "Xbox cloud saves."),
    ("XboxNetApiSvc", "Xbox Live networking."),
    ("InventorySvc", "Inventory and Compatibility Appraisal: collects app and device inventory for Microsoft telemetry. Safe to set to manual."),
];

const FAMILY_SAFETY: &str = "Microsoft Family Safety. Keep it if you use Family Safety.";

/// Built-in Windows tasks that are safe to toggle: (full path, lowercased, note).
pub const SAFE_BUILTIN_TASKS: &[(&str, &str)] = &[
    (r"\microsoft\windows\application experience\microsoft compatibility appraiser", "Telemetry"),
    (r"\microsoft\windows\application experience\microsoft compatibility appraiser exp", "Telemetry"),
    (r"\microsoft\windows\application experience\programdataupdater", "Telemetry"),
    (r"\microsoft\windows\application experience\startupapptask", "Measures startup impact for Task Manager"),
    (r"\microsoft\windows\application experience\marebackup", "Telemetry"),
    (r"\microsoft\windows\application experience\pcapatchdbtask", "Compatibility database updates"),
    (r"\microsoft\windows\customer experience improvement program\consolidator", "Telemetry"),
    (r"\microsoft\windows\customer experience improvement program\usbceip", "Telemetry"),
    (r"\microsoft\windows\customer experience improvement program\kernelceiptask", "Telemetry"),
    (r"\microsoft\windows\autochk\proxy", "Telemetry"),
    (r"\microsoft\windows\diskdiagnostic\microsoft-windows-diskdiagnosticdatacollector", "Telemetry"),
    (r"\microsoft\windows\feedback\siuf\dmclient", "Feedback prompts"),
    (r"\microsoft\windows\feedback\siuf\dmclientonscenariodownload", "Feedback prompts"),
    (r"\microsoft\windows\windows error reporting\queuereporting", "Sends queued error reports"),
    (r"\microsoft\windows\maps\mapsupdatetask", "Offline map updates"),
    (r"\microsoft\windows\maps\mapstoasttask", "Offline map updates"),
    (r"\microsoft\windows\xblgamesave\xblgamesavetask", "Xbox cloud saves"),
    (r"\microsoft\windows\cloudexperiencehost\createobjecttask", "Setup and promotions"),
    (r"\microsoft\windows\device information\device", "Telemetry"),
    (r"\microsoft\windows\device information\device user", "Telemetry"),
    (r"\microsoft\windows\pi\sqm-tasks", "Telemetry"),
    (r"\microsoft\windows\nettrace\gathernetworkinfo", "Diagnostics"),
    (r"\microsoft\windows\speech\speechmodeldownloadtask", "Speech model downloads"),
    (r"\microsoft\windows\shell\familysafetymonitor", FAMILY_SAFETY),
    (r"\microsoft\windows\shell\familysafetyrefreshtask", FAMILY_SAFETY),
    (r"\microsoft\windows\flighting\featureconfig\usagedatareporting", "Feature usage telemetry"),
    (r"\microsoft\windows\flighting\featureconfig\usagedataflushing", "Feature usage telemetry"),
    (r"\microsoft\windows\flighting\featureconfig\usagedatareceiver", "Feature usage telemetry"),
    (r"\microsoft\windows\flighting\featureconfig\governedfeatureusageprocessing", "Feature usage telemetry"),
    (r"\microsoft\windows\diagnosis\unexpectedcodepath", "Diagnostics data"),
    (r"\microsoft\windows\diagnosis\recommendedtroubleshootingscanner", "Runs recommended troubleshooters automatically"),
    (r"\microsoft\windows\performancetrace\showfeedbacktoast", "Feedback prompts"),
    (r"\microsoft\windows\sustainability\sustainabilitytelemetry", "Telemetry"),
];

/// Vendor updater, telemetry, default-browser-agent and licence-check tasks, matched by lowercased leaf-name
/// prefix. Included in the scan whatever their trigger.
pub const UPDATER_TASK_PREFIXES: &[(&str, &str)] = &[
    ("microsoftedgeupdatetask", "Microsoft Edge automatic updates"),
    ("microsoftedgeupdatebrowserreplacementtask", "Microsoft Edge updates"),
    ("googleupdatetask", "Google software updates"),
    ("googleupdatertask", "Google software updates"),
    ("onedrive standalone update task", "OneDrive updates"),
    ("onedrive reporting task", "OneDrive telemetry"),
    ("adobe acrobat update task", "Adobe updates"),
    ("adobegcinvoker", "Adobe licence check"),
    ("bravesoftwareupdatetask", "Brave updates"),
    ("opera scheduled autoupdate", "Opera updates"),
    ("firefox background update", "Firefox updates"),
    ("firefox default browser agent", "Firefox default-browser agent"),
    ("klcp_update", "K-Lite Codec Pack update check"),
    ("nvdriverupdatecheckdaily", "NVIDIA driver update check"),
    ("nvidia app selfupdate", "NVIDIA App updates"),
    ("nvtmrep", "NVIDIA telemetry"),
    ("nvprofileupdater", "NVIDIA game profile updates"),
    ("dropboxupdatetask", "Dropbox updates"),
    ("office automatic updates", "Office automatic updates"),
    ("office feature updates", "Office feature updates"),
    ("office clicktorun service monitor", "Office telemetry"),
    ("office performance monitor", "Office telemetry"),
    ("office subscription maintenance", "Office licence check"),
];

/// Third-party updater/licence services the performance.startup_extras_off tweak (in both Setup presets) sets to Manual. (pattern, is_prefix, note).
/// Matched case-insensitively against the service name; is_prefix = name starts with pattern (versioned names).
pub const VENDOR_SERVICES: &[(&str, bool, &str)] = &[
    ("gupdate", false, "Google updates"),
    ("gupdatem", false, "Google updates"),
    ("GoogleUpdaterService", true, "Google updates"),
    ("GoogleUpdaterInternalService", true, "Google updates"),
    ("brave", false, "Brave updates"),
    ("bravem", false, "Brave updates"),
    ("AdobeARMservice", false, "Adobe Acrobat updates"),
    ("AGSService", false, "Adobe Genuine licence check"),
    ("GigabyteUpdateService", false, "GIGABYTE updates"),
    ("MozillaMaintenance", false, "Firefox updates"),
    ("dbupdate", false, "Dropbox updates"),
    ("dbupdatem", false, "Dropbox updates"),
];

/// Services that are never toggleable, whatever the signature or publisher says. Compared
/// case-insensitively. A name here is always read-only.
pub const NEVER_SERVICES: &[&str] = &[
    "wuauserv", "BITS", "UsoSvc", "mpssvc", "WinDefend", "SecurityHealthService", "CryptSvc", "RpcSs",
    "EventLog", "Dhcp", "Dnscache", "Audiosrv", "ClipSVC", "TBS", "BDESVC", "WaaSMedicSvc", "wscsvc", "sppsvc",
    "WdNisSvc", "WdFilter", "Sense", "MDCoreSvc", "SgrmBroker", "ClickToRunSvc", "RpcEptMapper", "DcomLaunch",
    "LSM", "Power", "ProfSvc", "Schedule", "SamSs", "Winmgmt", "PlugPlay", "BFE", "nsi", "Netlogon", "gpsvc",
    "UserManager", "CoreMessagingRegistrar", "StateRepository", "TimeBrokerSvc", "AppXSvc", "msiserver",
    "TrustedInstaller", "VaultSvc", "KeyIso", "EFS", "AudioEndpointBuilder", "Themes", "FontCache",
    "ShellHWDetection", "SENS", "NlaSvc", "netprofm", "LanmanWorkstation", "WlanSvc", "Wcmsvc", "iphlpsvc",
    "mpsdrv",
];

pub fn safe_service_note(name: &str) -> Option<&'static str> {
    SAFE_MS_SERVICES.iter().find(|(n, _)| n.eq_ignore_ascii_case(name)).map(|(_, note)| *note)
}

pub fn is_never_service(name: &str) -> bool {
    NEVER_SERVICES.iter().any(|n| n.eq_ignore_ascii_case(name))
}

pub fn vendor_service_note(name: &str) -> Option<&'static str> {
    VENDOR_SERVICES
        .iter()
        .find(|(pat, prefix, _)| {
            if *prefix {
                name.get(..pat.len()).is_some_and(|head| head.eq_ignore_ascii_case(pat))
            } else {
                name.eq_ignore_ascii_case(pat)
            }
        })
        .map(|(_, _, note)| *note)
}

/// `path_lower` is the full task path, lowercased (e.g. `\microsoft\windows\maps\mapsupdatetask`).
pub fn builtin_task_note(path_lower: &str) -> Option<&'static str> {
    SAFE_BUILTIN_TASKS.iter().find(|(p, _)| *p == path_lower).map(|(_, note)| *note)
}

/// `leaf_lower` is the task's own name, lowercased.
pub fn updater_task_note(leaf_lower: &str) -> Option<&'static str> {
    UPDATER_TASK_PREFIXES.iter().find(|(p, _)| leaf_lower.starts_with(p)).map(|(_, note)| *note)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Names that must never be toggleable through the allowlists.
    const NEVER: &[&str] = &[
        "defender", "windows defender", "updateorchestrator", "windowsupdate", "waasmedic", "clip", "tpm",
        "bitlocker", "wuauserv", "bits", "usosvc", "mpssvc", "windefend", "securityhealthservice", "cryptsvc",
        "rpcss", "eventlog", "dhcp", "dnscache", "audiosrv", "clipsvc", "tbs", "bdesvc", "waasmedicsvc", "wscsvc",
        "sppsvc",
    ];

    fn all_keys() -> Vec<String> {
        let mut keys: Vec<String> = SAFE_MS_SERVICES.iter().map(|(n, _)| n.to_lowercase()).collect();
        for (path, _) in SAFE_BUILTIN_TASKS {
            keys.push((*path).to_owned());
            keys.push(path.rsplit('\\').next().unwrap_or(path).to_owned());
        }
        keys.extend(UPDATER_TASK_PREFIXES.iter().map(|(p, _)| (*p).to_owned()));
        keys.extend(VENDOR_SERVICES.iter().map(|(p, _, _)| p.to_lowercase()));
        keys
    }

    #[test]
    fn dangerous_names_are_on_no_allowlist() {
        let keys = all_keys();
        for bad in NEVER {
            assert!(!keys.iter().any(|k| k == bad), "{bad} is on an allowlist");
            // Short words ("bits", "tpm", "clip") would match harmlessly inside longer names.
            if bad.len() >= 7 {
                assert!(!keys.iter().any(|k| k.contains(bad)), "{bad} appears inside an allowlist entry");
            }
        }
    }

    #[test]
    fn safe_services_and_never_services_do_not_overlap() {
        for (name, _) in SAFE_MS_SERVICES {
            assert!(!is_never_service(name), "{name} is both safe and never");
        }
        for n in NEVER {
            assert!(safe_service_note(n).is_none(), "{n} is on the safe list");
        }
    }

    #[test]
    fn builtin_task_paths_are_lowercase_and_under_microsoft_windows() {
        for (path, _) in SAFE_BUILTIN_TASKS {
            assert!(path.starts_with(r"\microsoft\windows\"), "{path}");
            assert_eq!(*path, path.to_lowercase());
        }
        for (prefix, _) in UPDATER_TASK_PREFIXES {
            assert_eq!(*prefix, prefix.to_lowercase());
        }
    }

    #[test]
    fn lookups_are_case_insensitive() {
        assert!(safe_service_note("DIAGTRACK").is_some());
        assert!(safe_service_note("wuauserv").is_none());
        assert!(is_never_service("windefend"));
        assert!(builtin_task_note(r"\microsoft\windows\maps\mapsupdatetask").is_some());
        assert!(updater_task_note("microsoftedgeupdatetaskmachinecore{guid}").is_some());
        assert!(updater_task_note("unrelated").is_none());
    }

    #[test]
    fn vendor_services_are_not_never_or_microsoft_safe() {
        for (pat, _, _) in VENDOR_SERVICES {
            assert!(!is_never_service(pat), "{pat} is never");
            assert!(safe_service_note(pat).is_none(), "{pat} is on the Microsoft list");
        }
    }

    #[test]
    fn vendor_service_matching() {
        assert!(vendor_service_note("GoogleUpdaterService131.0.6738.0").is_some());
        assert!(vendor_service_note("googleupdaterservice131.0.6738.0").is_some());
        assert!(vendor_service_note("GOOGLEUPDATERINTERNALSERVICE1").is_some());
        assert!(vendor_service_note("GIGABYTEUPDATESERVICE").is_some());
        assert!(vendor_service_note("gupdate").is_some());
        assert!(vendor_service_note("gupdatex").is_none());
        assert!(vendor_service_note("brave2").is_none());
        assert!(vendor_service_note("Googl").is_none());
        assert!(vendor_service_note("G\u{e9}\u{e9}gleUpdaterService").is_none());
        assert!(vendor_service_note("GoogleUpdaterSer\u{e9}vice1").is_none());
        assert!(vendor_service_note("\u{e9}").is_none());
    }
}
