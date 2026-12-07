//! Catalog and value types, display formatting, and the saved-original JSON format. Pure.

use core_types::{RestartNeed, TweakCategory, TweakOpKind, TweakRisk, TweakSource};
use serde_json::{Value, json};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Hive {
    Hklm,
    Hkcu,
}

/// Catalog-side registry data. `Absent` means the value is deleted.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RegData {
    Absent,
    Dword(u32),
    Sz(&'static str),
}

/// A registry value as read. Anything that is not REG_DWORD (4 bytes) or a clean REG_SZ is `Raw`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RegCurrent {
    Absent,
    Dword(u32),
    Sz(String),
    Raw { vtype: u32, bytes: Vec<u8> },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StartType {
    Auto,
    AutoDelayed,
    Manual,
    Disabled,
}

/// `Other` is a boot or system start type, which the app reads and restores but never sets.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ServiceCurrent {
    NotPresent,
    Start(StartType),
    Other(u32),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TaskCurrent {
    NotPresent,
    Enabled(bool),
}

/// Which of a power setting's two values (plugged in or on battery) an op targets.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PowerLine {
    Ac,
    Dc,
}

/// Which power plans a power value op reads and writes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PowerScope {
    /// Only the plan that is active when the tweak runs.
    Active,
    /// Every power plan installed on the PC.
    All,
}

/// One power plan's value of a power setting.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PlanValue {
    pub scheme: u128,
    pub value: u32,
}

/// The schemes in a per-plan value list, or `None` for any other value.
pub fn plan_schemes(v: &Val) -> Option<Vec<u128>> {
    match v {
        Val::PowerPlans(list) => Some(list.iter().map(|p| p.scheme).collect()),
        _ => None,
    }
}

/// The power plans a tweak can activate.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PowerPlan {
    Balanced,
    HighPerformance,
}

pub const PLAN_BALANCED: u128 = 0x381b4222_f694_41f0_9685_ff5bb260df2e;
pub const PLAN_HIGH: u128 = 0x8c5e7fda_e8bf_4a96_9a85_a6e23a8c635c;
/// Windows' hidden Ultimate Performance plan. No tweak sets it any more; kept so a plan an older
/// version added is still removed on revert.
pub const PLAN_ULTIMATE: u128 = 0xe9a42b02_d5df_448d_aa00_03f14749eb61;
/// Display only: no tweak sets it.
pub const PLAN_SAVER: u128 = 0xa1841308_3541_4fab_bc81_f71556f20b4a;

impl PowerPlan {
    pub fn guid(self) -> u128 {
        match self {
            PowerPlan::Balanced => PLAN_BALANCED,
            PowerPlan::HighPerformance => PLAN_HIGH,
        }
    }
}

/// Lowercase 8-4-4-4-12.
pub fn fmt_guid(g: u128) -> String {
    format!(
        "{:08x}-{:04x}-{:04x}-{:04x}-{:012x}",
        (g >> 96) as u32,
        (g >> 80) as u16,
        (g >> 64) as u16,
        (g >> 48) as u16,
        g & 0xffff_ffff_ffff
    )
}

/// Accepts exactly the 8-4-4-4-12 hex form, any case, no braces.
pub fn parse_guid(s: &str) -> Option<u128> {
    let parts: Vec<&str> = s.split('-').collect();
    let lens = [8, 4, 4, 4, 12];
    if parts.len() != 5 || parts.iter().zip(lens).any(|(p, n)| p.len() != n || !p.bytes().all(|b| b.is_ascii_hexdigit())) {
        return None;
    }
    u128::from_str_radix(&parts.concat(), 16).ok()
}

/// `NotPresent`: the setting doesn't exist on this PC.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PowerCurrent {
    NotPresent,
    Value(u32),
}

/// `Unavailable`: the plan the op sets isn't installed and can't be added.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SchemeCurrent {
    Unavailable,
    Active(u128),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FeatureCurrent {
    Missing,
    Enabled,
    Disabled,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CapabilityCurrent {
    Missing,
    Installed,
    NotInstalled,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AppxCurrent {
    /// Listed, removable packages still installed for any user or provisioned; sorted, deduplicated
    /// package names. Never empty when read from the system.
    Present(Vec<String>),
    Removed,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WcgCurrent {
    /// No active display supports automatic color management (or it can't be read).
    NoDisplay,
    On,
    Off,
    /// Some eligible displays have it on, some off: the stable keys of the ones that are on (sorted, deduplicated, non-empty).
    Mixed(Vec<String>),
}

/// A per-user setting that can be pushed to the running session after its registry values change.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum LiveRefresh {
    Mouse,
    StickyKeys,
    Animation,
    MenuDelay,
}

/// DNS servers a tweak sets; empty slices mean automatic (DHCP / router).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DnsServers {
    pub v4: &'static [&'static str],
    pub v6: &'static [&'static str],
    /// Turn DNS over HTTPS on (`DOH_AUTO_FALLBACK`) for every listed server.
    pub doh: bool,
}

/// DNS_DOH_SERVER_SETTINGS_ENABLE_AUTO | _FALLBACK_TO_UDP: "On (automatic template)" with plaintext fallback.
pub const DOH_AUTO_FALLBACK: u64 = 1 | 4;

/// One network adapter's DNS servers. `guid` is uppercase and braced; `name` is display only.
/// `v6` is `None` when IPv6 isn't available on the adapter, `Some(empty)` when automatic.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AdapterDns {
    pub guid: String,
    pub name: String,
    pub v4: Vec<String>,
    pub v6: Option<Vec<String>>,
    /// Servers (v4 and v6, lowercase) whose DoH flags are non-zero, sorted by server text. Empty = no DoH.
    pub doh: Vec<(String, u64)>,
}

/// What a network adapter tweak writes for one driver keyword.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NicSet {
    /// Stored value "0".
    Off,
    /// Stored value "1".
    On,
    /// The driver's largest allowed value.
    Max,
    /// The largest allowed value that is at most the physical core count.
    RssQueuesMax,
    /// REG_DWORD flags OR'd into the current value (PnPCapabilities); the keyword has no `Ndi\params`.
    OrBits(u32),
    /// The "default" in `Ndi\params`; the value is deleted when there is none (and always for `OrBits` keywords).
    DriverDefault,
    /// An exact stored value the driver must declare (an enum entry, or an int inside the range and on the step).
    /// `label` is the text shown in the UI. When `text_has` is set, an enum entry's display text (lowercased)
    /// must contain it, or the adapter is skipped. `reject_disabled` skips an enum entry whose text says "disable".
    Value { stored: &'static str, label: &'static str, text_has: Option<&'static str>, reject_disabled: bool },
}

/// What the driver declares for one keyword, parsed from `Ndi\params\<keyword>`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NicParams {
    /// `values` are (stored value, display text).
    Enum { values: Vec<(String, String)>, default: Option<String> },
    Int { min: i64, max: i64, step: i64, default: Option<String> },
    /// The keyword is a raw REG_DWORD flags value (PnPCapabilities).
    Bits,
}

/// One adapter as read now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NicValue {
    /// NetCfgInstanceId, uppercase, braced.
    pub guid: String,
    /// DriverDesc.
    pub name: String,
    /// The 4-digit class subkey; display and .reg backup only, never used for a write path.
    pub subkey: String,
    /// The keyword's current value (`Absent` if unset).
    pub value: RegCurrent,
    pub params: NicParams,
    /// Physical core count, at least 1.
    pub cores: u32,
}

/// One adapter's saved value of a keyword.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NicSaved {
    pub guid: String,
    pub name: String,
    pub subkey: String,
    pub value: RegCurrent,
}

/// One eligible monitor as read now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DisplayMode {
    pub key: String,
    pub name: String,
    pub width: u32,
    pub height: u32,
    pub bpp: u32,
    pub hz: u32,
    pub max_hz: u32,
}

/// A monitor's saved rate, for undo.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct DisplaySaved {
    pub key: String,
    pub width: u32,
    pub height: u32,
    pub bpp: u32,
    pub hz: u32,
}

impl DisplayMode {
    pub(crate) fn saved(&self) -> DisplaySaved {
        DisplaySaved { key: self.key.clone(), width: self.width, height: self.height, bpp: self.bpp, hz: self.hz }
    }
}

/// The monitor a saved entry belongs to: same key and same mode size and depth.
pub(crate) fn same_monitor(m: &DisplayMode, s: &DisplaySaved) -> bool {
    m.key.eq_ignore_ascii_case(&s.key) && m.width == s.width && m.height == s.height && m.bpp == s.bpp
}

/// GDI rounds fractional rates (59.94 reads as 59), so rates within 1 Hz are the same rate.
pub(crate) fn hz_match(a: u32, b: u32) -> bool {
    a.abs_diff(b) <= 1
}

fn modes_match_saved(cur: &[DisplayMode], saved: &[DisplaySaved]) -> bool {
    saved.iter().all(|s| cur.iter().find(|m| same_monitor(m, s)).is_none_or(|m| hz_match(m.hz, s.hz)))
}

/// The three memory-manager components a tweak can set. OperationAPI and ApplicationLaunchPrefetching
/// are never touched: Windows rejects launch-prefetching changes on some builds ("The request is not
/// supported"), so it is left alone.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MmAgentSet {
    pub memory_compression: bool,
    pub prelaunch: bool,
    pub page_combining: bool,
}

/// Windows' own setting: every component on.
pub const MMAGENT_WINDOWS_DEFAULT: MmAgentSet =
    MmAgentSet { memory_compression: true, prelaunch: true, page_combining: true };

/// Shown when a memory-manager tweak needs SysMain and it is turned off or missing.
pub const SYSMAIN_OFF: &str = "SysMain is turned off. Revert Turn off SysMain first.";

/// What the memory manager reads as. The components are only readable while SysMain runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MmAgentCurrent {
    /// The SysMain service is absent.
    Missing,
    SysMainDisabled,
    NotRunning,
    Set(MmAgentSet),
}

#[derive(Debug, Clone, Copy)]
pub enum Op {
    /// An empty `name` is the (Default) value.
    Reg { hive: Hive, path: &'static str, name: &'static str, set: RegData, default: RegData },
    Service { name: &'static str, set: StartType, default: StartType },
    /// Memory-manager components (MMAgent WMI provider); never changes SysMain's start type.
    MmAgent { set: MmAgentSet, default: MmAgentSet },
    Task { path: &'static str, set: bool, default: bool },
    /// One value of a power setting in the active plan or in every plan (`plans`). `name` is for labels.
    PowerValue { name: &'static str, subgroup: u128, setting: u128, line: PowerLine, plans: PowerScope, set: u32, default: u32 },
    /// Makes a plan the active one. All such ops share one target (`power:active`).
    PowerPlan { set: PowerPlan, default: PowerPlan },
    Hibernation { set: bool, default: bool },
    /// A Windows optional feature, by its DISM name (e.g. "SMB1Protocol").
    Feature { name: &'static str, set: bool, default: bool },
    /// A Windows capability, by the part of its identity before the first '~' (e.g. "MathRecognizer").
    Capability { name: &'static str, set: bool, default: bool },
    /// DNS servers on every hardware Ethernet / Wi-Fi adapter. Windows' default is automatic.
    Dns { set: DnsServers },
    /// One `key=value` entry inside a semicolon-separated REG_SZ. `default` of `None` = entry absent.
    RegListItem {
        hive: Hive,
        path: &'static str,
        name: &'static str,
        key: &'static str,
        set: &'static str,
        default: Option<&'static str>,
    },
    /// A per-user on/off UI setting read and written through SystemParametersInfo. `get` and `set_action`
    /// are the SPI_GET* / SPI_SET* codes; `name` is for labels.
    SpiBool { name: &'static str, get: u32, set_action: u32, set: bool, default: bool },
    /// "Automatically manage color for apps" (DisplayConfig WCG state) on every eligible display.
    DisplayWcg { set: bool, default: bool },
    /// Inbox Appx packages removed for all users and deprovisioned, by package NAME (no publisher hash).
    AppxRemove { packages: &'static [&'static str] },
    /// One driver advanced property (`keyword`) on every present physical wired adapter that offers it.
    Nic { keyword: &'static str, set: NicSet },
    /// Every eligible external monitor at the highest refresh rate its driver lists for its current mode.
    DisplayRefreshMax,
    /// One audio effect switch on every endpoint that has it (output: Audio enhancements; microphone: Voice focus).
    AudioFx { effect: AudioEffect },
    /// Every Startup-page item that fits the profile (safe Microsoft services/tasks, updater tasks) that no other tweak owns.
    StartupProfile,
    /// A Windows user right (LSA account right) held directly by the account running the app.
    UserRight { right: &'static str, set: bool, default: bool },
}

/// One startup item (a service or scheduled task the Startup page can toggle) and whether it starts with Windows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StartupItem {
    /// The startup crate's stable 16-char lowercase hex id.
    pub id: String,
    /// Display only.
    pub name: String,
    pub enabled: bool,
}

/// Which audio effect an `Op::AudioFx` switches. The two never share a registry path or value.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AudioEffect {
    /// Render endpoints: FxProperties `{1da5d803-d492-4edd-8c23-e0c0ffee7f0e},5` (PKEY_AudioEndpoint_Disable_SysFx). 1 = off; absent/0 = on (Windows default).
    OutputEnhancements,
    /// Capture endpoints: FxProperties\{ec58d46d-db28-4fd3-bfc2-051c5a3738fc}\User `{72a32b7b-67c9-4765-9b37-f8b7e779b809},1`. 0 = off, 1 = on; absent = Windows default (on).
    VoiceFocus,
}

/// What an audio effect is set to on every endpoint.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AudioTarget {
    Off,
    WindowsDefault,
}

/// One audio endpoint and the current (or saved) value of an effect on it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AudioEndpoint {
    /// Endpoint subkey name as stored under MMDevices\Audio\Render|Capture, braced GUID (case as read).
    pub guid: String,
    /// Display only, e.g. "Headphones (Arctis Nova Elite)"; never used in a path.
    pub name: String,
    /// The effect's value now (`Absent` if unset).
    pub value: RegCurrent,
}

#[derive(Debug, Clone, Copy)]
pub struct RegRef {
    pub hive: Hive,
    pub path: &'static str,
    pub name: &'static str,
}

/// Inclusive build range.
#[derive(Debug, Clone, Copy)]
pub struct BuildRange {
    pub min: u32,
    pub max: Option<u32>,
}

impl BuildRange {
    pub const fn from(min: u32) -> Self {
        Self { min, max: None }
    }
}

#[derive(Debug, Clone, Copy)]
pub struct Tweak {
    pub id: &'static str,
    pub category: TweakCategory,
    pub title: &'static str,
    pub effect: &'static str,
    pub risk: TweakRisk,
    pub tradeoff: Option<&'static str>,
    pub note: Option<&'static str>,
    pub restart: RestartNeed,
    pub source: TweakSource,
    pub builds: BuildRange,
    pub ops: &'static [Op],
    pub overrides: &'static [RegRef],
    /// Pushed to the running session after a change, so it shows without a sign-out.
    pub live: Option<LiveRefresh>,
}

/// A value of one op's target, whatever its kind. The unit the engine reads, compares and writes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Val {
    Reg(RegCurrent),
    Service(ServiceCurrent),
    MmAgent(MmAgentCurrent),
    Task(TaskCurrent),
    /// A target: this value in every plan the op covers.
    PowerSet(u32),
    /// A read value, saved original and revert target: the setting's value per plan. Empty = no plan read has it.
    PowerPlans(Vec<PlanValue>),
    Scheme(SchemeCurrent),
    Hibernation(bool),
    Feature(FeatureCurrent),
    Capability(CapabilityCurrent),
    /// A target: these servers on every adapter.
    /// `doh` is the flags every listed server gets; 0 = DoH off for them.
    DnsAll { v4: Vec<String>, v6: Vec<String>, doh: u64 },
    /// A read value and a saved original: per adapter.
    DnsAdapters(Vec<AdapterDns>),
    /// One entry of a list-valued REG_SZ; `None` = the entry is absent.
    ListItem(Option<String>),
    /// An on/off UI setting read through SystemParametersInfo.
    Spi(bool),
    /// Automatic color management on every eligible display.
    Wcg(WcgCurrent),
    /// The preinstalled app packages: installed (or not).
    Appx(AppxCurrent),
    /// A target: this setting on every adapter that offers it.
    NicAll(NicSet),
    /// A read value: the keyword on every adapter that offers it.
    NicAdapters(Vec<NicValue>),
    /// A saved original or revert target: per adapter.
    NicSaved(Vec<NicSaved>),
    /// A target: every eligible monitor at (about) its highest listed rate.
    RefreshMax,
    /// A read value: every eligible external monitor.
    DisplayModes(Vec<DisplayMode>),
    /// A saved original or revert target; empty = change nothing.
    DisplaySaved(Vec<DisplaySaved>),
    /// A target: this audio effect set the same way on every endpoint.
    AudioAll { effect: AudioEffect, target: AudioTarget },
    /// A read value, saved original and revert target: the effect's value per endpoint.
    AudioEndpoints { effect: AudioEffect, list: Vec<AudioEndpoint> },
    /// A target: every profile item switched to `enabled`.
    StartupAll { enabled: bool },
    /// A read value, saved original and revert target: the profile items. As a write target only items with
    /// `enabled == true` count (they are switched on); the rest are never touched.
    StartupItems(Vec<StartupItem>),
    /// true = the account holds the user right directly.
    UserRight(bool),
    /// LSA refused the read (not elevated): indeterminate, never written.
    UserRightUnknown,
}

/// Whether every entry of `tgt` is matched by the same-guid (case-insensitive) entry of `cur` with an equal value.
/// A target entry with no current entry counts as matched.
fn audio_values_match(cur: &[AudioEndpoint], tgt: &[AudioEndpoint]) -> bool {
    tgt.iter().all(|t| match cur.iter().find(|c| c.guid.eq_ignore_ascii_case(&t.guid)) {
        None => true,
        Some(c) => c.value == t.value,
    })
}

/// Whether every entry of `tgt` is matched by the entry of `cur` with the same guid (case-insensitive).
/// A target entry with no current entry counts as matched.
fn nic_values_match(cur: &[(&str, &RegCurrent)], tgt: &[(&str, &RegCurrent)]) -> bool {
    tgt.iter().all(|(guid, want)| match cur.iter().find(|(g, _)| g.eq_ignore_ascii_case(guid)) {
        None => true,
        Some((_, have)) => crate::nic::value_eq(have, want),
    })
}

fn nic_pairs(list: &[NicValue]) -> Vec<(&str, &RegCurrent)> {
    list.iter().map(|a| (a.guid.as_str(), &a.value)).collect()
}

fn nic_saved_pairs(list: &[NicSaved]) -> Vec<(&str, &RegCurrent)> {
    list.iter().map(|a| (a.guid.as_str(), &a.value)).collect()
}

/// Whether `current` already is `target`. Use this wherever a read value is compared with a target.
pub fn satisfies(current: &Val, target: &Val) -> bool {
    match (current, target) {
        (Val::DnsAdapters(cur), Val::DnsAll { v4, v6, doh }) => {
            let flags_of = |a: &AdapterDns, s: &String| a.doh.iter().find(|(d, _)| d == s).map_or(0, |(_, f)| *f);
            !cur.is_empty()
                && cur.iter().all(|a| {
                    a.v4 == *v4
                        && (a.v6.is_none() || a.v6.as_ref() == Some(v6))
                        && v4.iter().all(|s| flags_of(a, s) == *doh)
                        && (a.v6.is_none() || v6.iter().all(|s| flags_of(a, s) == *doh))
                })
        }
        (Val::DnsAdapters(cur), Val::DnsAdapters(tgt)) => tgt.iter().all(|t| {
            match cur.iter().find(|c| c.guid.eq_ignore_ascii_case(&t.guid)) {
                None => true,
                Some(c) => c.v4 == t.v4 && (t.v6.is_none() || c.v6 == t.v6) && c.doh == t.doh,
            }
        }),
        (Val::NicAdapters(cur), Val::NicAll(set)) => {
            !cur.is_empty() && cur.iter().all(|a| crate::nic::resolve(*set, a).is_none_or(|t| crate::nic::value_eq(&a.value, &t)))
        }
        (Val::NicAdapters(cur), Val::NicSaved(tgt)) => nic_values_match(&nic_pairs(cur), &nic_saved_pairs(tgt)),
        (Val::NicSaved(cur), Val::NicSaved(tgt)) => nic_values_match(&nic_saved_pairs(cur), &nic_saved_pairs(tgt)),
        (Val::NicAdapters(cur), Val::NicAdapters(tgt)) => nic_values_match(&nic_pairs(cur), &nic_pairs(tgt)),
        (Val::NicAll(a), Val::NicAll(b)) => a == b,
        (Val::PowerPlans(cur), Val::PowerSet(n)) => !cur.is_empty() && cur.iter().all(|p| p.value == *n),
        // A target plan that wasn't read (deleted, or the setting is gone from it) counts as matched.
        (Val::PowerPlans(cur), Val::PowerPlans(tgt)) => {
            tgt.iter().all(|t| cur.iter().find(|c| c.scheme == t.scheme).is_none_or(|c| c.value == t.value))
        }
        (Val::PowerSet(a), Val::PowerSet(b)) => a == b,
        (Val::PowerPlans(_) | Val::PowerSet(_), _) | (_, Val::PowerPlans(_) | Val::PowerSet(_)) => false,
        // Any other pairing of NIC values can't be resolved (a saved value has no driver params): never equal.
        (Val::NicAdapters(_) | Val::NicSaved(_) | Val::NicAll(_), _) | (_, Val::NicAdapters(_) | Val::NicSaved(_) | Val::NicAll(_)) => false,
        (Val::DisplayModes(l), Val::RefreshMax) => !l.is_empty() && l.iter().all(|m| m.hz + 1 >= m.max_hz),
        (Val::DisplayModes(cur), Val::DisplaySaved(tgt)) => modes_match_saved(cur, tgt),
        (Val::DisplayModes(cur), Val::DisplayModes(tgt)) => {
            modes_match_saved(cur, &tgt.iter().map(DisplayMode::saved).collect::<Vec<_>>())
        }
        (Val::DisplaySaved(a), Val::DisplaySaved(b)) => a == b,
        (Val::RefreshMax, Val::RefreshMax) => true,
        (Val::AudioEndpoints { effect: e1, list }, Val::AudioAll { effect: e2, target }) => {
            e1 == e2
                && !list.is_empty()
                && list.iter().all(|a| {
                    let off = crate::audio::is_off(*e1, &a.value);
                    match target {
                        AudioTarget::Off => off == Some(true),
                        AudioTarget::WindowsDefault => off == Some(false),
                    }
                })
        }
        (Val::AudioEndpoints { effect: e1, list: cur }, Val::AudioEndpoints { effect: e2, list: tgt }) => {
            e1 == e2 && audio_values_match(cur, tgt)
        }
        (Val::AudioAll { .. }, Val::AudioAll { .. }) => current == target,
        (Val::StartupItems(cur), Val::StartupAll { enabled }) => cur.iter().all(|i| i.enabled == *enabled),
        (Val::StartupItems(cur), Val::StartupItems(tgt)) => tgt
            .iter()
            .filter(|t| t.enabled)
            .all(|t| cur.iter().find(|c| c.id == t.id).is_none_or(|c| c.enabled)),
        (Val::StartupAll { .. }, Val::StartupAll { .. }) => current == target,
        (Val::MmAgent(MmAgentCurrent::Set(a)), Val::MmAgent(MmAgentCurrent::Set(b))) => a == b,
        (Val::MmAgent(_), _) | (_, Val::MmAgent(_)) => false,
        // Any other pairing involving a startup value is never equal.
        (Val::StartupItems(_) | Val::StartupAll { .. }, _) | (_, Val::StartupItems(_) | Val::StartupAll { .. }) => false,
        // Any other pairing involving an audio value is never equal.
        (Val::AudioEndpoints { .. } | Val::AudioAll { .. }, _) | (_, Val::AudioEndpoints { .. } | Val::AudioAll { .. }) => false,
        // Any other pairing involving the display values is never equal.
        (Val::RefreshMax | Val::DisplayModes(_) | Val::DisplaySaved(_), _) | (_, Val::RefreshMax | Val::DisplayModes(_) | Val::DisplaySaved(_)) => false,
        _ => current == target,
    }
}

impl Val {
    /// False for a missing service, task or power setting, a plan that isn't available, and no adapters.
    pub fn is_present(&self) -> bool {
        if let Val::DnsAdapters(list) = self {
            return !list.is_empty();
        }
        if let Val::NicAdapters(list) = self {
            return !list.is_empty();
        }
        if let Val::DisplayModes(list) = self {
            return !list.is_empty();
        }
        if let Val::AudioEndpoints { list, .. } = self {
            return !list.is_empty();
        }
        if let Val::StartupItems(list) = self {
            return !list.is_empty();
        }
        if let Val::PowerPlans(list) = self {
            return !list.is_empty();
        }
        !matches!(
            self,
            Val::Service(ServiceCurrent::NotPresent)
                | Val::Task(TaskCurrent::NotPresent)
                | Val::Scheme(SchemeCurrent::Unavailable)
                | Val::MmAgent(MmAgentCurrent::Missing | MmAgentCurrent::SysMainDisabled)
                | Val::Feature(FeatureCurrent::Missing)
                | Val::Capability(CapabilityCurrent::Missing)
                | Val::Wcg(WcgCurrent::NoDisplay)
        )
    }

    pub fn display(&self) -> String {
        match self {
            Val::Reg(v) => fmt_reg_current(v),
            Val::Service(v) => fmt_service(*v),
            Val::MmAgent(v) => fmt_mmagent(*v),
            Val::Task(v) => fmt_task(*v),
            Val::PowerSet(n) => fmt_dword(*n),
            Val::PowerPlans(list) if list.is_empty() => "not available".to_owned(),
            Val::PowerPlans(list) => list
                .iter()
                .map(|p| format!("{}: {}", fmt_plan_name(p.scheme), fmt_dword(p.value)))
                .collect::<Vec<_>>()
                .join("; "),
            Val::Scheme(v) => fmt_scheme(*v),
            Val::Hibernation(true) => "on".to_owned(),
            Val::Hibernation(false) => "off".to_owned(),
            Val::UserRight(true) => "granted".to_owned(),
            Val::UserRight(false) => "not granted".to_owned(),
            Val::UserRightUnknown => "needs administrator to read".to_owned(),
            Val::Feature(FeatureCurrent::Enabled) => "enabled".to_owned(),
            Val::Feature(FeatureCurrent::Disabled) => "disabled".to_owned(),
            Val::Feature(FeatureCurrent::Missing) | Val::Capability(CapabilityCurrent::Missing) => {
                "not on this PC".to_owned()
            }
            Val::Capability(CapabilityCurrent::Installed) => "installed".to_owned(),
            Val::Capability(CapabilityCurrent::NotInstalled) => "not installed".to_owned(),
            Val::DnsAll { v4, v6, .. } if v4.is_empty() && v6.is_empty() => "automatic on every adapter".to_owned(),
            Val::DnsAll { v4, v6, doh } => {
                format!(
                    "{} on every adapter{}{}",
                    v4.join(", "),
                    if *doh != 0 { ", encrypted" } else { "" },
                    if v6.is_empty() { "" } else { " (+ IPv6)" }
                )
            }
            Val::ListItem(None) => "not set".to_owned(),
            Val::ListItem(Some(v)) => format!("\"{v}\""),
            Val::Spi(true) => "on".to_owned(),
            Val::Spi(false) => "off".to_owned(),
            Val::Wcg(WcgCurrent::NoDisplay) => "no eligible display".to_owned(),
            Val::Wcg(WcgCurrent::On) => "on".to_owned(),
            Val::Wcg(WcgCurrent::Off) => "off".to_owned(),
            Val::Wcg(WcgCurrent::Mixed(_)) => "On for some displays".to_owned(),
            Val::Appx(AppxCurrent::Removed) => "not installed".to_owned(),
            Val::Appx(AppxCurrent::Present(list)) if list.is_empty() => "installed".to_owned(),
            Val::Appx(AppxCurrent::Present(list)) => {
                let shown = list.iter().take(5).cloned().collect::<Vec<_>>().join(", ");
                let more = if list.len() > 5 { format!(" and {} more", list.len() - 5) } else { String::new() };
                format!("{} installed: {shown}{more}", list.len())
            }
            Val::NicAll(set) => match set {
                NicSet::Off => "Disabled".to_owned(),
                NicSet::On => "Enabled".to_owned(),
                NicSet::Max => "Driver maximum".to_owned(),
                NicSet::RssQueuesMax => "Most queues the driver allows, up to the physical core count".to_owned(),
                NicSet::OrBits(_) => "Windows can't turn it off to save power".to_owned(),
                NicSet::DriverDefault => "Driver default".to_owned(),
                NicSet::Value { label, .. } => (*label).to_owned(),
            },
            Val::NicAdapters(list) if list.is_empty() => NO_NIC.to_owned(),
            Val::NicSaved(list) if list.is_empty() => NO_NIC.to_owned(),
            Val::NicAdapters(list) => {
                list.iter().map(|a| format!("{}: {}", a.name, fmt_nic_value(&a.value))).collect::<Vec<_>>().join("; ")
            }
            Val::NicSaved(list) => {
                list.iter().map(|a| format!("{}: {}", a.name, fmt_nic_value(&a.value))).collect::<Vec<_>>().join("; ")
            }
            Val::AudioAll { target: AudioTarget::Off, .. } => "Off on every device".to_owned(),
            Val::AudioAll { target: AudioTarget::WindowsDefault, .. } => "Windows default (on)".to_owned(),
            Val::AudioEndpoints { effect, list } if list.is_empty() => match effect {
                AudioEffect::OutputEnhancements => "No output audio device found".to_owned(),
                AudioEffect::VoiceFocus => "No microphone has Voice focus".to_owned(),
            },
            Val::AudioEndpoints { effect, list } => list
                .iter()
                .map(|a| {
                    let state = match crate::audio::is_off(*effect, &a.value) {
                        Some(true) => "Off",
                        Some(false) => "On",
                        None => "unknown",
                    };
                    format!("{}: {state}", a.name)
                })
                .collect::<Vec<_>>()
                .join("; "),
            Val::StartupAll { enabled: false } => "Off for every safe item".to_owned(),
            Val::StartupAll { enabled: true } => "Windows default (on)".to_owned(),
            Val::StartupItems(list) if list.is_empty() => "No startup items fit the profile".to_owned(),
            Val::StartupItems(list) => format!("{} of {} off", list.iter().filter(|i| !i.enabled).count(), list.len()),
            Val::RefreshMax => "Highest refresh rate".to_owned(),
            Val::DisplayModes(list) if list.is_empty() => "no external display".to_owned(),
            Val::DisplayModes(list) => list
                .iter()
                .map(|m| format!("{} {} Hz (max {})", m.name, m.hz, m.max_hz))
                .collect::<Vec<_>>()
                .join(", "),
            Val::DisplaySaved(list) if list.is_empty() => "unchanged (Windows has no default rate)".to_owned(),
            Val::DisplaySaved(list) => list.iter().map(|s| format!("{} Hz", s.hz)).collect::<Vec<_>>().join(", "),
            Val::DnsAdapters(list) if list.is_empty() => "no network adapters".to_owned(),
            Val::DnsAdapters(list) => list
                .iter()
                .map(|a| {
                    let servers = if a.v4.is_empty() { "automatic".to_owned() } else { a.v4.join(", ") };
                    format!("{}: {}{}", a.name, servers, if a.doh.is_empty() { "" } else { " (encrypted)" })
                })
                .collect::<Vec<_>>()
                .join("; "),
        }
    }
}

const NO_NIC: &str = "No wired network adapter offers this setting";

fn fmt_nic_value(v: &RegCurrent) -> String {
    match v {
        RegCurrent::Absent => "not set".to_owned(),
        RegCurrent::Dword(n) => fmt_dword(*n),
        RegCurrent::Sz(s) => s.clone(),
        raw @ RegCurrent::Raw { .. } => fmt_reg_current(raw),
    }
}

fn fmt_plan_name(g: u128) -> String {
    match g {
        PLAN_BALANCED => "Balanced".to_owned(),
        PLAN_HIGH => "High performance".to_owned(),
        PLAN_ULTIMATE => "Ultimate Performance".to_owned(),
        PLAN_SAVER => "Power saver".to_owned(),
        g => format!("plan {}", fmt_guid(g)),
    }
}

fn fmt_scheme(v: SchemeCurrent) -> String {
    match v {
        SchemeCurrent::Unavailable => "not available".to_owned(),
        SchemeCurrent::Active(PLAN_BALANCED) => "Balanced".to_owned(),
        SchemeCurrent::Active(PLAN_HIGH) => "High performance".to_owned(),
        SchemeCurrent::Active(PLAN_ULTIMATE) => "Ultimate Performance".to_owned(),
        SchemeCurrent::Active(PLAN_SAVER) => "Power saver".to_owned(),
        SchemeCurrent::Active(g) => format!("another plan ({})", fmt_guid(g)),
    }
}

impl RegData {
    pub fn to_current(self) -> RegCurrent {
        match self {
            RegData::Absent => RegCurrent::Absent,
            RegData::Dword(n) => RegCurrent::Dword(n),
            RegData::Sz(s) => RegCurrent::Sz(s.to_owned()),
        }
    }
}

impl Op {
    /// The value the tweak sets. A catalog value never equals `Raw`, so plain equality is the match rule.
    pub fn set_val(&self) -> Val {
        match *self {
            Op::Reg { set, .. } => Val::Reg(set.to_current()),
            Op::Service { set, .. } => Val::Service(ServiceCurrent::Start(set)),
            Op::MmAgent { set, .. } => Val::MmAgent(MmAgentCurrent::Set(set)),
            Op::Task { set, .. } => Val::Task(TaskCurrent::Enabled(set)),
            Op::PowerValue { set, .. } => Val::PowerSet(set),
            Op::PowerPlan { set, .. } => Val::Scheme(SchemeCurrent::Active(set.guid())),
            Op::Hibernation { set, .. } => Val::Hibernation(set),
            Op::Feature { set, .. } => Val::Feature(if set { FeatureCurrent::Enabled } else { FeatureCurrent::Disabled }),
            Op::Capability { set, .. } => {
                Val::Capability(if set { CapabilityCurrent::Installed } else { CapabilityCurrent::NotInstalled })
            }
            Op::Dns { set } => Val::DnsAll {
                v4: set.v4.iter().map(|s| (*s).to_owned()).collect(),
                v6: set.v6.iter().map(|s| (*s).to_owned()).collect(),
                doh: if set.doh { DOH_AUTO_FALLBACK } else { 0 },
            },
            Op::RegListItem { set, .. } => Val::ListItem(Some(set.to_owned())),
            Op::SpiBool { set, .. } => Val::Spi(set),
            Op::DisplayWcg { set, .. } => Val::Wcg(if set { WcgCurrent::On } else { WcgCurrent::Off }),
            Op::AppxRemove { .. } => Val::Appx(AppxCurrent::Removed),
            Op::Nic { set, .. } => Val::NicAll(set),
            Op::DisplayRefreshMax => Val::RefreshMax,
            Op::AudioFx { effect } => Val::AudioAll { effect, target: AudioTarget::Off },
            Op::StartupProfile => Val::StartupAll { enabled: false },
            Op::UserRight { set, .. } => Val::UserRight(set),
        }
    }

    pub fn default_val(&self) -> Val {
        match *self {
            Op::Reg { default, .. } => Val::Reg(default.to_current()),
            Op::Service { default, .. } => Val::Service(ServiceCurrent::Start(default)),
            Op::MmAgent { default, .. } => Val::MmAgent(MmAgentCurrent::Set(default)),
            Op::Task { default, .. } => Val::Task(TaskCurrent::Enabled(default)),
            Op::PowerValue { default, .. } => Val::PowerSet(default),
            Op::PowerPlan { default, .. } => Val::Scheme(SchemeCurrent::Active(default.guid())),
            Op::Hibernation { default, .. } => Val::Hibernation(default),
            Op::Feature { default, .. } => {
                Val::Feature(if default { FeatureCurrent::Enabled } else { FeatureCurrent::Disabled })
            }
            Op::Capability { default, .. } => {
                Val::Capability(if default { CapabilityCurrent::Installed } else { CapabilityCurrent::NotInstalled })
            }
            Op::Dns { .. } => Val::DnsAll { v4: Vec::new(), v6: Vec::new(), doh: 0 },
            Op::RegListItem { default, .. } => Val::ListItem(default.map(str::to_owned)),
            Op::SpiBool { default, .. } => Val::Spi(default),
            Op::DisplayWcg { default, .. } => Val::Wcg(if default { WcgCurrent::On } else { WcgCurrent::Off }),
            Op::AppxRemove { .. } => Val::Appx(AppxCurrent::Present(Vec::new())),
            Op::Nic { .. } => Val::NicAll(NicSet::DriverDefault),
            // Windows has no default rate: "restore default" changes nothing.
            Op::DisplayRefreshMax => Val::DisplaySaved(Vec::new()),
            Op::AudioFx { effect } => Val::AudioAll { effect, target: AudioTarget::WindowsDefault },
            Op::StartupProfile => Val::StartupAll { enabled: true },
            Op::UserRight { default, .. } => Val::UserRight(default),
        }
    }

    pub fn kind(&self) -> TweakOpKind {
        match self {
            Op::Reg { .. } => TweakOpKind::Registry,
            Op::Service { .. } => TweakOpKind::Service,
            Op::MmAgent { .. } => TweakOpKind::MemoryAgent,
            Op::Task { .. } => TweakOpKind::Task,
            Op::PowerValue { .. } => TweakOpKind::Power,
            Op::PowerPlan { .. } => TweakOpKind::PowerPlan,
            Op::Hibernation { .. } => TweakOpKind::Hibernation,
            Op::Feature { .. } => TweakOpKind::Feature,
            Op::Capability { .. } => TweakOpKind::Capability,
            Op::Dns { .. } => TweakOpKind::Dns,
            Op::RegListItem { .. } => TweakOpKind::RegistryListItem,
            Op::SpiBool { .. } | Op::DisplayWcg { .. } => TweakOpKind::SystemParameter,
            Op::AppxRemove { .. } => TweakOpKind::AppPackage,
            Op::Nic { .. } => TweakOpKind::NetworkAdapter,
            Op::DisplayRefreshMax => TweakOpKind::DisplayMode,
            Op::AudioFx { .. } => TweakOpKind::Registry,
            Op::StartupProfile => TweakOpKind::Task,
            Op::UserRight { .. } => TweakOpKind::UserRight,
        }
    }

    /// The power SDs on a typical PC let ordinary users read and change plans, so only
    /// hibernation (and machine-wide registry, services and tasks) needs administrator rights.
    pub fn needs_admin(&self) -> bool {
        match self {
            Op::Reg { hive, .. } | Op::RegListItem { hive, .. } => *hive == Hive::Hklm,
            Op::PowerValue { .. } | Op::PowerPlan { .. } | Op::SpiBool { .. } | Op::DisplayWcg { .. } | Op::DisplayRefreshMax => false,
            _ => true,
        }
    }

    /// A Group Policy value: HKLM/HKCU `SOFTWARE\Policies\...` (case-insensitive). Not `...\CurrentVersion\Policies\...`.
    pub fn is_policy(&self) -> bool {
        matches!(self, Op::Reg { path, .. } if path.to_ascii_lowercase().starts_with("software\\policies\\"))
    }

    pub fn per_user(&self) -> bool {
        matches!(self, Op::Reg { hive: Hive::Hkcu, .. } | Op::RegListItem { hive: Hive::Hkcu, .. } | Op::SpiBool { .. } | Op::DisplayWcg { .. } | Op::DisplayRefreshMax | Op::UserRight { .. })
    }

    pub fn label(&self) -> String {
        match *self {
            Op::Reg { hive, path, name, .. } => reg_label(hive, path, name),
            Op::Service { name, .. } => format!("Service {name}"),
            Op::MmAgent { .. } => "Memory manager".to_owned(),
            Op::Task { path, .. } => format!("Task {path}"),
            Op::PowerValue { name, line, plans, .. } => format!(
                "{}: {name} ({})",
                match plans {
                    PowerScope::Active => "Power plan",
                    PowerScope::All => "Every power plan",
                },
                match line {
                    PowerLine::Ac => "plugged in",
                    PowerLine::Dc => "on battery",
                }
            ),
            Op::PowerPlan { .. } => "Active power plan".to_owned(),
            Op::Hibernation { .. } => "Hibernation".to_owned(),
            Op::Feature { name, .. } => format!("Windows feature {name}"),
            Op::Capability { name, .. } => format!("Windows capability {name}"),
            Op::Dns { .. } => "DNS servers (all network adapters)".to_owned(),
            Op::RegListItem { hive, path, name, key, set, .. } => format!("{}: {key}={set}", reg_label(hive, path, name)),
            Op::SpiBool { name, set, .. } => format!("UI setting {name}: {}", if set { "On" } else { "Off" }),
            Op::DisplayWcg { set, .. } => {
                format!("Automatic color management for apps: {}", if set { "On" } else { "Off" })
            }
            Op::AppxRemove { packages } => format!("Preinstalled apps ({} packages)", packages.len()),
            Op::Nic { keyword, .. } => format!("Network adapter: {keyword}"),
            Op::DisplayRefreshMax => "Display refresh rate".to_owned(),
            Op::AudioFx { effect: AudioEffect::OutputEnhancements } => "Audio enhancements (all output devices)".to_owned(),
            Op::AudioFx { effect: AudioEffect::VoiceFocus } => "Voice focus (all microphones)".to_owned(),
            Op::StartupProfile => "Safe startup tasks and services".to_owned(),
            Op::UserRight { right, .. } => format!("User right {right}"),
        }
    }

    pub fn key(&self) -> String {
        target_key(self)
    }
}

impl RegRef {
    pub fn label(&self) -> String {
        reg_label(self.hive, self.path, self.name)
    }

    pub fn key(&self) -> String {
        reg_key(self.hive, self.path, self.name)
    }
}

fn hive_name(hive: Hive) -> &'static str {
    match hive {
        Hive::Hklm => "HKLM",
        Hive::Hkcu => "HKCU",
    }
}

pub fn reg_label(hive: Hive, path: &str, name: &str) -> String {
    format!("{}\\{}\\{}", hive_name(hive), path, if name.is_empty() { "(Default)" } else { name })
}

fn reg_key(hive: Hive, path: &str, name: &str) -> String {
    format!("reg:{}\\{}\\{}", hive_name(hive).to_ascii_lowercase(), path.to_lowercase(), name.to_lowercase())
}

/// The baseline-table key of an op's target.
pub fn target_key(op: &Op) -> String {
    match *op {
        Op::Reg { hive, path, name, .. } => reg_key(hive, path, name),
        Op::Service { name, .. } => format!("svc:{}", name.to_lowercase()),
        Op::MmAgent { .. } => "mmagent:components".to_owned(),
        Op::Task { path, .. } => format!("task:{}", path.to_lowercase()),
        Op::PowerValue { subgroup, setting, line, .. } => format!(
            "power:{}:{}:{}",
            fmt_guid(subgroup),
            fmt_guid(setting),
            match line {
                PowerLine::Ac => "ac",
                PowerLine::Dc => "dc",
            }
        ),
        Op::PowerPlan { .. } => "power:active".to_owned(),
        Op::Hibernation { .. } => "hibernation".to_owned(),
        Op::Feature { name, .. } => format!("feature:{}", name.to_lowercase()),
        Op::Capability { name, .. } => format!("capability:{}", name.to_lowercase()),
        Op::Dns { .. } => "dns:servers".to_owned(),
        Op::RegListItem { hive, path, name, key, .. } => {
            format!("reglist:{}#{}", reg_key(hive, path, name).trim_start_matches("reg:"), key.to_lowercase())
        }
        Op::SpiBool { name, .. } => format!("spi:{}", name.to_lowercase()),
        Op::DisplayWcg { .. } => "display:wcg".to_owned(),
        Op::AppxRemove { .. } => "appx:preinstalled".to_owned(),
        Op::Nic { keyword, .. } => format!("nic:{}", keyword.to_ascii_lowercase()),
        Op::DisplayRefreshMax => "display:refresh".to_owned(),
        Op::AudioFx { effect: AudioEffect::OutputEnhancements } => "audio:output_enhancements".to_owned(),
        Op::AudioFx { effect: AudioEffect::VoiceFocus } => "audio:voice_focus".to_owned(),
        Op::StartupProfile => "startup:profile".to_owned(),
        Op::UserRight { right, .. } => format!("userright:{}", right.to_ascii_lowercase()),
    }
}

pub fn fmt_reg_current(v: &RegCurrent) -> String {
    match v {
        RegCurrent::Absent => "not set".to_owned(),
        RegCurrent::Dword(n) => fmt_dword(*n),
        RegCurrent::Sz(s) => format!("\"{s}\""),
        RegCurrent::Raw { vtype, bytes } => {
            let name = match vtype {
                2 => "REG_EXPAND_SZ".to_owned(),
                3 => "REG_BINARY".to_owned(),
                7 => "REG_MULTI_SZ".to_owned(),
                11 => "REG_QWORD".to_owned(),
                n => format!("type {n}"),
            };
            format!("{name} ({} bytes)", bytes.len())
        }
    }
}

fn fmt_dword(n: u32) -> String {
    if n < 0x10000 { n.to_string() } else { format!("0x{n:08X}") }
}

pub fn fmt_reg_data(v: RegData) -> String {
    fmt_reg_current(&v.to_current())
}

pub fn fmt_start_type(t: StartType) -> &'static str {
    match t {
        StartType::Auto => "Automatic",
        StartType::AutoDelayed => "Automatic (delayed start)",
        StartType::Manual => "Manual",
        StartType::Disabled => "Disabled",
    }
}

pub fn fmt_service(v: ServiceCurrent) -> String {
    match v {
        ServiceCurrent::NotPresent => "not installed".to_owned(),
        ServiceCurrent::Start(t) => fmt_start_type(t).to_owned(),
        ServiceCurrent::Other(0) => "Boot".to_owned(),
        ServiceCurrent::Other(1) => "System".to_owned(),
        ServiceCurrent::Other(n) => format!("start type {n}"),
    }
}

fn fmt_mmagent(v: MmAgentCurrent) -> String {
    let word = |b: bool| if b { "on" } else { "off" };
    match v {
        MmAgentCurrent::Missing => "SysMain not found".to_owned(),
        MmAgentCurrent::SysMainDisabled => "SysMain turned off".to_owned(),
        MmAgentCurrent::NotRunning => "SysMain not running".to_owned(),
        MmAgentCurrent::Set(s) => format!(
            "Compression {}, prelaunch {}, page combining {}",
            word(s.memory_compression),
            word(s.prelaunch),
            word(s.page_combining)
        ),
    }
}

pub fn fmt_task(v: TaskCurrent) -> String {
    match v {
        TaskCurrent::NotPresent => "not present".to_owned(),
        TaskCurrent::Enabled(true) => "enabled".to_owned(),
        TaskCurrent::Enabled(false) => "disabled".to_owned(),
    }
}

/// Most plans a saved power original may list.
pub const MAX_SAVED_PLANS: usize = 64;

/// The value this app saved before its first change to a target.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Original {
    /// `created_keys` are the key paths (relative to the hive, deepest first) this app had to create.
    Reg { value: RegCurrent, created_keys: Vec<String> },
    Service(ServiceCurrent),
    /// The memory-manager components before the tweak.
    MmAgent(MmAgentSet),
    Task(bool),
    /// Per plan: the value read from it; a revert writes each back to its own plan.
    Power(Vec<PlanValue>),
    /// `created` are the plans this app added (so it can remove them again).
    Scheme { value: u128, created: Vec<u128> },
    Hibernation(bool),
    /// true = enabled
    Feature(bool),
    /// true = installed
    Capability(bool),
    /// Per-adapter servers.
    Dns(Vec<AdapterDns>),
    /// One list entry's value; `None` = the entry was absent.
    ListItem(Option<String>),
    /// Like `ListItem`, plus the registry keys this app had to create for the list value.
    ListItemCreated { value: Option<String>, created_keys: Vec<String> },
    /// An on/off UI setting (SystemParametersInfo).
    Spi(bool),
    /// Automatic color management; true = on.
    Wcg(bool),
    /// Automatic color management on for only these displays (stable keys); off on every other eligible display.
    WcgMixed(Vec<String>),
    /// Preinstalled app packages that were installed (names); empty = none were.
    Appx(Vec<String>),
    /// Per-adapter values of one driver keyword.
    Nic(Vec<NicSaved>),
    /// Per-monitor refresh rates.
    Display(Vec<DisplaySaved>),
    /// Per-endpoint values of one audio effect.
    Audio { effect: AudioEffect, list: Vec<AudioEndpoint> },
    /// The startup items this tweak switched off (all were enabled before).
    StartupItems(Vec<StartupItem>),
    /// A user right: true = the account held it directly.
    UserRight(bool),
}

impl Original {
    /// Wraps a value read from the system. `None` for a missing service, task or power setting,
    /// an unavailable plan, and a target that isn't a read value.
    /// For a plan, `created_keys` are the GUIDs of plans this app added.
    pub fn from_val(v: &Val, created_keys: Vec<String>) -> Option<Original> {
        match v {
            Val::Reg(value) => Some(Original::Reg { value: value.clone(), created_keys }),
            Val::Service(ServiceCurrent::NotPresent) | Val::Task(TaskCurrent::NotPresent) => None,
            Val::Service(s) => Some(Original::Service(*s)),
            Val::MmAgent(MmAgentCurrent::Set(s)) => Some(Original::MmAgent(*s)),
            Val::MmAgent(_) => None,
            Val::Task(TaskCurrent::Enabled(b)) => Some(Original::Task(*b)),
            Val::PowerPlans(list) if list.is_empty() => None,
            Val::PowerPlans(list) => Some(Original::Power(list.clone())),
            Val::PowerSet(_) | Val::Scheme(SchemeCurrent::Unavailable) => None,
            Val::Scheme(SchemeCurrent::Active(value)) => Some(Original::Scheme {
                value: *value,
                created: created_keys.iter().filter_map(|k| parse_guid(k)).collect(),
            }),
            Val::Hibernation(b) => Some(Original::Hibernation(*b)),
            Val::Feature(FeatureCurrent::Missing) | Val::Capability(CapabilityCurrent::Missing) => None,
            Val::Feature(f) => Some(Original::Feature(*f == FeatureCurrent::Enabled)),
            Val::Capability(c) => Some(Original::Capability(*c == CapabilityCurrent::Installed)),
            Val::DnsAdapters(list) if list.is_empty() => None,
            Val::DnsAdapters(list) => Some(Original::Dns(list.clone())),
            Val::DnsAll { .. } => None,
            Val::ListItem(v) if created_keys.is_empty() => Some(Original::ListItem(v.clone())),
            Val::ListItem(v) => Some(Original::ListItemCreated { value: v.clone(), created_keys }),
            Val::Spi(b) => Some(Original::Spi(*b)),
            Val::Wcg(WcgCurrent::NoDisplay) => None,
            Val::Wcg(WcgCurrent::Mixed(keys)) => Some(Original::WcgMixed(keys.clone())),
            Val::Wcg(w) => Some(Original::Wcg(*w == WcgCurrent::On)),
            Val::Appx(AppxCurrent::Present(l)) => Some(Original::Appx(l.clone())),
            Val::Appx(AppxCurrent::Removed) => Some(Original::Appx(Vec::new())),
            Val::NicAdapters(list) if list.is_empty() => None,
            Val::NicAdapters(list) => Some(Original::Nic(
                list.iter()
                    .map(|a| NicSaved { guid: a.guid.clone(), name: a.name.clone(), subkey: a.subkey.clone(), value: a.value.clone() })
                    .collect(),
            )),
            Val::NicSaved(list) if list.is_empty() => None,
            Val::NicSaved(list) => Some(Original::Nic(list.clone())),
            Val::NicAll(_) => None,
            Val::DisplayModes(list) if list.is_empty() => None,
            Val::DisplayModes(list) => Some(Original::Display(list.iter().map(DisplayMode::saved).collect())),
            Val::DisplaySaved(list) if list.is_empty() => None,
            Val::DisplaySaved(list) => Some(Original::Display(list.clone())),
            Val::RefreshMax => None,
            Val::AudioEndpoints { list, .. } if list.is_empty() => None,
            Val::AudioEndpoints { effect, list } => Some(Original::Audio { effect: *effect, list: list.clone() }),
            Val::AudioAll { .. } => None,
            Val::StartupAll { .. } => None,
            Val::StartupItems(list) => {
                let on: Vec<StartupItem> = list.iter().filter(|i| i.enabled).cloned().collect();
                if on.is_empty() { None } else { Some(Original::StartupItems(on)) }
            }
            Val::UserRight(b) => Some(Original::UserRight(*b)),
            Val::UserRightUnknown => None,
        }
    }

    pub fn val(&self) -> Val {
        match self {
            Original::Reg { value, .. } => Val::Reg(value.clone()),
            Original::Service(s) => Val::Service(*s),
            Original::MmAgent(s) => Val::MmAgent(MmAgentCurrent::Set(*s)),
            Original::Task(b) => Val::Task(TaskCurrent::Enabled(*b)),
            Original::Power(list) => Val::PowerPlans(list.clone()),
            Original::Scheme { value, .. } => Val::Scheme(SchemeCurrent::Active(*value)),
            Original::Hibernation(b) => Val::Hibernation(*b),
            Original::Feature(b) => Val::Feature(if *b { FeatureCurrent::Enabled } else { FeatureCurrent::Disabled }),
            Original::Capability(b) => {
                Val::Capability(if *b { CapabilityCurrent::Installed } else { CapabilityCurrent::NotInstalled })
            }
            Original::Dns(list) => Val::DnsAdapters(list.clone()),
            Original::ListItem(v) | Original::ListItemCreated { value: v, .. } => Val::ListItem(v.clone()),
            Original::Spi(b) => Val::Spi(*b),
            Original::Wcg(b) => Val::Wcg(if *b { WcgCurrent::On } else { WcgCurrent::Off }),
            Original::WcgMixed(keys) => Val::Wcg(WcgCurrent::Mixed(keys.clone())),
            Original::Appx(names) if names.is_empty() => Val::Appx(AppxCurrent::Removed),
            Original::Appx(names) => Val::Appx(AppxCurrent::Present(names.clone())),
            Original::Nic(list) => Val::NicSaved(list.clone()),
            Original::Display(list) => Val::DisplaySaved(list.clone()),
            Original::Audio { effect, list } => Val::AudioEndpoints { effect: *effect, list: list.clone() },
            Original::StartupItems(list) => Val::StartupItems(list.clone()),
            Original::UserRight(b) => Val::UserRight(*b),
        }
    }

    pub fn display(&self) -> String {
        self.val().display()
    }

    pub fn to_json(&self) -> String {
        let v = match self {
            Original::Reg { value, created_keys } => {
                json!({"reg": reg_to_json(value), "createdKeys": created_keys})
            }
            Original::Service(ServiceCurrent::Start(t)) => json!({"svc": start_name(*t)}),
            Original::Service(ServiceCurrent::Other(n)) => json!({"svc": {"other": n}}),
            // A missing service is never saved; encode it as an unreadable value rather than panic.
            Original::Service(ServiceCurrent::NotPresent) => json!({"svc": "notPresent"}),
            Original::Task(b) => json!({"task": b}),
            Original::MmAgent(s) => json!({"mmagent": {"memoryCompression": s.memory_compression, "prelaunch": s.prelaunch, "pageCombining": s.page_combining}}),
            Original::Power(list) => {
                let list: Vec<Value> = list.iter().map(|p| json!({"scheme": fmt_guid(p.scheme), "value": p.value})).collect();
                json!({"power": list})
            }
            Original::Scheme { value, created } => {
                let created: Vec<String> = created.iter().map(|g| fmt_guid(*g)).collect();
                json!({"plan": fmt_guid(*value), "created": created})
            }
            Original::Hibernation(b) => json!({"hibernation": b}),
            Original::UserRight(b) => json!({"userRight": b}),
            Original::Feature(b) => json!({"feature": b}),
            Original::Capability(b) => json!({"capability": b}),
            Original::Dns(list) => {
                let list: Vec<Value> =
                    list.iter().map(|a| json!({"guid": a.guid, "name": a.name, "v4": a.v4, "v6": a.v6, "doh": a.doh})).collect();
                json!({"dns": list})
            }
            Original::ListItem(v) => json!({"reglist": v}),
            Original::ListItemCreated { value, created_keys } => json!({"reglist": value, "createdKeys": created_keys}),
            Original::Spi(b) => json!({"spi": b}),
            Original::Wcg(b) => json!({"wcg": b}),
            Original::WcgMixed(keys) => json!({"wcg": {"on": keys}}),
            Original::Appx(names) => json!({"appx": names}),
            Original::Nic(list) => {
                let list: Vec<Value> = list
                    .iter()
                    .map(|a| json!({"guid": a.guid, "name": a.name, "subkey": a.subkey, "value": reg_to_json(&a.value)}))
                    .collect();
                json!({"nic": list})
            }
            Original::Display(list) => {
                let list: Vec<Value> = list
                    .iter()
                    .map(|d| json!({"key": d.key, "width": d.width, "height": d.height, "bpp": d.bpp, "hz": d.hz}))
                    .collect();
                json!({"display": list})
            }
            Original::Audio { effect, list } => {
                let name = match effect {
                    AudioEffect::OutputEnhancements => "outputEnhancements",
                    AudioEffect::VoiceFocus => "voiceFocus",
                };
                let list: Vec<Value> = list
                    .iter()
                    .map(|a| json!({"guid": a.guid, "name": a.name, "value": reg_to_json(&a.value)}))
                    .collect();
                json!({"audio": {"effect": name, "endpoints": list}})
            }
            Original::StartupItems(list) => {
                let list: Vec<Value> =
                    list.iter().map(|i| json!({"id": i.id, "name": i.name, "enabled": i.enabled})).collect();
                json!({"startup": list})
            }
        };
        v.to_string()
    }

    pub fn from_json(text: &str) -> Result<Original, String> {
        let v: Value = serde_json::from_str(text).map_err(|e| e.to_string())?;
        if let Some(list) = v.get("startup") {
            let list = list.as_array().ok_or("startup is not a list")?;
            let items = list
                .iter()
                .map(|i| {
                    let text = |k: &str| i.get(k).and_then(Value::as_str).map(str::to_owned).ok_or_else(|| format!("startup {k} missing"));
                    Ok(StartupItem {
                        id: text("id")?,
                        name: text("name")?,
                        enabled: i.get("enabled").and_then(Value::as_bool).ok_or("startup enabled missing")?,
                    })
                })
                .collect::<Result<Vec<_>, String>>()?;
            return Ok(Original::StartupItems(items));
        }
        if let Some(m) = v.get("mmagent") {
            let flag = |k: &str| m.get(k).and_then(Value::as_bool).ok_or_else(|| format!("mmagent {k} missing"));
            return Ok(Original::MmAgent(MmAgentSet {
                memory_compression: flag("memoryCompression")?,
                prelaunch: flag("prelaunch")?,
                page_combining: flag("pageCombining")?,
            }));
        }
        if let Some(audio) = v.get("audio") {
            let effect = match audio.get("effect").and_then(Value::as_str) {
                Some("outputEnhancements") => AudioEffect::OutputEnhancements,
                Some("voiceFocus") => AudioEffect::VoiceFocus,
                _ => return Err("unknown audio effect".to_owned()),
            };
            let list = audio.get("endpoints").and_then(Value::as_array).ok_or("audio endpoints is not a list")?;
            let list = list
                .iter()
                .map(|a| {
                    let text = |k: &str| a.get(k).and_then(Value::as_str).map(str::to_owned).ok_or_else(|| format!("audio {k} missing"));
                    Ok(AudioEndpoint {
                        guid: text("guid")?,
                        name: text("name")?,
                        value: json_reg(a.get("value").ok_or("audio value missing")?)?,
                    })
                })
                .collect::<Result<Vec<_>, String>>()?;
            return Ok(Original::Audio { effect, list });
        }
        if let Some(list) = v.get("nic") {
            let list = list.as_array().ok_or("nic is not a list")?;
            let adapters = list
                .iter()
                .map(|a| {
                    let text = |k: &str| a.get(k).and_then(Value::as_str).map(str::to_owned).ok_or_else(|| format!("nic {k} missing"));
                    Ok(NicSaved {
                        guid: text("guid")?,
                        name: text("name")?,
                        subkey: text("subkey")?,
                        value: json_reg(a.get("value").ok_or("nic value missing")?)?,
                    })
                })
                .collect::<Result<Vec<_>, String>>()?;
            return Ok(Original::Nic(adapters));
        }
        if let Some(list) = v.get("display") {
            let list = list.as_array().ok_or("display is not a list")?;
            if list.is_empty() || list.len() > 32 {
                return Err("display list has an invalid size".to_owned());
            }
            let saved = list
                .iter()
                .map(|d| {
                    Ok(DisplaySaved {
                        key: d.get("key").and_then(Value::as_str).ok_or("display key missing")?.to_owned(),
                        width: json_u32(d.get("width"))?,
                        height: json_u32(d.get("height"))?,
                        bpp: json_u32(d.get("bpp"))?,
                        hz: json_u32(d.get("hz"))?,
                    })
                })
                .collect::<Result<Vec<_>, String>>()?;
            return Ok(Original::Display(saved));
        }
        if let Some(reg) = v.get("reg") {
            let value = json_reg(reg)?;
            let created_keys = match v.get("createdKeys") {
                None => Vec::new(),
                Some(list) => list
                    .as_array()
                    .ok_or("createdKeys is not a list")?
                    .iter()
                    .map(|k| k.as_str().map(str::to_owned).ok_or("createdKeys entry is not text"))
                    .collect::<Result<_, _>>()?,
            };
            return Ok(Original::Reg { value, created_keys });
        }
        if let Some(svc) = v.get("svc") {
            if let Some(name) = svc.as_str() {
                return match name {
                    "auto" => Ok(Original::Service(ServiceCurrent::Start(StartType::Auto))),
                    "autoDelayed" => Ok(Original::Service(ServiceCurrent::Start(StartType::AutoDelayed))),
                    "manual" => Ok(Original::Service(ServiceCurrent::Start(StartType::Manual))),
                    "disabled" => Ok(Original::Service(ServiceCurrent::Start(StartType::Disabled))),
                    _ => Err("unknown service start type".to_owned()),
                };
            }
            return Ok(Original::Service(ServiceCurrent::Other(json_u32(svc.get("other"))?)));
        }
        if let Some(b) = v.get("task").and_then(Value::as_bool) {
            return Ok(Original::Task(b));
        }
        if let Some(power) = v.get("power") {
            let entry = |p: &Value| Ok::<_, String>(PlanValue { scheme: json_guid(p.get("scheme"))?, value: json_u32(p.get("value"))? });
            // Rows saved before every-plan tweaks hold one plan as an object.
            let list = match power.as_array() {
                Some(list) => list.iter().map(entry).collect::<Result<Vec<_>, _>>()?,
                None => vec![entry(power)?],
            };
            if list.is_empty() || list.len() > MAX_SAVED_PLANS {
                return Err("power plan list has an invalid size".to_owned());
            }
            return Ok(Original::Power(list));
        }
        if let Some(plan) = v.get("plan") {
            let value = json_guid(Some(plan))?;
            let created = match v.get("created") {
                None => Vec::new(),
                Some(list) => list
                    .as_array()
                    .ok_or("created is not a list")?
                    .iter()
                    .map(|g| json_guid(Some(g)))
                    .collect::<Result<_, _>>()?,
            };
            return Ok(Original::Scheme { value, created });
        }
        if let Some(b) = v.get("hibernation").and_then(Value::as_bool) {
            return Ok(Original::Hibernation(b));
        }
        if let Some(b) = v.get("userRight").and_then(Value::as_bool) {
            return Ok(Original::UserRight(b));
        }
        if let Some(b) = v.get("feature").and_then(Value::as_bool) {
            return Ok(Original::Feature(b));
        }
        if let Some(b) = v.get("capability").and_then(Value::as_bool) {
            return Ok(Original::Capability(b));
        }
        if let Some(b) = v.get("spi").and_then(Value::as_bool) {
            return Ok(Original::Spi(b));
        }
        if let Some(b) = v.get("wcg").and_then(Value::as_bool) {
            return Ok(Original::Wcg(b));
        }
        if let Some(on) = v.get("wcg").and_then(|w| w.get("on")) {
            let list = on.as_array().ok_or("wcg on is not a list")?;
            if list.is_empty() || list.len() > 64 {
                return Err("wcg display list has an invalid size".to_owned());
            }
            let keys = list
                .iter()
                .map(|k| {
                    let k = k.as_str().ok_or("wcg display entry is not text")?;
                    if k.is_empty() || k.chars().count() > 512 || k.chars().any(char::is_control) {
                        return Err("wcg display entry is invalid".to_owned());
                    }
                    Ok(k.to_owned())
                })
                .collect::<Result<Vec<_>, String>>()?;
            return Ok(Original::WcgMixed(keys));
        }
        if let Some(list) = v.get("appx") {
            let list = list.as_array().ok_or("appx is not a list")?;
            if list.len() > 128 {
                return Err("appx list is too long".to_owned());
            }
            let names = list
                .iter()
                .map(|n| {
                    let n = n.as_str().ok_or("appx entry is not text")?;
                    let ok = !n.is_empty()
                        && n.len() <= 128
                        && n.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_'));
                    if ok { Ok(n.to_owned()) } else { Err("appx entry is invalid".to_owned()) }
                })
                .collect::<Result<Vec<_>, String>>()?;
            return Ok(Original::Appx(names));
        }
        if let Some(item) = v.get("reglist") {
            let value = match item {
                Value::Null => None,
                Value::String(s) => Some(s.clone()),
                _ => return Err("reglist is not text".to_owned()),
            };
            let created_keys: Vec<String> = match v.get("createdKeys") {
                None => Vec::new(),
                Some(list) => list
                    .as_array()
                    .ok_or("createdKeys is not a list")?
                    .iter()
                    .map(|k| k.as_str().map(str::to_owned).ok_or("createdKeys entry is not text"))
                    .collect::<Result<_, _>>()?,
            };
            return Ok(if created_keys.is_empty() {
                Original::ListItem(value)
            } else {
                Original::ListItemCreated { value, created_keys }
            });
        }
        if let Some(list) = v.get("dns") {
            let list = list.as_array().ok_or("dns is not a list")?;
            let adapters = list.iter().map(json_adapter).collect::<Result<Vec<_>, String>>()?;
            return Ok(Original::Dns(adapters));
        }
        Err("unrecognised saved value".to_owned())
    }
}

fn reg_to_json(value: &RegCurrent) -> Value {
    match value {
        RegCurrent::Absent => json!({"t": "absent"}),
        RegCurrent::Dword(n) => json!({"t": "dword", "v": n}),
        RegCurrent::Sz(s) => json!({"t": "sz", "v": s}),
        RegCurrent::Raw { vtype, bytes } => json!({"t": "raw", "type": vtype, "hex": to_hex(bytes)}),
    }
}

fn json_reg(reg: &Value) -> Result<RegCurrent, String> {
    Ok(match reg.get("t").and_then(Value::as_str) {
        Some("absent") => RegCurrent::Absent,
        Some("dword") => RegCurrent::Dword(json_u32(reg.get("v"))?),
        Some("sz") => RegCurrent::Sz(reg.get("v").and_then(Value::as_str).ok_or("sz value missing")?.to_owned()),
        Some("raw") => RegCurrent::Raw {
            vtype: json_u32(reg.get("type"))?,
            bytes: from_hex(reg.get("hex").and_then(Value::as_str).ok_or("raw hex missing")?)?,
        },
        _ => return Err("unknown registry value kind".to_owned()),
    })
}

fn json_servers(x: Option<&Value>) -> Result<Vec<String>, String> {
    x.and_then(Value::as_array)
        .ok_or("dns servers missing")?
        .iter()
        .map(|s| s.as_str().map(str::to_owned).ok_or_else(|| "dns server is not text".to_owned()))
        .collect()
}

fn json_adapter(a: &Value) -> Result<AdapterDns, String> {
    let text = |k: &str| a.get(k).and_then(Value::as_str).map(str::to_owned).ok_or_else(|| format!("dns {k} missing"));
    let v6 = match a.get("v6") {
        None | Some(Value::Null) => None,
        x => Some(json_servers(x)?),
    };
    let doh = match a.get("doh") {
        None => Vec::new(),
        Some(list) => list
            .as_array()
            .ok_or("dns doh is not a list")?
            .iter()
            .map(|e| {
                let pair = e.as_array().filter(|p| p.len() == 2).ok_or("dns doh entry is not a pair")?;
                let server = pair[0].as_str().ok_or("dns doh server is not text")?.to_owned();
                let flags = pair[1].as_u64().ok_or("dns doh flags is not a number")?;
                Ok((server, flags))
            })
            .collect::<Result<Vec<_>, String>>()?,
    };
    Ok(AdapterDns { guid: text("guid")?, name: text("name")?, v4: json_servers(a.get("v4"))?, v6, doh })
}

fn start_name(t: StartType) -> &'static str {
    match t {
        StartType::Auto => "auto",
        StartType::AutoDelayed => "autoDelayed",
        StartType::Manual => "manual",
        StartType::Disabled => "disabled",
    }
}

fn json_u32(v: Option<&Value>) -> Result<u32, String> {
    v.and_then(Value::as_u64).and_then(|n| u32::try_from(n).ok()).ok_or_else(|| "number missing or out of range".to_owned())
}

fn json_guid(v: Option<&Value>) -> Result<u128, String> {
    v.and_then(Value::as_str).and_then(parse_guid).ok_or_else(|| "plan id missing or malformed".to_owned())
}

fn to_hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn from_hex(text: &str) -> Result<Vec<u8>, String> {
    if !text.len().is_multiple_of(2) || !text.is_ascii() {
        return Err("bad hex".to_owned());
    }
    (0..text.len() / 2)
        .map(|i| u8::from_str_radix(&text[i * 2..i * 2 + 2], 16).map_err(|_| "bad hex".to_owned()))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn values_display_as_specified() {
        assert_eq!(fmt_reg_current(&RegCurrent::Absent), "not set");
        assert_eq!(fmt_reg_current(&RegCurrent::Dword(0)), "0");
        assert_eq!(fmt_reg_current(&RegCurrent::Dword(0xFFFF)), "65535");
        assert_eq!(fmt_reg_current(&RegCurrent::Dword(0x10000)), "0x00010000");
        assert_eq!(fmt_reg_current(&RegCurrent::Dword(0xFFFF_FFFF)), "0xFFFFFFFF");
        assert_eq!(fmt_reg_current(&RegCurrent::Sz("506".into())), "\"506\"");
        assert_eq!(fmt_reg_current(&RegCurrent::Sz(String::new())), "\"\"");
        let raw = |vtype, n| RegCurrent::Raw { vtype, bytes: vec![0; n] };
        assert_eq!(fmt_reg_current(&raw(11, 8)), "REG_QWORD (8 bytes)");
        assert_eq!(fmt_reg_current(&raw(3, 1)), "REG_BINARY (1 bytes)");
        assert_eq!(fmt_reg_current(&raw(2, 4)), "REG_EXPAND_SZ (4 bytes)");
        assert_eq!(fmt_reg_current(&raw(7, 2)), "REG_MULTI_SZ (2 bytes)");
        assert_eq!(fmt_reg_current(&raw(0, 0)), "type 0 (0 bytes)");
        assert_eq!(fmt_service(ServiceCurrent::Start(StartType::Auto)), "Automatic");
        assert_eq!(fmt_service(ServiceCurrent::Start(StartType::AutoDelayed)), "Automatic (delayed start)");
        assert_eq!(fmt_service(ServiceCurrent::Start(StartType::Manual)), "Manual");
        assert_eq!(fmt_service(ServiceCurrent::Start(StartType::Disabled)), "Disabled");
        assert_eq!(fmt_service(ServiceCurrent::Other(0)), "Boot");
        assert_eq!(fmt_service(ServiceCurrent::Other(1)), "System");
        assert_eq!(fmt_service(ServiceCurrent::NotPresent), "not installed");
        assert_eq!(fmt_task(TaskCurrent::Enabled(true)), "enabled");
        assert_eq!(fmt_task(TaskCurrent::Enabled(false)), "disabled");
        assert_eq!(fmt_task(TaskCurrent::NotPresent), "not present");
    }

    #[test]
    fn is_policy_matches_group_policy_keys_only() {
        let reg = |hive, path| Op::Reg { hive, path, name: "V", set: RegData::Dword(1), default: RegData::Absent };
        assert!(reg(Hive::Hklm, r"SOFTWARE\Policies\Microsoft\X").is_policy());
        assert!(reg(Hive::Hkcu, r"Software\Policies\Microsoft\X").is_policy());
        assert!(!reg(Hive::Hklm, r"SOFTWARE\Microsoft\Windows\CurrentVersion\Policies\X").is_policy());
        let svc = Op::Service { name: "DiagTrack", set: StartType::Disabled, default: StartType::Auto };
        assert!(!svc.is_policy());
    }

    #[test]
    fn labels_and_keys() {
        let reg = Op::Reg { hive: Hive::Hklm, path: r"SOFTWARE\Policies\X", name: "AllowIt", set: RegData::Dword(1), default: RegData::Absent };
        assert_eq!(reg.label(), r"HKLM\SOFTWARE\Policies\X\AllowIt");
        assert_eq!(target_key(&reg), r"reg:hklm\software\policies\x\allowit");
        let default = Op::Reg { hive: Hive::Hkcu, path: r"Software\Classes\K", name: "", set: RegData::Sz(""), default: RegData::Absent };
        assert_eq!(default.label(), r"HKCU\Software\Classes\K\(Default)");
        assert_eq!(target_key(&default), r"reg:hkcu\software\classes\k\");
        let svc = Op::Service { name: "DiagTrack", set: StartType::Disabled, default: StartType::Auto };
        assert_eq!(svc.label(), "Service DiagTrack");
        assert_eq!(target_key(&svc), "svc:diagtrack");
        let task = Op::Task { path: r"\Microsoft\Windows\A\B", set: false, default: true };
        assert_eq!(task.label(), r"Task \Microsoft\Windows\A\B");
        assert_eq!(target_key(&task), r"task:\microsoft\windows\a\b");
        assert!(reg.needs_admin() && !reg.per_user());
        assert!(!default.needs_admin() && default.per_user());
        assert!(svc.needs_admin() && task.needs_admin());
        let feat = Op::Feature { name: "SMB1Protocol", set: false, default: true };
        let cap = Op::Capability { name: "MathRecognizer", set: false, default: true };
        assert_eq!((feat.label().as_str(), target_key(&feat).as_str()), ("Windows feature SMB1Protocol", "feature:smb1protocol"));
        assert_eq!((cap.label().as_str(), target_key(&cap).as_str()), ("Windows capability MathRecognizer", "capability:mathrecognizer"));
        assert!(feat.needs_admin() && cap.needs_admin() && !feat.per_user());
    }

    #[test]
    fn catalog_values_never_match_raw() {
        let op = Op::Reg { hive: Hive::Hkcu, path: "P", name: "N", set: RegData::Dword(1), default: RegData::Absent };
        let raw = Val::Reg(RegCurrent::Raw { vtype: 4, bytes: vec![1, 0, 0] });
        assert_ne!(op.set_val(), raw);
        assert_eq!(op.set_val(), Val::Reg(RegCurrent::Dword(1)));
        assert_ne!(op.set_val(), Val::Reg(RegCurrent::Sz("1".into())));
        assert_eq!(op.default_val(), Val::Reg(RegCurrent::Absent));
    }

    #[test]
    fn appx_original_round_trips_and_rejects_bad_names() {
        for o in [Original::Appx(vec![]), Original::Appx(vec!["Microsoft.Todos".into(), "7EE7776C.LinkedInforWindows".into()])] {
            assert_eq!(Original::from_json(&o.to_json()), Ok(o));
        }
        assert_eq!(Original::Appx(vec!["A.b".into()]).to_json(), r#"{"appx":["A.b"]}"#);
        let many = format!(r#"{{"appx":[{}]}}"#, vec![r#""a""#; 129].join(","));
        assert!(Original::from_json(&many).is_err());
        let long = format!(r#"{{"appx":["{}"]}}"#, "a".repeat(129));
        assert!(Original::from_json(&long).is_err());
        assert!(Original::from_json(r#"{"appx":[""]}"#).is_err());
        assert!(Original::from_json(r#"{"appx":["a b"]}"#).is_err());
        assert!(Original::from_json(r#"{"appx":["a;b"]}"#).is_err());
        assert!(Original::from_json(r#"{"appx":[1]}"#).is_err());
        assert!(Original::from_json(r#"{"appx":"x"}"#).is_err());
        assert_eq!(Original::Appx(vec![]).val(), Val::Appx(AppxCurrent::Removed));
        assert_eq!(Val::Appx(AppxCurrent::Removed).display(), "not installed");
        assert_eq!(Val::Appx(AppxCurrent::Present(vec![])).display(), "installed");
        let names: Vec<String> = (1..=7).map(|n| format!("p{n}")).collect();
        assert_eq!(Val::Appx(AppxCurrent::Present(names)).display(), "7 installed: p1, p2, p3, p4, p5 and 2 more");
    }

    #[test]
    fn mmagent_original_ignores_a_stored_launch_prefetch_key_and_no_longer_writes_it() {
        let old = r#"{"mmagent":{"memoryCompression":true,"prelaunch":true,"launchPrefetch":true,"pageCombining":false}}"#;
        let set = MmAgentSet { memory_compression: true, prelaunch: true, page_combining: false };
        assert_eq!(Original::from_json(old), Ok(Original::MmAgent(set)));
        let json = Original::MmAgent(set).to_json();
        assert!(!json.contains("launchPrefetch"), "{json}");
        assert_eq!(Original::from_json(&json), Ok(Original::MmAgent(set)));
    }

    #[test]
    fn original_json_round_trips() {
        let cases = [
            Original::ListItemCreated { value: None, created_keys: vec![r"A\B".into()] },
            Original::ListItem(Some("x".into())),
            Original::Reg { value: RegCurrent::Absent, created_keys: vec![r"A\B".into(), "A".into()] },
            Original::Reg { value: RegCurrent::Dword(0xFFFF_FFFF), created_keys: vec![] },
            Original::Reg { value: RegCurrent::Sz("he said \"hi\" \\ ok".into()), created_keys: vec![] },
            Original::Reg { value: RegCurrent::Sz(String::new()), created_keys: vec![] },
            Original::Reg {
                value: RegCurrent::Raw { vtype: 11, bytes: vec![1, 2, 3, 4, 5, 6, 7, 0xFF] },
                created_keys: vec!["K".into()],
            },
            Original::Service(ServiceCurrent::Start(StartType::Auto)),
            Original::Service(ServiceCurrent::Start(StartType::AutoDelayed)),
            Original::Service(ServiceCurrent::Start(StartType::Manual)),
            Original::Service(ServiceCurrent::Start(StartType::Disabled)),
            Original::Service(ServiceCurrent::Other(1)),
            Original::Task(true),
            Original::Task(false),
            Original::Power(vec![PlanValue { scheme: PLAN_BALANCED, value: 0xFFFF_FFFF }]),
            Original::Power(vec![PlanValue { scheme: PLAN_BALANCED, value: 1 }, PlanValue { scheme: PLAN_HIGH, value: 0 }]),
            Original::Scheme { value: PLAN_HIGH, created: vec![] },
            Original::Scheme { value: PLAN_BALANCED, created: vec![PLAN_ULTIMATE, PLAN_HIGH] },
            Original::Hibernation(true),
            Original::Hibernation(false),
            Original::UserRight(true),
            Original::UserRight(false),
            Original::Feature(true),
            Original::Feature(false),
            Original::Capability(true),
            Original::Capability(false),
        ];
        for case in cases {
            let json = case.to_json();
            assert_eq!(Original::from_json(&json).as_ref(), Ok(&case), "{json}");
        }
        assert_eq!(Original::Task(true).to_json(), r#"{"task":true}"#);
        assert_eq!(Original::Service(ServiceCurrent::Start(StartType::AutoDelayed)).to_json(), r#"{"svc":"autoDelayed"}"#);
        assert_eq!(Original::Service(ServiceCurrent::Other(2)).to_json(), r#"{"svc":{"other":2}}"#);
        assert!(Original::from_json("not json").is_err());
        assert!(Original::from_json("{}").is_err());
        assert!(Original::from_json(r#"{"reg":{"t":"dword"}}"#).is_err());

        assert_eq!(
            Original::Power(vec![PlanValue { scheme: PLAN_BALANCED, value: 3 }]).to_json(),
            r#"{"power":[{"scheme":"381b4222-f694-41f0-9685-ff5bb260df2e","value":3}]}"#
        );
        // A row saved by an older version holds one plan as an object.
        assert_eq!(
            Original::from_json(r#"{"power":{"scheme":"381b4222-f694-41f0-9685-ff5bb260df2e","value":3}}"#),
            Ok(Original::Power(vec![PlanValue { scheme: PLAN_BALANCED, value: 3 }]))
        );
        assert!(Original::from_json(r#"{"power":[]}"#).is_err());
        assert!(Original::from_json(r#"{"power":[{"scheme":"381b4222-f694-41f0-9685-ff5bb260df2e"}]}"#).is_err());
        assert_eq!(
            Original::Scheme { value: PLAN_HIGH, created: vec![PLAN_ULTIMATE] }.to_json(),
            r#"{"created":["e9a42b02-d5df-448d-aa00-03f14749eb61"],"plan":"8c5e7fda-e8bf-4a96-9a85-a6e23a8c635c"}"#
        );
        assert_eq!(Original::Hibernation(false).to_json(), r#"{"hibernation":false}"#);
        assert_eq!(Original::UserRight(true).to_json(), r#"{"userRight":true}"#);
        // Each new variant rejects missing or malformed parts.
        assert!(Original::from_json(r#"{"power":{"scheme":"nope","value":1}}"#).is_err());
        assert!(Original::from_json(r#"{"power":{"scheme":"381b4222-f694-41f0-9685-ff5bb260df2e"}}"#).is_err());
        assert!(Original::from_json(r#"{"power":{"scheme":"381b4222-f694-41f0-9685-ff5bb260df2e","value":-1}}"#).is_err());
        assert!(Original::from_json(r#"{"plan":5}"#).is_err());
        assert!(Original::from_json(r#"{"plan":"381b4222-f694-41f0-9685-ff5bb260df2e","created":["x"]}"#).is_err());
        assert!(Original::from_json(r#"{"plan":"381b4222-f694-41f0-9685-ff5bb260df2e","created":"x"}"#).is_err());
        assert!(Original::from_json(r#"{"hibernation":"on"}"#).is_err());
    }

    #[test]
    fn guids_round_trip_and_match_the_known_plans() {
        assert_eq!(fmt_guid(PLAN_BALANCED), "381b4222-f694-41f0-9685-ff5bb260df2e");
        assert_eq!(fmt_guid(PLAN_ULTIMATE), "e9a42b02-d5df-448d-aa00-03f14749eb61");
        assert_eq!(fmt_guid(1), "00000000-0000-0000-0000-000000000001");
        assert_eq!(parse_guid("381B4222-F694-41F0-9685-FF5BB260DF2E"), Some(PLAN_BALANCED));
        for g in [PLAN_BALANCED, PLAN_HIGH, PLAN_ULTIMATE, PLAN_SAVER, 0, u128::MAX] {
            assert_eq!(parse_guid(&fmt_guid(g)), Some(g));
        }
        assert_eq!(PowerPlan::HighPerformance.guid(), PLAN_HIGH);
        for bad in ["", "381b4222f69441f09685ff5bb260df2e", "{381b4222-f694-41f0-9685-ff5bb260df2e}", "381b4222-f694-41f0-9685-ff5bb260df2", "381b4222-f694-41f0-9685-ff5bb260df2g", "+81b4222-f694-41f0-9685-ff5bb260df2e"] {
            assert_eq!(parse_guid(bad), None, "{bad}");
        }
    }

    #[test]
    fn power_ops_label_key_and_display() {
        let usb = Op::PowerValue {
            name: "USB selective suspend",
            subgroup: 0x2a737441_1930_4402_8d77_b2bebba308a3,
            setting: 0x48e6b7a6_50f5_4782_a5d4_53bb8f07e226,
            line: PowerLine::Dc,
            plans: PowerScope::Active,
            set: 0,
            default: 1,
        };
        assert_eq!(usb.label(), "Power plan: USB selective suspend (on battery)");
        let every = Op::PowerValue {
            name: "USB selective suspend",
            subgroup: 0x2a737441_1930_4402_8d77_b2bebba308a3,
            setting: 0x48e6b7a6_50f5_4782_a5d4_53bb8f07e226,
            line: PowerLine::Dc,
            plans: PowerScope::All,
            set: 0,
            default: 1,
        };
        assert_eq!(every.label(), "Every power plan: USB selective suspend (on battery)");
        assert_eq!(target_key(&every), target_key(&usb));
        assert_eq!(target_key(&usb), "power:2a737441-1930-4402-8d77-b2bebba308a3:48e6b7a6-50f5-4782-a5d4-53bb8f07e226:dc");
        let plan = Op::PowerPlan { set: PowerPlan::HighPerformance, default: PowerPlan::Balanced };
        assert_eq!((plan.label().as_str(), target_key(&plan).as_str()), ("Active power plan", "power:active"));
        let hib = Op::Hibernation { set: false, default: true };
        assert_eq!((hib.label().as_str(), target_key(&hib).as_str()), ("Hibernation", "hibernation"));
        assert_eq!((usb.set_val(), usb.default_val()), (Val::PowerSet(0), Val::PowerSet(1)));
        assert_eq!(plan.default_val(), Val::Scheme(SchemeCurrent::Active(PLAN_BALANCED)));
        assert_eq!(hib.set_val(), Val::Hibernation(false));
        assert_eq!((usb.kind(), plan.kind(), hib.kind()), (TweakOpKind::Power, TweakOpKind::PowerPlan, TweakOpKind::Hibernation));
        assert!(!usb.needs_admin() && !plan.needs_admin() && hib.needs_admin());
        assert!(!usb.per_user() && !plan.per_user() && !hib.per_user());

        assert_eq!(Val::PowerSet(100).display(), "100");
        assert_eq!(Val::PowerPlans(vec![]).display(), "not available");
        let plans = Val::PowerPlans(vec![PlanValue { scheme: PLAN_BALANCED, value: 1 }, PlanValue { scheme: 5, value: 0 }]);
        assert_eq!(plans.display(), "Balanced: 1; plan 00000000-0000-0000-0000-000000000005: 0");
        assert_eq!(Val::Scheme(SchemeCurrent::Active(PLAN_HIGH)).display(), "High performance");
        assert_eq!(Val::Scheme(SchemeCurrent::Active(PLAN_SAVER)).display(), "Power saver");
        assert_eq!(Val::Scheme(SchemeCurrent::Active(PLAN_ULTIMATE)).display(), "Ultimate Performance");
        assert_eq!(Val::Scheme(SchemeCurrent::Active(PLAN_BALANCED)).display(), "Balanced");
        assert_eq!(Val::Scheme(SchemeCurrent::Active(5)).display(), "another plan (00000000-0000-0000-0000-000000000005)");
        assert_eq!(Val::Scheme(SchemeCurrent::Unavailable).display(), "not available");
        assert_eq!((Val::Hibernation(true).display().as_str(), Val::Hibernation(false).display().as_str()), ("on", "off"));
        assert!(!Val::PowerPlans(vec![]).is_present() && !Val::Scheme(SchemeCurrent::Unavailable).is_present());
        assert!(Val::Hibernation(false).is_present() && plans.is_present());
    }

    #[test]
    fn user_right_op_label_key_and_values() {
        let op = Op::UserRight { right: "SeLockMemoryPrivilege", set: true, default: false };
        assert_eq!((op.label().as_str(), target_key(&op).as_str()), ("User right SeLockMemoryPrivilege", "userright:selockmemoryprivilege"));
        assert_eq!((op.set_val(), op.default_val()), (Val::UserRight(true), Val::UserRight(false)));
        assert_eq!(op.kind(), TweakOpKind::UserRight);
        assert!(op.needs_admin() && op.per_user());
        assert_eq!(Val::UserRight(true).display(), "granted");
        assert_eq!(Val::UserRight(false).display(), "not granted");
        assert_eq!(Val::UserRightUnknown.display(), "needs administrator to read");
        assert_eq!(Original::from_val(&Val::UserRightUnknown, vec![]), None);
        assert!(!satisfies(&Val::UserRightUnknown, &Val::UserRight(true)));
        assert!(!satisfies(&Val::UserRightUnknown, &Val::UserRight(false)));
    }

    #[test]
    fn from_val_covers_the_power_values() {
        assert_eq!(Original::from_val(&Val::PowerSet(1), vec![]), None, "a target, not a read value");
        assert_eq!(Original::from_val(&Val::PowerPlans(vec![]), vec![]), None);
        assert_eq!(Original::from_val(&Val::Scheme(SchemeCurrent::Unavailable), vec![]), None);
        let scheme = Original::from_val(&Val::Scheme(SchemeCurrent::Active(PLAN_BALANCED)), vec![fmt_guid(PLAN_ULTIMATE), "junk".into()]);
        assert_eq!(scheme, Some(Original::Scheme { value: PLAN_BALANCED, created: vec![PLAN_ULTIMATE] }));
        assert_eq!(Original::from_val(&Val::Hibernation(true), vec![]), Some(Original::Hibernation(true)));
        assert_eq!(Original::from_val(&Val::Feature(FeatureCurrent::Missing), vec![]), None);
        assert_eq!(Original::from_val(&Val::Capability(CapabilityCurrent::Missing), vec![]), None);
        assert_eq!(Original::from_val(&Val::Feature(FeatureCurrent::Disabled), vec![]), Some(Original::Feature(false)));
        assert_eq!(
            Original::from_val(&Val::Capability(CapabilityCurrent::Installed), vec![]),
            Some(Original::Capability(true))
        );
        assert!(!Val::Feature(FeatureCurrent::Missing).is_present() && Val::Capability(CapabilityCurrent::NotInstalled).is_present());
        assert_eq!(Val::Capability(CapabilityCurrent::NotInstalled).display(), "not installed");
        assert_eq!(Val::Feature(FeatureCurrent::Missing).display(), "not on this PC");
        let high = vec![PlanValue { scheme: PLAN_HIGH, value: 7 }];
        assert_eq!(Original::from_val(&Val::PowerPlans(high.clone()), vec![]), Some(Original::Power(high.clone())));
        assert_eq!(Original::Power(high.clone()).val(), Val::PowerPlans(high));
    }

    #[test]
    fn per_plan_power_values_match_targets() {
        let pv = |scheme, value| PlanValue { scheme, value };
        let both = Val::PowerPlans(vec![pv(PLAN_BALANCED, 0), pv(PLAN_HIGH, 1)]);
        assert!(!satisfies(&both, &Val::PowerSet(0)), "one plan still differs");
        assert!(satisfies(&Val::PowerPlans(vec![pv(PLAN_BALANCED, 0), pv(PLAN_HIGH, 0)]), &Val::PowerSet(0)));
        assert!(!satisfies(&Val::PowerPlans(vec![]), &Val::PowerSet(0)), "no plan has the setting");
        // A saved plan that wasn't read counts as matched; a read plan the target doesn't list is ignored.
        assert!(satisfies(&both, &Val::PowerPlans(vec![pv(PLAN_BALANCED, 0), pv(PLAN_SAVER, 9)])));
        assert!(!satisfies(&both, &Val::PowerPlans(vec![pv(PLAN_HIGH, 0)])));
        assert!(!satisfies(&both, &Val::Hibernation(false)) && !satisfies(&Val::PowerSet(0), &Val::Spi(false)));
    }

    fn ad(guid: &str, v4: &[&str], v6: Option<&[&str]>) -> AdapterDns {
        let own = |l: &[&str]| l.iter().map(|s| (*s).to_owned()).collect();
        AdapterDns { guid: guid.into(), name: format!("name {guid}"), v4: own(v4), v6: v6.map(own), doh: Vec::new() }
    }

    fn all(v4: &[&str], v6: &[&str]) -> Val {
        Val::DnsAll { v4: v4.iter().map(|s| (*s).to_owned()).collect(), v6: v6.iter().map(|s| (*s).to_owned()).collect(), doh: 0 }
    }

    fn ad_doh(guid: &str, v4: &[&str], v6: Option<&[&str]>, doh: &[(&str, u64)]) -> AdapterDns {
        AdapterDns { doh: doh.iter().map(|(s, f)| ((*s).to_owned(), *f)).collect(), ..ad(guid, v4, v6) }
    }

    fn all_doh(v4: &[&str], v6: &[&str], doh: u64) -> Val {
        match all(v4, v6) {
            Val::DnsAll { v4, v6, .. } => Val::DnsAll { v4, v6, doh },
            other => other,
        }
    }

    #[test]
    fn satisfies_and_json_follow_the_doh_rules() {
        let target = all_doh(&["1.1.1.1", "1.0.0.1"], &["::1"], 5);
        let full = ad_doh("{A}", &["1.1.1.1", "1.0.0.1"], Some(&["::1"]), &[("1.0.0.1", 5), ("1.1.1.1", 5), ("::1", 5)]);
        assert!(satisfies(&Val::DnsAdapters(vec![full]), &target));
        let missing = ad_doh("{A}", &["1.1.1.1", "1.0.0.1"], Some(&["::1"]), &[("1.1.1.1", 5), ("::1", 5)]);
        assert!(!satisfies(&Val::DnsAdapters(vec![missing]), &target));
        let wrong = ad_doh("{A}", &["1.1.1.1", "1.0.0.1"], Some(&["::1"]), &[("1.0.0.1", 1), ("1.1.1.1", 5), ("::1", 5)]);
        assert!(!satisfies(&Val::DnsAdapters(vec![wrong]), &target));
        let no_v6 = ad_doh("{B}", &["1.1.1.1", "1.0.0.1"], None, &[("1.0.0.1", 5), ("1.1.1.1", 5)]);
        assert!(satisfies(&Val::DnsAdapters(vec![no_v6]), &target), "v6 entries ignored without IPv6");
        let plain = Val::DnsAdapters(vec![ad("{A}", &["1.1.1.1", "1.0.0.1"], Some(&["::1"]))]);
        assert!(!satisfies(&plain, &target), "servers match but doh is empty");
        assert!(satisfies(&plain, &all_doh(&["1.1.1.1", "1.0.0.1"], &["::1"], 0)));

        let t = Val::DnsAdapters(vec![ad_doh("{A}", &["9.9.9.9"], None, &[("9.9.9.9", 5)])]);
        let c = Val::DnsAdapters(vec![ad("{A}", &["9.9.9.9"], None)]);
        assert!(!satisfies(&c, &t) && satisfies(&t, &t));

        let original = Original::Dns(vec![ad_doh("{A}", &["9.9.9.9"], Some(&[]), &[("9.9.9.9", 5)])]);
        let json = original.to_json();
        assert_eq!(Original::from_json(&json), Ok(original.clone()), "{json}");
        let old = Original::from_json(r#"{"dns":[{"guid":"{A}","name":"name {A}","v4":["1.1.1.1"],"v6":null}]}"#);
        assert_eq!(old, Ok(Original::Dns(vec![ad("{A}", &["1.1.1.1"], None)])));
        for bad in [r#""doh":5"#, r#""doh":[["1.1.1.1"]]"#, r#""doh":[[1,5]]"#, r#""doh":[["1.1.1.1","x"]]"#] {
            let text = format!(r#"{{"dns":[{{"guid":"{{A}}","name":"n","v4":[],"v6":null,{bad}}}]}}"#);
            assert!(Original::from_json(&text).is_err(), "{text}");
        }

        assert_eq!(target.display(), "1.1.1.1, 1.0.0.1 on every adapter, encrypted (+ IPv6)");
        assert_eq!(all_doh(&["8.8.8.8"], &[], 5).display(), "8.8.8.8 on every adapter, encrypted");
        let shown = Val::DnsAdapters(vec![ad_doh("{A}", &["9.9.9.9"], None, &[("9.9.9.9", 5)])]).display();
        assert_eq!(shown, "name {A}: 9.9.9.9 (encrypted)");
    }

    #[test]
    fn satisfies_follows_the_dns_rules() {
        let target = all(&["1.1.1.1"], &["::1"]);
        let both = Val::DnsAdapters(vec![ad("{A}", &["1.1.1.1"], Some(&["::1"])), ad("{B}", &["1.1.1.1"], None)]);
        assert!(satisfies(&both, &target));
        let wrong_v6 = Val::DnsAdapters(vec![ad("{A}", &["1.1.1.1"], Some(&[]))]);
        assert!(!satisfies(&wrong_v6, &target));
        let wrong_v4 = Val::DnsAdapters(vec![ad("{A}", &["1.1.1.1"], None), ad("{B}", &[], None)]);
        assert!(!satisfies(&wrong_v4, &target));
        assert!(!satisfies(&Val::DnsAdapters(vec![]), &target), "no adapters never satisfies");
        assert!(!satisfies(&Val::DnsAdapters(vec![]), &all(&[], &[])));

        let tgt = Val::DnsAdapters(vec![ad("{a}", &["9.9.9.9"], Some(&[])), ad("{GONE}", &["8.8.8.8"], None)]);
        let cur = Val::DnsAdapters(vec![ad("{A}", &["9.9.9.9"], Some(&[])), ad("{C}", &["1.1.1.1"], None)]);
        assert!(satisfies(&cur, &tgt), "case-insensitive guid; adapters missing from current are ignored");
        let cur_v6 = Val::DnsAdapters(vec![ad("{A}", &["9.9.9.9"], Some(&["::1"]))]);
        assert!(!satisfies(&cur_v6, &tgt));
        let tgt_no_v6 = Val::DnsAdapters(vec![ad("{A}", &["9.9.9.9"], None)]);
        assert!(satisfies(&cur_v6, &tgt_no_v6));
        assert!(satisfies(&Val::DnsAdapters(vec![ad("{Z}", &["1.1.1.1"], None)]), &tgt), "vacuously true");
        assert!(satisfies(&Val::Hibernation(true), &Val::Hibernation(true)));
        assert!(!satisfies(&Val::Hibernation(true), &Val::Hibernation(false)));
    }

    #[test]
    fn dns_original_round_trips_and_ops_describe_themselves() {
        let list = vec![ad("{A}", &["1.1.1.1", "1.0.0.1"], Some(&["::1"])), ad("{B}", &[], None), ad("{C}", &[], Some(&[]))];
        let original = Original::Dns(list.clone());
        let json = original.to_json();
        assert_eq!(Original::from_json(&json), Ok(original.clone()), "{json}");
        assert!(json.contains(r#""v6":null"#), "{json}");
        assert!(Original::from_json(r#"{"dns":5}"#).is_err());
        assert!(Original::from_json(r#"{"dns":[{"guid":"{A}","name":"n"}]}"#).is_err());
        assert!(Original::from_json(r#"{"dns":[{"guid":"{A}","name":"n","v4":[1]}]}"#).is_err());
        assert_eq!(Original::from_val(&Val::DnsAdapters(vec![]), vec![]), None);
        assert_eq!(Original::from_val(&Val::DnsAdapters(list.clone()), vec![]), Some(original.clone()));
        assert_eq!(original.val(), Val::DnsAdapters(list));

        const CF: DnsServers = DnsServers { v4: &["1.1.1.1", "1.0.0.1"], v6: &["::1"], doh: false };
        let op = Op::Dns { set: CF };
        assert_eq!((op.label().as_str(), op.key().as_str()), ("DNS servers (all network adapters)", "dns:servers"));
        assert_eq!((op.kind(), op.needs_admin(), op.per_user()), (TweakOpKind::Dns, true, false));
        assert_eq!(op.set_val(), all(&["1.1.1.1", "1.0.0.1"], &["::1"]));
        assert_eq!(op.default_val(), all(&[], &[]));
        assert_eq!(op.set_val().display(), "1.1.1.1, 1.0.0.1 on every adapter (+ IPv6)");
        assert_eq!(all(&["8.8.8.8"], &[]).display(), "8.8.8.8 on every adapter");
        assert_eq!(op.default_val().display(), "automatic on every adapter");
        assert_eq!(Val::DnsAdapters(vec![]).display(), "no network adapters");
        let shown = Val::DnsAdapters(vec![ad("{A}", &["1.1.1.1", "1.0.0.1"], None), ad("{B}", &[], None)]).display();
        assert_eq!(shown, "name {A}: 1.1.1.1, 1.0.0.1; name {B}: automatic");
        assert!(!Val::DnsAdapters(vec![]).is_present() && Val::DnsAdapters(vec![ad("{A}", &[], None)]).is_present());
        assert!(all(&[], &[]).is_present());
    }

    fn nv(guid: &str, value: RegCurrent, params: NicParams) -> NicValue {
        NicValue { guid: guid.into(), name: format!("name {guid}"), subkey: "0007".into(), value, params, cores: 4 }
    }

    fn onoff() -> NicParams {
        NicParams::Enum { values: vec![("0".into(), "Disabled".into()), ("1".into(), "Enabled".into())], default: Some("1".into()) }
    }

    fn sz(s: &str) -> RegCurrent {
        RegCurrent::Sz(s.into())
    }

    fn ns(guid: &str, value: RegCurrent) -> NicSaved {
        NicSaved { guid: guid.into(), name: format!("name {guid}"), subkey: "0007".into(), value }
    }

    #[test]
    fn nic_ops_describe_themselves() {
        let op = Op::Nic { keyword: "*EEE", set: NicSet::Off };
        assert_eq!((op.label().as_str(), op.key().as_str()), ("Network adapter: *EEE", "nic:*eee"));
        assert_eq!((op.kind(), op.needs_admin(), op.per_user()), (TweakOpKind::NetworkAdapter, true, false));
        assert_eq!(op.set_val(), Val::NicAll(NicSet::Off));
        assert_eq!(op.default_val(), Val::NicAll(NicSet::DriverDefault));
        assert_ne!(op.set_val(), op.default_val());
        assert_eq!(op.set_val().display(), "Disabled");
        assert_eq!(Val::NicAll(NicSet::On).display(), "Enabled");
        assert_eq!(Val::NicAll(NicSet::Max).display(), "Driver maximum");
        assert_eq!(Val::NicAll(NicSet::DriverDefault).display(), "Driver default");
        assert_eq!(Val::NicAll(NicSet::OrBits(0x18)).display(), "Windows can't turn it off to save power");
        assert!(Val::NicAll(NicSet::RssQueuesMax).display().contains("physical core count"));
        let list = vec![nv("{A}", sz("0"), onoff()), nv("{B}", RegCurrent::Absent, onoff()), nv("{C}", RegCurrent::Dword(24), NicParams::Bits)];
        assert_eq!(Val::NicAdapters(list.clone()).display(), "name {A}: 0; name {B}: not set; name {C}: 24");
        assert_eq!(Val::NicAdapters(vec![]).display(), "No wired network adapter offers this setting");
        assert_eq!(Val::NicSaved(vec![]).display(), "No wired network adapter offers this setting");
        assert!(!Val::NicAdapters(vec![]).is_present() && Val::NicAdapters(list).is_present());
        assert!(Val::NicAll(NicSet::Off).is_present());
    }

    #[test]
    fn nic_satisfies_has_an_arm_for_every_pair_that_can_reach_it() {
        let on = nv("{A}", sz("1"), onoff());
        let off = nv("{A}", sz("0"), onoff());
        let flipped = NicParams::Enum { values: vec![("0".into(), "Enabled".into()), ("1".into(), "Disabled".into())], default: None };
        // (NicAdapters, NicAll): detect, apply_normal, revert to the driver default.
        assert!(satisfies(&Val::NicAdapters(vec![off.clone()]), &Val::NicAll(NicSet::Off)));
        assert!(!satisfies(&Val::NicAdapters(vec![on.clone()]), &Val::NicAll(NicSet::Off)));
        assert!(satisfies(&Val::NicAdapters(vec![on.clone()]), &Val::NicAll(NicSet::DriverDefault)), "default is 1");
        assert!(!satisfies(&Val::NicAdapters(vec![]), &Val::NicAll(NicSet::Off)), "no adapters never satisfies");
        let guarded = nv("{B}", sz("1"), flipped);
        assert!(satisfies(&Val::NicAdapters(vec![off.clone(), guarded]), &Val::NicAll(NicSet::Off)), "an adapter the guard excludes is ignored");
        // (NicAdapters, NicSaved): revert to a saved original, plan_item.
        let saved = Val::NicSaved(vec![ns("{a}", sz("0")), ns("{GONE}", sz("9"))]);
        assert!(satisfies(&Val::NicAdapters(vec![off.clone()]), &saved), "guid compared case-insensitively; missing adapters ignored");
        assert!(!satisfies(&Val::NicAdapters(vec![on.clone()]), &saved));
        assert!(satisfies(&Val::NicAdapters(vec![nv("{A}", RegCurrent::Dword(0), onoff())]), &saved), "text equals number");
        // (NicAdapters, NicAdapters): roll_back compares with what was read before.
        assert!(satisfies(&Val::NicAdapters(vec![off.clone()]), &Val::NicAdapters(vec![off.clone()])));
        assert!(!satisfies(&Val::NicAdapters(vec![on.clone()]), &Val::NicAdapters(vec![off])));
        // (NicSaved, NicSaved)
        assert!(satisfies(&saved, &saved));
        assert!(!satisfies(&Val::NicSaved(vec![ns("{A}", sz("1"))]), &saved));
        // Can't be resolved: never equal, never the `==` fallback.
        assert!(!satisfies(&saved, &Val::NicAll(NicSet::Off)));
        assert!(!satisfies(&Val::NicAll(NicSet::Off), &Val::NicAdapters(vec![on])));
        assert!(satisfies(&Val::NicAll(NicSet::Off), &Val::NicAll(NicSet::Off)));
        assert!(!satisfies(&Val::NicAll(NicSet::Off), &Val::NicAll(NicSet::On)));
        assert!(!satisfies(&Val::Hibernation(true), &Val::NicAll(NicSet::Off)));
    }

    #[test]
    fn nic_original_round_trips_and_wraps_a_read_value() {
        let list = vec![
            ns("{A}", sz("4096")),
            ns("{B}", RegCurrent::Absent),
            ns("{C}", RegCurrent::Dword(0x118)),
            ns("{D}", RegCurrent::Raw { vtype: 3, bytes: vec![1, 2] }),
        ];
        let original = Original::Nic(list.clone());
        let json = original.to_json();
        assert_eq!(Original::from_json(&json), Ok(original.clone()), "{json}");
        assert!(json.starts_with(r#"{"nic":["#), "{json}");
        assert_eq!(original.val(), Val::NicSaved(list.clone()));
        assert_eq!(Original::from_val(&Val::NicSaved(list.clone()), vec![]), Some(original.clone()));
        let read = Val::NicAdapters(vec![nv("{A}", sz("4096"), onoff())]);
        assert_eq!(Original::from_val(&read, vec![]), Some(Original::Nic(vec![ns("{A}", sz("4096"))])));
        assert_eq!(Original::from_val(&Val::NicAdapters(vec![]), vec![]), None);
        assert_eq!(Original::from_val(&Val::NicAll(NicSet::Off), vec![]), None);
        assert!(Original::from_json(r#"{"nic":5}"#).is_err());
        assert!(Original::from_json(r#"{"nic":[{"guid":"{A}","name":"n","subkey":"0001"}]}"#).is_err());
        assert!(Original::from_json(r#"{"nic":[{"guid":"{A}","name":"n","subkey":"0001","value":{"t":"nope"}}]}"#).is_err());
        assert!(Original::from_json(r#"{"nic":[{"guid":1,"name":"n","subkey":"0001","value":{"t":"absent"}}]}"#).is_err());
    }

    fn dm(key: &str, hz: u32, max_hz: u32) -> DisplayMode {
        DisplayMode { key: key.into(), name: format!("Mon {key}"), width: 1920, height: 1080, bpp: 32, hz, max_hz }
    }

    fn ds(key: &str, hz: u32) -> DisplaySaved {
        DisplaySaved { key: key.into(), width: 1920, height: 1080, bpp: 32, hz }
    }

    #[test]
    fn display_op_basics_and_display_text() {
        let op = Op::DisplayRefreshMax;
        assert_eq!(op.set_val(), Val::RefreshMax);
        assert_eq!(op.default_val(), Val::DisplaySaved(vec![]));
        assert_eq!(op.kind(), TweakOpKind::DisplayMode);
        assert_eq!(op.label(), "Display refresh rate");
        assert_eq!(op.key(), "display:refresh");
        assert!(!op.needs_admin() && op.per_user());
        assert_eq!(Val::RefreshMax.display(), "Highest refresh rate");
        assert_eq!(Val::DisplayModes(vec![]).display(), "no external display");
        assert_eq!(Val::DisplayModes(vec![dm("a", 60, 144), dm("b", 75, 75)]).display(), "Mon a 60 Hz (max 144), Mon b 75 Hz (max 75)");
        assert_eq!(Val::DisplaySaved(vec![]).display(), "unchanged (Windows has no default rate)");
        assert_eq!(Val::DisplaySaved(vec![ds("a", 60), ds("b", 75)]).display(), "60 Hz, 75 Hz");
        assert!(!Val::DisplayModes(vec![]).is_present() && Val::DisplayModes(vec![dm("a", 60, 60)]).is_present());
        assert!(Val::RefreshMax.is_present() && Val::DisplaySaved(vec![]).is_present());
    }

    #[test]
    fn display_satisfies_rules() {
        let max = Val::RefreshMax;
        assert!(satisfies(&Val::DisplayModes(vec![dm("a", 59, 60)]), &max), "59 is 60 within tolerance");
        assert!(satisfies(&Val::DisplayModes(vec![dm("a", 144, 144), dm("b", 60, 60)]), &max));
        assert!(!satisfies(&Val::DisplayModes(vec![dm("a", 60, 144)]), &max));
        assert!(!satisfies(&Val::DisplayModes(vec![dm("a", 144, 144), dm("b", 60, 144)]), &max));
        assert!(!satisfies(&Val::DisplayModes(vec![]), &max), "no monitors never satisfies");
        // (DisplayModes, DisplaySaved)
        let cur = Val::DisplayModes(vec![dm("A", 60, 144)]);
        assert!(satisfies(&cur, &Val::DisplaySaved(vec![ds("a", 60)])), "key compared case-insensitively");
        assert!(satisfies(&cur, &Val::DisplaySaved(vec![ds("a", 61)])), "within 1 Hz");
        assert!(!satisfies(&cur, &Val::DisplaySaved(vec![ds("a", 144)])));
        assert!(satisfies(&cur, &Val::DisplaySaved(vec![ds("gone", 144)])), "unmatched saved entries are ignored");
        let mut other_size = ds("a", 144);
        other_size.width = 1280;
        assert!(satisfies(&cur, &Val::DisplaySaved(vec![other_size])), "a different resolution is not the same monitor state");
        assert!(satisfies(&cur, &Val::DisplaySaved(vec![])), "empty is always satisfied");
        // (DisplayModes, DisplayModes)
        assert!(satisfies(&cur, &Val::DisplayModes(vec![dm("a", 60, 60)])));
        assert!(!satisfies(&cur, &Val::DisplayModes(vec![dm("a", 144, 144)])));
        // (DisplaySaved, DisplaySaved), (RefreshMax, RefreshMax)
        assert!(satisfies(&Val::DisplaySaved(vec![ds("a", 60)]), &Val::DisplaySaved(vec![ds("a", 60)])));
        assert!(!satisfies(&Val::DisplaySaved(vec![ds("a", 60)]), &Val::DisplaySaved(vec![ds("a", 61)])));
        assert!(satisfies(&max, &Val::RefreshMax));
        // cross-kind
        assert!(!satisfies(&Val::DisplaySaved(vec![]), &max));
        assert!(!satisfies(&max, &Val::DisplaySaved(vec![])));
        assert!(!satisfies(&max, &cur));
        assert!(!satisfies(&Val::Hibernation(true), &max));
        assert!(!satisfies(&cur, &Val::Hibernation(true)));
    }

    #[test]
    fn display_original_round_trips_and_wraps() {
        let list = vec![ds("\\\\?\\display#abc", 60), ds("b", 144)];
        let original = Original::Display(list.clone());
        let json = original.to_json();
        assert_eq!(Original::from_json(&json), Ok(original.clone()), "{json}");
        assert!(json.starts_with(r#"{"display":["#), "{json}");
        assert_eq!(original.val(), Val::DisplaySaved(list.clone()));
        assert_eq!(Original::from_val(&Val::DisplaySaved(list.clone()), vec![]), Some(original.clone()));
        assert_eq!(Original::from_val(&Val::DisplayModes(vec![dm("a", 60, 144)]), vec![]), Some(Original::Display(vec![ds("a", 60)])));
        assert_eq!(Original::from_val(&Val::DisplayModes(vec![]), vec![]), None);
        assert_eq!(Original::from_val(&Val::DisplaySaved(vec![]), vec![]), None);
        assert_eq!(Original::from_val(&Val::RefreshMax, vec![]), None);
    }

    #[test]
    fn display_from_json_rejects_bad_shapes() {
        let ok = r#"{"key":"a","width":1,"height":2,"bpp":32,"hz":60}"#;
        assert!(Original::from_json(&format!(r#"{{"display":[{ok}]}}"#)).is_ok());
        assert!(Original::from_json(r#"{"display":5}"#).is_err());
        assert!(Original::from_json(r#"{"display":[]}"#).is_err());
        let many = vec![ok; 33].join(",");
        assert!(Original::from_json(&format!(r#"{{"display":[{many}]}}"#)).is_err());
        let many = vec![ok; 32].join(",");
        assert!(Original::from_json(&format!(r#"{{"display":[{many}]}}"#)).is_ok());
        for bad in [
            r#"{"width":1,"height":2,"bpp":32,"hz":60}"#,
            r#"{"key":1,"width":1,"height":2,"bpp":32,"hz":60}"#,
            r#"{"key":"a","height":2,"bpp":32,"hz":60}"#,
            r#"{"key":"a","width":1,"bpp":32,"hz":60}"#,
            r#"{"key":"a","width":1,"height":2,"hz":60}"#,
            r#"{"key":"a","width":1,"height":2,"bpp":32}"#,
            r#"{"key":"a","width":-1,"height":2,"bpp":32,"hz":60}"#,
            r#"{"key":"a","width":1,"height":2,"bpp":32,"hz":-60}"#,
        ] {
            assert!(Original::from_json(&format!(r#"{{"display":[{bad}]}}"#)).is_err(), "{bad}");
        }
    }

    fn ae(guid: &str, value: RegCurrent) -> AudioEndpoint {
        AudioEndpoint { guid: guid.into(), name: format!("name {guid}"), value }
    }

    fn si(id: &str, enabled: bool) -> StartupItem {
        StartupItem { id: id.into(), name: format!("name {id}"), enabled }
    }

    #[test]
    fn startup_profile_op_describes_itself() {
        let op = Op::StartupProfile;
        assert_eq!(op.label(), "Safe startup tasks and services");
        assert_eq!(op.key(), "startup:profile");
        assert_eq!((op.kind(), op.needs_admin(), op.per_user(), op.is_policy()), (TweakOpKind::Task, true, false, false));
        assert_eq!(op.set_val(), Val::StartupAll { enabled: false });
        assert_eq!(op.default_val(), Val::StartupAll { enabled: true });
        assert_eq!(Val::StartupAll { enabled: false }.display(), "Off for every safe item");
        assert_eq!(Val::StartupAll { enabled: true }.display(), "Windows default (on)");
        let list = vec![si("a", true), si("b", false), si("c", false)];
        assert_eq!(Val::StartupItems(list.clone()).display(), "2 of 3 off");
        assert_eq!(Val::StartupItems(vec![]).display(), "No startup items fit the profile");
        assert!(!Val::StartupItems(vec![]).is_present());
        assert!(Val::StartupItems(list).is_present());
    }

    #[test]
    fn startup_values_satisfy_targets_by_item_flag() {
        let items = Val::StartupItems;
        let off = Val::StartupAll { enabled: false };
        let on = Val::StartupAll { enabled: true };
        assert!(satisfies(&items(vec![si("a", false), si("b", false)]), &off));
        assert!(!satisfies(&items(vec![si("a", false), si("b", true)]), &off));
        assert!(satisfies(&items(vec![si("a", true)]), &on));
        assert!(!satisfies(&items(vec![si("a", true), si("b", false)]), &on));
        // Revert target: saved items that are still listed must be on; gone ones and rows flagged off are ignored.
        let saved = items(vec![si("a", true), si("gone", true), si("b", false)]);
        assert!(satisfies(&items(vec![si("a", true), si("b", false)]), &saved));
        assert!(!satisfies(&items(vec![si("a", false), si("b", false)]), &saved));
        assert!(satisfies(&Val::StartupAll { enabled: false }, &Val::StartupAll { enabled: false }));
        assert!(!satisfies(&off, &on));
        assert!(!satisfies(&items(vec![si("a", false)]), &Val::Task(TaskCurrent::Enabled(false))));
    }

    #[test]
    fn startup_originals_keep_only_items_that_were_on_and_round_trip_through_json() {
        let read = Val::StartupItems(vec![si("a", true), si("b", false), si("c", true)]);
        let original = Original::from_val(&read, vec![]).expect("some items were on");
        assert_eq!(original, Original::StartupItems(vec![si("a", true), si("c", true)]));
        assert_eq!(Original::from_json(&original.to_json()), Ok(original.clone()));
        assert_eq!(original.val(), Val::StartupItems(vec![si("a", true), si("c", true)]));
        assert_eq!(original.display(), "0 of 2 off");
        assert_eq!(Original::from_val(&Val::StartupItems(vec![si("b", false)]), vec![]), None);
        assert_eq!(Original::from_val(&Val::StartupItems(vec![]), vec![]), None);
        assert_eq!(Original::from_val(&Val::StartupAll { enabled: false }, vec![]), None);
        for bad in [
            r#"{"startup":5}"#,
            r#"{"startup":[{"name":"n","enabled":true}]}"#,
            r#"{"startup":[{"id":"a","enabled":true}]}"#,
            r#"{"startup":[{"id":"a","name":"n"}]}"#,
            r#"{"startup":[{"id":"a","name":"n","enabled":"yes"}]}"#,
            r#"{"startup":[{"id":1,"name":"n","enabled":true}]}"#,
        ] {
            assert!(Original::from_json(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn audio_ops_describe_themselves() {
        let out = Op::AudioFx { effect: AudioEffect::OutputEnhancements };
        let mic = Op::AudioFx { effect: AudioEffect::VoiceFocus };
        assert_eq!(out.label(), "Audio enhancements (all output devices)");
        assert_eq!(mic.label(), "Voice focus (all microphones)");
        assert_eq!((out.key().as_str(), mic.key().as_str()), ("audio:output_enhancements", "audio:voice_focus"));
        assert_eq!((out.kind(), out.needs_admin(), out.per_user(), out.is_policy()), (TweakOpKind::Registry, true, false, false));
        assert_eq!(out.set_val(), Val::AudioAll { effect: AudioEffect::OutputEnhancements, target: AudioTarget::Off });
        assert_eq!(mic.default_val(), Val::AudioAll { effect: AudioEffect::VoiceFocus, target: AudioTarget::WindowsDefault });
        assert_eq!(out.set_val().display(), "Off on every device");
        assert_eq!(out.default_val().display(), "Windows default (on)");
        let o = AudioEffect::OutputEnhancements;
        assert_eq!(Val::AudioEndpoints { effect: o, list: vec![] }.display(), "No output audio device found");
        assert_eq!(Val::AudioEndpoints { effect: AudioEffect::VoiceFocus, list: vec![] }.display(), "No microphone has Voice focus");
        let list = vec![ae("{A}", RegCurrent::Dword(1)), ae("{B}", RegCurrent::Absent), ae("{C}", RegCurrent::Dword(9))];
        assert_eq!(Val::AudioEndpoints { effect: o, list: list.clone() }.display(), "name {A}: Off; name {B}: On; name {C}: unknown");
        assert!(!Val::AudioEndpoints { effect: o, list: vec![] }.is_present());
        assert!(Val::AudioEndpoints { effect: o, list }.is_present());
    }

    #[test]
    fn audio_originals_round_trip_through_json() {
        for effect in [AudioEffect::OutputEnhancements, AudioEffect::VoiceFocus] {
            let original = Original::Audio { effect, list: vec![ae("{A}", RegCurrent::Absent), ae("{B}", RegCurrent::Dword(0))] };
            assert_eq!(Original::from_json(&original.to_json()), Ok(original.clone()));
            assert_eq!(Original::from_val(&original.val(), vec![]), Some(original));
        }
        assert_eq!(Original::from_val(&Val::AudioEndpoints { effect: AudioEffect::VoiceFocus, list: vec![] }, vec![]), None);
        assert!(Original::from_json(r#"{"audio":{"effect":"bass","endpoints":[]}}"#).is_err());
        assert!(Original::from_json(r#"{"audio":{"endpoints":[]}}"#).is_err());
    }

    #[test]
    fn audio_values_satisfy_targets_by_effect_and_guid() {
        use AudioEffect::{OutputEnhancements as O, VoiceFocus as V};
        let eps = |effect, list: Vec<AudioEndpoint>| Val::AudioEndpoints { effect, list };
        let all = |effect, target| Val::AudioAll { effect, target };
        let off_o = all(O, AudioTarget::Off);
        let def_o = all(O, AudioTarget::WindowsDefault);
        assert!(satisfies(&eps(O, vec![ae("{A}", RegCurrent::Dword(1))]), &off_o));
        assert!(!satisfies(&eps(O, vec![ae("{A}", RegCurrent::Dword(1)), ae("{B}", RegCurrent::Absent)]), &off_o));
        assert!(satisfies(&eps(O, vec![ae("{A}", RegCurrent::Dword(0)), ae("{B}", RegCurrent::Absent)]), &def_o));
        assert!(!satisfies(&eps(O, vec![]), &off_o) && !satisfies(&eps(O, vec![]), &def_o), "no endpoint is never satisfied");
        assert!(!satisfies(&eps(V, vec![ae("{A}", RegCurrent::Dword(0))]), &off_o), "another effect never matches");
        assert!(satisfies(&eps(V, vec![ae("{A}", RegCurrent::Dword(0))]), &all(V, AudioTarget::Off)));
        assert!(satisfies(&eps(V, vec![ae("{A}", RegCurrent::Dword(1))]), &all(V, AudioTarget::WindowsDefault)));
        assert!(!satisfies(&eps(O, vec![ae("{A}", RegCurrent::Dword(7))]), &off_o), "an unknown value is neither");
        // Endpoints against endpoints: by guid, case-insensitive; a missing current entry counts as matched.
        let cur = eps(O, vec![ae("{aa}", RegCurrent::Dword(1))]);
        assert!(satisfies(&cur, &eps(O, vec![ae("{AA}", RegCurrent::Dword(1)), ae("{ZZ}", RegCurrent::Absent)])));
        assert!(!satisfies(&cur, &eps(O, vec![ae("{AA}", RegCurrent::Absent)])));
        assert!(!satisfies(&cur, &eps(V, vec![ae("{AA}", RegCurrent::Dword(1))])));
        assert!(satisfies(&off_o, &off_o) && !satisfies(&off_o, &def_o));
        assert!(!satisfies(&off_o, &cur) && !satisfies(&cur, &Val::Hibernation(true)));
    }
}
