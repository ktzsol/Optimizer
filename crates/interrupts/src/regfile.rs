//! Renders the .reg backup written before every run (pure; the caller writes the file).

use core_types::InterruptField;

use crate::classify::{POLICY_SPECIFIED_PROCESSORS, field_location};

/// The value a setting had before the run (`None` = it was not set).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RegBackupLine {
    pub id: String,
    pub field: InterruptField,
    pub original: Option<u64>,
    /// Affinity only: the raw `(DevicePolicy, AssignmentSetOverride)` before the change, so both
    /// values are restored exactly. `None` derives them from `original`.
    pub prior_affinity: Option<(Option<u32>, Option<u64>)>,
}

/// Importable .reg text with CRLF line ends. `None` originals become value deletions.
pub fn render(lines: &[RegBackupLine], now: u64) -> String {
    let mut groups: Vec<(&str, &str, Vec<&RegBackupLine>)> = Vec::new();
    for line in lines {
        let subkey = field_location(line.field).0;
        match groups.iter_mut().find(|(id, sub, _)| *id == line.id && *sub == subkey) {
            Some(g) => g.2.push(line),
            None => groups.push((&line.id, subkey, vec![line])),
        }
    }
    let mut out = vec![
        "Windows Registry Editor Version 5.00".to_owned(),
        String::new(),
        format!(
            "; Optimizer interrupt settings backup, unix time {now}. Import to restore the values from before the change, then restart."
        ),
    ];
    for (id, subkey, items) in groups {
        out.push(String::new());
        out.push(format!(r"[HKEY_LOCAL_MACHINE\SYSTEM\CurrentControlSet\Enum\{id}\Device Parameters\Interrupt Management\{subkey}]"));
        for item in items {
            let name = field_location(item.field).1;
            if item.field == InterruptField::Affinity {
                let (policy, mask) = item.prior_affinity.unwrap_or(match item.original {
                    Some(m) => (Some(POLICY_SPECIFIED_PROCESSORS), Some(m)),
                    None => (None, None),
                });
                match policy {
                    Some(p) => out.push(format!("\"DevicePolicy\"=dword:{p:08x}")),
                    None => out.push("\"DevicePolicy\"=-".to_owned()),
                }
                match mask {
                    Some(m) => {
                        let bytes: Vec<String> = m.to_le_bytes().iter().map(|b| format!("{b:02x}")).collect();
                        out.push(format!("\"{name}\"=hex:{}", bytes.join(",")));
                    }
                    None => out.push(format!("\"{name}\"=-")),
                }
                continue;
            }
            match item.original {
                Some(v) => out.push(format!("\"{name}\"=dword:{v:08x}")),
                None => out.push(format!("\"{name}\"=-")),
            }
        }
    }
    let mut text = out.join("\r\n");
    text.push_str("\r\n");
    text
}

/// UTF-16 little-endian with a byte order mark, as regedit expects.
pub fn encode_utf16le_bom(text: &str) -> Vec<u8> {
    let mut bytes = vec![0xFF, 0xFE];
    for unit in text.encode_utf16() {
        bytes.extend_from_slice(&unit.to_le_bytes());
    }
    bytes
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn renders_groups_and_deletions() {
        let lines = [
            RegBackupLine { id: r"PCI\VEN_1&DEV_2\3".into(), field: InterruptField::MsiSupported, original: Some(1), prior_affinity: None },
            RegBackupLine { id: r"PCI\VEN_1&DEV_2\3".into(), field: InterruptField::MessageNumberLimit, original: None, prior_affinity: None },
            RegBackupLine { id: r"PCI\VEN_1&DEV_2\3".into(), field: InterruptField::DevicePriority, original: Some(255), prior_affinity: None },
        ];
        let base = r#"[HKEY_LOCAL_MACHINE\SYSTEM\CurrentControlSet\Enum\PCI\VEN_1&DEV_2\3\Device Parameters\Interrupt Management\"#;
        let expected = [
            "Windows Registry Editor Version 5.00".to_owned(),
            String::new(),
            "; Optimizer interrupt settings backup, unix time 7. Import to restore the values from before the change, then restart.".to_owned(),
            String::new(),
            format!("{base}MessageSignaledInterruptProperties]"),
            "\"MSISupported\"=dword:00000001".to_owned(),
            "\"MessageNumberLimit\"=-".to_owned(),
            String::new(),
            format!("{base}Affinity Policy]"),
            "\"DevicePriority\"=dword:000000ff".to_owned(),
            String::new(),
        ]
        .join("\r\n");
        let rendered = render(&lines, 7);
        assert_eq!(rendered, expected);
        assert!(rendered.contains("\r\n"));
        assert!(!rendered.contains("\n\n"));
        assert!(rendered.match_indices('\n').all(|(i, _)| rendered.as_bytes()[i - 1] == b'\r'));
    }

    #[test]
    fn affinity_backup_restores_both_values() {
        let id = r"PCI\VEN_1&DEV_2\3".to_owned();
        let l = |original, prior_affinity| RegBackupLine { id: id.clone(), field: InterruptField::Affinity, original, prior_affinity };
        let t = render(&[l(Some(0xF0), None)], 1);
        assert!(t.contains("\"DevicePolicy\"=dword:00000004\r\n\"AssignmentSetOverride\"=hex:f0,00,00,00,00,00,00,00"));
        let t = render(&[l(None, Some((Some(5), Some(3))))], 1);
        assert!(t.contains("\"DevicePolicy\"=dword:00000005\r\n\"AssignmentSetOverride\"=hex:03,00,00,00,00,00,00,00"));
        let t = render(&[l(None, None)], 1);
        assert!(t.contains("\"DevicePolicy\"=-\r\n\"AssignmentSetOverride\"=-"));
    }

    #[test]
    fn bom_and_utf16() {
        assert_eq!(encode_utf16le_bom("A"), vec![0xFF, 0xFE, 0x41, 0x00]);
    }
}
