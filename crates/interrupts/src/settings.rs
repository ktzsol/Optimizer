//! Interrupt-related registry values of a device: `read` is `KEY_READ`, `write` changes one value.

use core_types::{InterruptField, InterruptSettings};
use winreg::{
    RegKey,
    enums::{HKEY_LOCAL_MACHINE, KEY_QUERY_VALUE, KEY_READ, KEY_SET_VALUE, RegType},
    RegValue,
};

use crate::classify::{POLICY_SPECIFIED_PROCESSORS, field_location, mask_from_reg, settings_path};

/// Reads the values for one device. The bool is true when a key existed but access was denied.
pub fn read(id: &str) -> (InterruptSettings, bool) {
    let mut settings = InterruptSettings {
        registry_path: settings_path(id),
        readable: true,
        msi_supported: None,
        message_number_limit: None,
        device_policy: None,
        device_priority: None,
        assignment_set_override: None,
    };
    let mut denied = false;
    let rel = format!(r"SYSTEM\CurrentControlSet\Enum\{id}\Device Parameters\Interrupt Management");
    let hklm = RegKey::predef(HKEY_LOCAL_MACHINE);
    match hklm.open_subkey_with_flags(&rel, KEY_READ) {
        Ok(root) => {
            if let Some(msi) = open(&root, "MessageSignaledInterruptProperties", &mut denied) {
                settings.msi_supported = dword(&msi, "MSISupported", &mut denied);
                settings.message_number_limit = dword(&msi, "MessageNumberLimit", &mut denied);
            }
            if let Some(aff) = open(&root, "Affinity Policy", &mut denied) {
                settings.device_policy = dword(&aff, "DevicePolicy", &mut denied);
                settings.device_priority = dword(&aff, "DevicePriority", &mut denied);
                settings.assignment_set_override = mask(&aff, "AssignmentSetOverride", &mut denied);
            }
        }
        Err(e) => denied = is_denied(&e),
    }
    settings.readable = !denied;
    (settings, denied)
}

/// Fields whose existing value under Interrupt Management is not a REG_DWORD (Affinity: the mask
/// or DevicePolicy exists but can't be parsed).
pub fn unreadable(id: &str) -> Vec<InterruptField> {
    let rel = format!(r"SYSTEM\CurrentControlSet\Enum\{id}\Device Parameters\Interrupt Management");
    let Ok(root) = RegKey::predef(HKEY_LOCAL_MACHINE).open_subkey_with_flags(&rel, KEY_READ) else { return Vec::new() };
    let mut out = Vec::new();
    for field in [InterruptField::MsiSupported, InterruptField::MessageNumberLimit, InterruptField::DevicePriority] {
        let (subkey, name) = field_location(field);
        let Ok(key) = root.open_subkey_with_flags(subkey, KEY_READ) else { continue };
        if key.get_raw_value(name).is_ok_and(|v| v.vtype != RegType::REG_DWORD) {
            out.push(field);
        }
    }
    if let Ok(key) = root.open_subkey_with_flags("Affinity Policy", KEY_READ) {
        let bad_mask = key.get_raw_value(MASK_VALUE).is_ok_and(|v| {
            !matches!(v.vtype, RegType::REG_BINARY | RegType::REG_DWORD | RegType::REG_QWORD)
                || mask_from_reg(&v.bytes).is_none()
        });
        let bad_policy = key.get_raw_value(POLICY_VALUE).is_ok() && dword(&key, POLICY_VALUE, &mut false).is_none();
        if bad_mask || bad_policy {
            out.push(InterruptField::Affinity);
        }
    }
    out
}

fn is_denied(e: &std::io::Error) -> bool {
    e.kind() == std::io::ErrorKind::PermissionDenied
}

fn open(root: &RegKey, name: &str, denied: &mut bool) -> Option<RegKey> {
    match root.open_subkey_with_flags(name, KEY_READ) {
        Ok(k) => Some(k),
        Err(e) => {
            *denied |= is_denied(&e);
            None
        }
    }
}

fn dword(key: &RegKey, name: &str, denied: &mut bool) -> Option<u32> {
    match key.get_raw_value(name) {
        Ok(v) => match v.vtype {
            RegType::REG_DWORD => Some(u32::from_le_bytes(v.bytes.get(..4)?.try_into().ok()?)),
            RegType::REG_QWORD => u32::try_from(u64::from_le_bytes(v.bytes.get(..8)?.try_into().ok()?)).ok(),
            _ => None,
        },
        Err(e) => {
            *denied |= is_denied(&e);
            None
        }
    }
}

fn mask(key: &RegKey, name: &str, denied: &mut bool) -> Option<u64> {
    match key.get_raw_value(name) {
        Ok(v) => match v.vtype {
            RegType::REG_BINARY | RegType::REG_DWORD | RegType::REG_QWORD => mask_from_reg(&v.bytes),
            _ => None,
        },
        Err(e) => {
            *denied |= is_denied(&e);
            None
        }
    }
}

/// Writes (or, with `None`, deletes) one value. Needs administrator rights.
pub fn write(id: &str, field: InterruptField, value: Option<u64>) -> Result<(), String> {
    if field == InterruptField::Affinity {
        return write_affinity(id, value);
    }
    let (subkey, name) = field_location(field);
    let rel = format!(r"SYSTEM\CurrentControlSet\Enum\{id}\Device Parameters\Interrupt Management\{subkey}");
    let hklm = RegKey::predef(HKEY_LOCAL_MACHINE);
    let map = |e: std::io::Error| {
        if is_denied(&e) { "Access denied. Run the app as administrator.".to_owned() } else { e.to_string() }
    };
    match value {
        Some(v) => {
            let (key, _) = hklm.create_subkey_with_flags(&rel, KEY_SET_VALUE).map_err(map)?;
            let v = u32::try_from(v).map_err(|_| "The value is too large.".to_owned())?;
            key.set_value(name, &v).map_err(map)
        }
        None => {
            let key = match hklm.open_subkey_with_flags(&rel, KEY_SET_VALUE) {
                Ok(k) => k,
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
                Err(e) => return Err(map(e)),
            };
            match key.delete_value(name) {
                Ok(()) => Ok(()),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
                Err(e) => Err(map(e)),
            }
        }
    }
}

fn map_io(e: std::io::Error) -> String {
    if is_denied(&e) { "Access denied. Run the app as administrator.".to_owned() } else { e.to_string() }
}

fn affinity_rel(id: &str) -> String {
    let (subkey, _) = field_location(InterruptField::Affinity);
    format!(r"SYSTEM\CurrentControlSet\Enum\{id}\Device Parameters\Interrupt Management\{subkey}")
}

fn write_affinity(id: &str, value: Option<u64>) -> Result<(), String> {
    match value {
        Some(m) => set_affinity_raw(id, PolicyWrite::Set(POLICY_SPECIFIED_PROCESSORS), Some(m)),
        None => {
            let hklm = RegKey::predef(HKEY_LOCAL_MACHINE);
            let policy = match hklm.open_subkey_with_flags(affinity_rel(id), KEY_QUERY_VALUE) {
                Ok(k) => dword(&k, "DevicePolicy", &mut false),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
                Err(e) => return Err(map_io(e)),
            };
            // Only remove DevicePolicy when it is the one this tool sets.
            let policy_write =
                if policy == Some(POLICY_SPECIFIED_PROCESSORS) { PolicyWrite::Delete } else { PolicyWrite::Keep };
            set_affinity_raw(id, policy_write, None)
        }
    }
}

/// Writes both raw affinity values exactly; `None` deletes that value.
pub fn restore_affinity(id: &str, policy: Option<u32>, mask: Option<u64>) -> Result<(), String> {
    set_affinity_raw(id, policy.map_or(PolicyWrite::Delete, PolicyWrite::Set), mask)
}

enum PolicyWrite {
    Keep,
    Set(u32),
    Delete,
}

const MASK_VALUE: &str = "AssignmentSetOverride";
const POLICY_VALUE: &str = "DevicePolicy";

/// The single place that writes `AssignmentSetOverride` and `DevicePolicy`. The mask goes first
/// because it has no effect until DevicePolicy is 4; if the policy step fails the mask is put back.
fn set_affinity_raw(id: &str, policy: PolicyWrite, mask: Option<u64>) -> Result<(), String> {
    let rel = affinity_rel(id);
    let hklm = RegKey::predef(HKEY_LOCAL_MACHINE);
    let flags = KEY_SET_VALUE | KEY_QUERY_VALUE;
    let key = if mask.is_none() && !matches!(policy, PolicyWrite::Set(_)) {
        match hklm.open_subkey_with_flags(&rel, flags) {
            Ok(k) => k,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(e) => return Err(map_io(e)),
        }
    } else {
        hklm.create_subkey_with_flags(&rel, flags).map_err(map_io)?.0
    };
    let prior_mask = key.get_raw_value(MASK_VALUE).ok();
    // Step A: the mask.
    match mask {
        Some(m) => {
            let raw = RegValue { vtype: RegType::REG_BINARY, bytes: m.to_le_bytes().to_vec().into() };
            key.set_raw_value(MASK_VALUE, &raw).map_err(map_io)?;
        }
        None => match key.delete_value(MASK_VALUE) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(map_io(e)),
        },
    }
    // Step B: the policy.
    let step_b = match policy {
        PolicyWrite::Keep => Ok(()),
        PolicyWrite::Set(v) => key.set_value(POLICY_VALUE, &v),
        PolicyWrite::Delete => match key.delete_value(POLICY_VALUE) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e),
            _ => Ok(()),
        },
    };
    let Err(e) = step_b else { return Ok(()) };
    let rollback = match &prior_mask {
        Some(raw) => key.set_raw_value(MASK_VALUE, raw),
        None => match key.delete_value(MASK_VALUE) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e),
            _ => Ok(()),
        },
    };
    let mut text = map_io(e);
    if rollback.is_err() {
        text.push_str(
            " The CPU mask was changed but DevicePolicy wasn't; import the registry backup to put the previous values back.",
        );
    }
    Err(text)
}

/// `(active processor groups, active CPU mask of group 0)`; the mask is 0 when it can't be read.
pub fn processor_layout() -> (u16, u64) {
    use windows::Win32::System::Threading::{GetActiveProcessorGroupCount, GetCurrentProcess, GetProcessAffinityMask};
    // SAFETY: plain FFI calls; the two out-pointers are valid for the duration of the call.
    unsafe {
        let groups = GetActiveProcessorGroupCount();
        let (mut process, mut system) = (0usize, 0usize);
        match GetProcessAffinityMask(GetCurrentProcess(), &mut process, &mut system) {
            Ok(()) => (groups, system as u64),
            Err(_) => (groups, 0),
        }
    }
}
