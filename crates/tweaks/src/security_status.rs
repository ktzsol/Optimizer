//! Read-only live state of the Windows protection features described in the security guide.
//!
//! Readers gather raw facts (registry, WMI, NT information classes, the service database) into
//! plain values and pure `eval_*` functions decide. Nothing here writes, sets, starts or stops
//! anything, and every failure degrades to `Unknown`. The Security page's switches are ordinary
//! tweaks in `catalog/security.rs` and go through the tweak engine, not through this module.

use std::time::{Duration, Instant};

use core_types::{HardwareFix, HardwareFixLevel, ProtectionState, SecurityStatus};
use startup::com::ComGuard;

use crate::model::{Hive, RegCurrent, ServiceCurrent, StartType};
use crate::wmi::Wmi;

use ProtectionState::{Off, On, Unknown};

type Verdict = (ProtectionState, Option<String>);
type Reg = Result<RegCurrent, String>;

const WMI_BUDGET: Duration = Duration::from_secs(5);

fn v(state: ProtectionState, detail: Option<&str>) -> Verdict {
    (state, detail.map(str::to_owned))
}

fn reg(hive: Hive, path: &str, name: &str) -> Reg {
    crate::reg::read(hive, path, name)
}

// ---------------------------------------------------------------- raw WMI facts

#[derive(Debug, Clone, PartialEq, Eq, Default)]
struct MpStatus {
    mode: Option<String>,
    realtime: Option<bool>,
    av_enabled: Option<bool>,
    tamper: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
struct MpPrefs {
    maps: Option<u32>,
    submit: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
struct DeviceGuard {
    vbs_status: Option<u32>,
    running: Vec<u32>,
    available: Vec<u32>,
}

struct Wmis {
    mp: Option<MpStatus>,
    prefs: Option<MpPrefs>,
    products: Vec<(String, u32)>,
    dg: Option<DeviceGuard>,
}

fn read_wmi() -> Wmis {
    let mut out = Wmis { mp: None, prefs: None, products: Vec::new(), dg: None };
    // Declared first so it outlives every COM object below.
    let Ok(_com) = ComGuard::new() else { return out };
    let deadline = Instant::now() + WMI_BUDGET;

    if let Ok(w) = Wmi::connect(r"ROOT\Microsoft\Windows\Defender") {
        let q = "SELECT AMRunningMode, RealTimeProtectionEnabled, AntivirusEnabled, IsTamperProtected FROM MSFT_MpComputerStatus";
        let props = ["AMRunningMode", "RealTimeProtectionEnabled", "AntivirusEnabled", "IsTamperProtected"];
        if let Ok(rows) = w.query(q, &props, deadline)
            && let Some(row) = rows.into_iter().next()
        {
            let mut it = row.into_iter();
            out.mp = Some(MpStatus {
                mode: it.next().and_then(|x| x.string()),
                realtime: it.next().and_then(|x| x.bool()),
                av_enabled: it.next().and_then(|x| x.bool()),
                tamper: it.next().and_then(|x| x.bool()),
            });
        }
        let q = "SELECT MAPSReporting, SubmitSamplesConsent FROM MSFT_MpPreference";
        if let Ok(rows) = w.query(q, &["MAPSReporting", "SubmitSamplesConsent"], deadline)
            && let Some(row) = rows.into_iter().next()
        {
            let mut it = row.into_iter();
            out.prefs = Some(MpPrefs { maps: it.next().and_then(|x| x.u32()), submit: it.next().and_then(|x| x.u32()) });
        }
    }
    if let Ok(w) = Wmi::connect(r"ROOT\SecurityCenter2") {
        let q = "SELECT displayName, productState FROM AntiVirusProduct";
        if let Ok(rows) = w.query(q, &["displayName", "productState"], deadline) {
            for row in rows {
                let mut it = row.into_iter();
                let name = it.next().and_then(|x| x.string());
                let state = it.next().and_then(|x| x.u32());
                if let (Some(n), Some(s)) = (name, state) {
                    out.products.push((n, s));
                }
            }
        }
    }
    if let Ok(w) = Wmi::connect(r"ROOT\Microsoft\Windows\DeviceGuard") {
        let q = "SELECT VirtualizationBasedSecurityStatus, SecurityServicesRunning, AvailableSecurityProperties FROM Win32_DeviceGuard";
        let props = ["VirtualizationBasedSecurityStatus", "SecurityServicesRunning", "AvailableSecurityProperties"];
        if let Ok(rows) = w.query(q, &props, deadline)
            && let Some(row) = rows.into_iter().next()
        {
            let mut it = row.into_iter();
            out.dg = Some(DeviceGuard {
                vbs_status: it.next().and_then(|x| x.u32()),
                running: it.next().map(|x| x.list()).unwrap_or_default(),
                available: it.next().map(|x| x.list()).unwrap_or_default(),
            });
        }
    }
    out
}

/// Name of an active antivirus product other than Microsoft Defender, if any.
fn other_active_av(products: &[(String, u32)]) -> Option<String> {
    products
        .iter()
        .find(|(name, state)| {
            let n = name.to_ascii_lowercase();
            !n.contains("windows defender") && !n.contains("microsoft defender") && state & 0x1000 != 0
        })
        .map(|(name, _)| name.clone())
}

// ---------------------------------------------------------------- NT information classes

#[link(name = "ntdll")]
unsafe extern "system" {
    fn NtQuerySystemInformation(class: u32, info: *mut core::ffi::c_void, len: u32, ret_len: *mut u32) -> i32;
}

const STATUS_INFO_LENGTH_MISMATCH: i32 = 0xC000_0004_u32 as i32;
const CLASS_CODE_INTEGRITY: u32 = 103;
const CLASS_SECURE_BOOT: u32 = 145;
const CLASS_KERNEL_VA_SHADOW: u32 = 196;
const CLASS_DMA_GUARD_POLICY: u32 = 202;
const CLASS_SPECULATION_CONTROL: u32 = 201;

/// Queries an information class into a u32 buffer; returns (NTSTATUS, returned length).
fn nt_query(class: u32, buf: &mut [u32]) -> (i32, u32) {
    let len = u32::try_from(std::mem::size_of_val(buf)).unwrap_or(u32::MAX);
    nt_query_len(class, buf, len)
}

/// Like `nt_query` but passes `len` (at most the buffer's size) as the structure length.
fn nt_query_len(class: u32, buf: &mut [u32], len: u32) -> (i32, u32) {
    let mut ret = 0u32;
    let len = len.min(u32::try_from(std::mem::size_of_val(buf)).unwrap_or(u32::MAX));
    // SAFETY: `buf` is valid for writes of `len` bytes and 4-byte aligned, `ret` is a valid out
    // pointer; the information classes used here only read system state.
    let status = unsafe { NtQuerySystemInformation(class, buf.as_mut_ptr().cast(), len, &mut ret) };
    (status, ret)
}

/// Reads a small fixed-size byte struct (N <= 4); any failing NTSTATUS is `None`.
fn nt_query_bytes<const N: usize>(class: u32) -> Option<[u8; N]> {
    let mut buf = [0u32; 1];
    let (status, _) = nt_query_len(class, &mut buf, N as u32);
    let bytes = buf[0].to_le_bytes();
    (status >= 0).then(|| std::array::from_fn(|i| bytes[i]))
}

/// SystemSecureBootInformation: (SecureBootEnabled, SecureBootCapable).
fn secure_boot_info() -> Option<(bool, bool)> {
    nt_query_bytes::<2>(CLASS_SECURE_BOOT).map(|b| (b[0] != 0, b[1] != 0))
}

/// SystemDmaGuardPolicyInformation: KernelDmaProtectionEnabled.
fn kernel_dma_enabled() -> Option<bool> {
    nt_query_bytes::<1>(CLASS_DMA_GUARD_POLICY).map(|b| b[0] != 0)
}

/// First four bytes of an information class result, retrying once with the size the system asks for.
fn nt_query_u32(class: u32) -> Option<u32> {
    let mut one = [0u32; 1];
    let (status, ret) = nt_query(class, &mut one);
    if status >= 0 {
        return Some(one[0]);
    }
    if status != STATUS_INFO_LENGTH_MISMATCH {
        return None;
    }
    let words = (ret as usize).div_ceil(4).clamp(1, 1024);
    let mut big = vec![0u32; words];
    let (status, _) = nt_query(class, &mut big);
    (status >= 0).then(|| big[0])
}

/// `CodeIntegrityOptions` from SYSTEM_CODEINTEGRITY_INFORMATION.
fn code_integrity_options() -> Option<u32> {
    let mut buf = [8u32, 0u32]; // Length, CodeIntegrityOptions
    let (status, _) = nt_query(CLASS_CODE_INTEGRITY, &mut buf);
    (status >= 0).then_some(buf[1])
}

// ---------------------------------------------------------------- TPM and firmware tables

const TBS_E_TPM_NOT_FOUND: u32 = 0x8028_400F;

/// `Ok(tpm_version)` from the TBS device info, or `Err(TBS result code)`.
fn tpm_device_info() -> Result<u32, u32> {
    use windows::Win32::System::TpmBaseServices::{TPM_DEVICE_INFO, Tbsi_GetDeviceInfo};
    let mut info = TPM_DEVICE_INFO::default();
    // SAFETY: `info` is a valid TPM_DEVICE_INFO and the size passed is exactly its size.
    let rc = unsafe { Tbsi_GetDeviceInfo(std::mem::size_of::<TPM_DEVICE_INFO>() as u32, (&raw mut info).cast()) };
    if rc == 0 { Ok(info.tpmVersion) } else { Err(rc) }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct AcpiIommu {
    dmar: bool,
    ivrs: bool,
}

/// Which IOMMU description tables the firmware publishes (read-only table-name listing).
fn acpi_iommu() -> Option<AcpiIommu> {
    use windows::Win32::System::SystemInformation::{ACPI, EnumSystemFirmwareTables};
    // SAFETY: a size query with no buffer, then a fill into a buffer of exactly the reported size.
    unsafe {
        let size = EnumSystemFirmwareTables(ACPI, None) as usize;
        if size == 0 || size > 1 << 20 {
            return None;
        }
        let mut buf = vec![0u8; size];
        let got = EnumSystemFirmwareTables(ACPI, Some(&mut buf)) as usize;
        if got == 0 || got > size {
            return None;
        }
        let tables = &buf[..got];
        let has = |sig: &[u8; 4]| tables.as_chunks::<4>().0.iter().any(|c| c == sig);
        Some(AcpiIommu { dmar: has(b"DMAR"), ivrs: has(b"IVRS") })
    }
}

// ---------------------------------------------------------------- pure evaluators

fn eval_vbs(dg: Option<&DeviceGuard>) -> Verdict {
    let Some(dg) = dg else { return (Unknown, None) };
    match dg.vbs_status {
        None => (Unknown, None),
        Some(2) => {
            let names: Vec<&str> = dg
                .running
                .iter()
                .filter_map(|n| match n {
                    1 => Some("Credential Guard"),
                    2 => Some("memory integrity"),
                    3 => Some("System Guard"),
                    4 => Some("SMM protection"),
                    5 => Some("kernel stack protection"),
                    7 => Some("paging protection"),
                    _ => None,
                })
                .collect();
            if names.is_empty() { (On, None) } else { (On, Some(format!("Running: {}", names.join(", ")))) }
        }
        Some(1) => v(Off, Some("Turned on but not running (restart, or hardware doesn't support it)")),
        Some(0) => {
            if dg.available.contains(&1) { (Off, None) } else { v(Off, Some("Needs CPU virtualization turned on in firmware")) }
        }
        Some(_) => (Unknown, None),
    }
}

fn eval_iommu(acpi: Option<&AcpiIommu>, dg_dma_available: bool, kdma: Option<bool>) -> Verdict {
    if let Some(a) = acpi {
        if a.dmar {
            return v(On, Some("Intel VT-d"));
        }
        if a.ivrs {
            return v(On, Some("AMD-Vi"));
        }
    }
    if dg_dma_available || kdma == Some(true) {
        return (On, None);
    }
    if acpi.is_some() { v(Off, Some("Off in firmware, or not supported")) } else { (Unknown, None) }
}

fn eval_kernel_dma(kdma: Option<bool>, iommu: ProtectionState) -> Verdict {
    match kdma {
        None => (Unknown, None),
        Some(true) => (On, None),
        Some(false) if iommu == Off => v(Off, Some("Needs IOMMU turned on in firmware")),
        Some(false) => v(Off, Some("This PC's firmware doesn't support it")),
    }
}

fn eval_secure_boot(nt: Option<(bool, bool)>, registry: &Reg) -> Verdict {
    match nt {
        Some((true, _)) => (On, None),
        Some((false, true)) => v(Off, Some("Supported but turned off in firmware")),
        Some((false, false)) => v(Off, Some("Not available (legacy BIOS boot)")),
        None => match registry {
            Ok(RegCurrent::Dword(1)) => (On, None),
            Ok(RegCurrent::Dword(0)) => (Off, None),
            _ => (Unknown, None),
        },
    }
}

fn eval_tpm(r: Result<u32, u32>) -> Verdict {
    match r {
        Ok(2) => (On, None),
        Ok(1) => v(Off, Some("Only TPM 1.2")),
        Ok(_) => (Unknown, None),
        Err(TBS_E_TPM_NOT_FOUND) => v(Off, Some("No TPM found; it may be turned off in firmware")),
        Err(_) => (Unknown, None),
    }
}

fn eval_defender_realtime(mp: Option<&MpStatus>, products: &[(String, u32)]) -> Verdict {
    let other_detail = other_active_av(products).map(|n| format!("{n} is the active antivirus"));
    let Some(mp) = mp else {
        return match other_detail {
            Some(d) => (Off, Some(d)),
            None => v(Unknown, Some("Defender did not report its status")),
        };
    };
    let passive = mp.mode.as_deref().is_some_and(|m| m.to_ascii_lowercase().contains("passive"));
    if passive || mp.realtime == Some(false) || mp.av_enabled == Some(false) {
        let detail = other_detail.or_else(|| passive.then(|| "Passive mode".to_owned()));
        return (Off, detail);
    }
    if mp.realtime == Some(true) { (On, None) } else { (Unknown, None) }
}

fn eval_defender_cloud(prefs: Option<&MpPrefs>) -> Verdict {
    let Some(maps) = prefs.and_then(|p| p.maps) else { return (Unknown, None) };
    if maps == 0 {
        return (Off, None);
    }
    let detail = match prefs.and_then(|p| p.submit) {
        Some(0) => Some("Samples: asks first"),
        Some(2) => Some("Samples: never sent"),
        Some(3) => Some("Samples: all sent automatically"),
        _ => None,
    };
    v(On, detail)
}

fn eval_tamper(mp: Option<&MpStatus>) -> Verdict {
    match mp.and_then(|m| m.tamper) {
        Some(true) => (On, None),
        Some(false) => (Off, None),
        None => (Unknown, None),
    }
}

/// A policy DWORD decides when present: 0 is off, anything else on.
fn policy_verdict(r: &Reg) -> Option<Verdict> {
    match r {
        Ok(RegCurrent::Dword(0)) => Some(v(Off, Some("Set by policy"))),
        Ok(RegCurrent::Dword(_)) => Some(v(On, Some("Set by policy"))),
        _ => None,
    }
}

/// A plain DWORD setting that defaults to on when absent.
fn dword_default_on(r: &Reg) -> Verdict {
    match r {
        Ok(RegCurrent::Dword(0)) => (Off, None),
        Ok(RegCurrent::Dword(_) | RegCurrent::Absent) => (On, None),
        _ => (Unknown, None),
    }
}

fn eval_smartscreen_apps(policy: &Reg, legacy: &Reg) -> Verdict {
    if let Some(p) = policy_verdict(policy) {
        return p;
    }
    match legacy {
        Ok(RegCurrent::Sz(s)) => {
            let s = s.trim();
            if s.eq_ignore_ascii_case("off") {
                (Off, None)
            } else if ["warn", "prompt", "requireadmin"].iter().any(|k| s.eq_ignore_ascii_case(k)) {
                (On, None)
            } else {
                (Unknown, None)
            }
        }
        Ok(RegCurrent::Absent) => (On, None),
        _ => (Unknown, None),
    }
}

fn eval_smartscreen_edge(policy_hklm: &Reg, policy_hkcu: &Reg, user: &Reg) -> Verdict {
    policy_verdict(policy_hklm).or_else(|| policy_verdict(policy_hkcu)).unwrap_or_else(|| dword_default_on(user))
}

fn eval_smartscreen_store(r: &Reg) -> Verdict {
    dword_default_on(r)
}

/// Absent means the Windows default `default`; a read error or non-DWORD is `None`.
fn dword_or(r: &Reg, default: u32) -> Option<u32> {
    match r {
        Ok(RegCurrent::Dword(d)) => Some(*d),
        Ok(RegCurrent::Absent) => Some(default),
        _ => None,
    }
}

fn eval_uac(enable_lua: &Reg, consent_admin: &Reg, secure_desktop: &Reg) -> Verdict {
    match dword_or(enable_lua, 1) {
        None => return (Unknown, None),
        Some(0) => return v(Off, Some("Turned off completely")),
        Some(_) => {}
    }
    match dword_or(consent_admin, 5) {
        None => return (Unknown, None),
        Some(0) => return v(Off, Some("Never notify")),
        Some(_) => {}
    }
    if dword_or(secure_desktop, 1) == Some(0) { v(On, Some("Desktop not dimmed")) } else { (On, None) }
}

fn eval_memory_integrity(options: Option<u32>, configured: &Reg) -> Verdict {
    let Some(opts) = options else { return (Unknown, None) };
    let running = opts & 0x400 != 0;
    let cfg = match configured {
        Ok(RegCurrent::Dword(d)) => Some(*d),
        _ => None,
    };
    if running {
        if cfg == Some(0) {
            return v(On, Some("Turned off; takes effect after restart"));
        }
        return if opts & 0x800 != 0 { v(On, Some("Audit mode")) } else { (On, None) };
    }
    if cfg == Some(1) { v(Off, Some("Turned on; takes effect after restart")) } else { (Off, None) }
}

fn eval_cpu_mitigations(kva: Option<u32>, sc: Option<u32>) -> Verdict {
    if kva.is_none() && sc.is_none() {
        return (Unknown, None);
    }
    let meltdown_off = kva.is_some_and(|k| {
        let required = if k & 0x20 != 0 { k & 0x10 != 0 } else { true };
        required && k & 0x01 == 0
    });
    let spectre_off = sc.is_some_and(|s| s & 0x02 != 0 || (s & 0x01 == 0 && s & 0x04 == 0));
    let hw_missing = sc.is_some_and(|s| s & 0x04 != 0);
    let mut off = Vec::new();
    if meltdown_off {
        off.push("Meltdown protection off");
    }
    if spectre_off {
        off.push("Spectre v2 protection off");
    }
    if !off.is_empty() {
        return v(Off, Some(&off.join(", ")));
    }
    if hw_missing {
        return v(Off, Some("CPU microcode lacks Spectre v2 support"));
    }
    (On, None)
}

/// CPU vendor facts from CPUID: (is AMD, AMD Automatic IBRS supported).
#[cfg(target_arch = "x86_64")]
fn cpu_vendor_flags() -> (bool, bool) {
    use core::arch::x86_64::__cpuid;
    // CPUID is always available on x86_64 (a safe intrinsic in current Rust).
    let l0 = __cpuid(0);
    let mut vendor = [0u8; 12];
    vendor[0..4].copy_from_slice(&l0.ebx.to_le_bytes());
    vendor[4..8].copy_from_slice(&l0.edx.to_le_bytes());
    vendor[8..12].copy_from_slice(&l0.ecx.to_le_bytes());
    let amd = &vendor == b"AuthenticAMD";
    if !amd {
        return (false, false);
    }
    let max_ext = __cpuid(0x8000_0000).eax;
    let auto_ibrs = max_ext >= 0x8000_0021 && __cpuid(0x8000_0021).eax & (1 << 8) != 0;
    (true, auto_ibrs)
}

#[cfg(not(target_arch = "x86_64"))]
fn cpu_vendor_flags() -> (bool, bool) {
    (false, false)
}

/// Whether this CPU fixes Meltdown / Spectre v2 in silicon. `None` when that can't be told.
fn eval_hardware_fix(kva: Option<u32>, sc: Option<u32>, amd: bool, amd_auto_ibrs: bool) -> Option<HardwareFix> {
    let meltdown_hw = match kva {
        Some(k) if k & 0x20 != 0 => Some(k & 0x10 == 0),
        _ if amd => Some(true),
        _ => None,
    }?;
    let spectre_hw = sc.is_some_and(|s| s & 0x1_0000 != 0) || amd_auto_ibrs;
    let (level, summary) = match (meltdown_hw, spectre_hw) {
        (true, true) => (
            HardwareFixLevel::Full,
            "This CPU has hardware fixes for Meltdown and Spectre v2. Turning the Windows mitigations off gains very little speed.",
        ),
        (true, false) => (
            HardwareFixLevel::Partial,
            "This CPU is fixed in hardware against Meltdown, but still relies on Windows for Spectre v2.",
        ),
        (false, true) => (
            HardwareFixLevel::Partial,
            "This CPU has hardware protection for Spectre v2, but still needs the Windows mitigation for Meltdown.",
        ),
        (false, false) => (
            HardwareFixLevel::None,
            "This CPU has no hardware fixes. It relies on the Windows mitigations, which is where the performance cost comes from.",
        ),
    };
    Some(HardwareFix { level, summary: summary.to_owned() })
}

/// One firewall profile as read: label, policy value, local value.
struct Profile {
    label: &'static str,
    policy: Reg,
    local: Reg,
}

fn eval_firewall(service: &Result<ServiceCurrent, String>, profiles: &[Profile]) -> Verdict {
    match service {
        Ok(ServiceCurrent::NotPresent | ServiceCurrent::Start(StartType::Disabled)) => {
            return v(Off, Some("Firewall service is disabled"));
        }
        Ok(_) => {}
        Err(_) => return (Unknown, None),
    }
    let mut off = Vec::new();
    let mut by_policy = false;
    for p in profiles {
        if let Ok(RegCurrent::Dword(d)) = &p.policy {
            if *d == 0 {
                off.push(p.label);
                by_policy = true;
            }
            continue;
        }
        match &p.local {
            Ok(RegCurrent::Dword(0)) => off.push(p.label),
            Ok(RegCurrent::Dword(_) | RegCurrent::Absent) => {}
            _ => return (Unknown, None),
        }
    }
    if off.is_empty() {
        return (On, None);
    }
    let mut detail = format!("Off for: {} networks", off.join(", "));
    if by_policy {
        detail.push_str("; set by policy");
    }
    (Off, Some(detail))
}

// ---------------------------------------------------------------- public entry point

/// Current state of each guide entry, in guide order. Never fails: anything unreadable is `Unknown`.
pub fn security_status() -> Vec<SecurityStatus> {
    let wmi = read_wmi();
    let hklm = Hive::Hklm;
    let hkcu = Hive::Hkcu;

    let ss_policy = reg(hklm, r"SOFTWARE\Policies\Microsoft\Windows\System", "EnableSmartScreen");
    let ss_legacy = reg(hklm, r"SOFTWARE\Microsoft\Windows\CurrentVersion\Explorer", "SmartScreenEnabled");
    let edge_hklm = reg(hklm, r"SOFTWARE\Policies\Microsoft\Edge", "SmartScreenEnabled");
    let edge_hkcu = reg(hkcu, r"Software\Policies\Microsoft\Edge", "SmartScreenEnabled");
    let edge_user = reg(hkcu, r"Software\Microsoft\Edge\SmartScreenEnabled", "");
    let store = reg(hkcu, r"Software\Microsoft\Windows\CurrentVersion\AppHost", "EnableWebContentEvaluation");
    let uac_path = r"SOFTWARE\Microsoft\Windows\CurrentVersion\Policies\System";
    let lua = reg(hklm, uac_path, "EnableLUA");
    let cpba = reg(hklm, uac_path, "ConsentPromptBehaviorAdmin");
    let posd = reg(hklm, uac_path, "PromptOnSecureDesktop");
    let hvci = reg(
        hklm,
        r"SYSTEM\CurrentControlSet\Control\DeviceGuard\Scenarios\HypervisorEnforcedCodeIntegrity",
        "Enabled",
    );
    let profile = |label: &'static str, policy_key: &str, local_key: &str| Profile {
        label,
        policy: reg(hklm, &format!(r"SOFTWARE\Policies\Microsoft\WindowsFirewall\{policy_key}"), "EnableFirewall"),
        local: reg(
            hklm,
            &format!(r"SYSTEM\CurrentControlSet\Services\SharedAccess\Parameters\FirewallPolicy\{local_key}"),
            "EnableFirewall",
        ),
    };
    let profiles = [
        profile("domain", "DomainProfile", "DomainProfile"),
        profile("private", "PrivateProfile", "StandardProfile"),
        profile("public", "PublicProfile", "PublicProfile"),
    ];

    let acpi = acpi_iommu();
    let kdma = kernel_dma_enabled();
    let dg_dma = wmi.dg.as_ref().is_some_and(|d| d.available.contains(&3));
    let iommu = eval_iommu(acpi.as_ref(), dg_dma, kdma);
    let kernel_dma = eval_kernel_dma(kdma, iommu.0);
    let sb_reg = reg(hklm, r"SYSTEM\CurrentControlSet\Control\SecureBoot\State", "UEFISecureBootEnabled");
    let secure_boot = eval_secure_boot(secure_boot_info(), &sb_reg);

    let kva = nt_query_u32(CLASS_KERNEL_VA_SHADOW);
    let sc = nt_query_u32(CLASS_SPECULATION_CONTROL);
    let (amd, amd_auto_ibrs) = cpu_vendor_flags();
    let hardware_fix = eval_hardware_fix(kva, sc, amd, amd_auto_ibrs);

    let verdicts: [(&str, Verdict); 15] = [
        ("smartscreen_apps", eval_smartscreen_apps(&ss_policy, &ss_legacy)),
        ("smartscreen_edge", eval_smartscreen_edge(&edge_hklm, &edge_hkcu, &edge_user)),
        ("smartscreen_store", eval_smartscreen_store(&store)),
        ("uac", eval_uac(&lua, &cpba, &posd)),
        ("vbs", eval_vbs(wmi.dg.as_ref())),
        ("memory_integrity", eval_memory_integrity(code_integrity_options(), &hvci)),
        ("cpu_mitigations", eval_cpu_mitigations(kva, sc)),
        ("defender_realtime", eval_defender_realtime(wmi.mp.as_ref(), &wmi.products)),
        ("defender_cloud", eval_defender_cloud(wmi.prefs.as_ref())),
        ("tamper_protection", eval_tamper(wmi.mp.as_ref())),
        ("firewall", eval_firewall(&crate::svc::read("mpssvc"), &profiles)),
        ("kernel_dma", kernel_dma),
        ("iommu", iommu),
        ("secure_boot", secure_boot),
        ("tpm", eval_tpm(tpm_device_info())),
    ];
    verdicts
        .into_iter()
        .map(|(id, (state, detail))| SecurityStatus {
            id: id.to_owned(),
            state,
            detail,
            hardware_fix: if id == "cpu_mitigations" { hardware_fix.clone() } else { None },
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hw_level(kva: Option<u32>, sc: Option<u32>, amd: bool, ibrs: bool) -> Option<HardwareFixLevel> {
        eval_hardware_fix(kva, sc, amd, ibrs).map(|h| h.level)
    }

    #[test]
    fn hardware_fix_branches() {
        use HardwareFixLevel::{Full, None as NoFix, Partial};
        assert_eq!(hw_level(Some(0x20), Some(0x1_0000), false, false), Some(Full));
        assert_eq!(hw_level(None, Some(0), true, true), Some(Full));
        assert_eq!(hw_level(Some(0x20), Some(0), false, false), Some(Partial));
        assert_eq!(hw_level(Some(0x30), Some(0x1_0000), false, false), Some(Partial));
        assert_eq!(hw_level(Some(0x31), Some(0x01), false, false), Some(NoFix));
        assert_eq!(hw_level(None, Some(0x01), false, false), None);
        assert_eq!(hw_level(Some(0x01), Some(0x01), false, false), None);
    }

    fn dw(n: u32) -> Reg {
        Ok(RegCurrent::Dword(n))
    }
    fn absent() -> Reg {
        Ok(RegCurrent::Absent)
    }
    fn sz(s: &str) -> Reg {
        Ok(RegCurrent::Sz(s.to_owned()))
    }
    fn err() -> Reg {
        Err("denied".to_owned())
    }
    fn raw() -> Reg {
        Ok(RegCurrent::Raw { vtype: 3, bytes: vec![1] })
    }
    fn s(state: ProtectionState, d: Option<&str>) -> Verdict {
        (state, d.map(str::to_owned))
    }
    fn mp(mode: &str, rt: Option<bool>, av: Option<bool>) -> MpStatus {
        MpStatus { mode: Some(mode.to_owned()), realtime: rt, av_enabled: av, tamper: None }
    }

    #[test]
    fn realtime_rules() {
        let none: Vec<(String, u32)> = vec![];
        let other = vec![("Windows Defender".to_owned(), 0x1000), ("Contoso AV".to_owned(), 0x1000)];
        let inactive = vec![("Contoso AV".to_owned(), 0x0000)];
        assert_eq!(eval_defender_realtime(None, &none), s(Unknown, Some("Defender did not report its status")));
        assert_eq!(eval_defender_realtime(None, &other), s(Off, Some("Contoso AV is the active antivirus")));
        assert_eq!(eval_defender_realtime(Some(&mp("Normal", Some(true), Some(true))), &none), s(On, None));
        assert_eq!(eval_defender_realtime(Some(&mp("Normal", Some(true), Some(true))), &inactive), s(On, None));
        assert_eq!(eval_defender_realtime(Some(&mp("Passive Mode", Some(true), None)), &none), s(Off, Some("Passive mode")));
        assert_eq!(
            eval_defender_realtime(Some(&mp("Passive Mode", None, None)), &other),
            s(Off, Some("Contoso AV is the active antivirus"))
        );
        assert_eq!(eval_defender_realtime(Some(&mp("Normal", Some(false), None)), &none), s(Off, None));
        assert_eq!(eval_defender_realtime(Some(&mp("Normal", None, Some(false))), &none), s(Off, None));
        assert_eq!(eval_defender_realtime(Some(&mp("Normal", None, None)), &none), s(Unknown, None));
    }

    #[test]
    fn other_av_naming() {
        let p = vec![
            ("Microsoft Defender Antivirus".to_owned(), 0x1000),
            ("Old AV".to_owned(), 0x0100),
            ("Good AV".to_owned(), 0x1100),
        ];
        assert_eq!(other_active_av(&p).as_deref(), Some("Good AV"));
        assert_eq!(other_active_av(&p[..2]), None);
    }

    #[test]
    fn cloud_rules() {
        let p = |maps, submit| MpPrefs { maps, submit };
        assert_eq!(eval_defender_cloud(None), s(Unknown, None));
        assert_eq!(eval_defender_cloud(Some(&p(None, Some(1)))), s(Unknown, None));
        assert_eq!(eval_defender_cloud(Some(&p(Some(0), Some(3)))), s(Off, None));
        assert_eq!(eval_defender_cloud(Some(&p(Some(2), Some(0)))), s(On, Some("Samples: asks first")));
        assert_eq!(eval_defender_cloud(Some(&p(Some(2), Some(1)))), s(On, None));
        assert_eq!(eval_defender_cloud(Some(&p(Some(1), Some(2)))), s(On, Some("Samples: never sent")));
        assert_eq!(eval_defender_cloud(Some(&p(Some(1), Some(3)))), s(On, Some("Samples: all sent automatically")));
        assert_eq!(eval_defender_cloud(Some(&p(Some(1), Some(9)))), s(On, None));
        assert_eq!(eval_defender_cloud(Some(&p(Some(1), None))), s(On, None));
    }

    #[test]
    fn tamper_rules() {
        let t = |x| MpStatus { tamper: x, ..MpStatus::default() };
        assert_eq!(eval_tamper(Some(&t(Some(true)))), s(On, None));
        assert_eq!(eval_tamper(Some(&t(Some(false)))), s(Off, None));
        assert_eq!(eval_tamper(Some(&t(None))), s(Unknown, None));
        assert_eq!(eval_tamper(None), s(Unknown, None));
    }

    #[test]
    fn smartscreen_apps_rules() {
        assert_eq!(eval_smartscreen_apps(&dw(0), &sz("Warn")), s(Off, Some("Set by policy")));
        assert_eq!(eval_smartscreen_apps(&dw(1), &sz("Off")), s(On, Some("Set by policy")));
        assert_eq!(eval_smartscreen_apps(&absent(), &sz("off")), s(Off, None));
        assert_eq!(eval_smartscreen_apps(&absent(), &sz("Warn")), s(On, None));
        assert_eq!(eval_smartscreen_apps(&err(), &sz("Prompt")), s(On, None));
        assert_eq!(eval_smartscreen_apps(&absent(), &sz("RequireAdmin")), s(On, None));
        assert_eq!(eval_smartscreen_apps(&absent(), &absent()), s(On, None));
        assert_eq!(eval_smartscreen_apps(&absent(), &sz("weird")), s(Unknown, None));
        assert_eq!(eval_smartscreen_apps(&absent(), &err()), s(Unknown, None));
        assert_eq!(eval_smartscreen_apps(&absent(), &raw()), s(Unknown, None));
    }

    #[test]
    fn smartscreen_edge_rules() {
        assert_eq!(eval_smartscreen_edge(&dw(0), &dw(1), &dw(1)), s(Off, Some("Set by policy")));
        assert_eq!(eval_smartscreen_edge(&absent(), &dw(1), &dw(0)), s(On, Some("Set by policy")));
        assert_eq!(eval_smartscreen_edge(&absent(), &absent(), &dw(0)), s(Off, None));
        assert_eq!(eval_smartscreen_edge(&absent(), &absent(), &dw(1)), s(On, None));
        assert_eq!(eval_smartscreen_edge(&absent(), &absent(), &absent()), s(On, None));
        assert_eq!(eval_smartscreen_edge(&absent(), &absent(), &sz("x")), s(Unknown, None));
        assert_eq!(eval_smartscreen_edge(&err(), &absent(), &err()), s(Unknown, None));
    }

    #[test]
    fn smartscreen_store_rules() {
        assert_eq!(eval_smartscreen_store(&dw(0)), s(Off, None));
        assert_eq!(eval_smartscreen_store(&dw(1)), s(On, None));
        assert_eq!(eval_smartscreen_store(&absent()), s(On, None));
        assert_eq!(eval_smartscreen_store(&raw()), s(Unknown, None));
        assert_eq!(eval_smartscreen_store(&err()), s(Unknown, None));
    }

    #[test]
    fn uac_rules() {
        assert_eq!(eval_uac(&absent(), &absent(), &absent()), s(On, None));
        assert_eq!(eval_uac(&dw(0), &dw(5), &dw(1)), s(Off, Some("Turned off completely")));
        assert_eq!(eval_uac(&dw(1), &dw(0), &dw(1)), s(Off, Some("Never notify")));
        assert_eq!(eval_uac(&dw(1), &dw(5), &dw(0)), s(On, Some("Desktop not dimmed")));
        assert_eq!(eval_uac(&dw(1), &dw(2), &dw(1)), s(On, None));
        assert_eq!(eval_uac(&err(), &absent(), &absent()), s(Unknown, None));
        assert_eq!(eval_uac(&absent(), &raw(), &absent()), s(Unknown, None));
    }

    #[test]
    fn memory_integrity_rules() {
        assert_eq!(eval_memory_integrity(None, &dw(1)), s(Unknown, None));
        assert_eq!(eval_memory_integrity(Some(0x400), &dw(1)), s(On, None));
        assert_eq!(eval_memory_integrity(Some(0x400), &absent()), s(On, None));
        assert_eq!(eval_memory_integrity(Some(0x400), &dw(0)), s(On, Some("Turned off; takes effect after restart")));
        assert_eq!(eval_memory_integrity(Some(0xC00), &absent()), s(On, Some("Audit mode")));
        assert_eq!(eval_memory_integrity(Some(0), &dw(1)), s(Off, Some("Turned on; takes effect after restart")));
        assert_eq!(eval_memory_integrity(Some(0), &dw(0)), s(Off, None));
        assert_eq!(eval_memory_integrity(Some(0), &err()), s(Off, None));
    }

    #[test]
    fn cpu_rules() {
        assert_eq!(eval_cpu_mitigations(None, None), s(Unknown, None));
        // Intel: required and active.
        assert_eq!(eval_cpu_mitigations(Some(0x31), Some(0x01)), s(On, None));
        // AMD: Meltdown not required.
        assert_eq!(eval_cpu_mitigations(Some(0x20), Some(0x01)), s(On, None));
        // Required but not active.
        assert_eq!(eval_cpu_mitigations(Some(0x30), Some(0x01)), s(Off, Some("Meltdown protection off")));
        // Flag not reported at all: treated as required.
        assert_eq!(eval_cpu_mitigations(Some(0x00), Some(0x01)), s(Off, Some("Meltdown protection off")));
        // Disabled by system policy.
        assert_eq!(eval_cpu_mitigations(Some(0x31), Some(0x03)), s(Off, Some("Spectre v2 protection off")));
        // Neither enabled nor hardware-missing.
        assert_eq!(eval_cpu_mitigations(Some(0x31), Some(0x00)), s(Off, Some("Spectre v2 protection off")));
        assert_eq!(
            eval_cpu_mitigations(Some(0x30), Some(0x02)),
            s(Off, Some("Meltdown protection off, Spectre v2 protection off"))
        );
        assert_eq!(eval_cpu_mitigations(Some(0x31), Some(0x04)), s(Off, Some("CPU microcode lacks Spectre v2 support")));
        // Only one query worked.
        assert_eq!(eval_cpu_mitigations(None, Some(0x01)), s(On, None));
        assert_eq!(eval_cpu_mitigations(Some(0x31), None), s(On, None));
    }

    fn prof(label: &'static str, policy: Reg, local: Reg) -> Profile {
        Profile { label, policy, local }
    }
    fn on_svc() -> Result<ServiceCurrent, String> {
        Ok(ServiceCurrent::Start(StartType::Auto))
    }

    #[test]
    fn firewall_rules() {
        let all_on = || [prof("domain", absent(), dw(1)), prof("private", absent(), absent()), prof("public", absent(), dw(1))];
        assert_eq!(eval_firewall(&on_svc(), &all_on()), s(On, None));
        assert_eq!(
            eval_firewall(&Ok(ServiceCurrent::Start(StartType::Disabled)), &all_on()),
            s(Off, Some("Firewall service is disabled"))
        );
        assert_eq!(eval_firewall(&Ok(ServiceCurrent::NotPresent), &all_on()), s(Off, Some("Firewall service is disabled")));
        assert_eq!(eval_firewall(&Err("x".into()), &all_on()), s(Unknown, None));
        assert_eq!(eval_firewall(&Ok(ServiceCurrent::Other(1)), &all_on()), s(On, None));

        let local_off = [prof("domain", absent(), dw(0)), prof("private", absent(), dw(1)), prof("public", absent(), dw(0))];
        assert_eq!(eval_firewall(&on_svc(), &local_off), s(Off, Some("Off for: domain, public networks")));

        let policy = [prof("domain", dw(1), dw(0)), prof("private", dw(0), dw(1)), prof("public", absent(), dw(1))];
        assert_eq!(eval_firewall(&on_svc(), &policy), s(Off, Some("Off for: private networks; set by policy")));

        let bad = [prof("domain", absent(), raw()), prof("private", absent(), dw(0)), prof("public", absent(), dw(1))];
        assert_eq!(eval_firewall(&on_svc(), &bad), s(Unknown, None));
        let bad = [prof("domain", absent(), err()), prof("private", absent(), dw(1)), prof("public", absent(), dw(1))];
        assert_eq!(eval_firewall(&on_svc(), &bad), s(Unknown, None));
    }

    #[test]
    fn vbs_rules() {
        let dg = |st, run: &[u32], av: &[u32]| DeviceGuard { vbs_status: st, running: run.to_vec(), available: av.to_vec() };
        assert_eq!(eval_vbs(None), s(Unknown, None));
        assert_eq!(eval_vbs(Some(&dg(None, &[], &[]))), s(Unknown, None));
        assert_eq!(eval_vbs(Some(&dg(Some(2), &[1, 2], &[]))), s(On, Some("Running: Credential Guard, memory integrity")));
        assert_eq!(
            eval_vbs(Some(&dg(Some(2), &[3, 4, 5, 7], &[]))),
            s(On, Some("Running: System Guard, SMM protection, kernel stack protection, paging protection"))
        );
        assert_eq!(eval_vbs(Some(&dg(Some(2), &[6, 9], &[]))), s(On, None));
        assert_eq!(eval_vbs(Some(&dg(Some(2), &[], &[]))), s(On, None));
        assert_eq!(
            eval_vbs(Some(&dg(Some(1), &[], &[1]))),
            s(Off, Some("Turned on but not running (restart, or hardware doesn't support it)"))
        );
        assert_eq!(eval_vbs(Some(&dg(Some(0), &[], &[2, 3]))), s(Off, Some("Needs CPU virtualization turned on in firmware")));
        assert_eq!(eval_vbs(Some(&dg(Some(0), &[], &[1, 3]))), s(Off, None));
        assert_eq!(eval_vbs(Some(&dg(Some(7), &[], &[]))), s(Unknown, None));
    }

    #[test]
    fn iommu_rules() {
        let a = |dmar, ivrs| AcpiIommu { dmar, ivrs };
        assert_eq!(eval_iommu(Some(&a(true, false)), false, None), s(On, Some("Intel VT-d")));
        assert_eq!(eval_iommu(Some(&a(true, true)), false, Some(false)), s(On, Some("Intel VT-d")));
        assert_eq!(eval_iommu(Some(&a(false, true)), false, None), s(On, Some("AMD-Vi")));
        assert_eq!(eval_iommu(Some(&a(false, false)), true, None), s(On, None));
        assert_eq!(eval_iommu(Some(&a(false, false)), false, Some(true)), s(On, None));
        assert_eq!(eval_iommu(None, true, None), s(On, None));
        assert_eq!(eval_iommu(Some(&a(false, false)), false, Some(false)), s(Off, Some("Off in firmware, or not supported")));
        assert_eq!(eval_iommu(Some(&a(false, false)), false, None), s(Off, Some("Off in firmware, or not supported")));
        assert_eq!(eval_iommu(None, false, Some(false)), s(Unknown, None));
        assert_eq!(eval_iommu(None, false, None), s(Unknown, None));
    }

    #[test]
    fn kernel_dma_rules() {
        assert_eq!(eval_kernel_dma(None, Off), s(Unknown, None));
        assert_eq!(eval_kernel_dma(Some(true), On), s(On, None));
        assert_eq!(eval_kernel_dma(Some(false), Off), s(Off, Some("Needs IOMMU turned on in firmware")));
        assert_eq!(eval_kernel_dma(Some(false), On), s(Off, Some("This PC's firmware doesn't support it")));
        assert_eq!(eval_kernel_dma(Some(false), Unknown), s(Off, Some("This PC's firmware doesn't support it")));
    }

    #[test]
    fn secure_boot_rules() {
        assert_eq!(eval_secure_boot(Some((true, true)), &err()), s(On, None));
        assert_eq!(eval_secure_boot(Some((true, false)), &dw(0)), s(On, None));
        assert_eq!(eval_secure_boot(Some((false, true)), &dw(1)), s(Off, Some("Supported but turned off in firmware")));
        assert_eq!(eval_secure_boot(Some((false, false)), &dw(1)), s(Off, Some("Not available (legacy BIOS boot)")));
        assert_eq!(eval_secure_boot(None, &dw(1)), s(On, None));
        assert_eq!(eval_secure_boot(None, &dw(0)), s(Off, None));
        assert_eq!(eval_secure_boot(None, &dw(2)), s(Unknown, None));
        assert_eq!(eval_secure_boot(None, &absent()), s(Unknown, None));
        assert_eq!(eval_secure_boot(None, &err()), s(Unknown, None));
        assert_eq!(eval_secure_boot(None, &raw()), s(Unknown, None));
    }

    #[test]
    fn tpm_rules() {
        assert_eq!(eval_tpm(Ok(2)), s(On, None));
        assert_eq!(eval_tpm(Ok(1)), s(Off, Some("Only TPM 1.2")));
        assert_eq!(eval_tpm(Ok(0)), s(Unknown, None));
        assert_eq!(eval_tpm(Err(0x8028_400F)), s(Off, Some("No TPM found; it may be turned off in firmware")));
        assert_eq!(eval_tpm(Err(0x8028_4001)), s(Unknown, None));
    }

    #[test]
    fn ids_match_guide_in_order() {
        let guide: Vec<String> = crate::catalog::security_guide().into_iter().map(|g| g.id).collect();
        let status: Vec<String> = security_status().into_iter().map(|x| x.id).collect();
        assert_eq!(status.len(), 15);
        assert_eq!(status, guide);
    }

    #[test]
    fn details_have_no_registry_paths() {
        for st in security_status() {
            let d = st.detail.unwrap_or_default();
            for bad in ["HKLM", "HKCU", "SOFTWARE\\", "SYSTEM\\"] {
                assert!(!d.contains(bad), "{d}");
            }
        }
    }

    #[test]
    #[ignore = "live: reads this machine's protection state"]
    fn live_security_status() {
        for st in security_status() {
            println!("{:<18} {:?} {:?}", st.id, st.state, st.detail);
        }
    }
}
