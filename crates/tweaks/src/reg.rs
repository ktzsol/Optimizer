//! Registry access for the real backend. Every open uses the 64-bit view.

use std::borrow::Cow;
use std::io::ErrorKind;

use winreg::enums::{
    HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, KEY_READ, KEY_SET_VALUE, KEY_WOW64_64KEY, KEY_WRITE, RegType,
};
use winreg::{RegKey, RegValue};

use crate::model::{Hive, RegCurrent};

fn root(hive: Hive) -> RegKey {
    RegKey::predef(match hive {
        Hive::Hklm => HKEY_LOCAL_MACHINE,
        Hive::Hkcu => HKEY_CURRENT_USER,
    })
}

fn utf16_bytes(s: &str) -> Vec<u8> {
    s.encode_utf16().chain(std::iter::once(0)).flat_map(u16::to_le_bytes).collect()
}

/// Decodes REG_SZ bytes. Only a value that encodes back to the same bytes counts as text, so a
/// restore is always byte-exact; anything else stays `Raw`.
fn decode_sz(bytes: &[u8]) -> Option<String> {
    if !bytes.len().is_multiple_of(2) {
        return None;
    }
    let units: Vec<u16> = bytes.as_chunks::<2>().0.iter().map(|&c| u16::from_le_bytes(c)).collect();
    let end = units.iter().rposition(|&u| u != 0).map_or(0, |i| i + 1);
    let text = String::from_utf16(&units[..end]).ok()?;
    (utf16_bytes(&text) == bytes).then_some(text)
}

fn reg_type(vtype: u32) -> Option<RegType> {
    use RegType::*;
    Some(match vtype {
        0 => REG_NONE,
        1 => REG_SZ,
        2 => REG_EXPAND_SZ,
        3 => REG_BINARY,
        4 => REG_DWORD,
        5 => REG_DWORD_BIG_ENDIAN,
        6 => REG_LINK,
        7 => REG_MULTI_SZ,
        8 => REG_RESOURCE_LIST,
        9 => REG_FULL_RESOURCE_DESCRIPTOR,
        10 => REG_RESOURCE_REQUIREMENTS_LIST,
        11 => REG_QWORD,
        _ => return None,
    })
}

pub fn read(hive: Hive, path: &str, name: &str) -> Result<RegCurrent, String> {
    let key = match root(hive).open_subkey_with_flags(path, KEY_READ | KEY_WOW64_64KEY) {
        Ok(k) => k,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(RegCurrent::Absent),
        Err(e) => return Err(e.to_string()),
    };
    let value = match key.get_raw_value(name) {
        Ok(v) => v,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(RegCurrent::Absent),
        Err(e) => return Err(e.to_string()),
    };
    let vtype = value.vtype as u32;
    let bytes = value.bytes.into_owned();
    Ok(match vtype {
        4 if bytes.len() == 4 => RegCurrent::Dword(u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]])),
        1 => match decode_sz(&bytes) {
            Some(text) => RegCurrent::Sz(text),
            None => RegCurrent::Raw { vtype, bytes },
        },
        _ => RegCurrent::Raw { vtype, bytes },
    })
}

pub fn write(hive: Hive, path: &str, name: &str, value: &RegCurrent) -> Result<(), String> {
    let (vtype, bytes) = match value {
        RegCurrent::Absent => return delete_value(hive, path, name),
        RegCurrent::Dword(n) => (4, n.to_le_bytes().to_vec()),
        RegCurrent::Sz(s) => (1, utf16_bytes(s)),
        RegCurrent::Raw { vtype, bytes } => (*vtype, bytes.clone()),
    };
    let vtype = reg_type(vtype).ok_or_else(|| format!("unsupported registry value type {vtype}"))?;
    let (key, _) = root(hive)
        .create_subkey_with_flags(path, KEY_READ | KEY_WRITE | KEY_WOW64_64KEY)
        .map_err(|e| e.to_string())?;
    key.set_raw_value(name, &RegValue { bytes: Cow::Owned(bytes), vtype }).map_err(|e| e.to_string())
}

fn delete_value(hive: Hive, path: &str, name: &str) -> Result<(), String> {
    let key = match root(hive).open_subkey_with_flags(path, KEY_SET_VALUE | KEY_WOW64_64KEY) {
        Ok(k) => k,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e.to_string()),
    };
    match key.delete_value(name) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e.to_string()),
    }
}

pub fn missing_keys(hive: Hive, path: &str) -> Result<Vec<String>, String> {
    let parts: Vec<&str> = path.split('\\').collect();
    let hive_root = root(hive);
    let open = |n: usize| hive_root.open_subkey_with_flags(parts[..n].join("\\"), KEY_READ | KEY_WOW64_64KEY);
    // The common case: the whole path exists.
    match open(parts.len()) {
        Ok(_) => return Ok(Vec::new()),
        Err(e) if e.kind() == ErrorKind::NotFound => {}
        Err(e) => return Err(e.to_string()),
    }
    // Probe from the deepest ancestor up; the first one that exists ends the missing run.
    let mut first_missing = 0;
    for n in (1..parts.len()).rev() {
        match open(n) {
            Ok(_) => {
                first_missing = n;
                break;
            }
            Err(e) if e.kind() == ErrorKind::NotFound => {}
            Err(e) => return Err(e.to_string()),
        }
    }
    Ok((first_missing..parts.len()).rev().map(|i| parts[..=i].join("\\")).collect())
}

pub fn remove_key_if_empty(hive: Hive, path: &str) -> Result<(), String> {
    let hive_root = root(hive);
    let info = match hive_root.open_subkey_with_flags(path, KEY_READ | KEY_WOW64_64KEY) {
        Ok(key) => key.query_info().map_err(|e| e.to_string())?,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e.to_string()),
    };
    if info.sub_keys != 0 || info.values != 0 {
        return Ok(());
    }
    let (parent_path, leaf) = path.rsplit_once('\\').unwrap_or(("", path));
    let parent = hive_root
        .open_subkey_with_flags(parent_path, KEY_READ | KEY_WRITE | KEY_WOW64_64KEY)
        .map_err(|e| e.to_string())?;
    match parent.delete_subkey_with_flags(leaf, KEY_WOW64_64KEY) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sz_decoding_is_lossless() {
        assert_eq!(decode_sz(&utf16_bytes("506")).as_deref(), Some("506"));
        assert_eq!(decode_sz(&utf16_bytes("")).as_deref(), Some(""));
        assert_eq!(decode_sz(&[]), None, "no terminator: keep as raw");
        assert_eq!(decode_sz(&[0x35, 0]), None, "unterminated data stays raw");
        assert_eq!(decode_sz(&[1]), None);
    }
}

/// Writes only under a unique `HKCU\Software\OptimizerTest-*` key, which is deleted afterwards.
#[cfg(test)]
mod real_tests {
    use std::borrow::Cow;
    use std::sync::{Arc, Mutex};

    use store::{SharedStore, Store};
    use winreg::RegKey;
    use winreg::RegValue;
    use winreg::enums::{HKEY_CURRENT_USER, KEY_READ, KEY_WOW64_64KEY, REG_EXPAND_SZ, REG_QWORD};

    use super::*;
    use crate::backend::{Backend, RealBackend};
    use crate::engine::{apply, revert};
    use crate::model::{Op, RegData, Tweak};

    /// Deletes the unique test root, and nothing else, when dropped.
    struct TestRoot(String);

    impl TestRoot {
        fn new(tag: &str) -> Self {
            let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos());
            let root = format!(r"Software\OptimizerTest-{}-{nanos}-{tag}", std::process::id());
            // The root exists up front so it is never one of the keys the app "created".
            RegKey::predef(HKEY_CURRENT_USER)
                .create_subkey_with_flags(&root, KEY_READ | winreg::enums::KEY_WRITE | KEY_WOW64_64KEY)
                .expect("create the test root");
            Self(root)
        }

        fn path(&self, rest: &str) -> &'static str {
            let full = if rest.is_empty() { self.0.clone() } else { format!(r"{}\{rest}", self.0) };
            Box::leak(full.into_boxed_str())
        }

        fn key(&self, rest: &str) -> Option<RegKey> {
            RegKey::predef(HKEY_CURRENT_USER).open_subkey_with_flags(self.path(rest), KEY_READ | KEY_WOW64_64KEY).ok()
        }
    }

    impl Drop for TestRoot {
        fn drop(&mut self) {
            assert!(self.0.starts_with(r"Software\OptimizerTest-"));
            let _ = RegKey::predef(HKEY_CURRENT_USER).delete_subkey_all(&self.0);
        }
    }

    fn store() -> SharedStore {
        Arc::new(Mutex::new(Store::open_in_memory().unwrap()))
    }

    fn tweak(path: &'static str, set: RegData, default: RegData) -> Tweak {
        crate::backend::fake::test_tweak("ui.t", vec![Op::Reg { hive: Hive::Hkcu, path, name: "V", set, default }])
    }

    #[test]
    fn apply_and_revert_create_and_remove_the_keys_in_the_real_registry() {
        let root = TestRoot::new("keys");
        let t = tweak(root.path(r"A\B"), RegData::Dword(1), RegData::Absent);
        let s = store();
        let out = apply(&RealBackend, &s, &t, 1);
        assert!(out.ok && out.changed, "{}", out.message);
        assert_eq!(RealBackend.read_reg(Hive::Hkcu, root.path(r"A\B"), "V").unwrap(), RegCurrent::Dword(1));
        assert!(root.key("A").is_some());

        let out = revert(&RealBackend, &s, &t, 2);
        assert!(out.ok && out.changed, "{}", out.message);
        assert!(root.key(r"A\B").is_none() && root.key("A").is_none(), "keys this app created are removed");
        assert!(root.key("").is_some(), "the test root itself was never ours");
    }

    #[test]
    fn a_qword_value_is_restored_byte_for_byte() {
        let root = TestRoot::new("qword");
        let path = root.path("Q");
        let (key, _) = RegKey::predef(HKEY_CURRENT_USER).create_subkey_with_flags(path, KEY_READ | winreg::enums::KEY_WRITE | KEY_WOW64_64KEY).unwrap();
        let bytes = vec![1, 2, 3, 4, 5, 6, 7, 0xFE];
        key.set_raw_value("V", &RegValue { bytes: Cow::Owned(bytes.clone()), vtype: REG_QWORD }).unwrap();
        let t = tweak(path, RegData::Dword(1), RegData::Absent);
        let s = store();
        assert!(apply(&RealBackend, &s, &t, 1).ok);
        assert_eq!(RealBackend.read_reg(Hive::Hkcu, path, "V").unwrap(), RegCurrent::Dword(1));
        assert!(revert(&RealBackend, &s, &t, 2).ok);
        let back = key.get_raw_value("V").unwrap();
        assert_eq!((back.vtype as u32, back.bytes.into_owned()), (11, bytes));
        assert!(root.key("Q").is_some(), "a key that already existed is left in place");
    }

    #[test]
    fn strings_and_expandable_strings_round_trip() {
        let root = TestRoot::new("sz");
        let path = root.path("S");
        let t = tweak(path, RegData::Sz("506"), RegData::Sz("510"));
        let s = store();
        RealBackend.write_reg(Hive::Hkcu, path, "V", &RegCurrent::Sz("510".into())).unwrap();
        assert!(apply(&RealBackend, &s, &t, 1).ok);
        assert_eq!(RealBackend.read_reg(Hive::Hkcu, path, "V").unwrap(), RegCurrent::Sz("506".into()));
        assert!(revert(&RealBackend, &s, &t, 2).ok);
        assert_eq!(RealBackend.read_reg(Hive::Hkcu, path, "V").unwrap(), RegCurrent::Sz("510".into()));

        // REG_EXPAND_SZ is not plain text: it is kept exactly and never matches a catalog string.
        let (key, _) = RegKey::predef(HKEY_CURRENT_USER).create_subkey_with_flags(path, KEY_READ | winreg::enums::KEY_WRITE | KEY_WOW64_64KEY).unwrap();
        let expand: Vec<u8> = "%TEMP%\0".encode_utf16().flat_map(u16::to_le_bytes).collect();
        key.set_raw_value("V", &RegValue { bytes: Cow::Owned(expand.clone()), vtype: REG_EXPAND_SZ }).unwrap();
        assert!(matches!(RealBackend.read_reg(Hive::Hkcu, path, "V").unwrap(), RegCurrent::Raw { vtype: 2, .. }));
        assert!(apply(&RealBackend, &s, &t, 3).ok);
        assert!(revert(&RealBackend, &s, &t, 4).ok);
        let back = key.get_raw_value("V").unwrap();
        assert_eq!((back.vtype as u32, back.bytes.into_owned()), (2, expand));
    }

    #[test]
    fn a_created_key_that_gained_another_value_is_kept() {
        let root = TestRoot::new("extra");
        let path = root.path(r"A\B");
        let t = tweak(path, RegData::Dword(1), RegData::Absent);
        let s = store();
        assert!(apply(&RealBackend, &s, &t, 1).ok);
        let (key, _) = RegKey::predef(HKEY_CURRENT_USER).create_subkey_with_flags(path, KEY_READ | winreg::enums::KEY_WRITE | KEY_WOW64_64KEY).unwrap();
        key.set_value("Other", &5u32).unwrap();
        assert!(revert(&RealBackend, &s, &t, 2).ok);
        assert_eq!(RealBackend.read_reg(Hive::Hkcu, path, "V").unwrap(), RegCurrent::Absent);
        assert_eq!(RealBackend.read_reg(Hive::Hkcu, path, "Other").unwrap(), RegCurrent::Dword(5));
        assert!(root.key(r"A\B").is_some() && root.key("A").is_some());
    }

    #[test]
    fn missing_keys_lists_the_new_path_components_deepest_first() {
        let root = TestRoot::new("missing");
        let path = root.path(r"X\Y");
        let missing = RealBackend.missing_keys(Hive::Hkcu, path).unwrap();
        assert_eq!(missing, vec![path.to_owned(), root.path("X").to_owned()]);
        RealBackend.write_reg(Hive::Hkcu, root.path("X"), "V", &RegCurrent::Dword(1)).unwrap();
        assert_eq!(RealBackend.missing_keys(Hive::Hkcu, path).unwrap(), vec![path.to_owned()]);
        // Removing a key with content does nothing.
        RealBackend.remove_key_if_empty(Hive::Hkcu, root.path("X")).unwrap();
        assert!(root.key("X").is_some());
        RealBackend.remove_key_if_empty(Hive::Hkcu, root.path("not\\there")).unwrap();
    }
}
