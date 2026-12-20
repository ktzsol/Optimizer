//! The OS access the engine needs, behind a trait so the logic can be tested with a fake.

use crate::model::{
    AdapterDns, AppxCurrent, AudioEffect, AudioEndpoint, AudioTarget, CapabilityCurrent, DisplayMode, DisplaySaved, MmAgentCurrent, MmAgentSet, FeatureCurrent, Hive, NicSaved, NicSet, NicValue, PowerCurrent, PowerLine, RegCurrent, ServiceCurrent,
    StartupItem, TaskCurrent, WcgCurrent,
};

/// Per-item outcomes of a startup-profile write.
pub(crate) type ItemResults = Result<Vec<(String, Result<(), String>)>, String>;

pub trait Backend {
    fn read_reg(&self, hive: Hive, path: &str, name: &str) -> Result<RegCurrent, String>;
    /// Path components that don't exist yet, as full paths relative to the hive, deepest first.
    fn missing_keys(&self, hive: Hive, path: &str) -> Result<Vec<String>, String>;
    /// `Absent` deletes the value (a missing value or key is fine).
    fn write_reg(&self, hive: Hive, path: &str, name: &str, value: &RegCurrent) -> Result<(), String>;
    /// Deletes the key only when it has no values and no subkeys; a missing key is fine.
    fn remove_key_if_empty(&self, hive: Hive, path: &str) -> Result<(), String>;
    fn read_service(&self, name: &str) -> Result<ServiceCurrent, String>;
    /// `Other(n)` writes the raw start type `n` with the delayed flag off.
    fn write_service(&self, name: &str, start: &ServiceCurrent) -> Result<(), String>;
    /// Whether the service is running now. A missing service is an error.
    fn service_running(&self, name: &str) -> Result<bool, String>;
    /// Sends STOP and waits (bounded) until it has stopped; already stopped is Ok.
    fn stop_service(&self, name: &str) -> Result<(), String>;
    /// Starts it and waits (bounded) until it runs; already running is Ok.
    fn start_service(&self, name: &str) -> Result<(), String>;
    fn read_task(&self, path: &str) -> Result<TaskCurrent, String>;
    fn write_task(&self, path: &str, enabled: bool) -> Result<(), String>;
    fn active_scheme(&self) -> Result<u128, String>;
    fn scheme_exists(&self, scheme: u128) -> Result<bool, String>;
    /// Every installed power plan.
    fn schemes(&self) -> Result<Vec<u128>, String>;
    fn set_active_scheme(&self, scheme: u128) -> Result<(), String>;
    /// A missing plan is fine.
    fn delete_scheme(&self, scheme: u128) -> Result<(), String>;
    /// `NotPresent` when the setting doesn't exist on this PC.
    fn read_power(&self, scheme: u128, subgroup: u128, setting: u128, line: PowerLine) -> Result<PowerCurrent, String>;
    /// Windows' default value of a power setting for this plan's type; `None` if unknown.
    fn read_power_default(&self, scheme: u128, subgroup: u128, setting: u128, line: PowerLine) -> Result<Option<u32>, String>;
    /// After writing to the active plan, re-applies it so the value takes effect.
    fn write_power(&self, scheme: u128, subgroup: u128, setting: u128, line: PowerLine, value: u32) -> Result<(), String>;
    /// Whether the hibernation file exists.
    fn read_hibernation(&self) -> Result<bool, String>;
    fn write_hibernation(&self, on: bool) -> Result<(), String>;
    /// Ok(Some(held)); Ok(None) when LSA denies the read (STATUS_ACCESS_DENIED, process not elevated).
    fn read_user_right(&self, right: &str) -> Result<Option<bool>, String>;
    fn write_user_right(&self, right: &str, on: bool) -> Result<(), String>;
    /// `Missing` when this Windows has no such feature. Pending states read as the state they will have after a restart.
    fn read_feature(&self, name: &str) -> Result<FeatureCurrent, String>;
    fn write_feature(&self, name: &str, enabled: bool) -> Result<(), String>;
    /// `name` is the identity's part before the first '~'. Needs administrator rights to read.
    fn read_capability(&self, name: &str) -> Result<CapabilityCurrent, String>;
    fn write_capability(&self, name: &str, installed: bool) -> Result<(), String>;
    /// Every hardware Ethernet / Wi-Fi adapter with its DNS servers, sorted by name. Readable without administrator rights.
    fn read_dns(&self) -> Result<Vec<AdapterDns>, String>;
    /// Set `v4` / `v6` (empty = automatic) on every adapter read_dns returns now; v6 only where the adapter's v6 is Some. All-or-nothing: on a failure, adapters already changed in this call are put back, then Err.
    fn write_dns_all(&self, v4: &[String], v6: &[String], doh: u64) -> Result<(), String>;
    /// Restore each listed adapter that still exists (by guid); adapters no longer present are skipped silently. Tries every adapter, then returns Err listing the ones that failed (if any).
    fn write_dns_adapters(&self, list: &[AdapterDns]) -> Result<(), String>;
    /// An on/off UI setting through SystemParametersInfo (`get` is its SPI_GET* code).
    fn read_spi_bool(&self, get: u32) -> Result<bool, String>;
    /// Sets it (`set_action` is the SPI_SET* code), saves it for the user and broadcasts the change, then re-reads to verify.
    fn write_spi_bool(&self, set_action: u32, on: bool) -> Result<(), String>;
    /// Automatic color management on every eligible (SDR, wide-gamut) display; `NoDisplay` when there is none.
    fn read_wcg(&self) -> Result<WcgCurrent, String>;
    /// Sets it on every eligible display; no eligible display is a no-op.
    fn write_wcg(&self, enable: bool) -> Result<(), String>;
    /// Eligible displays whose stable key is listed are turned on, every other eligible display is turned off.
    fn write_wcg_displays(&self, on_keys: &[String]) -> Result<(), String>;
    /// Which of the listed preinstalled app packages (by name) are still installed for any user or provisioned.
    fn read_appx(&self, packages: &[&str]) -> Result<AppxCurrent, String>;
    /// Removes the listed packages for all users and deprovisions them for new accounts.
    fn remove_appx(&self, packages: &[&str]) -> Result<(), String>;
    /// Deletes the "Deprovisioned" markers for the listed packages so Windows may provide them again. Reinstalls nothing.
    fn allow_appx(&self, packages: &[&str]) -> Result<(), String>;
    /// Every present physical wired adapter whose driver offers `keyword` and allows `set`, sorted by name.
    fn read_nic(&self, keyword: &str, set: NicSet) -> Result<Vec<NicValue>, String>;
    /// `op_set` picks which adapters are eligible (`read_nic(keyword, op_set)`); `target` is what is written to each
    /// (`resolve(target, adapter)`). On apply, `target == op_set`; on a revert with no saved original, `target == DriverDefault`.
    /// Tries every adapter, then returns Err listing the ones that failed.
    fn write_nic_all(&self, keyword: &str, op_set: NicSet, target: NicSet) -> Result<(), String>;
    /// Puts each saved value back on the adapter with that guid; adapters that are gone are skipped silently.
    fn write_nic_saved(&self, keyword: &str, list: &[NicSaved]) -> Result<(), String>;
    /// Every eligible external monitor (not mirrored, not Dynamic refresh, not a remote session) with its current and highest listed rate.
    fn read_display_modes(&self) -> Result<Vec<DisplayMode>, String>;
    /// Sets every eligible monitor to its highest listed rate at its current mode, dynamically: the registry keeps
    /// the old rate until `persist_display_modes`. Err lists the monitors that failed.
    fn write_display_max(&self) -> Result<(), String>;
    /// Puts each saved rate back on the monitor with that key and mode, persisting it; monitors that are gone or changed mode are skipped. An empty list does nothing.
    fn write_display_saved(&self, list: &[DisplaySaved]) -> Result<(), String>;
    /// Writes the current mode of every monitor whose current rate differs from its registry rate to the registry.
    fn persist_display_modes(&self) -> Result<(), String>;
    /// Returns every monitor whose current rate differs from its registry rate to the registry mode.
    fn reset_display_modes(&self) -> Result<(), String>;
    /// Every endpoint (any DeviceState) whose effect key already exists, sorted by name. Readable without administrator rights.
    fn read_audio(&self, effect: AudioEffect) -> Result<Vec<AudioEndpoint>, String>;
    /// Writes `stored(effect, target)` to every endpoint read_audio returns now. Tries every endpoint, then Err listing failures.
    fn write_audio_all(&self, effect: AudioEffect, target: AudioTarget) -> Result<(), String>;
    /// Puts each saved value back on the endpoint with that guid; endpoints whose key is gone are skipped silently.
    fn write_audio_saved(&self, effect: AudioEffect, list: &[AudioEndpoint]) -> Result<(), String>;
    /// Every Startup-page item that fits the profile and no other tweak owns, sorted by id. For detection and
    /// listing only: the real backend may serve a recent read (see `startup_profile`).
    fn read_startup_profile(&self) -> Result<Vec<StartupItem>, String>;
    /// The same, always freshly scanned. Everything that decides what to change or save reads this.
    fn read_startup_profile_fresh(&self) -> Result<Vec<StartupItem>, String> {
        self.read_startup_profile()
    }
    /// Switches each id on or off through the Startup service. Returns the per-id outcome; Err only if the whole call couldn't run.
    fn write_startup_profile(&self, ids: &[String], enabled: bool) -> ItemResults;
    /// The memory-manager components. Never starts anything.
    fn read_mmagent(&self) -> Result<MmAgentCurrent, String>;
    /// Starts SysMain when it is installed, not disabled and stopped. A missing or disabled SysMain is an error.
    fn ensure_sysmain_running(&self) -> Result<(), String>;
    fn write_mmagent(&self, set: MmAgentSet) -> Result<(), String>;
    /// Whether SysMain is running now. Ok(false) also when it is missing or disabled.
    fn sysmain_running(&self) -> Result<bool, String>;
    /// Stops SysMain. Does nothing (Ok) when it is not running.
    fn stop_sysmain(&self) -> Result<(), String>;
}

/// How long a service stop or start may take before the engine gives up waiting.
#[cfg(windows)]
const SERVICE_WAIT: std::time::Duration = std::time::Duration::from_secs(20);

/// The real registry, Service Control Manager and Task Scheduler.
pub struct RealBackend;

#[cfg(windows)]
impl Backend for RealBackend {
    fn read_reg(&self, hive: Hive, path: &str, name: &str) -> Result<RegCurrent, String> {
        crate::reg::read(hive, path, name)
    }
    fn missing_keys(&self, hive: Hive, path: &str) -> Result<Vec<String>, String> {
        crate::reg::missing_keys(hive, path)
    }
    fn write_reg(&self, hive: Hive, path: &str, name: &str, value: &RegCurrent) -> Result<(), String> {
        crate::reg::write(hive, path, name, value)
    }
    fn remove_key_if_empty(&self, hive: Hive, path: &str) -> Result<(), String> {
        crate::reg::remove_key_if_empty(hive, path)
    }
    fn read_service(&self, name: &str) -> Result<ServiceCurrent, String> {
        crate::svc::read(name)
    }
    fn write_service(&self, name: &str, start: &ServiceCurrent) -> Result<(), String> {
        crate::svc::write(name, start)
    }
    fn service_running(&self, name: &str) -> Result<bool, String> {
        crate::svc::is_running(name)
    }
    fn stop_service(&self, name: &str) -> Result<(), String> {
        crate::svc::stop_and_wait(name, SERVICE_WAIT)
    }
    fn start_service(&self, name: &str) -> Result<(), String> {
        crate::svc::start_and_wait(name, SERVICE_WAIT)
    }
    fn read_task(&self, path: &str) -> Result<TaskCurrent, String> {
        crate::task::read(path)
    }
    fn write_task(&self, path: &str, enabled: bool) -> Result<(), String> {
        crate::task::write(path, enabled)
    }
    fn active_scheme(&self) -> Result<u128, String> {
        crate::power::active_scheme()
    }
    fn scheme_exists(&self, scheme: u128) -> Result<bool, String> {
        crate::power::scheme_exists(scheme)
    }
    fn schemes(&self) -> Result<Vec<u128>, String> {
        crate::power::schemes()
    }
    fn set_active_scheme(&self, scheme: u128) -> Result<(), String> {
        crate::power::set_active_scheme(scheme)
    }
    fn delete_scheme(&self, scheme: u128) -> Result<(), String> {
        crate::power::delete_scheme(scheme)
    }
    fn read_power(&self, scheme: u128, subgroup: u128, setting: u128, line: PowerLine) -> Result<PowerCurrent, String> {
        crate::power::read_power(scheme, subgroup, setting, line)
    }
    fn read_power_default(&self, scheme: u128, subgroup: u128, setting: u128, line: PowerLine) -> Result<Option<u32>, String> {
        crate::power::read_power_default(scheme, subgroup, setting, line)
    }
    fn write_power(&self, scheme: u128, subgroup: u128, setting: u128, line: PowerLine, value: u32) -> Result<(), String> {
        crate::power::write_power(scheme, subgroup, setting, line, value)
    }
    fn read_hibernation(&self) -> Result<bool, String> {
        crate::power::read_hibernation()
    }
    fn write_hibernation(&self, on: bool) -> Result<(), String> {
        crate::power::write_hibernation(on)
    }
    fn read_user_right(&self, right: &str) -> Result<Option<bool>, String> {
        crate::user_rights::read(right)
    }
    fn write_user_right(&self, right: &str, on: bool) -> Result<(), String> {
        crate::user_rights::write(right, on)
    }
    fn read_feature(&self, name: &str) -> Result<FeatureCurrent, String> {
        crate::dism::read_feature(name)
    }
    fn write_feature(&self, name: &str, enabled: bool) -> Result<(), String> {
        crate::dism::write_feature(name, enabled)
    }
    fn read_capability(&self, name: &str) -> Result<CapabilityCurrent, String> {
        crate::dism::read_capability(name)
    }
    fn write_capability(&self, name: &str, installed: bool) -> Result<(), String> {
        crate::dism::write_capability(name, installed)
    }
    fn read_dns(&self) -> Result<Vec<AdapterDns>, String> {
        crate::dns::read_dns()
    }
    fn write_dns_all(&self, v4: &[String], v6: &[String], doh: u64) -> Result<(), String> {
        crate::dns::write_dns_all(v4, v6, doh)
    }
    fn write_dns_adapters(&self, list: &[AdapterDns]) -> Result<(), String> {
        crate::dns::write_dns_adapters(list)
    }
    fn read_spi_bool(&self, get: u32) -> Result<bool, String> {
        crate::spi::read_bool(get)
    }
    fn write_spi_bool(&self, set_action: u32, on: bool) -> Result<(), String> {
        crate::spi::write_bool(set_action, on)
    }
    fn read_wcg(&self) -> Result<WcgCurrent, String> {
        Ok(crate::display::read_wcg())
    }
    fn write_wcg(&self, enable: bool) -> Result<(), String> {
        crate::display::write_wcg(enable)
    }
    fn write_wcg_displays(&self, on_keys: &[String]) -> Result<(), String> {
        crate::display::write_wcg_displays(on_keys)
    }
    fn read_appx(&self, packages: &[&str]) -> Result<AppxCurrent, String> {
        crate::appx::read(packages)
    }
    fn remove_appx(&self, packages: &[&str]) -> Result<(), String> {
        crate::appx::remove(packages)
    }
    fn allow_appx(&self, packages: &[&str]) -> Result<(), String> {
        crate::appx::allow(packages)
    }
    fn read_nic(&self, keyword: &str, set: NicSet) -> Result<Vec<NicValue>, String> {
        crate::nic::read(keyword, set)
    }
    fn write_nic_all(&self, keyword: &str, op_set: NicSet, target: NicSet) -> Result<(), String> {
        crate::nic::write_all(keyword, op_set, target)
    }
    fn write_nic_saved(&self, keyword: &str, list: &[NicSaved]) -> Result<(), String> {
        crate::nic::write_saved(keyword, list)
    }
    fn read_display_modes(&self) -> Result<Vec<DisplayMode>, String> {
        crate::display_mode::read()
    }
    fn write_display_max(&self) -> Result<(), String> {
        crate::display_mode::write_max()
    }
    fn write_display_saved(&self, list: &[DisplaySaved]) -> Result<(), String> {
        crate::display_mode::write_saved(list)
    }
    fn persist_display_modes(&self) -> Result<(), String> {
        crate::display_mode::persist()
    }
    fn reset_display_modes(&self) -> Result<(), String> {
        crate::display_mode::reset_to_registry()
    }
    fn read_audio(&self, effect: AudioEffect) -> Result<Vec<AudioEndpoint>, String> {
        crate::audio::read(effect)
    }
    fn write_audio_all(&self, effect: AudioEffect, target: AudioTarget) -> Result<(), String> {
        crate::audio::write_all(effect, target)
    }
    fn write_audio_saved(&self, effect: AudioEffect, list: &[AudioEndpoint]) -> Result<(), String> {
        crate::audio::write_saved(effect, list)
    }
    fn read_startup_profile(&self) -> Result<Vec<StartupItem>, String> {
        crate::startup_profile::read()
    }
    fn read_startup_profile_fresh(&self) -> Result<Vec<StartupItem>, String> {
        crate::startup_profile::read_fresh()
    }
    fn write_startup_profile(&self, ids: &[String], enabled: bool) -> ItemResults {
        crate::startup_profile::write(ids, enabled)
    }
    fn read_mmagent(&self) -> Result<MmAgentCurrent, String> {
        crate::mmagent::read()
    }
    fn ensure_sysmain_running(&self) -> Result<(), String> {
        crate::mmagent::ensure_running()
    }
    fn write_mmagent(&self, set: MmAgentSet) -> Result<(), String> {
        crate::mmagent::write(set)
    }
    fn sysmain_running(&self) -> Result<bool, String> {
        crate::mmagent::is_running_now()
    }
    fn stop_sysmain(&self) -> Result<(), String> {
        crate::mmagent::stop()
    }
}

#[cfg(not(windows))]
const UNSUPPORTED: &str = "Windows only";

#[cfg(not(windows))]
impl Backend for RealBackend {
    fn read_reg(&self, _: Hive, _: &str, _: &str) -> Result<RegCurrent, String> {
        Err(UNSUPPORTED.to_owned())
    }
    fn missing_keys(&self, _: Hive, _: &str) -> Result<Vec<String>, String> {
        Err(UNSUPPORTED.to_owned())
    }
    fn write_reg(&self, _: Hive, _: &str, _: &str, _: &RegCurrent) -> Result<(), String> {
        Err(UNSUPPORTED.to_owned())
    }
    fn remove_key_if_empty(&self, _: Hive, _: &str) -> Result<(), String> {
        Err(UNSUPPORTED.to_owned())
    }
    fn read_service(&self, _: &str) -> Result<ServiceCurrent, String> {
        Err(UNSUPPORTED.to_owned())
    }
    fn write_service(&self, _: &str, _: &ServiceCurrent) -> Result<(), String> {
        Err(UNSUPPORTED.to_owned())
    }
    fn service_running(&self, _: &str) -> Result<bool, String> {
        Err(UNSUPPORTED.to_owned())
    }
    fn stop_service(&self, _: &str) -> Result<(), String> {
        Err(UNSUPPORTED.to_owned())
    }
    fn start_service(&self, _: &str) -> Result<(), String> {
        Err(UNSUPPORTED.to_owned())
    }
    fn read_task(&self, _: &str) -> Result<TaskCurrent, String> {
        Err(UNSUPPORTED.to_owned())
    }
    fn write_task(&self, _: &str, _: bool) -> Result<(), String> {
        Err(UNSUPPORTED.to_owned())
    }
    fn active_scheme(&self) -> Result<u128, String> {
        Err(UNSUPPORTED.to_owned())
    }
    fn scheme_exists(&self, _: u128) -> Result<bool, String> {
        Err(UNSUPPORTED.to_owned())
    }
    fn schemes(&self) -> Result<Vec<u128>, String> {
        Err(UNSUPPORTED.to_owned())
    }
    fn set_active_scheme(&self, _: u128) -> Result<(), String> {
        Err(UNSUPPORTED.to_owned())
    }
    fn delete_scheme(&self, _: u128) -> Result<(), String> {
        Err(UNSUPPORTED.to_owned())
    }
    fn read_power(&self, _: u128, _: u128, _: u128, _: PowerLine) -> Result<PowerCurrent, String> {
        Err(UNSUPPORTED.to_owned())
    }
    fn read_power_default(&self, _: u128, _: u128, _: u128, _: PowerLine) -> Result<Option<u32>, String> {
        Err(UNSUPPORTED.to_owned())
    }
    fn write_power(&self, _: u128, _: u128, _: u128, _: PowerLine, _: u32) -> Result<(), String> {
        Err(UNSUPPORTED.to_owned())
    }
    fn read_hibernation(&self) -> Result<bool, String> {
        Err(UNSUPPORTED.to_owned())
    }
    fn write_hibernation(&self, _: bool) -> Result<(), String> {
        Err(UNSUPPORTED.to_owned())
    }
    fn read_user_right(&self, _: &str) -> Result<Option<bool>, String> {
        Err(UNSUPPORTED.to_owned())
    }
    fn write_user_right(&self, _: &str, _: bool) -> Result<(), String> {
        Err(UNSUPPORTED.to_owned())
    }
    fn read_feature(&self, _: &str) -> Result<FeatureCurrent, String> {
        Err(UNSUPPORTED.to_owned())
    }
    fn write_feature(&self, _: &str, _: bool) -> Result<(), String> {
        Err(UNSUPPORTED.to_owned())
    }
    fn read_capability(&self, _: &str) -> Result<CapabilityCurrent, String> {
        Err(UNSUPPORTED.to_owned())
    }
    fn write_capability(&self, _: &str, _: bool) -> Result<(), String> {
        Err(UNSUPPORTED.to_owned())
    }
    fn read_dns(&self) -> Result<Vec<AdapterDns>, String> {
        Err(UNSUPPORTED.to_owned())
    }
    fn write_dns_all(&self, _: &[String], _: &[String], _: u64) -> Result<(), String> {
        Err(UNSUPPORTED.to_owned())
    }
    fn write_dns_adapters(&self, _: &[AdapterDns]) -> Result<(), String> {
        Err(UNSUPPORTED.to_owned())
    }
    fn read_spi_bool(&self, _: u32) -> Result<bool, String> {
        Err(UNSUPPORTED.to_owned())
    }
    fn write_spi_bool(&self, _: u32, _: bool) -> Result<(), String> {
        Err(UNSUPPORTED.to_owned())
    }
    fn read_wcg(&self) -> Result<WcgCurrent, String> {
        Err(UNSUPPORTED.to_owned())
    }
    fn write_wcg(&self, _: bool) -> Result<(), String> {
        Err(UNSUPPORTED.to_owned())
    }
    fn write_wcg_displays(&self, _: &[String]) -> Result<(), String> {
        Err(UNSUPPORTED.to_owned())
    }
    fn read_appx(&self, _: &[&str]) -> Result<AppxCurrent, String> {
        Err(UNSUPPORTED.to_owned())
    }
    fn remove_appx(&self, _: &[&str]) -> Result<(), String> {
        Err(UNSUPPORTED.to_owned())
    }
    fn allow_appx(&self, _: &[&str]) -> Result<(), String> {
        Err(UNSUPPORTED.to_owned())
    }
    fn read_nic(&self, _: &str, _: NicSet) -> Result<Vec<NicValue>, String> {
        Err(UNSUPPORTED.to_owned())
    }
    fn write_nic_all(&self, _: &str, _: NicSet, _: NicSet) -> Result<(), String> {
        Err(UNSUPPORTED.to_owned())
    }
    fn write_nic_saved(&self, _: &str, _: &[NicSaved]) -> Result<(), String> {
        Err(UNSUPPORTED.to_owned())
    }
    fn read_display_modes(&self) -> Result<Vec<DisplayMode>, String> {
        Ok(Vec::new())
    }
    fn write_display_max(&self) -> Result<(), String> {
        Ok(())
    }
    fn write_display_saved(&self, _: &[DisplaySaved]) -> Result<(), String> {
        Ok(())
    }
    fn persist_display_modes(&self) -> Result<(), String> {
        Ok(())
    }
    fn reset_display_modes(&self) -> Result<(), String> {
        Ok(())
    }
    fn read_audio(&self, _: AudioEffect) -> Result<Vec<AudioEndpoint>, String> {
        Err(UNSUPPORTED.to_owned())
    }
    fn write_audio_all(&self, _: AudioEffect, _: AudioTarget) -> Result<(), String> {
        Err(UNSUPPORTED.to_owned())
    }
    fn write_audio_saved(&self, _: AudioEffect, _: &[AudioEndpoint]) -> Result<(), String> {
        Err(UNSUPPORTED.to_owned())
    }
    fn read_startup_profile(&self) -> Result<Vec<StartupItem>, String> {
        Err(UNSUPPORTED.to_owned())
    }
    fn write_startup_profile(&self, _: &[String], _: bool) -> ItemResults {
        Err(UNSUPPORTED.to_owned())
    }
    fn read_mmagent(&self) -> Result<MmAgentCurrent, String> {
        Err(UNSUPPORTED.to_owned())
    }
    fn ensure_sysmain_running(&self) -> Result<(), String> {
        Err(UNSUPPORTED.to_owned())
    }
    fn write_mmagent(&self, _: MmAgentSet) -> Result<(), String> {
        Err(UNSUPPORTED.to_owned())
    }
    fn sysmain_running(&self) -> Result<bool, String> {
        Ok(false)
    }
    fn stop_sysmain(&self) -> Result<(), String> {
        Ok(())
    }
}

/// An in-memory registry, service table, task table and power state for tests.
#[cfg(test)]
pub(crate) mod fake {
    use std::collections::{BTreeSet, HashMap};
    use std::sync::{Arc, Mutex};

    use super::*;
    use crate::model::{NicParams, Op, StartType, fmt_guid};

    /// One wired adapter of the fake: values and driver params by lowercase keyword.
    #[derive(Clone)]
    struct FakeNic {
        guid: String,
        name: String,
        subkey: String,
        values: HashMap<String, RegCurrent>,
        params: HashMap<String, NicParams>,
        cores: u32,
    }

    #[derive(Default)]
    struct State {
        nics: Vec<FakeNic>,
        keys: BTreeSet<String>,
        values: HashMap<String, RegCurrent>,
        services: HashMap<String, ServiceCurrent>,
        tasks: HashMap<String, TaskCurrent>,
        schemes: BTreeSet<u128>,
        active: u128,
        /// Keyed by plan, subgroup, setting and `line == Ac`.
        power: HashMap<(u128, u128, u128, bool), u32>,
        power_defaults: HashMap<(u128, u128, u128, bool), u32>,
        hibernation: bool,
        /// Lowercased right name to whether the account holds it; missing = not held.
        user_rights: HashMap<String, bool>,
        /// `read_user_right` reports "access denied" (not elevated).
        user_rights_unreadable: bool,
        features: HashMap<String, FeatureCurrent>,
        capabilities: HashMap<String, CapabilityCurrent>,
        dns: Vec<AdapterDns>,
        /// Keyed by the SPI_GET* code; a setting that was never set reads as on (Windows' default).
        spi: HashMap<u32, bool>,
        /// `None` = no eligible display.
        wcg: Option<bool>,
        /// The eligible external monitors.
        displays: Vec<DisplayMode>,
        /// `write_display_max` fails right after changing the first monitor.
        fail_display_after_first: bool,
        /// `read_display_modes` returns an empty list (a monitor re-initialising after a mode change).
        displays_unreadable: bool,
        /// How many `persist_display_modes` / `reset_display_modes` calls succeeded or were made.
        persists: usize,
        resets: usize,
        /// Audio endpoints with their effect value.
        audio: Vec<(AudioEffect, AudioEndpoint)>,
        /// Startup-profile items.
        startup: Vec<StartupItem>,
        /// Startup ids whose write fails.
        startup_fail: BTreeSet<String>,
        /// Names of the preinstalled app packages that are present.
        appx: Vec<String>,
        /// Whether `allow_appx` was called.
        appx_allowed: bool,
        /// Lowercase value name, service name, task path or power target whose write should fail.
        fail_on: Option<String>,
        /// `read_nic` fails.
        nic_reads_fail: bool,
        /// The memory-manager components.
        mm: MmFake,
        /// Per-service running state by lowercase name. A service not listed is stopped, except SysMain (running).
        running: HashMap<String, bool>,
        /// Lowercase names of services whose `write_service` reports Ok and changes nothing.
        ignore_service_writes: BTreeSet<String>,
        /// Lowercase names of services whose `stop_service` fails.
        fail_service_stop: BTreeSet<String>,
        /// `write_startup_profile` reports Ok and changes nothing.
        ignore_startup_writes: bool,
        calls: Vec<String>,
    }

    impl State {
        fn is_running(&self, name: &str) -> bool {
            let key = name.to_lowercase();
            let default = key == "sysmain";
            self.running.get(&key).copied().unwrap_or(default)
        }
    }

    /// The fake's memory-manager components. SysMain's start type and running state are not here: they come from
    /// the ordinary service tables, so applying "Turn off SysMain" through the fake affects them.
    struct MmFake {
        /// The components (default: Windows' own, all on).
        mmagent: MmAgentSet,
        /// A write applies only its Enable half, then fails.
        fail_after_enable: bool,
    }

    impl Default for MmFake {
        fn default() -> Self {
            MmFake { mmagent: crate::model::MMAGENT_WINDOWS_DEFAULT, fail_after_enable: false }
        }
    }

    type Hook = Box<dyn Fn() + Send + Sync>;

    /// Clones share state, so a test can keep a handle after boxing one into a service.
    #[derive(Clone, Default)]
    pub(crate) struct FakeBackend {
        state: Arc<Mutex<State>>,
        on_write: Arc<Mutex<Option<Hook>>>,
    }

    fn hive_tag(hive: Hive) -> &'static str {
        match hive {
            Hive::Hklm => "hklm",
            Hive::Hkcu => "hkcu",
        }
    }

    fn key_id(hive: Hive, path: &str) -> String {
        format!("{}|{}", hive_tag(hive), path.to_lowercase())
    }

    fn value_id(hive: Hive, path: &str, name: &str) -> String {
        format!("{}|{}", key_id(hive, path), name.to_lowercase())
    }

    impl FakeBackend {
        fn state(&self) -> std::sync::MutexGuard<'_, State> {
            self.state.lock().unwrap()
        }

        pub(crate) fn set_reg(&self, hive: Hive, path: &str, name: &str, value: RegCurrent) {
            let mut s = self.state();
            create_keys(&mut s, hive, path);
            s.values.insert(value_id(hive, path, name), value);
        }

        pub(crate) fn reg(&self, hive: Hive, path: &str, name: &str) -> RegCurrent {
            self.read_reg(hive, path, name).unwrap()
        }

        pub(crate) fn has_key(&self, hive: Hive, path: &str) -> bool {
            self.state().keys.contains(&key_id(hive, path))
        }

        pub(crate) fn set_service(&self, name: &str, value: ServiceCurrent) {
            self.state().services.insert(name.to_lowercase(), value);
        }

        pub(crate) fn service(&self, name: &str) -> ServiceCurrent {
            self.read_service(name).unwrap()
        }

        /// Sets whether SysMain is in the running state (models a start, a stop or a reboot).
        pub(crate) fn set_sysmain_running(&self, running: bool) {
            self.set_service_running("sysmain", running);
        }

        pub(crate) fn sysmain_running(&self) -> bool {
            self.service_is_running("sysmain")
        }

        /// Sets whether a service is in the running state (models a start, a stop or a reboot).
        pub(crate) fn set_service_running(&self, name: &str, running: bool) {
            self.state().running.insert(name.to_lowercase(), running);
        }

        /// Whether a service is in the running state; a service never set reads as stopped (SysMain as running).
        pub(crate) fn service_is_running(&self, name: &str) -> bool {
            self.state().is_running(name)
        }

        /// `write_service` for this service reports Ok but leaves it as it is, as when Windows doesn't take the change.
        pub(crate) fn ignore_service_writes(&self, name: &str) {
            self.state().ignore_service_writes.insert(name.to_lowercase());
        }

        /// `stop_service` for this service fails.
        pub(crate) fn fail_service_stop(&self, name: &str) {
            self.state().fail_service_stop.insert(name.to_lowercase());
        }

        /// `write_startup_profile` reports Ok for every id but changes nothing.
        pub(crate) fn ignore_startup_writes(&self) {
            self.state().ignore_startup_writes = true;
        }

        pub(crate) fn set_mmagent(&self, set: MmAgentSet) {
            self.state().mm.mmagent = set;
        }

        pub(crate) fn mmagent(&self) -> MmAgentSet {
            self.state().mm.mmagent
        }

        /// The next `write_mmagent` applies only its Enable half, then fails (one shot, so a roll-back can write).
        pub(crate) fn fail_mmagent_after_enable(&self, on: bool) {
            self.state().mm.fail_after_enable = on;
        }

        /// How many `write_mmagent` calls have been logged.
        pub(crate) fn mmagent_writes(&self) -> usize {
            self.state().calls.iter().filter(|c| c.starts_with("write_mmagent")).count()
        }

        pub(crate) fn set_task(&self, path: &str, value: TaskCurrent) {
            self.state().tasks.insert(path.to_lowercase(), value);
        }

        pub(crate) fn task(&self, path: &str) -> TaskCurrent {
            self.read_task(path).unwrap()
        }

        /// Makes the next writes to this value name, service name, task path or power target fail.
        /// Power targets: `power` (write_power), `plan` (set_active_scheme),
        /// `plan-delete` (delete_scheme), `hibernation` and `userright`.
        pub(crate) fn fail_writes_to(&self, target: &str) {
            self.state().fail_on = Some(target.to_lowercase());
        }

        /// Installs a plan. The fake starts with none, so a test seeds exactly what it needs.
        pub(crate) fn add_scheme(&self, scheme: u128) {
            self.state().schemes.insert(scheme);
        }

        pub(crate) fn has_scheme(&self, scheme: u128) -> bool {
            self.state().schemes.contains(&scheme)
        }

        /// Installs the plan and makes it active.
        pub(crate) fn set_active(&self, scheme: u128) {
            let mut s = self.state();
            s.schemes.insert(scheme);
            s.active = scheme;
        }

        pub(crate) fn active(&self) -> u128 {
            self.state().active
        }

        pub(crate) fn set_power(&self, scheme: u128, subgroup: u128, setting: u128, line: PowerLine, value: u32) {
            self.state().power.insert((scheme, subgroup, setting, line == PowerLine::Ac), value);
        }

        pub(crate) fn set_power_default(&self, scheme: u128, subgroup: u128, setting: u128, line: PowerLine, value: u32) {
            self.state().power_defaults.insert((scheme, subgroup, setting, line == PowerLine::Ac), value);
        }

        pub(crate) fn power(&self, scheme: u128, subgroup: u128, setting: u128, line: PowerLine) -> PowerCurrent {
            self.read_power(scheme, subgroup, setting, line).unwrap()
        }

        pub(crate) fn set_hibernation(&self, on: bool) {
            self.state().hibernation = on;
        }

        pub(crate) fn hibernation(&self) -> bool {
            self.state().hibernation
        }

        pub(crate) fn set_user_right(&self, right: &str, on: bool) {
            self.state().user_rights.insert(right.to_lowercase(), on);
        }

        pub(crate) fn user_right(&self, right: &str) -> bool {
            self.state().user_rights.get(&right.to_lowercase()).copied().unwrap_or(false)
        }

        pub(crate) fn set_user_rights_unreadable(&self, on: bool) {
            self.state().user_rights_unreadable = on;
        }

        pub(crate) fn set_feature(&self, name: &str, value: FeatureCurrent) {
            self.state().features.insert(name.to_lowercase(), value);
        }

        pub(crate) fn feature(&self, name: &str) -> FeatureCurrent {
            self.read_feature(name).unwrap()
        }

        pub(crate) fn set_capability(&self, name: &str, value: CapabilityCurrent) {
            self.state().capabilities.insert(name.to_lowercase(), value);
        }

        pub(crate) fn capability(&self, name: &str) -> CapabilityCurrent {
            self.read_capability(name).unwrap()
        }

        pub(crate) fn set_dns(&self, adapters: Vec<AdapterDns>) {
            self.state().dns = adapters;
        }

        pub(crate) fn dns(&self) -> Vec<AdapterDns> {
            self.state().dns.clone()
        }

        pub(crate) fn set_spi(&self, get: u32, on: bool) {
            self.state().spi.insert(get, on);
        }

        pub(crate) fn spi(&self, get: u32) -> bool {
            self.state().spi.get(&get).copied().unwrap_or(true)
        }

        pub(crate) fn set_wcg(&self, value: Option<bool>) {
            self.state().wcg = value;
        }

        pub(crate) fn set_displays(&self, list: Vec<DisplayMode>) {
            self.state().displays = list;
        }

        pub(crate) fn displays(&self) -> Vec<DisplayMode> {
            self.state().displays.clone()
        }

        /// Makes `read_display_modes` return an empty list (or reads normally again).
        pub(crate) fn set_displays_unreadable(&self, on: bool) {
            self.state().displays_unreadable = on;
        }

        /// How many `persist_display_modes` calls went through.
        pub(crate) fn persists(&self) -> usize {
            self.state().persists
        }

        /// How many `reset_display_modes` calls were made.
        pub(crate) fn resets(&self) -> usize {
            self.state().resets
        }

        /// Makes `write_display_max` fail after it has changed the first monitor.
        pub(crate) fn fail_display_max_after_first(&self) {
            self.state().fail_display_after_first = true;
        }

        pub(crate) fn set_appx(&self, names: &[&str]) {
            self.state().appx = names.iter().map(|n| (*n).to_owned()).collect();
        }

        pub(crate) fn appx(&self) -> Vec<String> {
            self.state().appx.clone()
        }

        pub(crate) fn appx_allowed(&self) -> bool {
            self.state().appx_allowed
        }

        /// Adds a wired adapter; each entry is (keyword, what the driver declares for it, the current value).
        /// Pass `NicParams::Bits` for PnPCapabilities. The subkey is made from the adapter's position.
        pub(crate) fn add_nic(&self, guid: &str, name: &str, cores: u32, keywords: &[(&str, NicParams, RegCurrent)]) {
            assert!(cores >= 1, "an adapter has at least one core");
            let mut s = self.state();
            let subkey = format!("{:04}", s.nics.len() + 1);
            let mut nic = FakeNic {
                guid: guid.to_owned(),
                name: name.to_owned(),
                subkey,
                values: HashMap::new(),
                params: HashMap::new(),
                cores,
            };
            for (keyword, params, value) in keywords {
                nic.params.insert(keyword.to_ascii_lowercase(), params.clone());
                if *value != RegCurrent::Absent {
                    nic.values.insert(keyword.to_ascii_lowercase(), value.clone());
                }
            }
            s.nics.push(nic);
        }

        /// The adapters offering `keyword`, ignoring `fail_nic_reads` (the fake's own writes use it).
        fn nic_read(&self, keyword: &str, set: NicSet) -> Result<Vec<NicValue>, String> {
            let lower = keyword.to_ascii_lowercase();
            let s = self.state();
            Ok(s.nics
                .iter()
                .filter_map(|n| {
                    let params = if matches!(set, NicSet::OrBits(_)) { NicParams::Bits } else { n.params.get(&lower)?.clone() };
                    let value = n.values.get(&lower).cloned().unwrap_or(RegCurrent::Absent);
                    let a = NicValue {
                        guid: n.guid.clone(),
                        name: n.name.clone(),
                        subkey: n.subkey.clone(),
                        value,
                        params,
                        cores: n.cores,
                    };
                    crate::nic::resolve(set, &a).is_some().then_some(a)
                })
                .collect())
        }

        /// Makes every later `read_nic` fail (writes still work).
        pub(crate) fn fail_nic_reads(&self) {
            self.state().nic_reads_fail = true;
        }

        /// Sets one adapter's value for a keyword, as if something outside the app changed it.
        pub(crate) fn set_nic_value(&self, guid: &str, keyword: &str, value: RegCurrent) {
            let mut s = self.state();
            let nic = s.nics.iter_mut().find(|n| n.guid == guid).expect("no such fake adapter");
            if value == RegCurrent::Absent {
                nic.values.remove(&keyword.to_ascii_lowercase());
            } else {
                nic.values.insert(keyword.to_ascii_lowercase(), value);
            }
        }

        pub(crate) fn nic_value(&self, guid: &str, keyword: &str) -> RegCurrent {
            let s = self.state();
            let nic = s.nics.iter().find(|n| n.guid == guid).expect("no such fake adapter");
            nic.values.get(&keyword.to_ascii_lowercase()).cloned().unwrap_or(RegCurrent::Absent)
        }

        /// Adds an audio endpoint for `effect` with its current value.
        pub(crate) fn add_audio(&self, effect: AudioEffect, guid: &str, name: &str, value: RegCurrent) {
            self.state().audio.push((effect, AudioEndpoint { guid: guid.to_owned(), name: name.to_owned(), value }));
        }

        pub(crate) fn audio_value(&self, effect: AudioEffect, guid: &str) -> RegCurrent {
            let s = self.state();
            let (_, e) = s.audio.iter().find(|(f, e)| *f == effect && e.guid.eq_ignore_ascii_case(guid)).expect("no such fake endpoint");
            e.value.clone()
        }

        /// Adds a startup-profile item.
        pub(crate) fn add_startup(&self, id: &str, name: &str, enabled: bool) {
            self.state().startup.push(StartupItem { id: id.to_owned(), name: name.to_owned(), enabled });
        }

        /// Makes every later write of this startup id fail.
        pub(crate) fn fail_startup(&self, id: &str) {
            self.state().startup_fail.insert(id.to_owned());
        }

        pub(crate) fn clear_startup_fail(&self) {
            self.state().startup_fail.clear();
        }

        /// Sets a startup item as if the user toggled it outside the tweak.
        pub(crate) fn set_startup_enabled(&self, id: &str, enabled: bool) {
            self.state().startup.iter_mut().find(|i| i.id == id).expect("no such fake startup item").enabled = enabled;
        }

        pub(crate) fn calls(&self) -> Vec<String> {
            self.state().calls.clone()
        }

        pub(crate) fn on_write(&self, hook: impl Fn() + Send + Sync + 'static) {
            *self.on_write.lock().unwrap() = Some(Box::new(hook));
        }

        fn before_write(&self, call: String, target: &str) -> Result<(), String> {
            if let Some(hook) = self.on_write.lock().unwrap().as_ref() {
                hook();
            }
            let mut s = self.state();
            s.calls.push(call);
            if s.fail_on.as_deref() == Some(&target.to_lowercase()) {
                return Err("Access is denied".to_owned());
            }
            Ok(())
        }
    }

    fn create_keys(s: &mut State, hive: Hive, path: &str) {
        let parts: Vec<&str> = path.split('\\').collect();
        for i in 1..=parts.len() {
            s.keys.insert(key_id(hive, &parts[..i].join("\\")));
        }
    }

    impl Backend for FakeBackend {
        fn read_reg(&self, hive: Hive, path: &str, name: &str) -> Result<RegCurrent, String> {
            Ok(self.state().values.get(&value_id(hive, path, name)).cloned().unwrap_or(RegCurrent::Absent))
        }

        fn missing_keys(&self, hive: Hive, path: &str) -> Result<Vec<String>, String> {
            let s = self.state();
            let parts: Vec<&str> = path.split('\\').collect();
            let missing: Vec<String> = (1..=parts.len())
                .map(|i| parts[..i].join("\\"))
                .filter(|p| !s.keys.contains(&key_id(hive, p)))
                .collect();
            Ok(missing.into_iter().rev().collect())
        }

        fn write_reg(&self, hive: Hive, path: &str, name: &str, value: &RegCurrent) -> Result<(), String> {
            self.before_write(format!("write_reg {}", value_id(hive, path, name)), name)?;
            let mut s = self.state();
            if *value == RegCurrent::Absent {
                s.values.remove(&value_id(hive, path, name));
            } else {
                create_keys(&mut s, hive, path);
                s.values.insert(value_id(hive, path, name), value.clone());
            }
            Ok(())
        }

        fn remove_key_if_empty(&self, hive: Hive, path: &str) -> Result<(), String> {
            let mut s = self.state();
            s.calls.push(format!("remove_key {}", key_id(hive, path)));
            let id = key_id(hive, path);
            let sub_prefix = format!("{id}\\");
            let value_prefix = format!("{id}|");
            let has_content = s.keys.iter().any(|k| k.starts_with(&sub_prefix))
                || s.values.keys().any(|v| v.starts_with(&value_prefix));
            if !has_content {
                s.keys.remove(&id);
            }
            Ok(())
        }

        fn read_service(&self, name: &str) -> Result<ServiceCurrent, String> {
            Ok(self.state().services.get(&name.to_lowercase()).copied().unwrap_or(ServiceCurrent::NotPresent))
        }

        fn write_service(&self, name: &str, start: &ServiceCurrent) -> Result<(), String> {
            self.before_write(format!("write_service {}", name.to_lowercase()), name)?;
            let mut s = self.state();
            if !s.ignore_service_writes.contains(&name.to_lowercase()) {
                s.services.insert(name.to_lowercase(), *start);
            }
            Ok(())
        }

        fn service_running(&self, name: &str) -> Result<bool, String> {
            let s = self.state();
            match s.services.get(&name.to_lowercase()) {
                None | Some(ServiceCurrent::NotPresent) => Err("the service isn't installed".to_owned()),
                Some(_) => Ok(s.is_running(name)),
            }
        }

        fn stop_service(&self, name: &str) -> Result<(), String> {
            let mut s = self.state();
            s.calls.push(format!("stop_service:{name}"));
            if s.fail_service_stop.contains(&name.to_lowercase()) {
                return Err("it didn't stop in time".to_owned());
            }
            s.running.insert(name.to_lowercase(), false);
            Ok(())
        }

        fn start_service(&self, name: &str) -> Result<(), String> {
            let mut s = self.state();
            s.calls.push(format!("start_service:{name}"));
            s.running.insert(name.to_lowercase(), true);
            Ok(())
        }

        fn read_mmagent(&self) -> Result<MmAgentCurrent, String> {
            let s = self.state();
            Ok(match s.services.get("sysmain").copied().unwrap_or(ServiceCurrent::NotPresent) {
                ServiceCurrent::NotPresent => MmAgentCurrent::Missing,
                ServiceCurrent::Start(StartType::Disabled) => MmAgentCurrent::SysMainDisabled,
                _ if !s.is_running("sysmain") => MmAgentCurrent::NotRunning,
                _ => MmAgentCurrent::Set(s.mm.mmagent),
            })
        }

        fn ensure_sysmain_running(&self) -> Result<(), String> {
            let mut s = self.state();
            match s.services.get("sysmain").copied().unwrap_or(ServiceCurrent::NotPresent) {
                ServiceCurrent::NotPresent | ServiceCurrent::Start(StartType::Disabled) => Err(crate::model::SYSMAIN_OFF.to_owned()),
                _ => {
                    s.running.insert("sysmain".to_owned(), true);
                    Ok(())
                }
            }
        }

        fn write_mmagent(&self, set: MmAgentSet) -> Result<(), String> {
            self.ensure_sysmain_running()?;
            self.before_write(format!("write_mmagent {set:?}"), "mmagent")?;
            let mut s = self.state();
            let current = s.mm.mmagent;
            // Enable half first (true components), then the Disable half (false components).
            s.mm.mmagent = MmAgentSet {
                memory_compression: current.memory_compression || set.memory_compression,
                prelaunch: current.prelaunch || set.prelaunch,
                page_combining: current.page_combining || set.page_combining,
            };
            if std::mem::take(&mut s.mm.fail_after_enable) {
                return Err("Memory manager setting failed (code 1)".to_owned());
            }
            s.mm.mmagent = set;
            Ok(())
        }

        fn read_task(&self, path: &str) -> Result<TaskCurrent, String> {
            Ok(self.state().tasks.get(&path.to_lowercase()).copied().unwrap_or(TaskCurrent::NotPresent))
        }

        fn write_task(&self, path: &str, enabled: bool) -> Result<(), String> {
            self.before_write(format!("write_task {}", path.to_lowercase()), path)?;
            self.state().tasks.insert(path.to_lowercase(), TaskCurrent::Enabled(enabled));
            Ok(())
        }

        fn active_scheme(&self) -> Result<u128, String> {
            Ok(self.state().active)
        }

        fn scheme_exists(&self, scheme: u128) -> Result<bool, String> {
            Ok(self.state().schemes.contains(&scheme))
        }

        fn schemes(&self) -> Result<Vec<u128>, String> {
            Ok(self.state().schemes.iter().copied().collect())
        }

        fn set_active_scheme(&self, scheme: u128) -> Result<(), String> {
            self.before_write(format!("set_active_scheme {}", fmt_guid(scheme)), "plan")?;
            let mut s = self.state();
            if !s.schemes.contains(&scheme) {
                return Err("The power plan doesn't exist".to_owned());
            }
            s.active = scheme;
            Ok(())
        }

        fn delete_scheme(&self, scheme: u128) -> Result<(), String> {
            self.before_write(format!("delete_scheme {}", fmt_guid(scheme)), "plan-delete")?;
            self.state().schemes.remove(&scheme);
            Ok(())
        }

        fn read_power(&self, scheme: u128, subgroup: u128, setting: u128, line: PowerLine) -> Result<PowerCurrent, String> {
            let key = (scheme, subgroup, setting, line == PowerLine::Ac);
            Ok(self.state().power.get(&key).map_or(PowerCurrent::NotPresent, |v| PowerCurrent::Value(*v)))
        }

        fn read_power_default(&self, scheme: u128, subgroup: u128, setting: u128, line: PowerLine) -> Result<Option<u32>, String> {
            let key = (scheme, subgroup, setting, line == PowerLine::Ac);
            Ok(self.state().power_defaults.get(&key).copied())
        }

        fn write_power(&self, scheme: u128, subgroup: u128, setting: u128, line: PowerLine, value: u32) -> Result<(), String> {
            let call = format!("write_power {} {} {} {line:?} {value}", fmt_guid(scheme), fmt_guid(subgroup), fmt_guid(setting));
            self.before_write(call, "power")?;
            self.state().power.insert((scheme, subgroup, setting, line == PowerLine::Ac), value);
            Ok(())
        }

        fn read_hibernation(&self) -> Result<bool, String> {
            Ok(self.state().hibernation)
        }

        fn write_hibernation(&self, on: bool) -> Result<(), String> {
            self.before_write(format!("write_hibernation {on}"), "hibernation")?;
            self.state().hibernation = on;
            Ok(())
        }

        fn read_user_right(&self, right: &str) -> Result<Option<bool>, String> {
            let s = self.state();
            Ok(if s.user_rights_unreadable { None } else { Some(s.user_rights.get(&right.to_lowercase()).copied().unwrap_or(false)) })
        }

        fn write_user_right(&self, right: &str, on: bool) -> Result<(), String> {
            self.before_write(format!("write_user_right {right} {on}"), "userright")?;
            self.state().user_rights.insert(right.to_lowercase(), on);
            Ok(())
        }

        fn read_feature(&self, name: &str) -> Result<FeatureCurrent, String> {
            Ok(self.state().features.get(&name.to_lowercase()).copied().unwrap_or(FeatureCurrent::Missing))
        }

        fn write_feature(&self, name: &str, enabled: bool) -> Result<(), String> {
            self.before_write(format!("write_feature {} {enabled}", name.to_lowercase()), "feature")?;
            let v = if enabled { FeatureCurrent::Enabled } else { FeatureCurrent::Disabled };
            self.state().features.insert(name.to_lowercase(), v);
            Ok(())
        }

        fn read_capability(&self, name: &str) -> Result<CapabilityCurrent, String> {
            Ok(self.state().capabilities.get(&name.to_lowercase()).copied().unwrap_or(CapabilityCurrent::Missing))
        }

        fn write_capability(&self, name: &str, installed: bool) -> Result<(), String> {
            self.before_write(format!("write_capability {} {installed}", name.to_lowercase()), "capability")?;
            let v = if installed { CapabilityCurrent::Installed } else { CapabilityCurrent::NotInstalled };
            self.state().capabilities.insert(name.to_lowercase(), v);
            Ok(())
        }

        fn read_dns(&self) -> Result<Vec<AdapterDns>, String> {
            Ok(self.state().dns.clone())
        }

        fn write_dns_all(&self, v4: &[String], v6: &[String], doh: u64) -> Result<(), String> {
            self.before_write(format!("write_dns_all {} | {} | {doh}", v4.join(","), v6.join(",")), "dns")?;
            for a in self.state().dns.iter_mut() {
                a.v4 = v4.to_vec();
                let mut listed = v4.to_vec();
                if a.v6.is_some() {
                    a.v6 = Some(v6.to_vec());
                    listed.extend(v6.iter().cloned());
                }
                a.doh = if doh == 0 { Vec::new() } else { listed.into_iter().map(|s| (s, doh)).collect() };
                a.doh.sort();
            }
            Ok(())
        }

        fn read_spi_bool(&self, get: u32) -> Result<bool, String> {
            Ok(self.spi(get))
        }

        /// Every SPI_SET* code is its SPI_GET* code + 1.
        fn write_spi_bool(&self, set_action: u32, on: bool) -> Result<(), String> {
            self.before_write(format!("write_spi_bool {set_action:#x} {on}"), "spi")?;
            self.state().spi.insert(set_action - 1, on);
            Ok(())
        }

        fn read_wcg(&self) -> Result<WcgCurrent, String> {
            Ok(self.state().wcg.map_or(WcgCurrent::NoDisplay, |on| if on { WcgCurrent::On } else { WcgCurrent::Off }))
        }

        fn write_wcg(&self, enable: bool) -> Result<(), String> {
            self.before_write(format!("write_wcg {enable}"), "wcg")?;
            let mut s = self.state();
            if s.wcg.is_some() {
                s.wcg = Some(enable);
            }
            Ok(())
        }

        /// The fake has no per-display state: this only records the call (see `calls`).
        fn write_wcg_displays(&self, on_keys: &[String]) -> Result<(), String> {
            self.before_write(format!("write_wcg_displays {}", on_keys.join(",")), "wcg")?;
            Ok(())
        }

        fn read_appx(&self, packages: &[&str]) -> Result<AppxCurrent, String> {
            let s = self.state();
            let mut found: Vec<String> = s
                .appx
                .iter()
                .filter(|n| packages.iter().any(|p| p.eq_ignore_ascii_case(n)))
                .cloned()
                .collect();
            found.sort();
            found.dedup();
            Ok(if found.is_empty() { AppxCurrent::Removed } else { AppxCurrent::Present(found) })
        }

        fn remove_appx(&self, packages: &[&str]) -> Result<(), String> {
            self.before_write(format!("remove_appx {}", packages.len()), "appx")?;
            self.state().appx.retain(|n| !packages.iter().any(|p| p.eq_ignore_ascii_case(n)));
            Ok(())
        }

        fn allow_appx(&self, packages: &[&str]) -> Result<(), String> {
            self.before_write(format!("allow_appx {}", packages.len()), "appx")?;
            self.state().appx_allowed = true;
            Ok(())
        }

        fn read_nic(&self, keyword: &str, set: NicSet) -> Result<Vec<NicValue>, String> {
            if self.state().nic_reads_fail {
                return Err("The adapter list is unavailable".to_owned());
            }
            self.nic_read(keyword, set)
        }

        fn write_nic_all(&self, keyword: &str, op_set: NicSet, target: NicSet) -> Result<(), String> {
            self.before_write(format!("write_nic_all {} {op_set:?} {target:?}", keyword.to_ascii_lowercase()), keyword)?;
            let lower = keyword.to_ascii_lowercase();
            for a in self.nic_read(keyword, op_set)? {
                let Some(t) = crate::nic::resolve(target, &a) else { continue };
                let mut s = self.state();
                if let Some(n) = s.nics.iter_mut().find(|n| n.guid == a.guid) {
                    if t == RegCurrent::Absent {
                        n.values.remove(&lower);
                    } else {
                        n.values.insert(lower.clone(), t);
                    }
                }
            }
            Ok(())
        }

        fn write_nic_saved(&self, keyword: &str, list: &[NicSaved]) -> Result<(), String> {
            self.before_write(format!("write_nic_saved {} {}", keyword.to_ascii_lowercase(), list.len()), keyword)?;
            let lower = keyword.to_ascii_lowercase();
            let mut s = self.state();
            for saved in list {
                let Some(n) = s.nics.iter_mut().find(|n| n.guid.eq_ignore_ascii_case(&saved.guid)) else { continue };
                match &saved.value {
                    RegCurrent::Raw { .. } => return Err("the saved value can't be written back".to_owned()),
                    RegCurrent::Absent => {
                        n.values.remove(&lower);
                    }
                    v => {
                        n.values.insert(lower.clone(), v.clone());
                    }
                }
            }
            Ok(())
        }

        fn read_audio(&self, effect: AudioEffect) -> Result<Vec<AudioEndpoint>, String> {
            let mut list: Vec<AudioEndpoint> = self.state().audio.iter().filter(|(f, _)| *f == effect).map(|(_, e)| e.clone()).collect();
            list.sort_by(|a, b| a.name.cmp(&b.name).then_with(|| a.guid.cmp(&b.guid)));
            Ok(list)
        }

        fn write_audio_all(&self, effect: AudioEffect, target: AudioTarget) -> Result<(), String> {
            self.before_write(format!("write_audio_all {effect:?} {target:?}"), "audio")?;
            let want = crate::audio::stored(effect, target);
            for (f, e) in self.state().audio.iter_mut() {
                if *f == effect {
                    e.value = want.clone();
                }
            }
            Ok(())
        }

        fn write_audio_saved(&self, effect: AudioEffect, list: &[AudioEndpoint]) -> Result<(), String> {
            self.before_write(format!("write_audio_saved {effect:?} {}", list.len()), "audio")?;
            let mut s = self.state();
            for saved in list {
                if let Some((_, e)) = s.audio.iter_mut().find(|(f, e)| *f == effect && e.guid.eq_ignore_ascii_case(&saved.guid)) {
                    e.value = saved.value.clone();
                }
            }
            Ok(())
        }

        fn read_startup_profile(&self) -> Result<Vec<StartupItem>, String> {
            let mut list = self.state().startup.clone();
            list.sort_by(|a, b| a.id.cmp(&b.id));
            Ok(list)
        }

        fn write_startup_profile(&self, ids: &[String], enabled: bool) -> ItemResults {
            self.before_write(format!("write_startup_profile {enabled} {}", ids.len()), "startup")?;
            let mut s = self.state();
            let fail = s.startup_fail.clone();
            let ignore = s.ignore_startup_writes;
            let mut out = Vec::new();
            for id in ids {
                let r = if fail.contains(id) {
                    Err("Access is denied".to_owned())
                } else if let Some(item) = s.startup.iter_mut().find(|i| i.id == *id) {
                    if !ignore {
                        item.enabled = enabled;
                    }
                    Ok(())
                } else {
                    Err("Not a profile item".to_owned())
                };
                out.push((id.clone(), r));
            }
            Ok(out)
        }

        fn read_display_modes(&self) -> Result<Vec<DisplayMode>, String> {
            let s = self.state();
            Ok(if s.displays_unreadable { Vec::new() } else { s.displays.clone() })
        }

        fn persist_display_modes(&self) -> Result<(), String> {
            self.before_write("persist_display_modes".to_owned(), "display")?;
            self.state().persists += 1;
            Ok(())
        }

        fn reset_display_modes(&self) -> Result<(), String> {
            self.state().resets += 1;
            Ok(())
        }

        fn sysmain_running(&self) -> Result<bool, String> {
            let s = self.state();
            Ok(match s.services.get("sysmain").copied().unwrap_or(ServiceCurrent::NotPresent) {
                ServiceCurrent::NotPresent | ServiceCurrent::Start(StartType::Disabled) => false,
                _ => s.is_running("sysmain"),
            })
        }

        fn stop_sysmain(&self) -> Result<(), String> {
            self.state().running.insert("sysmain".to_owned(), false);
            Ok(())
        }

        fn write_display_max(&self) -> Result<(), String> {
            self.before_write("write_display_max".to_owned(), "display")?;
            let mut s = self.state();
            let fail = s.fail_display_after_first;
            for (i, m) in s.displays.iter_mut().enumerate() {
                m.hz = m.max_hz;
                if fail && i == 0 {
                    return Err("display 1: the mode was refused".to_owned());
                }
            }
            Ok(())
        }

        fn write_display_saved(&self, list: &[DisplaySaved]) -> Result<(), String> {
            if list.is_empty() {
                return Ok(());
            }
            self.before_write(format!("write_display_saved {}", list.len()), "display")?;
            let mut s = self.state();
            for saved in list {
                let Some(m) = s.displays.iter_mut().find(|m| crate::model::same_monitor(m, saved)) else { continue };
                if saved.hz > m.max_hz {
                    return Err(format!("{}: {} Hz isn't offered", m.name, saved.hz));
                }
                m.hz = saved.hz;
            }
            Ok(())
        }

        fn write_dns_adapters(&self, list: &[AdapterDns]) -> Result<(), String> {
            self.before_write(format!("write_dns_adapters {}", list.len()), "dns")?;
            let mut s = self.state();
            for t in list {
                if let Some(a) = s.dns.iter_mut().find(|a| a.guid.eq_ignore_ascii_case(&t.guid)) {
                    a.v4 = t.v4.clone();
                    if a.v6.is_some() && t.v6.is_some() {
                        a.v6 = t.v6.clone();
                    }
                    a.doh = t.doh.clone();
                }
            }
            Ok(())
        }
    }

    /// A catalog-shaped tweak for tests; override fields with struct update syntax.
    pub(crate) fn test_tweak(id: &'static str, ops: Vec<Op>) -> crate::model::Tweak {
        use core_types::{RestartNeed, TweakCategory, TweakRisk, TweakSource};
        crate::model::Tweak {
            id,
            category: TweakCategory::Ui,
            title: "Test",
            effect: "Test.",
            risk: TweakRisk::Safe,
            tradeoff: None,
            note: None,
            restart: RestartNeed::None,
            source: TweakSource::Community,
            builds: crate::model::BuildRange::from(10240),
            ops: Box::leak(ops.into_boxed_slice()),
            overrides: &[],
            live: None,
        }
    }

    /// A per-user DWORD op for tests.
    pub(crate) fn test_dword(path: &'static str, name: &'static str, set: u32, default: Option<u32>) -> Op {
        Op::Reg {
            hive: Hive::Hkcu,
            path,
            name,
            set: crate::model::RegData::Dword(set),
            default: default.map_or(crate::model::RegData::Absent, crate::model::RegData::Dword),
        }
    }
}
