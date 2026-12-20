//! Opt-in tests of the machine-wide paths against the real system. Every test is `#[ignore]`
//! and needs an elevated shell: `sudo npm run test:elevated`. Each one saves the original value
//! in a guard before its first write and puts it back on drop, even on panic.

use std::sync::{Arc, Mutex};

use store::{SharedStore, Store};
use winreg::RegKey;
use winreg::enums::{HKEY_LOCAL_MACHINE, KEY_READ, KEY_WOW64_64KEY, KEY_WRITE};

use crate::backend::{Backend, RealBackend};
use crate::catalog;
use crate::engine::{apply, revert};
use crate::model::{
    FeatureCurrent, Hive, Op, PLAN_HIGH, PowerCurrent, PowerLine, PowerPlan, PowerScope, RegCurrent, RegData, ServiceCurrent, StartType,
    TaskCurrent, fmt_guid,
};

fn require_elevated() {
    // SAFETY: IsUserAnAdmin takes no arguments and has no preconditions.
    let admin = unsafe { windows::Win32::UI::Shell::IsUserAnAdmin() }.as_bool();
    if !admin {
        panic!("These tests need an elevated shell (sudo npm run test:elevated).");
    }
}

fn store() -> SharedStore {
    Arc::new(Mutex::new(Store::open_in_memory().unwrap()))
}

/// Registers the startup service the way the app does. Every test that needs it calls this one function with the same
/// arguments, so the order in which tests run in one `npm run test:elevated` process doesn't matter. `elevated` is true
/// for the tests that write; the tests that only read are unaffected by it.
fn register_startup_for_tests() {
    crate::register_startup_service(Arc::new(startup::StartupService::with_store(store())), true);
}

fn baselines_empty(s: &SharedStore) -> bool {
    s.lock().unwrap().baseline_all().unwrap().is_empty()
}

/// Deletes the unique throwaway HKLM root, and nothing else, when dropped.
struct HklmRoot(String);

impl HklmRoot {
    fn new() -> Self {
        let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos());
        let root = format!(r"SOFTWARE\OptimizerTest-{}-{nanos}-hklm", std::process::id());
        // The root exists up front so it is never one of the keys the app "created".
        RegKey::predef(HKEY_LOCAL_MACHINE)
            .create_subkey_with_flags(&root, KEY_READ | KEY_WRITE | KEY_WOW64_64KEY)
            .expect("create the throwaway HKLM root");
        Self(root)
    }

    fn path(&self, rest: &str) -> &'static str {
        let full = if rest.is_empty() { self.0.clone() } else { format!(r"{}\{rest}", self.0) };
        Box::leak(full.into_boxed_str())
    }

    fn has_key(&self, rest: &str) -> bool {
        RegKey::predef(HKEY_LOCAL_MACHINE).open_subkey_with_flags(self.path(rest), KEY_READ | KEY_WOW64_64KEY).is_ok()
    }
}

impl Drop for HklmRoot {
    fn drop(&mut self) {
        assert!(self.0.starts_with(r"SOFTWARE\OptimizerTest-"));
        let _ = RegKey::predef(HKEY_LOCAL_MACHINE).delete_subkey_all(&self.0);
    }
}

/// Puts a registry value back (and removes a key that did not exist before) on drop.
struct RegGuard {
    path: &'static str,
    name: &'static str,
    original: RegCurrent,
    /// Remove the (empty) key afterwards because it did not exist before the test.
    remove_key: bool,
}

impl Drop for RegGuard {
    fn drop(&mut self) {
        let b = RealBackend;
        if b.read_reg(Hive::Hklm, self.path, self.name).ok().as_ref() != Some(&self.original)
            && let Err(e) = b.write_reg(Hive::Hklm, self.path, self.name, &self.original)
        {
            eprintln!("restore of {}\\{} failed: {e}", self.path, self.name);
        }
        if self.remove_key
            && let Err(e) = b.remove_key_if_empty(Hive::Hklm, self.path)
        {
            eprintln!("removing key {} failed: {e}", self.path);
        }
    }
}

struct ServiceGuard {
    name: &'static str,
    original: ServiceCurrent,
}

impl Drop for ServiceGuard {
    fn drop(&mut self) {
        let b = RealBackend;
        if b.read_service(self.name).ok() != Some(self.original)
            && let Err(e) = b.write_service(self.name, &self.original)
        {
            eprintln!("restore of service {} failed: {e}", self.name);
        }
    }
}

struct TaskGuard {
    path: &'static str,
    original: bool,
}

impl Drop for TaskGuard {
    fn drop(&mut self) {
        let b = RealBackend;
        if b.read_task(self.path).ok() != Some(TaskCurrent::Enabled(self.original))
            && let Err(e) = b.write_task(self.path, self.original)
        {
            eprintln!("restore of task {} failed: {e}", self.path);
        }
    }
}

#[test]
#[ignore = "changes real machine settings and restores them; run from an elevated shell with `npm run test:elevated`"]
fn hklm_registry_apply_and_undo() {
    require_elevated();
    let root = HklmRoot::new();
    let path = root.path(r"A\B");
    let t = crate::backend::fake::test_tweak(
        "ui.t",
        vec![Op::Reg { hive: Hive::Hklm, path, name: "V", set: RegData::Dword(1), default: RegData::Absent }],
    );
    let s = store();

    let out = apply(&RealBackend, &s, &t, 1);
    assert!(out.ok && out.changed, "{}", out.message);
    assert_eq!(RealBackend.read_reg(Hive::Hklm, path, "V").unwrap(), RegCurrent::Dword(1));
    assert!(root.has_key(r"A\B") && root.has_key("A"));

    let out = revert(&RealBackend, &s, &t, 2);
    assert!(out.ok && out.changed, "{}", out.message);
    assert_eq!(RealBackend.read_reg(Hive::Hklm, path, "V").unwrap(), RegCurrent::Absent);
    assert!(!root.has_key(r"A\B") && !root.has_key("A"), "keys this app created are removed");
    assert!(root.has_key(""), "the throwaway root itself was never ours");
    assert!(baselines_empty(&s));
    eprintln!("hklm_registry_apply_and_undo: wrote and removed a value under a throwaway HKLM key; key deleted");
}

#[test]
#[ignore = "changes real machine settings and restores them; run from an elevated shell with `npm run test:elevated`"]
fn service_start_type_apply_and_undo() {
    require_elevated();
    const NAME: &str = "dmwappushservice";
    let original = RealBackend.read_service(NAME).unwrap();
    if original == ServiceCurrent::NotPresent {
        eprintln!("skipped: service {NAME} is not present");
        return;
    }
    assert!(matches!(original, ServiceCurrent::Start(_) | ServiceCurrent::Other(_)));
    let set = if original == ServiceCurrent::Start(StartType::Manual) { StartType::Disabled } else { StartType::Manual };
    let default = if set == StartType::Manual { StartType::Auto } else { StartType::Manual };
    let _guard = ServiceGuard { name: NAME, original };
    let t = crate::backend::fake::test_tweak("sys.t", vec![Op::Service { name: NAME, set, default }]);
    let s = store();

    let out = apply(&RealBackend, &s, &t, 1);
    assert!(out.ok && out.changed, "{}", out.message);
    assert_eq!(RealBackend.read_service(NAME).unwrap(), ServiceCurrent::Start(set));

    let out = revert(&RealBackend, &s, &t, 2);
    assert!(out.ok && out.changed, "{}", out.message);
    assert_eq!(RealBackend.read_service(NAME).unwrap(), original);
    assert!(baselines_empty(&s));
    eprintln!("service_start_type_apply_and_undo: set {NAME} to {set:?}, restored {original:?}");
}

#[test]
#[ignore = "changes real machine settings and restores them; run from an elevated shell with `npm run test:elevated`"]
fn task_enabled_apply_and_undo() {
    require_elevated();
    const PATH: &str = r"\Microsoft\Windows\Customer Experience Improvement Program\Consolidator";
    let original = match RealBackend.read_task(PATH).unwrap() {
        TaskCurrent::NotPresent => {
            eprintln!("skipped: task {PATH} is not present");
            return;
        }
        TaskCurrent::Enabled(e) => e,
    };
    let set = !original;
    let _guard = TaskGuard { path: PATH, original };
    let t = crate::backend::fake::test_tweak("sys.t", vec![Op::Task { path: PATH, set, default: original }]);
    let s = store();

    let out = apply(&RealBackend, &s, &t, 1);
    assert!(out.ok && out.changed, "{}", out.message);
    assert_eq!(RealBackend.read_task(PATH).unwrap(), TaskCurrent::Enabled(set));

    let out = revert(&RealBackend, &s, &t, 2);
    assert!(out.ok && out.changed, "{}", out.message);
    assert_eq!(RealBackend.read_task(PATH).unwrap(), TaskCurrent::Enabled(original));
    assert!(baselines_empty(&s));
    eprintln!("task_enabled_apply_and_undo: set the Consolidator task enabled={set}, restored enabled={original}");
}

#[test]
#[ignore = "changes real machine settings and restores them; run from an elevated shell with `npm run test:elevated`"]
fn real_catalog_tweak_apply_and_undo() {
    require_elevated();
    let t = catalog::find("ui.widgets_off").expect("catalog tweak ui.widgets_off");
    let Op::Reg { path, name, .. } = t.ops[0] else { panic!("ui.widgets_off should be a registry op") };
    let key_existed = RealBackend.missing_keys(Hive::Hklm, path).unwrap().is_empty();
    let original = RealBackend.read_reg(Hive::Hklm, path, name).unwrap();
    if original == RegCurrent::Dword(0) {
        eprintln!("skipped: {name} is already 0 (not touching a setting someone else applied)");
        return;
    }
    let _guard = RegGuard { path, name, original: original.clone(), remove_key: !key_existed };
    let s = store();

    let out = apply(&RealBackend, &s, t, 1);
    assert!(out.ok && out.changed, "{}", out.message);
    assert_eq!(RealBackend.read_reg(Hive::Hklm, path, name).unwrap(), RegCurrent::Dword(0));

    let out = revert(&RealBackend, &s, t, 2);
    assert!(out.ok && out.changed, "{}", out.message);
    assert_eq!(RealBackend.read_reg(Hive::Hklm, path, name).unwrap(), original);
    if !key_existed {
        assert!(!RealBackend.missing_keys(Hive::Hklm, path).unwrap().is_empty(), "the key it created is gone");
    }
    assert!(baselines_empty(&s));
    eprintln!("real_catalog_tweak_apply_and_undo: set {name} to 0, restored {original:?}");
}

/// Re-activates the plan that was active before the test.
struct SchemeGuard {
    original: u128,
}

impl Drop for SchemeGuard {
    fn drop(&mut self) {
        let b = RealBackend;
        if b.active_scheme().ok() != Some(self.original)
            && let Err(e) = b.set_active_scheme(self.original)
        {
            eprintln!("re-activating the original power plan failed: {e}");
        }
    }
}

/// Writes a power value back to the plan it was read from.
struct PowerValueGuard {
    scheme: u128,
    subgroup: u128,
    setting: u128,
    line: PowerLine,
    original: u32,
}

impl Drop for PowerValueGuard {
    fn drop(&mut self) {
        let b = RealBackend;
        let now = b.read_power(self.scheme, self.subgroup, self.setting, self.line).ok();
        if now != Some(PowerCurrent::Value(self.original))
            && let Err(e) = b.write_power(self.scheme, self.subgroup, self.setting, self.line, self.original)
        {
            eprintln!("restore of the power value failed: {e}");
        }
    }
}

struct HibernationGuard(bool);

impl Drop for HibernationGuard {
    fn drop(&mut self) {
        let b = RealBackend;
        if b.read_hibernation().ok() != Some(self.0)
            && let Err(e) = b.write_hibernation(self.0)
        {
            eprintln!("restore of hibernation failed: {e}");
        }
    }
}

#[test]
#[ignore = "changes real machine settings and restores them; run from an elevated shell with `npm run test:elevated`"]
fn power_value_apply_and_undo() {
    require_elevated();
    const USB: u128 = 0x2a737441_1930_4402_8d77_b2bebba308a3;
    const SUSPEND: u128 = 0x48e6b7a6_50f5_4782_a5d4_53bb8f07e226;
    let scheme = RealBackend.active_scheme().unwrap();
    let original = match RealBackend.read_power(scheme, USB, SUSPEND, PowerLine::Ac).unwrap() {
        PowerCurrent::Value(v @ (0 | 1)) => v,
        other => {
            eprintln!("skipped: USB selective suspend (plugged in) is {other:?} on the active plan");
            return;
        }
    };
    let set = 1 - original;
    let _guard = PowerValueGuard { scheme, subgroup: USB, setting: SUSPEND, line: PowerLine::Ac, original };
    let t = crate::backend::fake::test_tweak(
        "sys.t",
        vec![Op::PowerValue { name: "USB selective suspend", subgroup: USB, setting: SUSPEND, line: PowerLine::Ac, plans: PowerScope::Active, set, default: original }],
    );
    let s = store();

    let out = apply(&RealBackend, &s, &t, 1);
    assert!(out.ok && out.changed, "{}", out.message);
    assert_eq!(RealBackend.read_power(scheme, USB, SUSPEND, PowerLine::Ac).unwrap(), PowerCurrent::Value(set));

    let out = revert(&RealBackend, &s, &t, 2);
    assert!(out.ok && out.changed, "{}", out.message);
    assert_eq!(RealBackend.read_power(scheme, USB, SUSPEND, PowerLine::Ac).unwrap(), PowerCurrent::Value(original));
    assert!(baselines_empty(&s));
    eprintln!("power_value_apply_and_undo: set USB selective suspend (AC) to {set}, restored {original}");
}

#[test]
#[ignore = "changes real machine settings and restores them; run from an elevated shell with `npm run test:elevated`"]
fn power_plan_apply_and_undo() {
    require_elevated();
    let original = RealBackend.active_scheme().unwrap();
    if original == PLAN_HIGH || !RealBackend.scheme_exists(PLAN_HIGH).unwrap() {
        eprintln!("skipped: High performance is not installed on this PC, or already active");
        return;
    }
    let _guard = SchemeGuard { original };
    let t = crate::backend::fake::test_tweak(
        "sys.t",
        vec![Op::PowerPlan { set: PowerPlan::HighPerformance, default: PowerPlan::Balanced }],
    );
    let s = store();

    let out = apply(&RealBackend, &s, &t, 1);
    assert!(out.ok && out.changed, "{}", out.message);
    assert_eq!(RealBackend.active_scheme().unwrap(), PLAN_HIGH);

    let out = revert(&RealBackend, &s, &t, 2);
    assert!(out.ok && out.changed, "{}", out.message);
    assert_eq!(RealBackend.active_scheme().unwrap(), original);
    assert!(baselines_empty(&s));
    eprintln!("power_plan_apply_and_undo: activated High performance, restored plan {}", fmt_guid(original));
}

#[test]
#[ignore = "turns hibernation off or on, which deletes or creates hiberfil.sys; run from an elevated shell with `npm run test:elevated`"]
fn hibernation_toggle_and_undo() {
    require_elevated();
    let original = RealBackend.read_hibernation().unwrap();
    let set = !original;
    let _guard = HibernationGuard(original);
    let t = crate::backend::fake::test_tweak("sys.t", vec![Op::Hibernation { set, default: original }]);
    let s = store();

    let out = apply(&RealBackend, &s, &t, 1);
    assert!(out.ok && out.changed, "{}", out.message);
    assert_eq!(RealBackend.read_hibernation().unwrap(), set);

    let out = revert(&RealBackend, &s, &t, 2);
    assert!(out.ok && out.changed, "{}", out.message);
    assert_eq!(RealBackend.read_hibernation().unwrap(), original);
    assert!(baselines_empty(&s));
    eprintln!("hibernation_toggle_and_undo: set hibernation to {set}, restored {original}");
}

struct UserRightGuard(bool);

impl Drop for UserRightGuard {
    fn drop(&mut self) {
        if crate::user_rights::read("SeLockMemoryPrivilege") != Ok(Some(self.0))
            && let Err(e) = crate::user_rights::write("SeLockMemoryPrivilege", self.0)
        {
            eprintln!("restore of the Lock pages in memory right failed: {e}");
        }
    }
}

#[test]
#[ignore = "grants and removes the Lock pages in memory right for this account; run from an elevated shell with `npm run test:elevated`"]
fn lock_pages_right_grant_and_undo() {
    require_elevated();
    use crate::user_rights;
    let original = match user_rights::read("SeLockMemoryPrivilege") {
        Ok(Some(b)) => b,
        other => panic!("elevated read failed: {other:?}"),
    };
    let _guard = UserRightGuard(original);
    user_rights::write("SeLockMemoryPrivilege", false).expect("force the right off");
    let t = catalog::find("performance.lock_pages_in_memory").expect("catalog tweak performance.lock_pages_in_memory");
    let s = store();

    let out = apply(&RealBackend, &s, t, 1);
    assert!(out.ok && out.changed, "{}", out.message);
    assert_eq!(user_rights::read("SeLockMemoryPrivilege"), Ok(Some(true)));

    let out = revert(&RealBackend, &s, t, 2);
    assert!(out.ok && out.changed, "{}", out.message);
    assert_eq!(user_rights::read("SeLockMemoryPrivilege"), Ok(Some(false)));
    assert!(baselines_empty(&s));
    eprintln!("lock_pages_right_grant_and_undo: granted and removed the right, original was {original}");
}

struct FeatureGuard(&'static str, bool);

impl Drop for FeatureGuard {
    fn drop(&mut self) {
        crate::dism::clear_cache();
        let b = RealBackend;
        let want = if self.1 { FeatureCurrent::Enabled } else { FeatureCurrent::Disabled };
        if b.read_feature(self.0).ok() != Some(want)
            && let Err(e) = b.write_feature(self.0, self.1)
        {
            eprintln!("restore of the {} feature failed: {e}", self.0);
        }
    }
}

#[test]
#[ignore = "reads Windows features through DISM and WMI; run from an elevated shell with `npm run test:elevated`"]
fn dism_and_wmi_agree_on_features() {
    require_elevated();
    for name in ["SMB1Protocol", "NetFx3", "WorkFolders-Client", "Printing-PrintToPDFServices-Features"] {
        crate::dism::clear_cache();
        let dism = crate::dism::fill_features_dism().expect("DISM feature list");
        crate::dism::clear_cache();
        let wmi = crate::dism::fill_features_wmi().expect("WMI feature list");
        let key = name.to_lowercase();
        eprintln!("{name}: DISM {:?}, WMI {:?}", dism.get(&key), wmi.get(&key));
        assert_eq!(dism.get(&key), wmi.get(&key), "{name}");
    }
}

#[test]
#[ignore = "reads Windows capabilities through DISM; run from an elevated shell with `npm run test:elevated`"]
fn capabilities_are_listed() {
    require_elevated();
    crate::dism::clear_cache();
    let list = crate::dism::list_capabilities().expect("DISM capability list");
    assert!(!list.is_empty(), "no capabilities listed");
    for name in ["Media.WindowsMediaPlayer", "MathRecognizer", "Microsoft.Windows.PowerShell.ISE", "App.StepsRecorder"] {
        eprintln!("{name}: {:?}", RealBackend.read_capability(name));
    }
}

#[test]
#[ignore = "enables or disables the TFTP client feature; run from an elevated shell with `npm run test:elevated`"]
fn feature_toggle_and_undo() {
    require_elevated();
    const NAME: &str = "TFTP";
    crate::dism::clear_cache();
    let original = match RealBackend.read_feature(NAME).unwrap() {
        FeatureCurrent::Enabled => true,
        FeatureCurrent::Disabled => false,
        FeatureCurrent::Missing => {
            eprintln!("skipped: the {NAME} feature is not on this PC");
            return;
        }
    };
    let set = !original;
    let _guard = FeatureGuard(NAME, original);
    let t = crate::backend::fake::test_tweak("sys.t", vec![Op::Feature { name: NAME, set, default: original }]);
    let s = store();
    let state = |on: bool| if on { FeatureCurrent::Enabled } else { FeatureCurrent::Disabled };

    let out = apply(&RealBackend, &s, &t, 1);
    assert!(out.ok && out.changed, "{}", out.message);
    crate::dism::clear_cache();
    assert_eq!(RealBackend.read_feature(NAME).unwrap(), state(set));

    let out = revert(&RealBackend, &s, &t, 2);
    assert!(out.ok && out.changed, "{}", out.message);
    crate::dism::clear_cache();
    assert_eq!(RealBackend.read_feature(NAME).unwrap(), state(original));
    assert!(baselines_empty(&s));
    eprintln!("feature_toggle_and_undo: set {NAME} to {set}, restored {original}");
}

const TCPIP: &str = r"SYSTEM\CurrentControlSet\Services\Tcpip\Parameters\Interfaces";
const TCPIP6: &str = r"SYSTEM\CurrentControlSet\Services\Tcpip6\Parameters\Interfaces";

/// The NameServer value of one adapter in the Tcpip (v6 = false) or Tcpip6 registry tree, parsed.
fn registry_name_servers(guid: &str, v6: bool) -> Vec<String> {
    let path = format!(r"{}\{guid}", if v6 { TCPIP6 } else { TCPIP });
    let Ok(key) = RegKey::predef(HKEY_LOCAL_MACHINE).open_subkey_with_flags(path, KEY_READ | KEY_WOW64_64KEY) else {
        return Vec::new();
    };
    key.get_value::<String, _>("NameServer").map(|s| crate::dns::parse_servers(&s)).unwrap_or_default()
}

#[test]
#[ignore = "reads the real adapters' DNS settings; run from an elevated shell with `npm run test:elevated`"]
fn dns_reads_match_registry() {
    let adapters = crate::dns::read_dns().unwrap();
    for a in &adapters {
        eprintln!("dns_reads_match_registry: {} {} v4={:?} v6={:?}", a.guid, a.name, a.v4, a.v6);
        assert_eq!(a.v4, registry_name_servers(&a.guid, false), "{}: IPv4", a.name);
        if let Some(v6) = &a.v6 {
            assert_eq!(*v6, registry_name_servers(&a.guid, true), "{}: IPv6", a.name);
        }
    }
}

/// Restores each adapter's saved value on drop, even on panic.
struct NicGuard(String, Vec<crate::model::NicSaved>);

impl Drop for NicGuard {
    fn drop(&mut self) {
        if let Err(e) = crate::nic::write_saved(&self.0, &self.1) {
            eprintln!("restore of the adapter setting {} failed: {e}", self.0);
        }
    }
}

fn nic_saved(list: &[crate::model::NicValue]) -> Vec<crate::model::NicSaved> {
    list.iter()
        .map(|a| crate::model::NicSaved { guid: a.guid.clone(), name: a.name.clone(), subkey: a.subkey.clone(), value: a.value.clone() })
        .collect()
}

#[test]
#[ignore = "reads the real wired adapters' driver properties (read-only); run from an elevated shell with `npm run test:elevated`"]
fn nic_reads_are_well_formed() {
    use crate::model::NicSet;
    require_elevated();
    for (keyword, set) in [("*ReceiveBuffers", NicSet::Max), ("PnPCapabilities", NicSet::OrBits(0x18))] {
        let list = crate::nic::read(keyword, set).unwrap();
        for a in &list {
            assert!(a.guid.starts_with('{') && a.guid.ends_with('}') && a.guid.len() == 38, "{}: guid {}", a.name, a.guid);
            assert!(a.subkey.len() == 4 && a.subkey.bytes().all(|b| b.is_ascii_digit()), "{}: subkey {}", a.name, a.subkey);
            assert!(a.cores >= 1, "{}: cores", a.name);
            eprintln!("nic_reads_are_well_formed: {keyword}: {} {} subkey {} cores {} value {:?} params {:?}", a.name, a.guid, a.subkey, a.cores, a.value, a.params);
        }
        eprintln!("nic_reads_are_well_formed: {keyword}: {} adapter(s)", list.len());
    }
}

#[test]
#[ignore = "writes the receive buffer size of every wired adapter, then restores it without restarting the adapter; run from an elevated shell with `npm run test:elevated`"]
fn nic_buffers_apply_and_undo() {
    use crate::model::NicSet;
    require_elevated();
    const KEYWORD: &str = "*ReceiveBuffers";
    let snapshot = crate::nic::read(KEYWORD, NicSet::Max).unwrap();
    if snapshot.is_empty() {
        eprintln!("skipped: no wired adapter offers {KEYWORD}");
        return;
    }
    let _guard = NicGuard(KEYWORD.to_owned(), nic_saved(&snapshot));
    let t = crate::backend::fake::test_tweak("network.test_nic_buffers", vec![Op::Nic { keyword: KEYWORD, set: NicSet::Max }]);
    let s = store();

    // The adapter is never restarted here, so the driver doesn't act on the change and the link stays up.
    let out = apply(&RealBackend, &s, &t, 1);
    assert!(out.ok && (out.changed || out.message == "Already applied."), "{}", out.message);
    for a in crate::nic::read(KEYWORD, NicSet::Max).unwrap() {
        let want = crate::nic::resolve(NicSet::Max, &a).unwrap();
        assert!(crate::nic::value_eq(&a.value, &want), "{}: {:?} is not {:?}", a.name, a.value, want);
    }
    // Already at max: nothing was saved, so a revert would go to the driver default, not the snapshot.
    if !out.changed {
        eprintln!("skipped revert: every adapter already had {KEYWORD} at its maximum");
        return;
    }

    let out = revert(&RealBackend, &s, &t, 2);
    assert!(out.ok, "{}", out.message);
    let after = crate::nic::read(KEYWORD, NicSet::Max).unwrap();
    for original in &snapshot {
        let now = after.iter().find(|a| a.guid == original.guid).expect("the adapter is still there");
        assert!(crate::nic::value_eq(&now.value, &original.value), "{}: {:?} is not {:?}", now.name, now.value, original.value);
    }
    assert!(baselines_empty(&s));
    eprintln!("nic_buffers_apply_and_undo: set and restored {KEYWORD} on {} adapter(s)", snapshot.len());
}

const DNSCACHE_IFACES: &str = r"SYSTEM\CurrentControlSet\Services\Dnscache\InterfaceSpecificParameters";

/// Prints every subkey (with its DohFlags) under one adapter's Doh and Doh6 keys; returns all subkey names. Read-only.
fn dump_doh_registry(when: &str, guid: &str, adapter: &str) -> Vec<String> {
    let mut names = Vec::new();
    for id in [guid.to_owned(), guid.to_lowercase()] {
        for leaf in ["Doh", "Doh6"] {
            let path = format!(r"{DNSCACHE_IFACES}\{id}\DohInterfaceSettings\{leaf}");
            let Ok(key) = RegKey::predef(HKEY_LOCAL_MACHINE).open_subkey_with_flags(path, KEY_READ | KEY_WOW64_64KEY) else {
                continue;
            };
            for sub in key.enum_keys().flatten() {
                let flags = key.open_subkey_with_flags(&sub, KEY_READ | KEY_WOW64_64KEY).ok().and_then(|k| k.get_value::<u64, _>("DohFlags").ok());
                eprintln!("dns_apply_and_undo ({when}): {adapter} {id} {leaf}\\{sub} DohFlags={flags:?}");
                names.push(sub);
            }
        }
    }
    names
}

struct DnsGuard(Vec<crate::model::AdapterDns>);

impl Drop for DnsGuard {
    fn drop(&mut self) {
        if crate::dns::read_dns().ok().as_ref() != Some(&self.0)
            && let Err(e) = crate::dns::write_dns_adapters(&self.0)
        {
            eprintln!("restore of the DNS servers failed: {e}");
        }
    }
}

#[test]
#[ignore = "sets Cloudflare DNS on every network adapter, then restores the original servers; run from an elevated shell with `npm run test:elevated`"]
fn dns_apply_and_undo() {
    require_elevated();
    const CF4: &[&str] = &["1.1.1.1", "1.0.0.1"];
    const CF6: &[&str] = &["2606:4700:4700::1111", "2606:4700:4700::1001"];
    let snapshot = crate::dns::read_dns().unwrap();
    if snapshot.is_empty() {
        eprintln!("skipped: no Ethernet or Wi-Fi adapters");
        return;
    }
    let _guard = DnsGuard(snapshot.clone());
    let t = crate::backend::fake::test_tweak("net.t", vec![Op::Dns { set: crate::model::DnsServers { v4: CF4, v6: CF6, doh: true } }]);
    let s = store();
    let own = |l: &[&str]| l.iter().map(|x| (*x).to_owned()).collect::<Vec<_>>();

    let out = apply(&RealBackend, &s, &t, 1);
    if out.ok && !out.changed {
        eprintln!("skipped: every adapter already uses these DNS servers (nothing to apply or undo)");
        return;
    }
    assert!(out.ok && out.changed, "{}", out.message);
    for a in crate::dns::read_dns().unwrap() {
        assert_eq!(a.v4, own(CF4), "{}: IPv4", a.name);
        assert!(a.v6.is_none() || a.v6 == Some(own(CF6)), "{}: IPv6", a.name);
        let flags = |s: &str| a.doh.iter().find(|(d, _)| d == s).map(|(_, f)| *f);
        for s in CF4 {
            assert_eq!(flags(s), Some(crate::model::DOH_AUTO_FALLBACK), "{}: DoH for {s}", a.name);
        }
        if a.v6.is_some() {
            for s in CF6 {
                assert_eq!(flags(s), Some(crate::model::DOH_AUTO_FALLBACK), "{}: DoH for {s}", a.name);
            }
        }
        dump_doh_registry("after apply", &a.guid, &a.name);
    }

    let out = revert(&RealBackend, &s, &t, 2);
    assert!(out.ok && out.changed, "{}", out.message);
    assert_eq!(crate::dns::read_dns().unwrap(), snapshot);
    assert!(baselines_empty(&s));
    for a in &snapshot {
        let leftovers = dump_doh_registry("after revert", &a.guid, &a.name);
        if a.doh.is_empty() {
            let cf = CF4.iter().chain(CF6.iter());
            for server in cf {
                assert!(!leftovers.iter().any(|k| k.eq_ignore_ascii_case(server)), "{}: DoH key left for {server}", a.name);
            }
        }
    }
    eprintln!("dns_apply_and_undo: DOH_FALLBACK_USED = {}", crate::dns::DOH_FALLBACK_USED.load(std::sync::atomic::Ordering::Relaxed));
    for a in &snapshot {
        if a.v4.is_empty() {
            assert!(registry_name_servers(&a.guid, false).is_empty(), "{}: IPv4 is back on automatic", a.name);
        }
        if a.v6.as_ref().is_some_and(Vec::is_empty) {
            assert!(registry_name_servers(&a.guid, true).is_empty(), "{}: IPv6 is back on automatic", a.name);
        }
    }
    eprintln!("dns_apply_and_undo: set Cloudflare on {} adapter(s), restored the originals", snapshot.len());
}

/// Puts one endpoint's saved value back when dropped, even on panic.
struct AudioRestore(crate::model::AudioEffect, crate::model::AudioEndpoint);

impl Drop for AudioRestore {
    fn drop(&mut self) {
        let _ = crate::audio::write_saved(self.0, std::slice::from_ref(&self.1));
    }
}

/// The endpoint's DeviceState (1 = active), or `None` if unreadable.
fn render_device_state(guid: &str) -> Option<u32> {
    let path = format!(r"{}\Render\{guid}", crate::audio::AUDIO_ROOT);
    RegKey::predef(HKEY_LOCAL_MACHINE).open_subkey_with_flags(path, KEY_READ | KEY_WOW64_64KEY).ok()?.get_value::<u32, _>("DeviceState").ok()
}

/// Puts every microphone's Voice focus value back when dropped, then removes the `User` keys this test created.
struct VoiceFocusRestore {
    saved: Vec<crate::model::AudioEndpoint>,
    /// Endpoints that had the effect key but no `User` key when the test started.
    created: Vec<String>,
}

impl Drop for VoiceFocusRestore {
    fn drop(&mut self) {
        let _ = crate::audio::write_saved(crate::model::AudioEffect::VoiceFocus, &self.saved);
        for guid in &self.created {
            let parent = format!(r"{}\Capture\{guid}\FxProperties\{}", crate::audio::AUDIO_ROOT, crate::audio::VOICE_FOCUS_EFFECT);
            if let Ok(key) = RegKey::predef(HKEY_LOCAL_MACHINE).open_subkey_with_flags(parent, KEY_READ | KEY_WRITE | KEY_WOW64_64KEY) {
                // Only succeeds for an empty key.
                let _ = key.delete_subkey_with_flags("User", KEY_WOW64_64KEY);
            }
        }
    }
}

#[test]
#[ignore = "changes real machine settings and restores them; run from an elevated shell with `npm run test:elevated`"]
fn voice_focus_can_be_switched_off_on_a_microphone_without_a_user_key() {
    use crate::model::AudioEffect;
    require_elevated();

    let mics = crate::audio::read(AudioEffect::VoiceFocus).unwrap();
    let has_user_key = |guid: &str| {
        let path = crate::audio::endpoint_path(AudioEffect::VoiceFocus, guid).expect("a valid endpoint id");
        RegKey::predef(HKEY_LOCAL_MACHINE).open_subkey_with_flags(path, KEY_READ | KEY_WOW64_64KEY).is_ok()
    };
    let bare: Vec<String> = mics.iter().filter(|m| m.value == RegCurrent::Absent && !has_user_key(&m.guid)).map(|m| m.guid.clone()).collect();
    if bare.is_empty() {
        println!("voice_focus_without_user_key: no microphone has the effect key without a User key; skipped");
        return;
    }
    let _guard = VoiceFocusRestore { saved: mics.clone(), created: bare.clone() };

    // Off creates the missing `User` key and the value.
    crate::audio::write_all(AudioEffect::VoiceFocus, crate::model::AudioTarget::Off).unwrap();
    let now = crate::audio::read(AudioEffect::VoiceFocus).unwrap();
    for guid in &bare {
        assert!(has_user_key(guid), "{guid}: the User key was created");
        assert_eq!(now.iter().find(|m| &m.guid == guid).expect("still listed").value, RegCurrent::Dword(0), "{guid}");
    }

    // Writing the original (unset) back deletes the value; the empty User key may stay.
    crate::audio::write_saved(AudioEffect::VoiceFocus, &mics).unwrap();
    let back = crate::audio::read(AudioEffect::VoiceFocus).unwrap();
    for guid in &bare {
        assert_eq!(back.iter().find(|m| &m.guid == guid).expect("still listed").value, RegCurrent::Absent, "{guid}");
    }
    println!("voice_focus_without_user_key: checked {} microphone(s)", bare.len());
}

#[test]
#[ignore = "changes real machine settings and restores them; run from an elevated shell with `npm run test:elevated`"]
fn audio_effect_values_can_be_written_and_are_put_back() {
    use crate::model::AudioEffect;
    require_elevated();

    // One output endpoint whose enhancements value is unset (prefer one that is not the active device).
    let outputs = crate::audio::read(AudioEffect::OutputEnhancements).unwrap();
    let unset: Vec<_> = outputs.iter().filter(|e| e.value == RegCurrent::Absent).collect();
    let pick = unset.iter().find(|e| render_device_state(&e.guid).is_some_and(|s| s != 1)).or_else(|| unset.first());
    match pick {
        None => eprintln!("audio_effect_values: no output endpoint has an unset value; skipped the write check"),
        Some(original) => {
            let _guard = AudioRestore(AudioEffect::OutputEnhancements, (*original).clone());
            let mut changed = (*original).clone();
            changed.value = RegCurrent::Dword(1);
            crate::audio::write_saved(AudioEffect::OutputEnhancements, std::slice::from_ref(&changed)).unwrap();
            let now = crate::audio::read(AudioEffect::OutputEnhancements).unwrap();
            let found = now.iter().find(|e| e.guid == original.guid).expect("the endpoint is still listed");
            assert_eq!(found.value, RegCurrent::Dword(1));
        }
    }
    let after = crate::audio::read(AudioEffect::OutputEnhancements).unwrap();
    assert_eq!(after, outputs, "every output endpoint is back to its original value");

    // Voice focus: write each microphone's own value back; nothing may change.
    let mics = crate::audio::read(AudioEffect::VoiceFocus).unwrap();
    crate::audio::write_saved(AudioEffect::VoiceFocus, &mics).unwrap();
    assert_eq!(crate::audio::read(AudioEffect::VoiceFocus).unwrap(), mics);
    eprintln!("audio_effect_values: {} output(s), {} microphone(s) with Voice focus", outputs.len(), mics.len());
}

#[test]
#[ignore = "scans the real startup items (read-only, no writes); run with `npm run test:elevated`"]
fn startup_profile_read_never_lists_a_never_or_skipped_service() {
    use startup::allowlist::NEVER_SERVICES;
    use startup::profile::PROFILE_SKIP_SERVICES;

    register_startup_for_tests();
    let t0 = std::time::Instant::now();
    let items = RealBackend.read_startup_profile().expect("the startup profile can be read");
    let cold = t0.elapsed();
    let t1 = std::time::Instant::now();
    let again = RealBackend.read_startup_profile().expect("the startup profile can be read again");
    let warm = t1.elapsed();
    for item in &items {
        for bad in NEVER_SERVICES.iter().chain(PROFILE_SKIP_SERVICES) {
            assert!(!item.name.eq_ignore_ascii_case(bad), "{} is never part of the profile", item.name);
        }
        assert!(item.id.len() == 16 && item.id.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)), "{}", item.id);
    }
    let ids = |l: &[crate::model::StartupItem]| l.iter().map(|i| i.id.clone()).collect::<Vec<_>>();
    assert_eq!(ids(&items), ids(&again), "the set is stable across reads");
    let names: Vec<&str> = items.iter().map(|i| i.name.as_str()).collect();
    eprintln!("startup_profile_read: {} item(s) in {cold:?} cold, {warm:?} warm: {names:?}", items.len());
}

/// Puts SysMain and the memory-manager components back on drop: components first (only when captured),
/// then SysMain's running state, then its start type.
struct MmGuard {
    components: Option<crate::model::MmAgentSet>,
    was_running: bool,
    start_changed_from: Option<ServiceCurrent>,
}

impl Drop for MmGuard {
    fn drop(&mut self) {
        if let Some(set) = self.components {
            let _ = crate::mmagent::write(set);
        }
        if !self.was_running {
            let _ = crate::svc::stop_and_wait("SysMain", std::time::Duration::from_secs(20));
        }
        if let Some(start) = self.start_changed_from {
            let _ = crate::svc::write("SysMain", &start);
        }
    }
}

#[test]
#[ignore = "changes real machine settings and restores them; run from an elevated shell with `npm run test:elevated`"]
fn mmagent_keep_compression_apply_and_undo() {
    use crate::detect::{Baselines, detect};
    use crate::model::MmAgentCurrent;
    use crate::service::TweaksContext;

    require_elevated();
    let original = RealBackend.read_service("SysMain").unwrap();
    if original == ServiceCurrent::NotPresent {
        eprintln!("skipped: service SysMain is not present");
        return;
    }
    let was_running = crate::svc::is_running("SysMain").unwrap();
    // The engine stops SysMain again after a tweak that found it stopped, so this test (which reads the
    // components after the apply) needs it running from the start. It is not started here.
    if !was_running {
        eprintln!("skipped: SysMain is not running (the engine would stop it again after the apply)");
        return;
    }
    let mut guard = MmGuard { components: None, was_running, start_changed_from: None };

    // Setup: SysMain must be startable for the components to be readable.
    if original == ServiceCurrent::Start(StartType::Disabled) {
        crate::svc::write("SysMain", &ServiceCurrent::Start(StartType::Manual)).unwrap();
        guard.start_changed_from = Some(original);
    }
    let start_at_test_start = RealBackend.read_service("SysMain").unwrap();

    // All four off is what the provider reports for a stopped SysMain: give a just-started one a moment.
    let all_off = |s: &crate::model::MmAgentSet| !(s.memory_compression || s.prelaunch || s.page_combining);
    let mut read = crate::mmagent::read().unwrap();
    for _ in 0..5 {
        if !matches!(read, MmAgentCurrent::Set(s) if all_off(&s)) {
            break;
        }
        std::thread::sleep(std::time::Duration::from_secs(1));
        read = crate::mmagent::read().unwrap();
    }
    eprintln!("mmagent_keep_compression_apply_and_undo: SysMain was {original:?}, running {was_running}; now {start_at_test_start:?}; snapshot {read:?}");
    let MmAgentCurrent::Set(snapshot) = read else { panic!("components should be readable while SysMain runs") };
    // Never captured, so the guard won't "restore" every component to off.
    assert!(!all_off(&snapshot), "every component reads off right after SysMain started: the snapshot is not trustworthy, stopping before apply");
    guard.components = Some(snapshot);

    let t = catalog::find("performance.memory_compression_keep").unwrap();
    let Op::MmAgent { set, .. } = t.ops[0] else { panic!("the tweak must be a memory manager op") };
    let s = store();

    let out = apply(&RealBackend, &s, t, 1);
    assert!(out.ok, "{}", out.message);
    let after = crate::mmagent::read().unwrap();
    eprintln!("mmagent_keep_compression_apply_and_undo: after apply read {after:?}");
    let lag = after != MmAgentCurrent::Set(set);
    if !lag {
        let ctx = TweaksContext { elevated: true, other_account: false, build: 26100 };
        let d = detect(&RealBackend, t, &Baselines::new(), &ctx);
        assert_eq!(d.info.status, core_types::TweakStatus::Applied);
    }

    // Always revert so the guard's restore is a second line of defence, not the only one.
    let out = revert(&RealBackend, &s, t, 2);
    assert!(out.ok, "{}", out.message);
    if lag {
        panic!(
            "Get doesn't show the tweak's values after apply. Either Get lags until a reboot (then detection shows Not applied and revert/rollback drop the baseline while the change is pending — design fix) or the provider accepted Enable/Disable but ignored the arguments (call shape fix) (after apply read {after:?}, snapshot {snapshot:?})"
        );
    }
    assert_eq!(crate::mmagent::read().unwrap(), MmAgentCurrent::Set(snapshot));
    assert_eq!(RealBackend.read_service("SysMain").unwrap(), start_at_test_start);
    assert!(baselines_empty(&s));
}

/// Starts a service again on drop when it was running before the test. Declared before the `ServiceGuard` of the
/// same service so it drops after it: the start type is back first, then the service is started.
struct RunningGuard {
    name: &'static str,
    was_running: bool,
}

impl Drop for RunningGuard {
    fn drop(&mut self) {
        let b = RealBackend;
        if self.was_running
            && b.service_running(self.name) == Ok(false)
            && let Err(e) = b.start_service(self.name)
        {
            eprintln!("starting service {} again failed: {e}", self.name);
        }
    }
}

/// The text of `sc.exe <verb> <name>`.
fn sc_output(verb: &str, name: &str) -> String {
    let out = std::process::Command::new("sc.exe").args([verb, name]).output().expect("run sc.exe");
    String::from_utf8_lossy(&out.stdout).into_owned()
}

/// The line of `text` that contains `key`, trimmed.
fn sc_line(text: &str, key: &str) -> String {
    text.lines().find(|l| l.contains(key)).map_or_else(|| format!("{key}: (no such line)"), |l| l.trim().to_owned())
}

/// The raw `Start` value of a service in the registry, read without the app's own code.
fn service_start_value(name: &str) -> u32 {
    RegKey::predef(HKEY_LOCAL_MACHINE)
        .open_subkey_with_flags(format!(r"SYSTEM\CurrentControlSet\Services\{name}"), KEY_READ | KEY_WOW64_64KEY)
        .and_then(|k| k.get_value::<u32, _>("Start"))
        .expect("read the service's Start value")
}

/// Prints what `sc.exe` and the registry say about `name`, and returns (qc text, query text, Start value).
fn report_service(stage: &str, name: &str) -> (String, String, u32) {
    let (qc, query, start) = (sc_output("qc", name), sc_output("query", name), service_start_value(name));
    eprintln!("{stage}: {} | {} | registry Start = {start}", sc_line(&qc, "START_TYPE"), sc_line(&query, "STATE"));
    (qc, query, start)
}

/// Asserts that Windows itself reports the service as disabled and stopped.
fn assert_disabled_and_stopped(stage: &str, name: &str) {
    let (qc, query, start) = report_service(stage, name);
    assert!(qc.contains("DISABLED"), "{stage}: sc qc says {}", sc_line(&qc, "START_TYPE"));
    assert!(query.contains("STOPPED"), "{stage}: sc query says {}", sc_line(&query, "STATE"));
    assert_eq!(start, 4, "{stage}: registry Start");
}

#[test]
#[ignore = "changes real machine settings and restores them; run from an elevated shell with `npm run test:elevated`"]
fn whesvc_tweak_disables_and_stops_it() {
    require_elevated();
    const NAME: &str = "whesvc";
    let original = RealBackend.read_service(NAME).unwrap();
    if original == ServiceCurrent::NotPresent {
        eprintln!("skipped: service {NAME} is not present");
        return;
    }
    let was_running = crate::svc::is_running(NAME).unwrap();
    // Dropped in reverse order: the start type goes back first, then the service is started if it ran before.
    let _running = RunningGuard { name: NAME, was_running };
    let _guard = ServiceGuard { name: NAME, original };
    let t = catalog::find("privacy.health_experiences_off").unwrap();
    let s = store();
    report_service("before", NAME);

    let out = apply(&RealBackend, &s, t, 1);
    assert!(out.ok, "{}", out.message);
    assert_disabled_and_stopped("after apply", NAME);

    let out = revert(&RealBackend, &s, t, 2);
    assert!(out.ok, "{}", out.message);
    assert_eq!(RealBackend.read_service(NAME).unwrap(), original);
    if was_running && matches!(original, ServiceCurrent::Start(StartType::Auto | StartType::AutoDelayed)) {
        assert_eq!(RealBackend.service_running(NAME), Ok(true), "the revert starts the service again");
    }
    report_service("after revert", NAME);
}

/// Asserts that `sc.exe qc` shows the start type `set` asks for, and prints that line.
fn assert_sc_start_type(stage: &str, name: &str, set: StartType) {
    let line = sc_line(&sc_output("qc", name), "START_TYPE");
    eprintln!("{stage}: {name}: {line}");
    let want = match set {
        StartType::Disabled => "DISABLED",
        StartType::Manual => "DEMAND_START",
        StartType::Auto | StartType::AutoDelayed => "AUTO_START",
    };
    assert!(line.contains(want), "{stage}: sc qc says {line} for {name}, expected {want}");
}

/// A service a tweak changes, as it was before the test: start type and whether it ran.
struct SavedService {
    name: &'static str,
    set: StartType,
    original: ServiceCurrent,
    was_running: bool,
}

/// Records every `Op::Service` of the given tweaks that is installed on this PC (a missing one is reported and left out).
fn saved_services(ids: &[&str]) -> Vec<SavedService> {
    let mut out: Vec<SavedService> = Vec::new();
    for id in ids {
        let tweak = catalog::find(id).unwrap_or_else(|| panic!("catalog tweak {id}"));
        for op in tweak.ops {
            let Op::Service { name, set, .. } = op else { continue };
            if out.iter().any(|s| s.name.eq_ignore_ascii_case(name)) {
                continue;
            }
            let original = RealBackend.read_service(name).unwrap();
            if original == ServiceCurrent::NotPresent {
                eprintln!("skipped: service {name} ({id}) is not present");
                continue;
            }
            let was_running = crate::svc::is_running(name).unwrap();
            out.push(SavedService { name, set: *set, original, was_running });
        }
    }
    out
}

/// One guard pair per saved service. Declare the first Vec before the second so that, on unwind, the start types are
/// put back first and the services that ran are started afterwards.
fn running_guards(saved: &[SavedService]) -> Vec<RunningGuard> {
    saved.iter().map(|s| RunningGuard { name: s.name, was_running: s.was_running }).collect()
}

fn service_guards(saved: &[SavedService]) -> Vec<ServiceGuard> {
    saved.iter().map(|s| ServiceGuard { name: s.name, original: s.original }).collect()
}

/// The startup profile now as sorted (id, enabled) pairs, from a fresh scan.
fn startup_state() -> Vec<(String, bool)> {
    let mut state: Vec<(String, bool)> =
        crate::startup_profile::read_fresh().expect("read the startup profile").into_iter().map(|i| (i.id, i.enabled)).collect();
    state.sort();
    state
}

/// The display names of the startup items with the given ids (an unknown id is shown as itself).
fn startup_names(ids: &[String]) -> Vec<String> {
    let items = crate::startup_profile::read_fresh().unwrap_or_default();
    ids.iter().map(|id| items.iter().find(|i| i.id == *id).map_or_else(|| id.clone(), |i| i.name.clone())).collect()
}

/// Last resort for the startup items: on drop, switches back on every item that was on in the snapshot and is off now.
struct StartupFallbackGuard {
    was_enabled: Vec<String>,
}

impl Drop for StartupFallbackGuard {
    fn drop(&mut self) {
        let fresh = match crate::startup_profile::read_fresh() {
            Ok(f) => f,
            Err(e) => {
                eprintln!("startup fallback: couldn't read the startup profile: {e}");
                return;
            }
        };
        let off: Vec<(String, String)> =
            fresh.into_iter().filter(|i| !i.enabled && self.was_enabled.contains(&i.id)).map(|i| (i.id, i.name)).collect();
        if off.is_empty() {
            return;
        }
        let ids: Vec<String> = off.iter().map(|(id, _)| id.clone()).collect();
        let name_of = |id: &str| off.iter().find(|(i, _)| i == id).map_or_else(|| id.to_owned(), |(_, n)| n.clone());
        match crate::startup_profile::write(&ids, true) {
            Ok(results) => {
                for (id, outcome) in results {
                    match outcome {
                        Ok(()) => eprintln!("startup fallback: put {} back on", name_of(&id)),
                        Err(e) => eprintln!("startup fallback: couldn't put {} back on: {e}", name_of(&id)),
                    }
                }
            }
            Err(e) => eprintln!("startup fallback: couldn't switch the items back on: {e}"),
        }
    }
}

/// Plans and runs one action for the given tweak ids on `service`, as the Tweaks page does.
fn run_changes(
    service: &crate::TweaksService,
    ctx: &crate::TweaksContext,
    ids: &[String],
    action: core_types::TweakAction,
) -> Result<Vec<core_types::TweakRunItem>, String> {
    let changes: Vec<core_types::TweakChange> =
        ids.iter().map(|id| core_types::TweakChange { id: id.clone(), action }).collect();
    let plan = service.plan(ctx, changes, core_types::unix_now()).map_err(|e| format!("plan: {e:?}"))?;
    let result = service.run(ctx, &plan.plan_id, false, core_types::unix_now()).map_err(|e| format!("run: {e:?}"))?;
    Ok(result.items)
}

/// Undoes the would-change ids of a preset test on drop unless disarmed, and reports every error or failed item.
struct RevertGuard<'a> {
    service: &'a crate::TweaksService,
    ctx: &'a crate::TweaksContext,
    ids: Vec<String>,
    armed: bool,
}

impl Drop for RevertGuard<'_> {
    fn drop(&mut self) {
        if !self.armed {
            return;
        }
        eprintln!("revert guard: undoing {:?}", self.ids);
        match run_changes(self.service, self.ctx, &self.ids, core_types::TweakAction::Revert) {
            Ok(items) => {
                for item in items.iter().filter(|i| !i.ok || i.skipped) {
                    eprintln!("revert guard: {item:?}");
                }
            }
            Err(e) => eprintln!("revert guard: undo failed: {e}"),
        }
    }
}

/// Applies each setup preset that holds the whesvc tweak through the same plan and run path as the Tweaks page, and
/// undoes it. Only the tweaks in ALLOWED are ever applied: when a preset would change anything else on this PC (or
/// nothing), that preset is skipped loudly, because the test couldn't put the rest back. Without
/// `OPTIMIZER_PRESET_APPLY=1` it only prints what each preset would change (a dry run, nothing is written).
#[test]
#[ignore = "changes real machine settings and restores them; run from an elevated shell with `npm run test:elevated`"]
fn presets_disable_whesvc() {
    use core_types::{TweakAction, TweakChange};

    require_elevated();
    const NAME: &str = "whesvc";
    const ID: &str = "privacy.health_experiences_off";
    const STARTUP_ID: &str = "performance.startup_extras_off";
    const ALLOWED: [&str; 5] = [
        ID,
        "performance.bitlocker_service_off",
        "performance.print_spooler_manual",
        "network.device_autosetup_off",
        STARTUP_ID,
    ];
    register_startup_for_tests();
    let apply_for_real = std::env::var("OPTIMIZER_PRESET_APPLY").is_ok_and(|v| v == "1");

    // Drop order is the reverse of declaration: the revert guard (inside the loop), then the startup fallback, then the
    // service start types, then the running state.
    let saved = saved_services(&ALLOWED[..4]);
    let _running = running_guards(&saved);
    let _service_guards = service_guards(&saved);
    let startup_before = startup_state();
    let _startup_fallback =
        StartupFallbackGuard { was_enabled: startup_before.iter().filter(|(_, enabled)| *enabled).map(|(id, _)| id.clone()).collect() };

    let ctx = crate::TweaksContext {
        elevated: true,
        other_account: startup::account::elevated_as_different_account(),
        build: crate::system::os_build(),
    };
    let backup_dir = std::env::temp_dir().join(format!("optimizer-preset-test-{}", std::process::id()));

    let overview = setup::overview();
    let profiles: Vec<_> = overview.profiles.iter().filter(|p| p.tweak_ids.iter().any(|id| id == ID)).collect();
    assert!(!profiles.is_empty(), "no setup preset holds {ID}");
    for profile in profiles {
        let service = crate::TweaksService::new(store(), backup_dir.clone());
        let mut ids: Vec<&String> = Vec::new();
        for id in &profile.tweak_ids {
            if !ids.contains(&id) {
                ids.push(id);
            }
        }
        let changes: Vec<TweakChange> = ids.iter().map(|id| TweakChange { id: (*id).clone(), action: TweakAction::Apply }).collect();
        let plan = service.plan(&ctx, changes, core_types::unix_now()).unwrap();
        let would_change: Vec<String> = plan.items.iter().filter(|i| i.skip_reason.is_none()).map(|i| i.id.clone()).collect();
        eprintln!("preset {}: would change {would_change:?}", profile.id);
        if would_change.iter().any(|id| id == STARTUP_ID) {
            let on: Vec<String> =
                crate::startup_profile::read_fresh().unwrap().into_iter().filter(|i| i.enabled).map(|i| i.name).collect();
            eprintln!("preset {}: {STARTUP_ID} would switch off these startup items: {on:?}", profile.id);
        }
        if would_change.is_empty() || !would_change.iter().all(|id| ALLOWED.contains(&id.as_str())) {
            eprintln!(
                "SKIPPED preset {}: would change {would_change:?}; criterion 2 NOT checked for it",
                profile.id
            );
            continue;
        }
        if !apply_for_real {
            eprintln!("dry run: set OPTIMIZER_PRESET_APPLY=1 to apply");
            continue;
        }

        // Only the would-change ids run, never the full preset plan.
        let mut guard = RevertGuard { service: &service, ctx: &ctx, ids: would_change.clone(), armed: true };
        let items = run_changes(&service, &ctx, &would_change, TweakAction::Apply).unwrap();
        for item in &items {
            assert!(item.ok && !item.skipped, "preset {}: {item:?}", profile.id);
        }
        let now_state = startup_state();
        let changed: Vec<String> =
            now_state.iter().filter(|s| !startup_before.contains(s)).map(|(id, _)| id.clone()).collect();
        eprintln!("preset {}: startup items changed by the run: {:?}", profile.id, startup_names(&changed));
        if would_change.iter().any(|id| id == ID) {
            assert_disabled_and_stopped(&format!("preset {} applied", profile.id), NAME);
        } else {
            eprintln!("preset {}: {ID} wasn't part of this run", profile.id);
        }
        for id in would_change.iter().filter(|id| id.as_str() != ID && id.as_str() != STARTUP_ID) {
            for op in catalog::find(id).unwrap().ops {
                let Op::Service { name, set, .. } = op else { continue };
                assert_sc_start_type(&format!("preset {} applied", profile.id), name, *set);
            }
        }

        let back = run_changes(&service, &ctx, &would_change, TweakAction::Revert).unwrap();
        if back.iter().all(|i| i.ok) {
            guard.armed = false;
        }
        for item in &back {
            assert!(item.ok, "preset {} undo: {item:?}", profile.id);
            if item.skipped {
                eprintln!("preset {} undo: skipped {item:?}", profile.id);
            }
        }
        for s in &saved {
            assert_eq!(RealBackend.read_service(s.name).unwrap(), s.original, "preset {} undo: {}", profile.id, s.name);
        }
        assert_eq!(startup_state(), startup_before, "preset {} undo: the startup items are not as they were", profile.id);
        report_service(&format!("preset {} undone", profile.id), NAME);
    }
    let _ = std::fs::remove_dir_all(&backup_dir);
}

#[test]
#[ignore = "changes real machine settings and restores them; run from an elevated shell with `npm run test:elevated`"]
fn advanced_service_tweaks_apply_and_undo() {
    require_elevated();
    const IDS: [&str; 4] = [
        "performance.bitlocker_service_off",
        "performance.print_spooler_manual",
        "network.device_autosetup_off",
        "privacy.location_service_off",
    ];
    for id in IDS {
        let t = catalog::find(id).unwrap_or_else(|| panic!("catalog tweak {id}"));
        let saved = saved_services(&[id]);
        if saved.is_empty() {
            eprintln!("skipped {id}: none of its services is present");
            continue;
        }
        // Dropped in reverse order: the start types go back first, then the services that ran are started.
        let _running = running_guards(&saved);
        let _guards = service_guards(&saved);
        let s = store();
        for sv in &saved {
            report_service(&format!("{id} before"), sv.name);
        }

        let out = apply(&RealBackend, &s, t, 1);
        assert!(out.ok, "{id}: {}", out.message);
        for sv in &saved {
            assert_sc_start_type(&format!("{id} applied"), sv.name, sv.set);
            if sv.set == StartType::Disabled {
                let query = sc_output("query", sv.name);
                assert!(query.contains("STOPPED"), "{id} applied: sc query says {} for {}", sc_line(&query, "STATE"), sv.name);
            }
        }

        let out = revert(&RealBackend, &s, t, 2);
        assert!(out.ok, "{id} undo: {}", out.message);
        for sv in &saved {
            assert_eq!(RealBackend.read_service(sv.name).unwrap(), sv.original, "{id} undo: {}", sv.name);
            if sv.was_running && matches!(sv.original, ServiceCurrent::Start(StartType::Auto | StartType::AutoDelayed)) {
                assert_eq!(RealBackend.service_running(sv.name), Ok(true), "{id} undo: {} runs again", sv.name);
            }
            report_service(&format!("{id} undone"), sv.name);
        }
    }
}
