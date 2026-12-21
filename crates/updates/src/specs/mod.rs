//! Read-only "System specs" (CPU-Z style) gathered in user mode: CPUID, processor topology,
//! raw SMBIOS, DXGI and WMI. DRAM timings are read separately (see `dram_timings`) through the
//! user-installed PawnIO driver; of the SPD data only the DDR5 hub temperature is read (see `hwsensors`).

mod codename;
mod cpu_temp;
pub use cpu_temp::CpuTempReader;
mod cpuid;
mod diskinfo;
mod disks;
mod gpu;
mod hwsensors;
mod imc_intel;
mod nvme;
mod pawnio;
pub mod pawnio_setup;
mod smbios;
mod socket;
mod topology;
pub use topology::cpu_topology;
mod umc;

use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use core_types::{
    BoardSpecs, CpuSpecs, DiskDetail, DiskSpecs, DramTimings, MemorySpecs, OsSpecs, SystemSpecs, TimingSet, TimingsStatus,
};
use windows::Win32::System::SystemInformation::{GetPhysicallyInstalledSystemMemory, GlobalMemoryStatusEx, MEMORYSTATUSEX};

use crate::com::ComGuard;
use crate::wmi::Wmi;

use std::cell::Cell;
use std::sync::Mutex;

const WMI_BUDGET: Duration = Duration::from_secs(10);
/// Longest wait for one NVMe drive's Identify and health queries.
const NVME_PROBE_TIMEOUT: Duration = Duration::from_secs(3);

fn installed_memory() -> Option<u64> {
    let mut kb = 0u64;
    // SAFETY: `kb` is a valid out pointer for the duration of the call.
    unsafe { GetPhysicallyInstalledSystemMemory(&mut kb) }.ok()?;
    (kb > 0).then(|| kb.saturating_mul(1024))
}

fn usable_memory() -> Option<u64> {
    let mut st = MEMORYSTATUSEX { dwLength: std::mem::size_of::<MEMORYSTATUSEX>() as u32, ..MEMORYSTATUSEX::default() };
    // SAFETY: `st` is initialised with its correct `dwLength`.
    unsafe { GlobalMemoryStatusEx(&mut st) }.ok()?;
    (st.ullTotalPhys > 0).then_some(st.ullTotalPhys)
}

/// Bit `n` of `v`.
pub(crate) fn bit(v: u32, n: u32) -> bool {
    (v >> n) & 1 == 1
}

fn cpu_specs(warnings: &mut Vec<String>) -> CpuSpecs {
    let id = cpuid::read();
    let (codename, uarch) = match (id.vendor.as_deref(), id.family, id.model) {
        (Some(v), Some(f), Some(m)) => codename::lookup(v, f, m),
        _ => (None, None),
    };
    let mut cpu = CpuSpecs {
        name: id.brand,
        vendor: id.vendor,
        codename: codename.map(str::to_owned),
        microarchitecture: uarch.map(str::to_owned),
        socket: None,
        family: id.family,
        model: id.model,
        stepping: id.stepping,
        ext_family: id.ext_family,
        ext_model: id.ext_model,
        cores: None,
        threads: None,
        performance_cores: None,
        efficiency_cores: None,
        l3_groups: None,
        caches: Vec::new(),
        base_mhz: None,
        current_mhz: None,
        bus_mhz: None,
        instructions: id.instructions,
    };
    match topology::read_topology() {
        Ok(t) => {
            cpu.cores = Some(t.cores);
            cpu.threads = Some(t.threads);
            cpu.performance_cores = t.performance_cores;
            cpu.efficiency_cores = t.efficiency_cores;
            cpu.l3_groups = t.l3_groups;
            cpu.caches = t.caches;
        }
        Err(e) => warnings.push(format!("processor topology: {e}")),
    }
    match topology::read_clocks() {
        Ok((base, current)) => {
            cpu.base_mhz = base;
            cpu.current_mhz = current;
        }
        Err(e) => warnings.push(format!("processor clocks: {e}")),
    }
    cpu
}

/// Blocking; never fails. Each source that errors becomes a warning and the rest still run.
pub fn collect() -> SystemSpecs {
    let mut warnings = Vec::new();
    // Declared first so every COM object below is dropped before it.
    let com = ComGuard::new();
    if let Err(e) = &com {
        warnings.push(format!("COM: {e}"));
    }
    let deadline = Instant::now() + WMI_BUDGET;

    let mut cpu = cpu_specs(&mut warnings);

    let mut board = BoardSpecs::default();
    let mut memory = MemorySpecs {
        installed_bytes: None,
        usable_bytes: usable_memory(),
        memory_type: None,
        rated_speed_mts: None,
        configured_speed_mts: None,
        slots_total: None,
        slots_used: 0,
        modules: Vec::new(),
    };
    match smbios::read() {
        Ok(s) => {
            board = BoardSpecs {
                system_manufacturer: s.system_manufacturer,
                system_product: s.system_product,
                board_manufacturer: s.board_manufacturer,
                board_product: s.board_product,
                board_version: s.board_version,
                bios_vendor: s.bios_vendor,
                bios_version: s.bios_version,
                bios_date: s.bios_date,
                smbios_version: s.version,
            };
            cpu.socket = s.socket;
            cpu.bus_mhz = s.bus_mhz;
            memory.slots_total = s.slots_total;
            memory.slots_used = s.modules.len() as u32;
            if let Some(first) = s.modules.first() {
                memory.memory_type = first.memory_type.clone();
                memory.rated_speed_mts = first.speed_mts;
                memory.configured_speed_mts = first.configured_speed_mts;
            }
            memory.modules = s.modules;
        }
        Err(e) => warnings.push(format!("SMBIOS: {e}")),
    }
    cpu.socket = socket::resolve(cpu.socket.take(), cpu.vendor.as_deref(), cpu.family, cpu.model, cpu.name.as_deref());
    memory.installed_bytes = installed_memory().or_else(|| {
        let sum: u64 = memory.modules.iter().map(|m| m.size_bytes).sum();
        (sum > 0).then_some(sum)
    });

    let mut os = OsSpecs { name: None, version: None, build: None, architecture: None };
    let mut disk_list: Vec<DiskSpecs> = Vec::new();
    let gpus;
    {
        let cimv2 = if com.is_ok() {
            match Wmi::connect("ROOT\\CIMV2") {
                Ok(w) => Some(w),
                Err(e) => {
                    warnings.push(format!("WMI: {:?}", e.code()));
                    None
                }
            }
        } else {
            None
        };
        if let Some(w) = &cimv2 {
            match disks::read_os(w, deadline) {
                Ok(o) => os = o,
                Err(e) => warnings.push(format!("Win32_OperatingSystem: {e}")),
            }
        }
        gpus = gpu::collect(cimv2.as_ref(), deadline, &mut warnings);
        if com.is_ok() {
            match Wmi::connect("ROOT\\Microsoft\\Windows\\Storage") {
                Ok(w) => match disks::read_disks(&w, deadline) {
                    Ok(d) => disk_list = d,
                    Err(e) => warnings.push(format!("MSFT_PhysicalDisk: {e}")),
                },
                Err(e) => warnings.push(format!("Storage WMI: {:?}", e.code())),
            }
        }
    }

    SystemSpecs {
        collected_at: SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs()),
        cpu,
        board,
        memory,
        gpus,
        disks: disk_list,
        os,
        warnings,
    }
}

/// One physical disk after the device queries, before the health status is resolved.
struct DiskProbe {
    disk: DiskSpecs,
    /// Only for NVMe disks whose DeviceId is a drive number.
    nvme: Option<nvme::NvmeResult>,
    /// None only when the NVMe health is already Ok; a read that was skipped or abandoned is an Err.
    reliability: Option<Result<Option<disks::Reliability>, String>>,
}

/// Everything `disk_details` reads, kept apart from the resolution so the live probe can print it.
struct DiskProbeSet {
    probes: Vec<DiskProbe>,
    elevated: bool,
}

fn probe_disks() -> Result<DiskProbeSet, String> {
    // Declared first so the WMI objects below are dropped before it.
    let _com = ComGuard::new().map_err(|e| format!("COM: {e}"))?;
    let wmi = Wmi::connect(r"ROOT\Microsoft\Windows\Storage").map_err(|e| format!("Storage WMI: {:?}", e.code()))?;
    let deadline = Instant::now() + WMI_BUDGET;
    let rows = disks::read_disk_rows(&wmi, deadline).map_err(|e| format!("MSFT_PhysicalDisk: {e}"))?;
    // SAFETY: plain query of the process token; no arguments.
    let elevated = unsafe { windows::Win32::UI::Shell::IsUserAnAdmin().as_bool() };

    let probes: Vec<DiskProbe> = rows
        .into_iter()
        .map(|row| {
            let disk = row.spec;
            let number = row.device_id.as_deref().and_then(|d| d.trim().parse::<u32>().ok());
            // Bounded per disk, so it has no deadline gate: one hung drive must not starve later disks.
            let nvme = match number {
                Some(n) if disk.bus_type.as_deref() == Some("NVMe") => Some(nvme::query_with_timeout(n, NVME_PROBE_TIMEOUT)),
                _ => None,
            };
            let nvme_health = nvme.as_ref().map(|n| &n.health);
            let reliability = if matches!(nvme_health, Some(Ok(_))) {
                None
            } else if matches!(nvme_health, Some(Err(nvme::QueryError::TimedOut))) {
                // Don't send the same hung drive into another query.
                Some(Err("drive did not respond".to_owned()))
            } else {
                match &row.relpath {
                    None => Some(Err("no storage object path".to_owned())),
                    Some(_) if Instant::now() >= deadline => Some(Err("skipped: time budget used up".to_owned())),
                    Some(path) => Some(disks::read_reliability_for(&wmi, path, deadline)),
                }
            };
            DiskProbe { disk, nvme, reliability }
        })
        .collect();
    Ok(DiskProbeSet { probes, elevated })
}

fn resolve_probe(p: &DiskProbe, set: &DiskProbeSet) -> DiskDetail {
    let dram = p.nvme.as_ref().and_then(|n| n.identify.as_ref().ok()).map(nvme::dram_from);
    let (row, wmi_failed) = match &p.reliability {
        Some(Ok(r)) => (r.as_ref(), false),
        Some(Err(_)) => (None, true),
        None => (None, false),
    };
    let (health, health_status) = disks::resolve_health(p.nvme.as_ref().map(|n| &n.health), row, wmi_failed, set.elevated);
    let dram_needs_admin =
        !set.elevated && matches!(p.nvme.as_ref().map(|n| &n.identify), Some(Err(nvme::QueryError::AccessDenied)));
    DiskDetail { disk: p.disk.clone(), dram, dram_needs_admin, health, health_status }
}

/// Serializes `disk_details` so overlapping refreshes never probe the same drives at the same time.
static DISK_LOCK: Mutex<()> = Mutex::new(());

/// Blocking; never panics. Per-disk NVMe DRAM verdict (host memory buffer request) and health (NVMe SMART
/// log, falling back to the Windows storage reliability counters). Strictly read-only. `Err` only when
/// MSFT_PhysicalDisk itself cannot be read.
pub fn disk_details() -> Result<Vec<DiskDetail>, String> {
    let _guard = DISK_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let set = probe_disks()?;
    Ok(set.probes.iter().map(|p| resolve_probe(p, &set)).collect())
}

/// Blocking; never panics. Per-disk extras for the Disk detail view: PCIe / SATA link, sector sizes, TRIM,
/// write cache, volumes, temperature thresholds, the full NVMe health log and the SATA SMART table. Same disk
/// order as `disk_details`. Call it when a disk view opens or is refreshed, not on a timer (a SATA SMART read
/// may spin up a sleeping HDD). Read-only apart from the elevated SATA fallback's whitelisted read commands.
/// `Err` only when MSFT_PhysicalDisk itself cannot be read.
pub fn disk_info() -> Result<Vec<core_types::DiskInfo>, String> {
    let _guard = DISK_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    diskinfo::collect()
}

/// Blocking; never panics, never fails. Per-core temperature, power, voltage, clocks and activity, AMD SMU limits and
/// rails, per-CCD temperatures, Intel power limits and the microcode revision for the CPU detail view.
/// `thread_usage` = latest usage % per logical processor (index = logical processor number). The unelevated fields are
/// always filled; the elevated ones need PawnIO and an elevated process (`sensor_status` says which).
/// Read-only; see `hwsensors` for the exact driver calls.
pub fn cpu_details(thread_usage: &[f32]) -> core_types::CpuDetails {
    hwsensors::cpu_details(thread_usage)
}

/// Blocking; never panics, never fails. Every SMBIOS memory slot (empty ones included) and, for DDR5, the module
/// temperatures read from the SPD hubs over the chipset's SMBus (read-only).
pub fn memory_details() -> core_types::MemoryDetails {
    hwsensors::memory_details()
}

/// Live: poll no faster than every 1000 ms while the view is visible. Blocking; never panics, never fails. The
/// runtime-varying CPU readings (per-core clock, activity, temperature, power, voltage, per-CCD temperatures, AMD SMU
/// current values and rails); static values stay in `cpu_details`. Same read-only worker as `cpu_details`.
pub fn cpu_live(thread_usage: &[f32]) -> core_types::CpuLive {
    hwsensors::cpu_live(thread_usage)
}

/// Live: poll no faster than every 2000 ms while the view is visible. Blocking; never panics, never fails. The DDR5
/// module temperatures (`Unsupported` without DDR5, `Failed` while SMBIOS cannot be read); the slot list stays in
/// `memory_details`.
pub fn memory_live() -> core_types::MemoryLive {
    hwsensors::memory_live()
}

/// Live: poll no faster than every 5000 ms while the view is visible. Blocking; never panics, never fails. The NVMe
/// SMART / Health log of every NVMe drive, ordered by disk number (SATA drives are not read: that goes through SMART,
/// which can spin up a sleeping HDD). A drive that does not answer within 1 s has `health: None` for that sample. Does
/// not wait for `disk_info` / `disk_health`.
pub fn disk_live() -> Vec<core_types::DiskLive> {
    diskinfo::live()
}

static TIMINGS_LOCK: Mutex<()> = Mutex::new(());

/// Win32 code PawnIO returns for STATUS_NOT_SUPPORTED.
const ERROR_NOT_SUPPORTED: u32 = 50;

/// Loads a PawnIO module; ERROR_NOT_SUPPORTED (the module refused this CPU, or MCHBAR is disabled) maps to
/// Unsupported, any other load failure to Failed. Shared by the AMD and Intel paths.
fn load_module(io: &pawnio::PawnIo, module: &[u8], version: &Option<String>) -> Result<(), Box<DramTimings>> {
    io.load(module).map_err(|e| Box::new({
        if e.code == Some(ERROR_NOT_SUPPORTED) {
            timings_result(TimingsStatus::Unsupported, "The PawnIO module does not support this CPU.", version.clone())
        } else {
            timings_result(TimingsStatus::Failed, &e.message, version.clone())
        }
    }))
}

fn timings_result(status: TimingsStatus, detail: &str, version: Option<String>) -> DramTimings {
    DramTimings {
        status,
        detail: (!detail.is_empty()).then(|| detail.to_owned()),
        pawnio_version: version,
        ddr: None,
        data_rate_mts: None,
        mclk_mhz: None,
        channels_enabled: 0,
        channels_differ: false,
        timings: None,
        controller: None,
        verified: false,
        raw_registers: Vec::new(),
    }
}

/// Blocking; never panics. Reads live DRAM timings of AMD Zen and Intel Core memory controllers through the
/// installed PawnIO driver. Strictly read-only: only `ioctl_read_smn` (AMD) and `ioctl_read_dword` /
/// `ioctl_read_qword` (Intel) are ever called.
pub fn dram_timings() -> DramTimings {
    let _guard = TIMINGS_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let version = pawnio::installed_version();

    let id = cpuid::read();
    let intel = match id.vendor.as_deref() {
        Some("AMD") => {
            if !matches!(id.family, Some(0x17 | 0x19 | 0x1A)) {
                return timings_result(
                    TimingsStatus::Unsupported,
                    "This AMD CPU family is not supported (Zen 1 to Zen 5 only).",
                    version,
                );
            }
            None
        }
        Some("Intel") => match imc_intel::generation(id.family.unwrap_or(0), id.model.unwrap_or(0)) {
            Some(g) => Some(g),
            None => {
                return timings_result(
                    TimingsStatus::Unsupported,
                    "This Intel CPU generation is not supported yet.",
                    version,
                );
            }
        },
        _ => {
            return timings_result(
                TimingsStatus::Unsupported,
                "Only AMD Ryzen/EPYC (Zen) and Intel Core memory controllers are supported.",
                version,
            );
        }
    };
    let (ty, smbios_speed) = match smbios::read() {
        Ok(s) => {
            let m = s.modules.first();
            (m.and_then(|m| m.memory_type.clone()), m.and_then(|m| m.configured_speed_mts.or(m.speed_mts)))
        }
        Err(_) => (None, None),
    };
    let ddr = match ty.as_deref() {
        Some("DDR4") => umc::Ddr::Ddr4,
        Some("DDR5") => umc::Ddr::Ddr5,
        Some(other) => {
            return timings_result(TimingsStatus::Unsupported, &format!("{other} memory is not supported"), version);
        }
        None => return timings_result(TimingsStatus::Unsupported, "The memory type could not be determined.", version),
    };

    let io = match pawnio::PawnIo::open() {
        Ok(io) => io,
        Err(pawnio::OpenError::Missing) => return timings_result(TimingsStatus::PawnIoMissing, "", version),
        Err(pawnio::OpenError::AccessDenied) => return timings_result(TimingsStatus::NotElevated, "", version),
        Err(pawnio::OpenError::Other(e)) => {
            return timings_result(TimingsStatus::Failed, &format!("Could not open the PawnIO driver: {e}"), version);
        }
    };
    // The PCI lock is taken before loading: the Intel module reads PCI config space during its init.
    let Some(_pci) = pawnio::lock_pci(500) else {
        return timings_result(
            TimingsStatus::Busy,
            "Another hardware tool is using the PCI bus; try again.",
            version,
        );
    };
    match intel {
        None => amd_timings(&io, ddr, &id, version),
        Some((ig, name)) => intel_timings(&io, ig, name, ddr, smbios_speed, version),
    }
}

fn amd_timings(io: &pawnio::PawnIo, ddr: umc::Ddr, id: &cpuid::CpuidInfo, version: Option<String>) -> DramTimings {
    if let Err(r) = load_module(io, pawnio::AMD_FAMILY17, &version) {
        return *r;
    }

    let first_error = Cell::new(None::<u32>);
    let read_abs = |off: u32| -> Option<u32> {
        match io.execute("ioctl_read_smn", &[i64::from(off)], 1) {
            Ok(v) => v.first().map(|x| *x as u32),
            Err(code) => {
                if first_error.get().is_none() {
                    first_error.set(Some(code));
                }
                None
            }
        }
    };

    let mut first: Option<(u32, TimingSet)> = None;
    let mut enabled = 0u32;
    let mut differ = false;
    for ch in 0..umc::MAX_CHANNELS {
        let base = umc::channel_base(ch);
        let (Some(df0), Some(d0), Some(d1)) = (read_abs(base | 0x50DF0), read_abs(base | 0x50000), read_abs(base | 0x50008))
        else {
            break;
        };
        if !umc::channel_enabled(df0, d0, d1) {
            continue;
        }
        enabled += 1;
        let set = umc::decode(ddr, &|off| read_abs(base | off));
        match (&first, set) {
            (None, Some(s)) => first = Some((base, s)),
            (Some((_, f)), Some(s)) => differ |= *f != s,
            (_, None) => {}
        }
    }

    if let Some(code) = first_error.get()
        && first.is_none()
    {
        return if code == ERROR_NOT_SUPPORTED {
            timings_result(TimingsStatus::Unsupported, "The PawnIO module does not support this CPU.", version)
        } else {
            timings_result(TimingsStatus::Failed, &format!("Reading the memory controller failed (error {code})."), version)
        };
    }
    let Some((base, set)) = first else {
        return if enabled == 0 {
            timings_result(TimingsStatus::Unsupported, "No populated memory channel found.", version)
        } else {
            timings_result(TimingsStatus::Unsupported, "Unrecognized memory-controller layout.", version)
        };
    };
    let reg = read_abs(base | 0x50200).unwrap_or(0);
    let uarch = match (id.vendor.as_deref(), id.family, id.model) {
        (Some(v), Some(f), Some(m)) => codename::lookup(v, f, m).1,
        _ => None,
    };
    DramTimings {
        status: TimingsStatus::Ok,
        detail: None,
        pawnio_version: version,
        ddr: Some(if ddr == umc::Ddr::Ddr4 { "DDR4" } else { "DDR5" }.to_owned()),
        data_rate_mts: umc::data_rate_mts(ddr, reg),
        mclk_mhz: Some(umc::mclk_mhz(ddr, reg)).filter(|m| *m > 0),
        channels_enabled: enabled,
        channels_differ: differ,
        timings: Some(set),
        controller: Some(format!("AMD {} UMC", uarch.unwrap_or("Zen"))),
        // No 'unverified' label for any Zen generation or DDR type (user decision 2026-11-17). Hardware-checked so far: Zen 5 + DDR5 against ZenTimings only. Set false here for a configuration found to decode wrongly.
        verified: true,
        raw_registers: Vec::new(),
    }
}

fn intel_timings(
    io: &pawnio::PawnIo,
    ig: imc_intel::IntelGen,
    name: &str,
    smbios_ddr: umc::Ddr,
    smbios_speed: Option<u32>,
    version: Option<String>,
) -> DramTimings {
    let controller = format!("Intel {name} IMC");
    if let Err(r) = load_module(io, pawnio::INTEL_MCHBAR, &version) {
        return *r;
    }

    let first_error = Cell::new(None::<u32>);
    let note_err = |code: u32| {
        if first_error.get().is_none() {
            first_error.set(Some(code));
        }
    };
    let read = |off: u32| -> Option<u32> {
        match io.execute("ioctl_read_dword", &[i64::from(off)], 1) {
            Ok(v) => v.first().map(|x| *x as u32),
            Err(code) => {
                note_err(code);
                None
            }
        }
    };
    let read64 = |off: u32| -> Option<u64> {
        match io.execute("ioctl_read_qword", &[i64::from(off)], 1) {
            Ok(v) => v.first().map(|x| *x as u64),
            Err(code) => {
                note_err(code);
                None
            }
        }
    };

    let fail = |status: TimingsStatus, detail: &str, raw: Vec<core_types::RawRegister>| {
        let mut r = timings_result(status, detail, version.clone());
        r.controller = Some(controller.clone());
        r.raw_registers = raw;
        r
    };
    let dump = |chan_off: u32| -> Vec<core_types::RawRegister> {
        imc_intel::dump_offsets(ig, chan_off)
            .into_iter()
            .filter_map(|offset| read(offset).map(|value| core_types::RawRegister { offset, value }))
            .collect()
    };

    let Some(loc) = imc_intel::locate(ig, &read) else {
        if let Some(code) = first_error.get() {
            return if code == ERROR_NOT_SUPPORTED {
                fail(TimingsStatus::Unsupported, "The PawnIO module does not support this CPU.", Vec::new())
            } else {
                fail(TimingsStatus::Failed, &format!("Reading the memory controller failed (error {code})."), Vec::new())
            };
        }
        return fail(TimingsStatus::Unsupported, "No populated memory channel found.", dump(0));
    };
    let raw = dump(loc.chan_off);
    let imc_ddr = loc.ddr_from_imc;
    if imc_ddr == Some("DDR3") {
        return fail(TimingsStatus::Unsupported, "DDR3 memory is not supported", raw);
    }
    let Some(set) = imc_intel::decode(ig, loc.chan_off, &read, &read64) else {
        return fail(TimingsStatus::Unsupported, "Unrecognized memory-controller layout.", raw);
    };

    let mut notes: Vec<String> = Vec::new();
    let smbios_name = if smbios_ddr == umc::Ddr::Ddr4 { "DDR4" } else { "DDR5" };
    let ddr_name = imc_ddr.unwrap_or(smbios_name);
    if ddr_name != smbios_name {
        notes.push(format!("Memory type taken from the memory controller ({ddr_name}); SMBIOS reports {smbios_name}."));
    }
    let candidates = imc_intel::imc_rate_candidates(ig, &read);
    let (rate, from_smbios) = imc_intel::pick_rate(&candidates, smbios_speed);
    if from_smbios {
        notes.push("Data rate from SMBIOS (IMC ratio not recognized).".to_owned());
    }
    DramTimings {
        status: TimingsStatus::Ok,
        detail: (!notes.is_empty()).then(|| notes.join(" ")),
        pawnio_version: version,
        ddr: Some(ddr_name.to_owned()),
        data_rate_mts: rate,
        mclk_mhz: rate.map(|r| r / 2).filter(|m| *m > 0),
        channels_enabled: loc.channels,
        channels_differ: false,
        timings: Some(set),
        controller: Some(controller),
        // No 'unverified' label for any Intel generation (user decision 2026-11-17). Hardware-checked so far: Alder Lake DDR4 primary timings (i5-12600KF, 2026-11-17) only. Set false here for a configuration found to decode wrongly.
        verified: true,
        raw_registers: Vec::new(),
    }
}

#[cfg(test)]
mod tests {
    #[test]
    #[ignore = "reads the live machine"]
    fn specs_live() {
        let s = super::collect();
        println!(
            "specs_live: cpu={:?} codename={:?} cores={:?}/threads={:?} modules={} gpus={} disks={} warnings={:?}",
            s.cpu.name,
            s.cpu.codename,
            s.cpu.cores,
            s.cpu.threads,
            s.memory.modules.len(),
            s.gpus.len(),
            s.disks.len(),
            s.warnings
        );
    }

    #[test]
    #[ignore = "reads the live machine; run unelevated and elevated"]
    fn live_disk_probe() {
        let set = match super::probe_disks() {
            Ok(s) => s,
            Err(e) => {
                println!("live_disk_probe: probe failed: {e}");
                return;
            }
        };
        println!("live_disk_probe: elevated={} disks={}", set.elevated, set.probes.len());
        for (i, p) in set.probes.iter().enumerate() {
            println!(
                "disk {i}: friendlyName={:?} bus={:?} media={:?}",
                p.disk.model, p.disk.bus_type, p.disk.media_type
            );
            match &p.nvme {
                None => println!("  nvme: not queried"),
                Some(n) => {
                    println!("  nvme access={:?}", n.access);
                    match &n.identify {
                        Ok(id) => println!("  identify: Ok model={:?} hmpre={} hmmin={}", id.model, id.hmpre_units, id.hmmin_units),
                        Err(e) => println!("  identify: Err({e:?})"),
                    }
                    match &n.health {
                        Ok(h) => println!("  health: Ok {h:?}"),
                        Err(e) => println!("  health: Err({e:?})"),
                    }
                }
            }
            match &p.reliability {
                None => println!("  association: skipped"),
                Some(Err(e)) => println!("  association: Err({e})"),
                Some(Ok(None)) => println!("  association: Ok(None)"),
                Some(Ok(Some(r))) => println!("  association: Ok(Some({r:?}))"),
            }
            let d = super::resolve_probe(p, &set);
            println!("  status={:?} dram={:?}", d.health_status, d.dram);
            println!("  resolved health={:?}", d.health);
        }
    }

    #[test]
    #[ignore = "reads the live machine (needs PawnIO and administrator rights)"]
    fn timings_live() {
        let t = super::dram_timings();
        let (cl, rcd, rp, ras, rfc) = t.timings.as_ref().map_or((0, 0, 0, 0, 0), |s| (s.cl, s.rcd_rd, s.rp, s.ras, s.rfc.unwrap_or(0)));
        println!(
            "timings_live: status={:?} ddr={:?} mts={:?} {}-{}-{}-{} tRFC={} channels={} differ={} controller={:?} verified={} raw={} detail={:?}",
            t.status,
            t.ddr,
            t.data_rate_mts,
            cl,
            rcd,
            rp,
            ras,
            rfc,
            t.channels_enabled,
            t.channels_differ,
            t.controller,
            t.verified,
            t.raw_registers.len(),
            t.detail
        );
    }
}

#[cfg(test)]
mod bit_tests {
    use super::bit;

    #[test]
    fn bit_reads_single_bits() {
        assert!(bit(0b100, 2));
        assert!(!bit(0b100, 1));
        assert!(bit(1 << 31, 31));
        assert!(!bit(0, 0));
    }
}
