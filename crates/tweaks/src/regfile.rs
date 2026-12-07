//! A `.reg` file of the registry values a run is about to change, written before the run so the
//! user can import it with Registry Editor. Rendering is pure; `write` touches only the backup folder.

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};

use crate::model::{Hive, RegCurrent};

/// How many backups are kept; older ones are deleted when a new one is written.
const KEEP: usize = 30;

/// One value as it was before the run. `Absent` is written as a delete line, so importing the
/// file removes a value the run created.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RegBackupEntry {
    pub hive: Hive,
    pub path: String,
    pub name: String,
    pub value: RegCurrent,
}

fn escape(s: &str) -> String {
    s.replace('\\', "\\\\").replace('"', "\\\"")
}

/// Comments are single lines in a `.reg` file.
fn one_line(s: &str) -> String {
    s.replace(['\r', '\n'], " ")
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect::<Vec<_>>().join(",")
}

fn render_value(value: &RegCurrent) -> String {
    match value {
        RegCurrent::Absent => "-".to_owned(),
        RegCurrent::Dword(n) => format!("dword:{n:08x}"),
        RegCurrent::Sz(s) => format!("\"{}\"", escape(s)),
        RegCurrent::Raw { vtype: 3, bytes } => format!("hex:{}", hex(bytes)),
        RegCurrent::Raw { vtype, bytes } => format!("hex({vtype:x}):{}", hex(bytes)),
    }
}

fn root_name(hive: Hive) -> &'static str {
    match hive {
        Hive::Hklm => "HKEY_LOCAL_MACHINE",
        Hive::Hkcu => "HKEY_CURRENT_USER",
    }
}

/// The file text. Entries are grouped by key in first-seen order; `comments` are listed for
/// reference (values Registry Editor can't restore).
pub fn render(entries: &[RegBackupEntry], comments: &[String], header_note: &str) -> String {
    let mut out = format!("Windows Registry Editor Version 5.00\r\n\r\n; {}\r\n", one_line(header_note));
    for comment in comments {
        out.push_str(&format!("; {}\r\n", one_line(comment)));
    }
    out.push_str("\r\n");

    let mut keys: Vec<(Hive, &str)> = Vec::new();
    for e in entries {
        if !keys.iter().any(|(h, p)| *h == e.hive && p.eq_ignore_ascii_case(&e.path)) {
            keys.push((e.hive, &e.path));
        }
    }
    for (hive, path) in keys {
        out.push_str(&format!("[{}\\{path}]\r\n", root_name(hive)));
        for e in entries.iter().filter(|e| e.hive == hive && e.path.eq_ignore_ascii_case(path)) {
            let name = if e.name.is_empty() { "@".to_owned() } else { format!("\"{}\"", escape(&e.name)) };
            out.push_str(&format!("{name}={}\r\n", render_value(&e.value)));
        }
        out.push_str("\r\n");
    }
    out
}

/// Days since 1970-01-01 to a civil date (proleptic Gregorian), after Howard Hinnant.
fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let month = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (yoe + era * 400 + i64::from(month <= 2), month, day)
}

/// (year, month, day, hour, minute, second) in UTC.
fn utc_parts(now: u64) -> (i64, u32, u32, u32, u32, u32) {
    let days = (now / 86_400) as i64;
    let secs = (now % 86_400) as u32;
    let (y, m, d) = civil_from_days(days);
    (y, m, d, secs / 3600, secs % 3600 / 60, secs % 60)
}

/// `YYYY-MM-DD HH:MM:SS UTC`, for the file header.
pub fn utc_text(now: u64) -> String {
    let (y, mo, d, h, mi, s) = utc_parts(now);
    format!("{y:04}-{mo:02}-{d:02} {h:02}:{mi:02}:{s:02} UTC")
}

fn stamp(now: u64) -> String {
    let (y, mo, d, h, mi, s) = utc_parts(now);
    format!("{y:04}{mo:02}{d:02}-{h:02}{mi:02}{s:02}Z")
}

/// The sort key of a backup file name: its timestamp, then its collision suffix (none = 1).
/// `None` for anything that isn't exactly `tweaks-YYYYMMDD-HHMMSSZ[-N].reg`.
fn backup_key(name: &str) -> Option<(String, u32)> {
    let stem = name.strip_prefix("tweaks-")?.strip_suffix(".reg")?;
    let (time, seq) = match stem.split_once("Z-") {
        Some((head, tail)) => (format!("{head}Z"), tail.parse::<u32>().ok().filter(|n| *n >= 2)?),
        None => (stem.to_owned(), 1),
    };
    let b = time.as_bytes();
    let shaped = b.len() == 16
        && b[..8].iter().all(u8::is_ascii_digit)
        && b[8] == b'-'
        && b[9..15].iter().all(u8::is_ascii_digit)
        && b[15] == b'Z';
    shaped.then_some((time, seq))
}

/// Writes `text` as UTF-16LE with a byte order mark (the format Registry Editor expects) to a new
/// `tweaks-YYYYMMDD-HHMMSSZ.reg` in `dir`, then deletes all but the 30 newest such files.
pub fn write(dir: &Path, now_unix: u64, text: &str) -> Result<PathBuf, String> {
    fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    let mut bytes = vec![0xFF, 0xFE];
    bytes.extend(text.encode_utf16().flat_map(u16::to_le_bytes));

    let stamp = stamp(now_unix);
    let mut path = None;
    for n in 1..=1000u32 {
        let name = if n == 1 { format!("tweaks-{stamp}.reg") } else { format!("tweaks-{stamp}-{n}.reg") };
        let candidate = dir.join(name);
        match OpenOptions::new().write(true).create_new(true).open(&candidate) {
            Ok(mut file) => {
                file.write_all(&bytes).and_then(|()| file.sync_all()).map_err(|e| e.to_string())?;
                path = Some(candidate);
                break;
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(e) => return Err(e.to_string()),
        }
    }
    let path = path.ok_or_else(|| "too many backups with the same time stamp".to_owned())?;
    prune(dir, &path);
    Ok(path)
}

/// Best effort: only files named exactly like our backups, and never the one just written.
fn prune(dir: &Path, keep_always: &Path) {
    let Ok(read) = fs::read_dir(dir) else { return };
    let mut files: Vec<((String, u32), PathBuf)> = read
        .filter_map(Result::ok)
        .filter(|e| e.file_type().is_ok_and(|t| t.is_file()))
        .filter_map(|e| backup_key(e.file_name().to_str()?).map(|k| (k, e.path())))
        .collect();
    files.sort();
    let excess = files.len().saturating_sub(KEEP);
    for (_, path) in files.into_iter().take(excess) {
        if path != keep_always {
            let _ = fs::remove_file(path);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(hive: Hive, path: &str, name: &str, value: RegCurrent) -> RegBackupEntry {
        RegBackupEntry { hive, path: path.to_owned(), name: name.to_owned(), value }
    }

    struct TempDir(PathBuf);

    impl TempDir {
        fn new(tag: &str) -> Self {
            let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos());
            let dir = std::env::temp_dir().join(format!("optimizer-regfile-{tag}-{}-{nanos}", std::process::id()));
            Self(dir)
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn names(dir: &Path) -> Vec<String> {
        let mut v: Vec<String> =
            fs::read_dir(dir).unwrap().map(|e| e.unwrap().file_name().into_string().unwrap()).collect();
        v.sort();
        v
    }

    #[test]
    fn renders_every_value_kind_grouped_by_key() {
        let entries = [
            entry(Hive::Hkcu, r"Software\A", "Gone", RegCurrent::Absent),
            entry(Hive::Hklm, r"SOFTWARE\B", "Num", RegCurrent::Dword(0x8000_0001)),
            entry(Hive::Hkcu, r"Software\A", "Text", RegCurrent::Sz(r#"C:\x "q""#.into())),
            entry(Hive::Hkcu, r"Software\A", "", RegCurrent::Sz("def".into())),
            entry(Hive::Hklm, r"SOFTWARE\B", r#"we"ird\name"#, RegCurrent::Raw { vtype: 3, bytes: vec![0xaa, 0x01] }),
            entry(Hive::Hklm, r"software\b", "Q", RegCurrent::Raw { vtype: 11, bytes: vec![1, 0, 0, 0, 0, 0, 0, 0x80] }),
            entry(Hive::Hklm, r"SOFTWARE\C", "Empty", RegCurrent::Raw { vtype: 7, bytes: vec![] }),
        ];
        let comments = ["Service X: Automatic".to_owned(), "two\r\nlines".to_owned()];
        let text = render(&entries, &comments, "Before the run");
        let expected = concat!(
            "Windows Registry Editor Version 5.00\r\n",
            "\r\n",
            "; Before the run\r\n",
            "; Service X: Automatic\r\n",
            "; two  lines\r\n",
            "\r\n",
            "[HKEY_CURRENT_USER\\Software\\A]\r\n",
            "\"Gone\"=-\r\n",
            "\"Text\"=\"C:\\\\x \\\"q\\\"\"\r\n",
            "@=\"def\"\r\n",
            "\r\n",
            "[HKEY_LOCAL_MACHINE\\SOFTWARE\\B]\r\n",
            "\"Num\"=dword:80000001\r\n",
            "\"we\\\"ird\\\\name\"=hex:aa,01\r\n",
            "\"Q\"=hex(b):01,00,00,00,00,00,00,80\r\n",
            "\r\n",
            "[HKEY_LOCAL_MACHINE\\SOFTWARE\\C]\r\n",
            "\"Empty\"=hex(7):\r\n",
            "\r\n",
        );
        assert_eq!(text, expected);
    }

    #[test]
    fn dates_are_utc() {
        assert_eq!(stamp(0), "19700101-000000Z");
        assert_eq!(stamp(951_782_400), "20000229-000000Z");
        assert_eq!(stamp(1_761_300_000), "20251024-100000Z");
        assert_eq!(stamp(4_102_444_799), "20991231-235959Z");
        assert_eq!(utc_text(1_761_300_000), "2025-10-24 10:00:00 UTC");
    }

    #[test]
    fn writes_utf16_with_a_bom_and_never_overwrites() {
        let tmp = TempDir::new("write");
        let dir = tmp.0.join("nested");
        let first = write(&dir, 1_761_300_000, "Aé\r\n").unwrap();
        assert_eq!(first.file_name().unwrap(), "tweaks-20251024-100000Z.reg");
        let bytes = fs::read(&first).unwrap();
        assert_eq!(bytes, [0xFF, 0xFE, b'A', 0, 0xE9, 0, b'\r', 0, b'\n', 0]);

        let second = write(&dir, 1_761_300_000, "two").unwrap();
        let third = write(&dir, 1_761_300_000, "three").unwrap();
        assert_eq!(second.file_name().unwrap(), "tweaks-20251024-100000Z-2.reg");
        assert_eq!(third.file_name().unwrap(), "tweaks-20251024-100000Z-3.reg");
        assert_eq!(fs::read(&first).unwrap(), bytes, "the first file is untouched");
    }

    #[test]
    fn prune_keeps_the_30_newest_backups_and_leaves_other_files_alone() {
        let tmp = TempDir::new("prune");
        let dir = &tmp.0;
        fs::create_dir_all(dir).unwrap();
        let others = ["notes.txt", "tweaks-old.reg", "tweaks-20250101-000000Z.bak", "tweaks-20250101-000000Z-1.reg", "tweaks-2025-01-01.reg"];
        for name in others {
            fs::write(dir.join(name), "x").unwrap();
        }
        // 32 backups, one second apart, plus a same-second collision pair that sorts after "-.reg".
        let base = 1_700_000_000;
        for i in 0..32 {
            write(dir, base + i, "x").unwrap();
        }
        write(dir, base + 31, "x").unwrap(); // -2 of the newest second
        let backups: Vec<String> = names(dir).into_iter().filter(|n| backup_key(n).is_some()).collect();
        assert_eq!(backups.len(), 30);
        assert!(backups.contains(&format!("tweaks-{}-2.reg", stamp(base + 31))), "{backups:?}");
        assert!(!backups.iter().any(|n| n == &format!("tweaks-{}.reg", stamp(base))), "the oldest went first");
        for name in others {
            assert!(dir.join(name).exists(), "{name} must survive");
        }
        // A clock that jumped back never deletes the file just written.
        let early = write(dir, 1_000_000_000, "x").unwrap();
        assert!(early.exists());
    }

    #[test]
    fn backup_names_must_match_exactly() {
        assert!(backup_key("tweaks-20251024-100000Z.reg").is_some());
        assert!(backup_key("tweaks-20251024-100000Z-2.reg").is_some());
        for bad in ["tweaks-20251024-100000Z-1.reg", "tweaks-20251024-100000Z-x.reg", "tweaks-20251024-100000.reg", "tweaks-20251024-100000Z.reg.bak", "xtweaks-20251024-100000Z.reg", "tweaks-2025102a-100000Z.reg"] {
            assert!(backup_key(bad).is_none(), "{bad}");
        }
    }
}
