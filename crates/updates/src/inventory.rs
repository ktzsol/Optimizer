//! Builds the installed-driver inventory from WMI. Every query is independent: a failure
//! becomes a warning and the rest still run.

use std::collections::HashMap;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use core_types::{DeviceDriver, HardwareInventory};

use crate::com::ComGuard;
use crate::driver_score::{DriverFacts, score_driver};
use crate::parse::cim_date;
use crate::wmi::{Val, Wmi, cell};

const DRIVER_QUERY_TIMEOUT: Duration = Duration::from_secs(45);

fn empty_inventory(warnings: Vec<String>) -> HardwareInventory {
    HardwareInventory {
        collected_at: SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs()),
        drivers: Vec::new(),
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

fn fill_from_wmi(wmi: &Wmi, inv: &mut HardwareInventory) {
    let props = ["DeviceName", "DeviceClass", "DriverVersion", "DriverDate", "DriverProviderName", "Manufacturer", "IsSigned", "DeviceID"];
    let wql = "SELECT DeviceName, DeviceClass, DriverVersion, DriverDate, DriverProviderName, Manufacturer, IsSigned, DeviceID \
               FROM Win32_PnPSignedDriver";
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
