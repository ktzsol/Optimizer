//! Suspicion scoring. Pure functions over [`ProcessFacts`]; no OS access.
//!
//! The score is a heuristic triage aid, never a malware verdict. Signals that merely
//! mean "we don't know" (unreadable path, pending signature) carry zero weight.

use core_types::{Reason, Risk, SignatureInfo, SignatureStatus};

pub const MEDIUM_THRESHOLD: i32 = core_types::MEDIUM_RISK_SCORE as i32;
pub const HIGH_THRESHOLD: i32 = core_types::HIGH_RISK_SCORE as i32;

const W_UNSIGNED: i32 = 25;
const W_INVALID: i32 = 50;
const W_USER_WRITABLE: i32 = 25;
const W_MASQUERADE: i32 = 60;
const W_BAD_PARENT: i32 = 40;
const W_SUSTAINED_CPU: i32 = 10;
const W_PERSISTENCE_UNVERIFIED: i32 = 10;
const W_MICROSOFT_SYSTEM: i32 = -30;
const W_VALID_SIGNATURE: i32 = -10;

const SUSTAINED_CPU_PERCENT: f32 = 80.0;

/// Publisher that appears on catalog-signed third-party drivers; not a Microsoft component.
const HWCOMPAT_PUBLISHER: &str = "microsoft windows hardware compatibility publisher";

/// Windows binaries that malware commonly impersonates: expected directories (relative to
/// `%SystemRoot%`, `""` meaning the root itself) and the expected parent, if stable.
struct SystemBinary {
    name: &'static str,
    dirs: &'static [&'static str],
    parent: Option<&'static str>,
}

const SYSTEM_BINARIES: &[SystemBinary] = &[
    SystemBinary { name: "svchost.exe", dirs: &["system32", "syswow64"], parent: Some("services.exe") },
    SystemBinary { name: "services.exe", dirs: &["system32"], parent: Some("wininit.exe") },
    SystemBinary { name: "lsass.exe", dirs: &["system32"], parent: Some("wininit.exe") },
    SystemBinary { name: "csrss.exe", dirs: &["system32"], parent: None },
    SystemBinary { name: "smss.exe", dirs: &["system32"], parent: None },
    SystemBinary { name: "wininit.exe", dirs: &["system32"], parent: None },
    SystemBinary { name: "winlogon.exe", dirs: &["system32"], parent: None },
    SystemBinary { name: "explorer.exe", dirs: &["", "syswow64"], parent: None },
    SystemBinary { name: "taskhostw.exe", dirs: &["system32"], parent: Some("svchost.exe") },
    SystemBinary { name: "runtimebroker.exe", dirs: &["system32"], parent: Some("svchost.exe") },
    SystemBinary { name: "dllhost.exe", dirs: &["system32", "syswow64"], parent: None },
    SystemBinary { name: "spoolsv.exe", dirs: &["system32"], parent: None },
    SystemBinary { name: "conhost.exe", dirs: &["system32"], parent: None },
    SystemBinary { name: "sihost.exe", dirs: &["system32"], parent: None },
    SystemBinary { name: "fontdrvhost.exe", dirs: &["system32"], parent: None },
];

/// Kernel/pseudo processes with no backing exe file; never scored.
const PSEUDO_PROCESSES: &[&str] = &[
    "system",
    "system idle process",
    "registry",
    "memory compression",
    "secure system",
    "vmmem",
];

/// Path fragments (normalized, lowercase) that ordinary users and malware can write to.
const USER_WRITABLE_FRAGMENTS: &[&str] = &[
    "\\appdata\\",
    "\\windows\\temp\\",
    "\\temp\\",
    "\\downloads\\",
    "\\users\\public\\",
    "\\programdata\\",
    "\\$recycle.bin\\",
];

const W_WINLOGON_TAMPERED: i32 = 70;
/// Rarely legitimate persistence routes (IFEO debugger, AppInit DLLs, WMI subscriptions, logon
/// scripts). Equal to the medium threshold so such an entry is never rated Low, even when it
/// points at a validly signed binary.
const W_PERSISTENCE_HOOK: i32 = 30;
const W_SCRIPT_HOST: i32 = 10;
const W_UNSIGNED_SCRIPT: i32 = 10;
const SCRIPT_EXTENSIONS: &[&str] = &[
    ".vbs", ".vbe", ".js", ".jse", ".wsf", ".wsh", ".bat", ".cmd", ".ps1", ".hta", ".py",
];
const W_SCRIPT_FLAG: i32 = 20;
const MAX_SCRIPT_FLAG_WEIGHT: i32 = 40;

/// Inputs for scoring an auto-start entry rather than a running process.
#[derive(Debug, Clone)]
pub struct StartupFacts {
    /// The file that was signature-checked: the script/DLL a host runs, else the executable.
    pub scored_path: Option<String>,
    /// `scored_path` is a script or DLL run by a host, not the launched executable.
    pub has_target: bool,
    /// Launcher such as `wscript.exe` or `rundll32.exe`, when the entry goes through one.
    pub host_name: Option<String>,
    /// Suspicious command-line features, e.g. "encoded PowerShell command".
    pub script_flags: Vec<String>,
    pub signature: SignatureInfo,
    pub file_missing: bool,
    /// Set when a Winlogon value deviates from the Windows default; describes how.
    pub winlogon_deviation: Option<String>,
    /// Set when the entry starts through a rarely legitimate route (e.g. "image hijack").
    pub hook_kind: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StartupVerdict {
    pub score: u8,
    pub risk: Risk,
    pub reasons: Vec<Reason>,
    /// Verified first-party Microsoft binary under %SystemRoot%, launched directly.
    pub is_windows_component: bool,
}

fn signature_reason(status: SignatureStatus) -> Option<Reason> {
    match status {
        SignatureStatus::Unsigned => Some(reason("unsigned", "Executable has no digital signature", W_UNSIGNED)),
        SignatureStatus::Invalid => {
            Some(reason("invalidSignature", "Digital signature failed verification", W_INVALID))
        }
        SignatureStatus::Pending => Some(reason("signaturePending", "Signature check still running", 0)),
        SignatureStatus::Unknown => Some(reason("signatureUnknown", "Signature could not be checked", 0)),
        SignatureStatus::Signed | SignatureStatus::Packaged => None,
    }
}

fn is_microsoft_component(ctx: &ScoringContext, signature: &SignatureInfo, normalized_path: Option<&str>) -> bool {
    let publisher = signature.publisher.as_deref().unwrap_or("");
    signature.status == SignatureStatus::Signed
        && signature.microsoft_rooted
        && !publisher.to_lowercase().contains(HWCOMPAT_PUBLISHER)
        && normalized_path.is_some_and(|p| {
            // Under %SystemRoot% but not its writable corners (e.g. Windows\Temp).
            p.starts_with(&format!("{}\\", ctx.system_root)) && !is_user_writable(p)
        })
}

/// Scores an auto-start entry. Like [`score`], a heuristic hint rather than a verdict.
///
/// Hosts such as `wscript.exe` are Microsoft-signed, so an entry that goes through one is
/// judged by its target and never receives the Microsoft-component bonus.
pub fn score_startup(ctx: &ScoringContext, facts: &StartupFacts) -> StartupVerdict {
    let mut reasons = Vec::new();
    let status = facts.signature.status;
    let validly_identified = matches!(status, SignatureStatus::Signed | SignatureStatus::Packaged);

    if let Some(deviation) = &facts.winlogon_deviation {
        reasons.push(reason("winlogonTampered", format!("Winlogon differs from the Windows default: {deviation}"), W_WINLOGON_TAMPERED));
    }
    if let Some(kind) = &facts.hook_kind {
        reasons.push(reason("persistenceHook", format!("Starts through a rarely legitimate route: {kind}"), W_PERSISTENCE_HOOK));
    }

    let normalized_path = facts.scored_path.as_deref().map(normalize_path);
    let script_target = normalized_path.as_deref().is_some_and(is_script_path);
    if status == SignatureStatus::Unsigned && script_target {
        // Scripts are almost never Authenticode-signed; "unsigned" says little about them.
        reasons.push(reason("unsignedScript", "Script file (scripts are rarely signed)", W_UNSIGNED_SCRIPT));
    } else {
        reasons.extend(signature_reason(status));
    }

    match normalized_path.as_deref() {
        None => reasons.push(reason("pathUnknown", "Could not determine which file this entry runs", 0)),
        Some(path) => {
            if facts.file_missing {
                reasons.push(reason("dangling", "The file this entry points to no longer exists", 0));
            }
            if !validly_identified && is_user_writable(path) {
                reasons.push(reason(
                    "userWritableLocation",
                    "Runs from a user-writable folder (AppData, Temp, Downloads)",
                    W_USER_WRITABLE,
                ));
            }
        }
    }

    if let Some(host) = &facts.host_name {
        reasons.push(reason("scriptHost", format!("Launched through {host}"), W_SCRIPT_HOST));
    }
    let flag_weight = (facts.script_flags.len() as i32 * W_SCRIPT_FLAG).min(MAX_SCRIPT_FLAG_WEIGHT);
    for (i, flag) in facts.script_flags.iter().enumerate() {
        // Spread the capped weight across the first flags so the sum matches the cap.
        let weight = if (i as i32 + 1) * W_SCRIPT_FLAG <= flag_weight { W_SCRIPT_FLAG } else { 0 };
        reasons.push(reason("suspiciousArguments", format!("Suspicious command line: {flag}"), weight));
    }

    // Only a plain, unflagged, undeviating launch of a Microsoft binary counts as a component;
    // that status hides the entry by default, so anything odd about it must disqualify it.
    let direct = facts.host_name.is_none()
        && !facts.has_target
        && facts.script_flags.is_empty()
        && facts.winlogon_deviation.is_none()
        && facts.hook_kind.is_none();
    let windows_component = direct && is_microsoft_component(ctx, &facts.signature, normalized_path.as_deref());
    if windows_component {
        reasons.push(reason("microsoftSystem", "Microsoft-signed Windows component", W_MICROSOFT_SYSTEM));
    } else if status == SignatureStatus::Signed && facts.hook_kind.is_none() {
        // A hook to a signed file is still a hook: the signature doesn't make the route trustworthy.
        reasons.push(reason("validSignature", "Valid digital signature", W_VALID_SIGNATURE));
    }

    let mut total: i32 = reasons.iter().map(|r| r.weight).sum::<i32>().clamp(0, 100);
    if status == SignatureStatus::Pending {
        total = total.min(HIGH_THRESHOLD - 1);
    }

    StartupVerdict {
        score: u8::try_from(total).unwrap_or(100),
        risk: risk_for(total),
        reasons,
        is_windows_component: windows_component,
    }
}

#[derive(Debug, Clone)]
pub struct ParentFacts {
    pub name: String,
    pub start_time: u64,
}

#[derive(Debug, Clone)]
pub struct ProcessFacts {
    pub pid: u32,
    pub name: String,
    pub exe_path: Option<String>,
    pub start_time: u64,
    /// `None` when the parent has exited or can't be resolved.
    pub parent: Option<ParentFacts>,
    pub signature: SignatureInfo,
    pub cpu_avg_percent: f32,
    /// Process (or its binary) is registered to start automatically. Always false until M2.
    pub has_persistence: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Verdict {
    pub score: u8,
    pub risk: Risk,
    pub reasons: Vec<Reason>,
}

/// Machine-specific inputs to scoring.
#[derive(Debug, Clone)]
pub struct ScoringContext {
    system_root: String,
}

impl ScoringContext {
    /// `system_root` is typically `C:\Windows` (from `%SystemRoot%`).
    pub fn new(system_root: &str) -> Self {
        Self { system_root: normalize_path(system_root) }
    }
}

/// Lowercase, forward slashes to backslashes, `\\?\` prefix and trailing separators removed.
fn normalize_path(path: &str) -> String {
    let p = path.replace('/', "\\");
    let p = p.strip_prefix("\\\\?\\").unwrap_or(&p);
    p.trim_end_matches('\\').to_lowercase()
}

fn parent_dir(normalized: &str) -> &str {
    normalized.rsplit_once('\\').map_or("", |(dir, _)| dir)
}

fn is_script_path(normalized: &str) -> bool {
    SCRIPT_EXTENSIONS.iter().any(|ext| normalized.ends_with(ext))
}

fn is_user_writable(normalized: &str) -> bool {
    USER_WRITABLE_FRAGMENTS.iter().any(|f| normalized.contains(f))
}

fn reason(code: &str, text: impl Into<String>, weight: i32) -> Reason {
    Reason { code: code.to_owned(), text: text.into(), weight }
}

fn risk_for(score: i32) -> Risk {
    Risk::from_score(score.clamp(0, 100) as u8)
}

pub fn is_pseudo_process(pid: u32, name: &str) -> bool {
    pid == 0 || pid == 4 || PSEUDO_PROCESSES.contains(&name.to_lowercase().as_str())
}

pub fn score(ctx: &ScoringContext, facts: &ProcessFacts) -> Verdict {
    if is_pseudo_process(facts.pid, &facts.name) {
        return Verdict { score: 0, risk: Risk::Low, reasons: Vec::new() };
    }

    let mut reasons = Vec::new();
    let status = facts.signature.status;
    let validly_identified = matches!(status, SignatureStatus::Signed | SignatureStatus::Packaged);

    reasons.extend(signature_reason(status));

    let normalized_path = facts.exe_path.as_deref().map(normalize_path);
    let mut masquerading = false;

    match normalized_path.as_deref() {
        None => reasons.push(reason(
            "pathUnknown",
            "Executable path unreadable (run elevated for full detail)",
            0,
        )),
        Some(path) => {
            if !validly_identified && is_user_writable(path) {
                reasons.push(reason(
                    "userWritableLocation",
                    "Runs from a user-writable folder (AppData, Temp, Downloads)",
                    W_USER_WRITABLE,
                ));
            }

            let lower_name = facts.name.to_lowercase();
            if let Some(entry) = SYSTEM_BINARIES.iter().find(|b| b.name == lower_name) {
                let dir = parent_dir(path);
                let in_expected_dir = entry.dirs.iter().any(|rel| {
                    if rel.is_empty() {
                        dir == ctx.system_root
                    } else {
                        dir == format!("{}\\{rel}", ctx.system_root)
                    }
                });
                if !in_expected_dir {
                    masquerading = true;
                    reasons.push(reason(
                        "masquerade",
                        format!("Named like Windows' {} but not located in its normal folder", entry.name),
                        W_MASQUERADE,
                    ));
                }

                if let (Some(expected), Some(parent)) = (entry.parent, facts.parent.as_ref()) {
                    // A parent that started after the child means its PID was reused.
                    let parent_trustworthy = parent.start_time <= facts.start_time;
                    if parent_trustworthy && !parent.name.eq_ignore_ascii_case(expected) {
                        reasons.push(reason(
                            "unexpectedParent",
                            format!("Started by {} instead of the usual {expected}", parent.name),
                            W_BAD_PARENT,
                        ));
                    }
                }
            }
        }
    }

    if facts.cpu_avg_percent > SUSTAINED_CPU_PERCENT {
        reasons.push(reason(
            "sustainedCpu",
            format!("Sustained CPU use ({:.0}%)", facts.cpu_avg_percent),
            W_SUSTAINED_CPU,
        ));
    }

    if facts.has_persistence && !validly_identified {
        reasons.push(reason(
            "persistenceUnverified",
            "Registered to start automatically without a valid signature",
            W_PERSISTENCE_UNVERIFIED,
        ));
    }

    if status == SignatureStatus::Signed && !masquerading {
        if is_microsoft_component(ctx, &facts.signature, normalized_path.as_deref()) {
            reasons.push(reason("microsoftSystem", "Microsoft-signed Windows component", W_MICROSOFT_SYSTEM));
        } else {
            reasons.push(reason("validSignature", "Valid digital signature", W_VALID_SIGNATURE));
        }
    }

    let mut total: i32 = reasons.iter().map(|r| r.weight).sum::<i32>().clamp(0, 100);
    // Never reach High while the signature is still unknown; it would flash on every launch.
    if status == SignatureStatus::Pending {
        total = total.min(HIGH_THRESHOLD - 1);
    }

    Verdict {
        score: u8::try_from(total).unwrap_or(100),
        risk: risk_for(total),
        reasons,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ctx() -> ScoringContext {
        ScoringContext::new("C:\\Windows")
    }

    fn signed(publisher: &str, microsoft_rooted: bool) -> SignatureInfo {
        SignatureInfo {
            status: SignatureStatus::Signed,
            publisher: Some(publisher.to_owned()),
            catalog_signed: false,
            microsoft_rooted,
        }
    }

    fn facts(name: &str, path: Option<&str>, signature: SignatureInfo) -> ProcessFacts {
        ProcessFacts {
            pid: 1234,
            name: name.to_owned(),
            exe_path: path.map(str::to_owned),
            start_time: 1_000,
            parent: None,
            signature,
            cpu_avg_percent: 1.0,
            has_persistence: false,
        }
    }

    fn parent(name: &str, start_time: u64) -> Option<ParentFacts> {
        Some(ParentFacts { name: name.to_owned(), start_time })
    }

    fn has(v: &Verdict, code: &str) -> bool {
        v.reasons.iter().any(|r| r.code == code)
    }

    #[test]
    fn genuine_svchost_is_low() {
        let mut f = facts("svchost.exe", Some("C:\\Windows\\System32\\svchost.exe"), signed("Microsoft Windows", true));
        f.parent = parent("services.exe", 500);
        let v = score(&ctx(), &f);
        assert_eq!(v.risk, Risk::Low);
        assert_eq!(v.score, 0);
        assert!(has(&v, "microsoftSystem"));
    }

    #[test]
    fn explorer_in_windows_root_is_not_a_masquerade() {
        let f = facts("explorer.exe", Some("C:\\Windows\\explorer.exe"), signed("Microsoft Windows", true));
        let v = score(&ctx(), &f);
        assert!(!has(&v, "masquerade"));
        assert_eq!(v.risk, Risk::Low);
    }

    #[test]
    fn extended_length_and_forward_slash_paths_normalize() {
        let f = facts("svchost.exe", Some("\\\\?\\C:/WINDOWS/system32/SVCHOST.EXE"), signed("Microsoft Windows", true));
        assert!(!has(&score(&ctx(), &f), "masquerade"));
    }

    #[test]
    fn unsigned_svchost_in_temp_is_high() {
        let f = facts(
            "svchost.exe",
            Some("C:\\Users\\bob\\AppData\\Local\\Temp\\svchost.exe"),
            SignatureInfo::with_status(SignatureStatus::Unsigned),
        );
        let v = score(&ctx(), &f);
        assert_eq!(v.risk, Risk::High);
        assert!(has(&v, "masquerade") && has(&v, "unsigned") && has(&v, "userWritableLocation"));
    }

    #[test]
    fn signed_copy_of_microsoft_binary_named_svchost_in_temp_is_still_high() {
        // A copy of cmd.exe in %TEMP% verifies as Valid through the catalog.
        let f = facts(
            "svchost.exe",
            Some("C:\\Users\\bob\\AppData\\Local\\Temp\\svchost.exe"),
            signed("Microsoft Windows", true),
        );
        let v = score(&ctx(), &f);
        assert_eq!(v.risk, Risk::High);
        assert!(!has(&v, "microsoftSystem"));
    }

    #[test]
    fn pending_signature_never_reaches_high() {
        let f = facts(
            "svchost.exe",
            Some("C:\\Temp\\svchost.exe"),
            SignatureInfo::with_status(SignatureStatus::Pending),
        );
        let v = score(&ctx(), &f);
        assert_eq!(v.risk, Risk::Medium);
        assert!(has(&v, "masquerade") && has(&v, "signaturePending"));
    }

    #[test]
    fn wrong_parent_for_svchost_is_flagged() {
        let mut f = facts("svchost.exe", Some("C:\\Windows\\System32\\svchost.exe"), signed("Microsoft Windows", true));
        f.parent = parent("cmd.exe", 500);
        assert!(has(&score(&ctx(), &f), "unexpectedParent"));
    }

    #[test]
    fn parent_that_started_after_child_is_treated_as_pid_reuse() {
        let mut f = facts("svchost.exe", Some("C:\\Windows\\System32\\svchost.exe"), signed("Microsoft Windows", true));
        f.parent = parent("cmd.exe", 2_000);
        assert!(!has(&score(&ctx(), &f), "unexpectedParent"));
    }

    #[test]
    fn missing_parent_is_not_suspicious() {
        let f = facts("taskhostw.exe", Some("C:\\Windows\\System32\\taskhostw.exe"), signed("Microsoft Windows", true));
        assert!(!has(&score(&ctx(), &f), "unexpectedParent"));
    }

    #[test]
    fn signed_third_party_in_program_files_is_low() {
        let f = facts("app.exe", Some("C:\\Program Files\\App\\app.exe"), signed("Contoso Ltd", false));
        let v = score(&ctx(), &f);
        assert_eq!(v.risk, Risk::Low);
        assert!(has(&v, "validSignature"));
    }

    #[test]
    fn signed_app_in_local_appdata_is_low() {
        let f = facts(
            "Code.exe",
            Some("C:\\Users\\bob\\AppData\\Local\\Programs\\Microsoft VS Code\\Code.exe"),
            signed("Microsoft Corporation", true),
        );
        let v = score(&ctx(), &f);
        assert_eq!(v.risk, Risk::Low);
        assert!(!has(&v, "userWritableLocation"));
    }

    #[test]
    fn unsigned_app_in_program_files_is_at_most_medium() {
        let f = facts(
            "tool.exe",
            Some("C:\\Program Files\\Tool\\tool.exe"),
            SignatureInfo::with_status(SignatureStatus::Unsigned),
        );
        let v = score(&ctx(), &f);
        assert!(v.risk <= Risk::Medium);
    }

    #[test]
    fn unsigned_app_in_appdata_is_medium() {
        let f = facts(
            "thing.exe",
            Some("C:\\Users\\bob\\AppData\\Roaming\\thing\\thing.exe"),
            SignatureInfo::with_status(SignatureStatus::Unsigned),
        );
        assert_eq!(score(&ctx(), &f).risk, Risk::Medium);
    }

    #[test]
    fn unreadable_path_adds_no_penalty() {
        let f = facts("mystery.exe", None, SignatureInfo::with_status(SignatureStatus::Unknown));
        let v = score(&ctx(), &f);
        assert_eq!(v.score, 0);
        assert!(has(&v, "pathUnknown"));
    }

    #[test]
    fn packaged_store_app_is_not_penalised() {
        let f = facts(
            "Notepad.exe",
            Some("C:\\Program Files\\WindowsApps\\Microsoft.WindowsNotepad_11.0_x64__8wekyb3d8bbwe\\Notepad\\Notepad.exe"),
            SignatureInfo::with_status(SignatureStatus::Packaged),
        );
        let v = score(&ctx(), &f);
        assert_eq!(v.score, 0);
        assert_eq!(v.risk, Risk::Low);
    }

    #[test]
    fn hardware_compatibility_publisher_is_not_a_microsoft_component() {
        let f = facts(
            "vendor.exe",
            Some("C:\\Windows\\System32\\vendor.exe"),
            signed("Microsoft Windows Hardware Compatibility Publisher", true),
        );
        let v = score(&ctx(), &f);
        assert!(!has(&v, "microsoftSystem"));
        assert!(has(&v, "validSignature"));
    }

    #[test]
    fn microsoft_signed_binary_in_windows_temp_gets_no_system_bonus() {
        let f = facts("helper.exe", Some("C:\\Windows\\Temp\\helper.exe"), signed("Microsoft Windows", true));
        let v = score(&ctx(), &f);
        assert!(!has(&v, "microsoftSystem"));
        assert!(has(&v, "validSignature"));
    }

    fn startup_facts(path: Option<&str>, signature: SignatureInfo) -> StartupFacts {
        StartupFacts {
            scored_path: path.map(str::to_owned),
            has_target: false,
            host_name: None,
            script_flags: Vec::new(),
            signature,
            file_missing: false,
            winlogon_deviation: None,
            hook_kind: None,
        }
    }

    #[test]
    fn startup_signed_vendor_app_is_low() {
        let f = startup_facts(Some("C:\\Program Files\\SteelSeries\\GG\\gg.exe"), signed("SteelSeries ApS", false));
        let v = score_startup(&ctx(), &f);
        assert_eq!(v.risk, Risk::Low);
        assert!(!v.is_windows_component);
    }

    #[test]
    fn startup_microsoft_component_is_flagged_as_windows_component() {
        let f = startup_facts(Some("C:\\Windows\\System32\\SecurityHealthSystray.exe"), signed("Microsoft Windows", true));
        let v = score_startup(&ctx(), &f);
        assert!(v.is_windows_component);
        assert_eq!(v.risk, Risk::Low);
    }

    #[test]
    fn startup_unsigned_in_appdata_is_medium() {
        let f = startup_facts(
            Some("C:\\Users\\bob\\AppData\\Local\\thing\\thing.exe"),
            SignatureInfo::with_status(SignatureStatus::Unsigned),
        );
        assert_eq!(score_startup(&ctx(), &f).risk, Risk::Medium);
    }

    #[test]
    fn script_host_never_earns_the_microsoft_bonus() {
        // wscript.exe is Microsoft-signed in System32; the unsigned script it runs is what matters.
        let mut f = startup_facts(
            Some("C:\\Users\\bob\\AppData\\Roaming\\x\\run.vbs"),
            SignatureInfo::with_status(SignatureStatus::Unsigned),
        );
        f.has_target = true;
        f.host_name = Some("wscript.exe".to_owned());
        let v = score_startup(&ctx(), &f);
        assert!(!v.is_windows_component);
        assert!(has_code(&v.reasons, "scriptHost"));
        assert_eq!(v.risk, Risk::Medium);
    }

    #[test]
    fn signed_host_with_target_is_not_a_windows_component() {
        let mut f = startup_facts(Some("C:\\Windows\\System32\\rundll32.exe"), signed("Microsoft Windows", true));
        f.host_name = Some("rundll32.exe".to_owned());
        let v = score_startup(&ctx(), &f);
        assert!(!v.is_windows_component, "host-launched entries are never auto-hidden");
    }

    #[test]
    fn suspicious_powershell_flags_stack_but_cap() {
        let mut f = startup_facts(Some("C:\\Windows\\System32\\WindowsPowerShell\\v1.0\\powershell.exe"), signed("Microsoft Windows", true));
        f.host_name = Some("powershell.exe".to_owned());
        f.script_flags = vec!["encoded command".into(), "hidden window".into(), "execution policy bypass".into()];
        let v = score_startup(&ctx(), &f);
        let flag_total: i32 =
            v.reasons.iter().filter(|r| r.code == "suspiciousArguments").map(|r| r.weight).sum();
        assert_eq!(flag_total, 40);
        assert!(v.risk >= Risk::Medium);
    }

    #[test]
    fn winlogon_deviation_to_a_microsoft_binary_is_never_a_windows_component() {
        let mut f = startup_facts(Some("C:\\Windows\\System32\\cmd.exe"), signed("Microsoft Windows", true));
        f.winlogon_deviation = Some("Userinit contains \"cmd.exe\"".to_owned());
        let v = score_startup(&ctx(), &f);
        assert!(!v.is_windows_component, "a flagged entry must not be hidden");
        assert!(v.risk >= Risk::Medium);
    }

    #[test]
    fn ifeo_hook_to_a_signed_system_binary_is_not_a_windows_component_and_not_low() {
        let mut f = startup_facts(Some("C:\\Windows\\System32\\cmd.exe"), signed("Microsoft Windows", true));
        f.hook_kind = Some("image hijack".to_owned());
        let v = score_startup(&ctx(), &f);
        assert!(!v.is_windows_component);
        assert!(has_code(&v.reasons, "persistenceHook"));
        assert!(v.risk > Risk::Low, "{v:?}");
    }

    #[test]
    fn microsoft_binary_with_suspicious_arguments_is_not_a_windows_component() {
        let mut f = startup_facts(Some("C:\\Windows\\System32\\msiexec.exe"), signed("Microsoft Windows", true));
        f.script_flags = vec!["downloads or runs remote content".into()];
        assert!(!score_startup(&ctx(), &f).is_windows_component);
    }

    #[test]
    fn tampered_winlogon_is_high() {
        let mut f = startup_facts(Some("C:\\Users\\bob\\AppData\\evil.exe"), SignatureInfo::with_status(SignatureStatus::Unsigned));
        f.winlogon_deviation = Some("Shell is not explorer.exe".to_owned());
        assert_eq!(score_startup(&ctx(), &f).risk, Risk::High);
    }

    #[test]
    fn dangling_entry_is_noted_without_penalty() {
        let mut f = startup_facts(Some("C:\\Program Files\\Gone\\gone.exe"), SignatureInfo::with_status(SignatureStatus::Unknown));
        f.file_missing = true;
        let v = score_startup(&ctx(), &f);
        assert!(has_code(&v.reasons, "dangling"));
        assert_eq!(v.score, 0);
    }

    #[test]
    fn startup_pending_signature_is_capped_below_high() {
        let mut f = startup_facts(Some("C:\\Users\\bob\\AppData\\x.exe"), SignatureInfo::with_status(SignatureStatus::Pending));
        f.winlogon_deviation = Some("x".into());
        assert_eq!(score_startup(&ctx(), &f).risk, Risk::Medium);
    }

    fn has_code(reasons: &[Reason], code: &str) -> bool {
        reasons.iter().any(|r| r.code == code)
    }

    #[test]
    fn sustained_cpu_adds_weight() {
        let mut f = facts("app.exe", Some("C:\\Program Files\\App\\app.exe"), signed("Contoso Ltd", false));
        f.cpu_avg_percent = 95.0;
        assert!(has(&score(&ctx(), &f), "sustainedCpu"));
    }

    #[test]
    fn pseudo_processes_are_never_scored() {
        let f = ProcessFacts {
            pid: 4,
            name: "System".to_owned(),
            exe_path: None,
            start_time: 0,
            parent: None,
            signature: SignatureInfo::with_status(SignatureStatus::Unknown),
            cpu_avg_percent: 99.0,
            has_persistence: false,
        };
        let v = score(&ctx(), &f);
        assert_eq!((v.score, v.risk), (0, Risk::Low));
        assert!(v.reasons.is_empty());
    }

    #[test]
    fn score_is_clamped_to_100() {
        let mut f = facts(
            "svchost.exe",
            Some("C:\\Users\\bob\\AppData\\Local\\Temp\\svchost.exe"),
            SignatureInfo::with_status(SignatureStatus::Invalid),
        );
        f.parent = parent("cmd.exe", 1);
        f.cpu_avg_percent = 99.0;
        f.has_persistence = true;
        assert_eq!(score(&ctx(), &f).score, 100);
    }
}
