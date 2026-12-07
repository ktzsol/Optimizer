//! Builds the hardware inventory from WMI. Every query is independent: a failure becomes a
//! warning and the rest still run.

use std::collections::HashMap;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use core_types::{BiosInfo, BoardInfo, CpuInfo, DeviceDriver, GpuInfo, HardwareInventory, OsInfo, SystemInfo};
use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance};
use windows::Win32::System::UpdateAgent::{AutomaticUpdates, IAutomaticUpdates2};
use windows::Win32::System::Variant::VT_DATE;

use crate::com::ComGuard;
use crate::driver_score::{DriverFacts, score_driver};
use crate::parse::{cim_date, ole_datetime};
use crate::wmi::{Val, Wmi, cell};

const QUERY_TIMEOUT: Duration = Duration::from_secs(15);
const DRIVER_QUERY_TIMEOUT: Duration = Duration::from_secs(45);

fn empty_inventory(warnings: Vec<String>) -> HardwareInventory {
    HardwareInventory {
        collected_at: SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs()),
        os: OsInfo { caption: None, version: None, build: None },
        system: SystemInfo { manufacturer: None, model: None },
        board: BoardInfo { manufacturer: None, product: None, version: None },
        bios: BiosInfo { manufacturer: None, version: None, release_date: None },
        cpus: Vec::new(),
        gpus: Vec::new(),
        drivers: Vec::new(),
        windows_update_last_search: None,
        warnings,
    }
}

/// Runs on the caller's thread; creates its own COM guard.
pub(crate) fn collect() -> HardwareInventory {
    let _com = match ComGuard::new() {
        Ok(g) => g,
        Err(e) => return empty_inventory(vec![e]),
    };
    let mut inv = empty_inventory(Vec::new());
    {
        let wmi = match Wmi::connect("ROOT\\CIMV2") {
            Ok(w) => w,
            Err(e) => {
                inv.warnings.push(format!("WMI: {:?}", e.code()));
                return inv;
            }
        };
        fill_from_wmi(&wmi, &mut inv);
    }
    inv.windows_update_last_search = last_search();
    inv
}

fn run(wmi: &Wmi, inv: &mut HardwareInventory, class: &str, wql: &str, props: &[&str], timeout: Duration) -> Vec<Vec<Val>> {
    match wmi.query(wql, props, Instant::now() + timeout) {
        Ok(rows) => rows,
        Err(e) => {
            inv.warnings.push(format!("{class}: {e}"));
            Vec::new()
        }
    }
}

/// `SELECT <props> FROM <class>` with the default timeout.
fn select(wmi: &Wmi, inv: &mut HardwareInventory, class: &str, props: &[&str]) -> Vec<Vec<Val>> {
    let wql = format!("SELECT {} FROM {class}", props.join(", "));
    run(wmi, inv, class, &wql, props, QUERY_TIMEOUT)
}

fn fill_from_wmi(wmi: &Wmi, inv: &mut HardwareInventory) {
    if let Some(r) = select(wmi, inv, "Win32_OperatingSystem", &["Caption", "Version", "BuildNumber"]).first() {
        inv.os = OsInfo { caption: cell(r, 0).string(), version: cell(r, 1).string(), build: cell(r, 2).string() };
    }
    if let Some(r) = select(wmi, inv, "Win32_ComputerSystem", &["Manufacturer", "Model"]).first() {
        inv.system = SystemInfo { manufacturer: cell(r, 0).string(), model: cell(r, 1).string() };
    }
    if let Some(r) = select(wmi, inv, "Win32_BaseBoard", &["Manufacturer", "Product", "Version"]).first() {
        inv.board = BoardInfo { manufacturer: cell(r, 0).string(), product: cell(r, 1).string(), version: cell(r, 2).string() };
    }
    // Never request the BIOS SerialNumber.
    if let Some(r) = select(wmi, inv, "Win32_BIOS", &["Manufacturer", "SMBIOSBIOSVersion", "ReleaseDate"]).first() {
        inv.bios = BiosInfo {
            manufacturer: cell(r, 0).string(),
            version: cell(r, 1).string(),
            release_date: cell(r, 2).string().and_then(|d| cim_date(&d)),
        };
    }
    inv.cpus = select(wmi, inv, "Win32_Processor", &["Name", "Manufacturer", "NumberOfCores", "NumberOfLogicalProcessors"])
        .into_iter()
        .map(|r| CpuInfo {
            name: cell(&r, 0).string(),
            manufacturer: cell(&r, 1).string(),
            cores: cell(&r, 2).u32(),
            logical_processors: cell(&r, 3).u32(),
        })
        .collect();
    inv.gpus = select(wmi, inv, "Win32_VideoController", &["Name", "AdapterCompatibility", "DriverVersion", "DriverDate"])
        .into_iter()
        .map(|r| GpuInfo {
            name: cell(&r, 0).string(),
            vendor: cell(&r, 1).string(),
            driver_version: cell(&r, 2).string(),
            driver_date: cell(&r, 3).string().and_then(|d| cim_date(&d)),
        })
        .collect();

    let props = ["DeviceName", "DeviceClass", "DriverVersion", "DriverDate", "DriverProviderName", "Manufacturer", "IsSigned", "DeviceID"];
    let wql = "SELECT DeviceName, DeviceClass, DriverVersion, DriverDate, DriverProviderName, Manufacturer, IsSigned, DeviceID \
               FROM Win32_PnPSignedDriver \
               WHERE DeviceClass='NET' OR DeviceClass='MEDIA' OR DeviceClass='SYSTEM' OR DeviceClass='DISPLAY'";
    let rows = run(wmi, inv, "Win32_PnPSignedDriver", wql, &props, DRIVER_QUERY_TIMEOUT);

    // Devices Windows reports a problem for; a failure here only means no problem codes.
    let problems: HashMap<String, u32> = run(
        wmi,
        inv,
        "Win32_PnPEntity",
        "SELECT DeviceID, ConfigManagerErrorCode FROM Win32_PnPEntity WHERE ConfigManagerErrorCode <> 0",
        &["DeviceID", "ConfigManagerErrorCode"],
        DRIVER_QUERY_TIMEOUT,
    )
    .into_iter()
    .filter_map(|r| Some((cell(&r, 0).string()?.to_lowercase(), cell(&r, 1).u32()?)))
    .filter(|(_, code)| *code != 0)
    .collect();

    let now = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs());
    let mut drivers: Vec<DeviceDriver> = rows
        .into_iter()
        .filter_map(|r| {
            let facts = DriverFacts {
                device_name: Some(cell(&r, 0).string()?),
                device_class: cell(&r, 1).string(),
                driver_date: cell(&r, 3).string().and_then(|d| cim_date(&d)),
                provider: cell(&r, 4).string(),
                manufacturer: cell(&r, 5).string(),
                is_signed: cell(&r, 6).bool(),
                problem_code: cell(&r, 7).string().and_then(|id| problems.get(&id.to_lowercase()).copied()),
            };
            let (score, risk, reasons) = score_driver(&facts, now);
            Some(DeviceDriver {
                device_name: facts.device_name,
                device_class: facts.device_class,
                driver_version: cell(&r, 2).string(),
                driver_date: facts.driver_date,
                provider: facts.provider,
                manufacturer: facts.manufacturer,
                is_signed: facts.is_signed,
                score,
                risk,
                reasons,
                problem_code: facts.problem_code,
            })
        })
        .collect();
    drivers.sort_by(|a, b| (&a.device_class, &a.device_name).cmp(&(&b.device_class, &b.device_name)));
    drivers.dedup();
    inv.drivers = drivers;
}

/// When Windows Update last searched successfully; any failure -> `None`.
fn last_search() -> Option<String> {
    // SAFETY: COM is initialised by `collect`'s guard, which outlives these objects; the VARIANT
    // member read matches its `vt` tag.
    unsafe {
        let au: IAutomaticUpdates2 = CoCreateInstance(&AutomaticUpdates, None, CLSCTX_INPROC_SERVER).ok()?;
        let results = au.Results().ok()?;
        let v = results.LastSearchSuccessDate().ok()?;
        let inner = &v.Anonymous.Anonymous;
        (inner.vt == VT_DATE).then(|| ole_datetime(inner.Anonymous.date)).flatten()
    }
}
