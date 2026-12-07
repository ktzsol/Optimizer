//! Windows' memory manager agent (MMAgent) through its WMI provider.
//!
//! Compression, app prelaunch and page combining have no registry store, so they are
//! read and written with the same provider the `Get-MMAgent`, `Enable-MMAgent` and `Disable-MMAgent`
//! cmdlets use. The provider reports every component off while SysMain is stopped, so the components are
//! read only while it runs. SysMain is started only for a read or write, and the engine stops it again when it
//! was stopped before (see `engine::apply`). SysMain's start type is never changed here. `Get` reflects a change at once, so a
//! write is read back; the provider switches SysMain to Automatic start when it changes a component, so its
//! start type is put back afterwards.

use std::time::Duration;

use startup::com::ComGuard;

use crate::model::{MmAgentCurrent, MmAgentSet, SYSMAIN_OFF, ServiceCurrent, StartType};
use crate::svc;
use crate::wmi::Wmi;

const NAMESPACE: &str = r"Root\Microsoft\Windows\PS_MMAgent";
const CLASS: &str = "PS_MMAgent";
const SERVICE: &str = "SysMain";
const START_TIMEOUT: Duration = Duration::from_secs(20);

/// The components read from `Get`, in the order they are requested.
const PROPS: [&str; 5] = ["ApplicationLaunchPrefetching", "ApplicationPreLaunch", "MemoryCompression", "OperationAPI", "PageCombining"];

/// Reads the components. Never starts anything.
pub(crate) fn read() -> Result<MmAgentCurrent, String> {
    match svc::read(SERVICE)? {
        ServiceCurrent::NotPresent => return Ok(MmAgentCurrent::Missing),
        // Even while it still runs before a restart: the setting was turned off on purpose.
        ServiceCurrent::Start(StartType::Disabled) => return Ok(MmAgentCurrent::SysMainDisabled),
        _ => {}
    }
    if !svc::is_running(SERVICE)? {
        return Ok(MmAgentCurrent::NotRunning);
    }
    // Declared first so it outlives every COM object below.
    let _com = ComGuard::new()?;
    let wmi = Wmi::connect(NAMESPACE).map_err(|e| format!("Memory manager unavailable: {:?}", e.code()))?;
    let (code, values) = wmi.call_static_out_object(CLASS, "Get", "CmdletOutput", &PROPS)?;
    if code != 0 {
        return Err(format!("Memory manager setting failed (code {code})"));
    }
    let values: Vec<Option<bool>> = values.into_iter().map(crate::wmi::Val::bool).collect();
    // Values arrive in PROPS order. Launch prefetching (0) and OperationAPI (3) are never used, so they
    // are not required to be readable.
    let at = |i: usize| values.get(i).copied().flatten().ok_or_else(|| "Windows returned an unreadable memory manager setting".to_owned());
    let prelaunch = at(1)?;
    let memory_compression = at(2)?;
    let page_combining = at(4)?;
    Ok(MmAgentCurrent::Set(MmAgentSet { memory_compression, prelaunch, page_combining }))
}

/// Makes sure SysMain runs. A missing or disabled service is an error; a stopped one is started.
pub(crate) fn ensure_running() -> Result<(), String> {
    match svc::read(SERVICE)? {
        ServiceCurrent::NotPresent | ServiceCurrent::Start(StartType::Disabled) => return Err(SYSMAIN_OFF.to_owned()),
        _ => {}
    }
    if svc::is_running(SERVICE)? {
        return Ok(());
    }
    svc::start_and_wait(SERVICE, START_TIMEOUT).map_err(|e| format!("Couldn't start SysMain: {e}"))
}

/// Whether SysMain is running right now. A missing or disabled SysMain counts as not running.
pub(crate) fn is_running_now() -> Result<bool, String> {
    match svc::read(SERVICE)? {
        ServiceCurrent::NotPresent | ServiceCurrent::Start(StartType::Disabled) => Ok(false),
        _ => svc::is_running(SERVICE),
    }
}

/// Stops SysMain; does nothing when it is not running.
pub(crate) fn stop() -> Result<(), String> {
    if !is_running_now()? {
        return Ok(());
    }
    svc::stop_and_wait(SERVICE, START_TIMEOUT)
}

/// Writes the three components. SysMain must run (it is started when needed). `Get` reflects a change at once,
/// so the write is read back. The provider switches SysMain to Automatic start when it changes a component, so
/// its start type is put back afterwards (it is never changed by this module).
pub(crate) fn write(set: MmAgentSet) -> Result<(), String> {
    ensure_running()?;
    let start_before = svc::read(SERVICE)?;
    let written = write_components(set);
    let restored: Result<(), String> = match svc::read(SERVICE) {
        Ok(now) if now == start_before => Ok(()),
        Ok(_) => svc::write(SERVICE, &start_before),
        Err(e) => Err(e),
    }
    .map_err(|e| format!("Couldn't put SysMain's startup type back: {e}"));
    match (written, restored) {
        (Err(a), Err(b)) => return Err(format!("{a}; {b}")),
        (Err(e), Ok(())) | (Ok(()), Err(e)) => return Err(e),
        (Ok(()), Ok(())) => {}
    }
    match read()? {
        MmAgentCurrent::Set(s) if s == set => Ok(()),
        MmAgentCurrent::Set(s) => {
            Err(format!("Windows didn't keep the memory manager setting (it reads {})", crate::model::Val::MmAgent(MmAgentCurrent::Set(s)).display()))
        }
        _ => Err("Memory manager setting couldn't be read back".to_owned()),
    }
}

fn write_components(set: MmAgentSet) -> Result<(), String> {
    let components = [
        ("MemoryCompression", set.memory_compression),
        ("ApplicationPreLaunch", set.prelaunch),
        ("PageCombining", set.page_combining),
    ];
    // Declared first so it outlives every COM object below.
    let _com = ComGuard::new()?;
    let wmi = Wmi::connect(NAMESPACE).map_err(|e| format!("Memory manager unavailable: {:?}", e.code()))?;
    // A parameter set to true acts on that component; the others are left alone. OperationAPI and ApplicationLaunchPrefetching are never passed.
    for (method, wanted) in [("Enable", true), ("Disable", false)] {
        let args: Vec<(&str, bool)> = components.iter().filter(|(_, on)| *on == wanted).map(|(name, _)| (*name, true)).collect();
        if args.is_empty() {
            continue;
        }
        let code = wmi.call_static(CLASS, method, &args)?;
        if code != 0 {
            return Err(format!("Memory manager setting failed (code {code})"));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Read-only: calls `Get` directly (no SysMain check), changes nothing and needs no elevation.
    #[test]
    fn get_reads_five_booleans() {
        let _com = ComGuard::new().unwrap();
        let wmi = match Wmi::connect(NAMESPACE) {
            Ok(w) => w,
            Err(e) if e.code().0 as u32 == 0x8004100E => {
                eprintln!("skipped: the PS_MMAgent namespace is not present on this machine");
                return;
            }
            Err(e) => panic!("connect failed: {:?}", e.code()),
        };
        let start = std::time::Instant::now();
        let (code, values) = wmi.call_static_out_object(CLASS, "Get", "CmdletOutput", &PROPS).unwrap();
        let elapsed = start.elapsed();
        assert_eq!(code, 0);
        let bools: Vec<Option<bool>> = values.into_iter().map(crate::wmi::Val::bool).collect();
        eprintln!("get_reads_five_booleans: {:?} = {bools:?} in {elapsed:?}", PROPS);
        assert_eq!(bools.len(), 5);
        assert!(bools.iter().all(Option::is_some), "{bools:?}");
    }
}
