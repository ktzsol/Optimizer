//! Pure classification helpers (no OS access).

use core_types::{InterruptField, InterruptMode, InterruptSettings, InterruptSupport, PciDevice, TradeoffHint};

const STORAGE_CLASSES: &[&str] = &["scsiadapter", "hdc"];
const STORAGE_SERVICES: &[&str] = &[
    "storahci", "stornvme", "iastorac", "iastoravc", "iastorv", "iastorvd", "iastora", "amdsata", "amdsbs", "amdraid",
    "rcraid", "megasas", "megasas2i", "megasas35i", "percsas2i", "percsas3i", "lsi_sas", "lsi_sas2i", "lsi_sas3i",
    "smartpqi", "arcsas", "nvme",
];

/// `None` = the resource query failed; empty = no interrupts allocated; any negative number = MSI.
pub fn classify_mode(irqs: Option<&[i64]>) -> InterruptMode {
    match irqs {
        None => InterruptMode::Unknown,
        Some([]) => InterruptMode::None,
        Some(list) if list.iter().any(|n| *n < 0) => InterruptMode::Msi,
        Some(_) => InterruptMode::LineBased,
    }
}

/// Decodes `DEVPKEY_PciDevice_InterruptSupport`: 0x1 line-based, 0x2 MSI, 0x4 MSI-X.
pub fn parse_support(bits: u32) -> InterruptSupport {
    InterruptSupport { line_based: bits & 0x1 != 0, msi: bits & 0x2 != 0, msix: bits & 0x4 != 0 }
}

/// True for storage controllers, by setup class or driver service.
pub fn is_storage(class: Option<&str>, service: Option<&str>) -> bool {
    let matches = |v: Option<&str>, list: &[&str]| v.is_some_and(|v| list.contains(&v.trim().to_ascii_lowercase().as_str()));
    matches(class, STORAGE_CLASSES) || matches(service, STORAGE_SERVICES)
}

/// Little-endian CPU mask from a registry value of 1 to 8 bytes.
pub fn mask_from_reg(bytes: &[u8]) -> Option<u64> {
    if bytes.is_empty() || bytes.len() > 8 {
        return None;
    }
    let mut buf = [0u8; 8];
    buf[..bytes.len()].copy_from_slice(bytes);
    Some(u64::from_le_bytes(buf))
}

pub const STORAGE_HINT: &str = "This is a storage controller. A wrong interrupt setting here can stop Windows from booting; recover via Safe Mode or a restore point.";
pub const NO_MSI_HINT: &str = "The device doesn't report MSI support; turning MSI on may stop it from working.";

/// Plain-language caveats for one device, in a fixed order.
pub fn hints(device: &PciDevice) -> Vec<TradeoffHint> {
    let mut out = Vec::new();
    let mut push = |text: &str| out.push(TradeoffHint { text: text.to_owned() });
    if device.storage_controller {
        push(STORAGE_HINT);
    }
    if device.support.is_some_and(|s| !s.msi && !s.msix) {
        push(NO_MSI_HINT);
    }
    if device.settings.msi_supported == Some(1) && device.mode_in_use == InterruptMode::LineBased {
        push("MSI is turned on in the registry but the device is using line-based interrupts (a restart may be pending, or the device or driver doesn't support it).");
    }
    if device.settings.msi_supported == Some(0) && device.mode_in_use == InterruptMode::Msi {
        push("MSI is turned off in the registry but the device is using MSI (a restart may be pending).");
    }
    out
}

/// Stable key of a field (journal and baseline rows).
pub fn field_key(field: InterruptField) -> &'static str {
    match field {
        InterruptField::MsiSupported => "msiSupported",
        InterruptField::MessageNumberLimit => "messageNumberLimit",
        InterruptField::DevicePriority => "devicePriority",
        InterruptField::Affinity => "affinity",
    }
}

pub fn field_from_key(key: &str) -> Option<InterruptField> {
    match key {
        "msiSupported" => Some(InterruptField::MsiSupported),
        "messageNumberLimit" => Some(InterruptField::MessageNumberLimit),
        "devicePriority" => Some(InterruptField::DevicePriority),
        "affinity" => Some(InterruptField::Affinity),
        _ => None,
    }
}

/// (subkey under `Interrupt Management`, value name) of a field.
pub fn field_location(field: InterruptField) -> (&'static str, &'static str) {
    match field {
        InterruptField::MsiSupported => ("MessageSignaledInterruptProperties", "MSISupported"),
        InterruptField::MessageNumberLimit => ("MessageSignaledInterruptProperties", "MessageNumberLimit"),
        InterruptField::DevicePriority => ("Affinity Policy", "DevicePriority"),
        InterruptField::Affinity => ("Affinity Policy", "AssignmentSetOverride"),
    }
}

/// `DevicePolicy` value meaning "run on the CPUs in `AssignmentSetOverride`".
pub const POLICY_SPECIFIED_PROCESSORS: u32 = 4;

pub fn current_value(s: &InterruptSettings, field: InterruptField) -> Option<u64> {
    match field {
        InterruptField::MsiSupported => s.msi_supported.map(u64::from),
        InterruptField::MessageNumberLimit => s.message_number_limit.map(u64::from),
        InterruptField::DevicePriority => s.device_priority.map(u64::from),
        InterruptField::Affinity => {
            if s.device_policy == Some(POLICY_SPECIFIED_PROCESSORS) { s.assignment_set_override } else { None }
        }
    }
}

/// `None` (remove the value) is always allowed.
pub fn validate_value(field: InterruptField, value: Option<u64>) -> Result<(), String> {
    let Some(v) = value else { return Ok(()) };
    if field == InterruptField::Affinity {
        return if v != 0 { Ok(()) } else { Err("Pick at least one CPU.".to_owned()) };
    }
    let Ok(v) = u32::try_from(v) else { return Err("The value is too large.".to_owned()) };
    let (ok, text) = match field {
        InterruptField::MsiSupported => (v <= 1, "MSI mode must be 0 (off) or 1 (on)."),
        InterruptField::MessageNumberLimit => ((1..=2048).contains(&v), "Message limit must be between 1 and 2048."),
        InterruptField::DevicePriority => (v <= 3, "Priority must be between 0 and 3."),
        InterruptField::Affinity => (true, ""),
    };
    if ok { Ok(()) } else { Err(text.to_owned()) }
}

/// Highest CPU index a mask may use (JS numbers are exact below 2^53).
pub const MAX_AFFINITY_BITS: u32 = 53;

/// Baseline row (next to the `affinity` row) holding the raw original `DevicePolicy`. Not an
/// `InterruptField`: `field_from_key` returns `None` for it.
pub const AFFINITY_POLICY_BASELINE_KEY: &str = "affinityPolicy";

/// Whether `mask` may be written given the system's processor layout (`group_count` active
/// processor groups, `active_mask` the active CPUs of group 0).
pub fn check_affinity_mask(mask: u64, group_count: u16, active_mask: u64) -> Result<(), String> {
    if group_count != 1 || active_mask == 0 || (64 - active_mask.leading_zeros()) > MAX_AFFINITY_BITS {
        return Err(
            "Systems with more than 53 logical processors or several processor groups are not supported.".to_owned(),
        );
    }
    if mask & !active_mask != 0 {
        return Err("The selection includes CPUs that don't exist on this PC.".to_owned());
    }
    Ok(())
}

/// Why a change must not be offered at all (it could make the device or the boot drive unusable).
pub fn refuse_reason(device: &PciDevice, field: InterruptField, new: Option<u64>) -> Option<String> {
    if field == InterruptField::Affinity {
        return device.storage_controller.then(|| {
            "Affinity isn't changed on storage controllers here; a wrong setting can stop the PC from booting.".to_owned()
        });
    }
    if field != InterruptField::MsiSupported {
        return None;
    }
    if device.storage_controller && new != Some(1) {
        return Some("MSI mode can't be turned off or reset on a storage controller here; the PC could fail to boot from it.".to_owned());
    }
    if new == Some(1) && device.support.is_some_and(|s| !s.msi && !s.msix) {
        return Some("The device doesn't report MSI support.".to_owned());
    }
    if new == Some(0) && device.support.is_some_and(|s| !s.line_based) {
        return Some("The device doesn't report line-based interrupt support.".to_owned());
    }
    None
}

/// Caveats for one requested change, in a fixed order.
pub fn change_hints(device: &PciDevice, field: InterruptField, new: Option<u64>) -> Vec<TradeoffHint> {
    let mut out = Vec::new();
    let mut push = |text: String| out.push(TradeoffHint { text });
    if device.storage_controller {
        push(STORAGE_HINT.to_owned());
    }
    if field == InterruptField::Affinity && new.is_some() {
        push("Takes effect after a restart. Every device on this controller uses these CPUs.".to_owned());
    }
    if field == InterruptField::MessageNumberLimit
        && let (Some(n), Some(m)) = (new, device.max_messages)
        && n > u64::from(m)
    {
        push(format!("The device reports at most {m} messages; Windows won't use more than that."));
    }
    out
}

/// Display path of the device's interrupt registry key.
pub fn settings_path(id: &str) -> String {
    format!(r"HKLM\SYSTEM\CurrentControlSet\Enum\{id}\Device Parameters\Interrupt Management")
}

/// Sorts by class (none last), then name case-insensitively, then id.
pub fn sort_devices(devices: &mut [PciDevice]) {
    devices.sort_by(|a, b| {
        let class = match (&a.class, &b.class) {
            (Some(x), Some(y)) => x.to_lowercase().cmp(&y.to_lowercase()),
            (Some(_), None) => std::cmp::Ordering::Less,
            (None, Some(_)) => std::cmp::Ordering::Greater,
            (None, None) => std::cmp::Ordering::Equal,
        };
        class
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
            .then_with(|| a.id.cmp(&b.id))
    });
}

#[cfg(test)]
mod tests {
    use core_types::InterruptSettings;

    use super::*;

    fn dev(id: &str, name: &str, class: Option<&str>) -> PciDevice {
        PciDevice {
            id: id.to_owned(),
            name: name.to_owned(),
            class: class.map(str::to_owned),
            service: None,
            manufacturer: None,
            location: None,
            problem_code: None,
            mode_in_use: InterruptMode::Unknown,
            irqs: vec![],
            support: None,
            max_messages: None,
            settings: InterruptSettings {
                registry_path: settings_path(id),
                readable: true,
                msi_supported: None,
                message_number_limit: None,
                device_policy: None,
                device_priority: None,
                assignment_set_override: None,
            },
            storage_controller: false,
            hints: vec![],
            saved_originals: vec![],
        }
    }

    #[test]
    fn classify_modes() {
        assert_eq!(classify_mode(None), InterruptMode::Unknown);
        assert_eq!(classify_mode(Some(&[])), InterruptMode::None);
        assert_eq!(classify_mode(Some(&[16, 17])), InterruptMode::LineBased);
        assert_eq!(classify_mode(Some(&[-1])), InterruptMode::Msi);
        assert_eq!(classify_mode(Some(&[16, -3])), InterruptMode::Msi);
    }

    #[test]
    fn support_bits() {
        assert_eq!(parse_support(0), InterruptSupport { line_based: false, msi: false, msix: false });
        assert!(parse_support(1).line_based && !parse_support(1).msi);
        assert!(parse_support(2).msi && !parse_support(2).msix);
        assert!(parse_support(4).msix);
        let all = parse_support(7);
        assert!(all.line_based && all.msi && all.msix);
    }

    #[test]
    fn storage_detection() {
        assert!(is_storage(Some("SCSIAdapter"), None));
        assert!(is_storage(Some("hdc"), None));
        assert!(is_storage(None, Some("StorNVMe")));
        assert!(is_storage(Some("System"), Some("iaStorAC")));
        assert!(!is_storage(Some("Net"), Some("e1dexpress")));
        assert!(!is_storage(None, None));
    }

    #[test]
    fn masks() {
        assert_eq!(mask_from_reg(&[0x0f]), Some(0xf));
        assert_eq!(mask_from_reg(&[1, 0, 0, 0]), Some(1));
        assert_eq!(mask_from_reg(&[0xff; 8]), Some(u64::MAX));
        assert_eq!(mask_from_reg(&[]), None);
        assert_eq!(mask_from_reg(&[0; 9]), None);
    }

    #[test]
    fn hint_rules_and_order() {
        let mut d = dev("PCI\\A", "A", None);
        assert!(hints(&d).is_empty());
        d.storage_controller = true;
        d.support = Some(parse_support(1));
        d.settings.msi_supported = Some(1);
        d.mode_in_use = InterruptMode::LineBased;
        let h = hints(&d);
        assert_eq!(h.len(), 3);
        assert!(h[0].text.starts_with("This is a storage controller"));
        assert!(h[1].text.starts_with("The device doesn't report MSI"));
        assert!(h[2].text.starts_with("MSI is turned on in the registry"));
        let mut e = dev("PCI\\B", "B", None);
        e.settings.msi_supported = Some(0);
        e.mode_in_use = InterruptMode::Msi;
        let h = hints(&e);
        assert_eq!(h.len(), 1);
        assert!(h[0].text.starts_with("MSI is turned off in the registry"));
    }

    #[test]
    fn field_keys_round_trip() {
        for f in [
            InterruptField::MsiSupported,
            InterruptField::MessageNumberLimit,
            InterruptField::DevicePriority,
            InterruptField::Affinity,
        ] {
            assert_eq!(field_from_key(field_key(f)), Some(f));
        }
        assert_eq!(field_from_key("nope"), None);
        assert_eq!(field_location(InterruptField::DevicePriority), ("Affinity Policy", "DevicePriority"));
        assert_eq!(field_location(InterruptField::MsiSupported).1, "MSISupported");
        assert_eq!(field_key(InterruptField::Affinity), "affinity");
        assert_eq!(field_location(InterruptField::Affinity), ("Affinity Policy", "AssignmentSetOverride"));
    }

    #[test]
    fn affinity_rules() {
        use InterruptField::{Affinity, DevicePriority};
        assert_eq!(validate_value(Affinity, Some(0)).unwrap_err(), "Pick at least one CPU.");
        assert!(validate_value(Affinity, Some(0xFF00)).is_ok());
        assert!(validate_value(Affinity, Some(1 << 40)).is_ok());
        assert!(validate_value(Affinity, None).is_ok());
        assert!(validate_value(DevicePriority, Some(u64::from(u32::MAX) + 1)).is_err());
        let mut d = dev(r"PCI\A", "A", None);
        d.settings.assignment_set_override = Some(0xF0);
        assert_eq!(current_value(&d.settings, Affinity), None);
        d.settings.device_policy = Some(5);
        assert_eq!(current_value(&d.settings, Affinity), None);
        d.settings.device_policy = Some(4);
        assert_eq!(current_value(&d.settings, Affinity), Some(0xF0));
        d.settings.assignment_set_override = None;
        assert_eq!(current_value(&d.settings, Affinity), None);
        assert!(refuse_reason(&d, Affinity, Some(1)).is_none());
        assert_eq!(change_hints(&d, Affinity, Some(1)).len(), 1);
        assert!(change_hints(&d, Affinity, None).is_empty());
        d.storage_controller = true;
        assert!(refuse_reason(&d, Affinity, Some(1)).unwrap().contains("storage controllers"));
        assert!(refuse_reason(&d, Affinity, None).is_some());
    }

    #[test]
    fn affinity_mask_checks() {
        assert!(check_affinity_mask(0xFF, 1, 0xFFFF).is_ok());
        assert!(check_affinity_mask(0x1_0000, 1, 0xFFFF).is_err());
        assert!(check_affinity_mask(1, 2, 0xFFFF).is_err());
        assert!(check_affinity_mask(1, 1, u64::MAX).is_err());
        assert!(check_affinity_mask(1, 1, 0).is_err());
        assert!(check_affinity_mask(1, 1, (1 << 53) | 1).is_err());
        assert!(check_affinity_mask(1, 1, (1 << 52) | 1).is_ok());
        // Sparse active mask.
        assert!(check_affinity_mask(0x0100, 1, 0x0F0F).is_ok());
        assert!(check_affinity_mask(0x0010, 1, 0x0F0F).is_err());
    }

    #[test]
    fn value_bounds() {
        use InterruptField::{DevicePriority, MessageNumberLimit, MsiSupported};
        for v in [0, 1] {
            assert!(validate_value(MsiSupported, Some(v)).is_ok());
        }
        assert!(validate_value(MsiSupported, Some(2)).is_err());
        assert!(validate_value(MessageNumberLimit, Some(0)).is_err());
        assert!(validate_value(MessageNumberLimit, Some(1)).is_ok());
        assert!(validate_value(MessageNumberLimit, Some(2048)).is_ok());
        let e = validate_value(MessageNumberLimit, Some(2049)).unwrap_err();
        assert!(e.contains("Message limit") && e.contains("2048"));
        assert!(validate_value(DevicePriority, Some(3)).is_ok());
        assert!(validate_value(DevicePriority, Some(4)).is_err());
        for f in [MsiSupported, MessageNumberLimit, DevicePriority] {
            assert!(validate_value(f, None).is_ok());
        }
    }

    #[test]
    fn change_hint_branches() {
        use InterruptField::{DevicePriority, MessageNumberLimit, MsiSupported};
        let mut d = dev(r"PCI\A", "A", None);
        assert!(change_hints(&d, MsiSupported, Some(1)).is_empty());
        d.storage_controller = true;
        d.support = Some(parse_support(1));
        d.max_messages = Some(4);
        let h = change_hints(&d, MsiSupported, Some(1));
        assert_eq!(h.len(), 1);
        assert_eq!(h[0].text, STORAGE_HINT);
        assert_eq!(change_hints(&d, DevicePriority, Some(3)).len(), 1);
        assert_eq!(change_hints(&d, MsiSupported, None).len(), 1);
        d.storage_controller = false;
        d.support = Some(parse_support(2));
        let h = change_hints(&d, MessageNumberLimit, Some(8));
        assert_eq!(h.len(), 1);
        assert!(h[0].text.contains("at most 4 messages"));
        assert!(change_hints(&d, MessageNumberLimit, Some(4)).is_empty());
    }

    #[test]
    fn refusal_rules() {
        use InterruptField::{DevicePriority, MsiSupported};
        let mut d = dev(r"PCI\A", "A", None);
        d.storage_controller = true;
        assert!(refuse_reason(&d, MsiSupported, Some(0)).unwrap().contains("storage controller"));
        assert!(refuse_reason(&d, MsiSupported, None).unwrap().contains("storage controller"));
        assert!(refuse_reason(&d, MsiSupported, Some(1)).is_none());
        assert!(refuse_reason(&d, DevicePriority, None).is_none());
        d.storage_controller = false;
        assert!(refuse_reason(&d, MsiSupported, None).is_none());
        d.support = Some(parse_support(1));
        assert!(refuse_reason(&d, MsiSupported, Some(1)).unwrap().contains("MSI support"));
        d.support = Some(parse_support(2));
        assert!(refuse_reason(&d, MsiSupported, Some(0)).unwrap().contains("line-based"));
        assert!(refuse_reason(&d, MsiSupported, Some(1)).is_none());
    }

    #[test]
    fn path() {
        assert_eq!(
            settings_path("PCI\\VEN_1&DEV_2\\3"),
            "HKLM\\SYSTEM\\CurrentControlSet\\Enum\\PCI\\VEN_1&DEV_2\\3\\Device Parameters\\Interrupt Management"
        );
    }

    #[test]
    fn sorting() {
        let mut v = vec![
            dev("PCI\\4", "zeta", None),
            dev("PCI\\3", "Beta", Some("Net")),
            dev("PCI\\2", "alpha", Some("net")),
            dev("PCI\\1", "Gamma", Some("Display")),
            dev("PCI\\0", "alpha", Some("Net")),
        ];
        sort_devices(&mut v);
        let ids: Vec<&str> = v.iter().map(|d| d.id.as_str()).collect();
        assert_eq!(ids, ["PCI\\1", "PCI\\0", "PCI\\2", "PCI\\3", "PCI\\4"]);
    }
}
