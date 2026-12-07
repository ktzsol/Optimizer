//! Directory listing through `FindFirstFileExW`.
//!
//! `std::fs::read_dir` hides the reparse tag, which is needed to tell a junction or symlink
//! (never followed) from a cloud-file folder (enumerated unless it is an un-downloaded
//! placeholder). Only listing metadata is read; no file is ever opened.

use std::ffi::{OsStr, OsString, c_void};
use std::io;
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::path::Path;

use windows::Win32::Storage::FileSystem::{
    FIND_FIRST_EX_LARGE_FETCH, FindClose, FindExInfoBasic, FindExSearchNameMatch, FindFirstFileExW,
    FindNextFileW, WIN32_FIND_DATAW,
};
use windows::core::PCWSTR;

pub const ATTR_DIRECTORY: u32 = 0x10;
pub const ATTR_REPARSE_POINT: u32 = 0x400;
pub const ATTR_OFFLINE: u32 = 0x1000;
pub const ATTR_RECALL_ON_OPEN: u32 = 0x40000;
pub const ATTR_RECALL_ON_DATA_ACCESS: u32 = 0x400000;

/// One directory entry (never `.` or `..`).
#[derive(Debug, Clone)]
pub struct Entry {
    pub name: OsString,
    pub attributes: u32,
    pub size: u64,
    /// Seconds since the Unix epoch (0 when unknown).
    pub modified: u64,
    /// Reparse tag; meaningful only when `ATTR_REPARSE_POINT` is set.
    pub reparse_tag: u32,
}

impl Entry {
    pub fn is_dir(&self) -> bool {
        self.attributes & ATTR_DIRECTORY != 0
    }

    pub fn is_reparse(&self) -> bool {
        self.attributes & ATTR_REPARSE_POINT != 0
    }

    /// Content isn't stored locally; touching it would download it.
    pub fn is_cloud_only(&self) -> bool {
        self.attributes & (ATTR_OFFLINE | ATTR_RECALL_ON_OPEN | ATTR_RECALL_ON_DATA_ACCESS) != 0
    }

    /// `IO_REPARSE_TAG_CLOUD` and its `_1`..`_F` variants (OneDrive and other sync providers).
    pub fn is_cloud_tag(&self) -> bool {
        self.is_reparse() && (self.reparse_tag & 0xFFFF_0FFF) == 0x9000_001A
    }
}

const ERROR_NO_MORE_FILES: i32 = 18;
const FILETIME_UNIX_EPOCH: u64 = 116_444_736_000_000_000;

fn filetime_to_unix(low: u32, high: u32) -> u64 {
    let ticks = (u64::from(high) << 32) | u64::from(low);
    ticks.saturating_sub(FILETIME_UNIX_EPOCH) / 10_000_000
}

fn wide_nul(s: &OsStr) -> Vec<u16> {
    s.encode_wide().chain(std::iter::once(0)).collect()
}

/// Lists `dir`. `dir` must be a path Win32 accepts as-is (the scanner passes `\\?\`-prefixed
/// paths so there is no MAX_PATH limit).
pub fn read_dir(dir: &Path) -> io::Result<Vec<Entry>> {
    let mut pattern = dir.as_os_str().to_owned();
    if !pattern.to_string_lossy().ends_with('\\') {
        pattern.push("\\");
    }
    pattern.push("*");
    let wide = wide_nul(&pattern);

    let mut data = WIN32_FIND_DATAW::default();
    // SAFETY: `wide` is NUL-terminated and outlives the call; `data` is a valid out buffer
    // of the type FindExInfoBasic expects.
    let handle = unsafe {
        FindFirstFileExW(
            PCWSTR(wide.as_ptr()),
            FindExInfoBasic,
            (&mut data as *mut WIN32_FIND_DATAW).cast::<c_void>(),
            FindExSearchNameMatch,
            None,
            FIND_FIRST_EX_LARGE_FETCH,
        )
    }
    .map_err(|e| io::Error::from_raw_os_error(win32_code(&e)))?;

    let mut out = Vec::new();
    let failure: Option<i32>;
    loop {
        let len = data.cFileName.iter().position(|&c| c == 0).unwrap_or(data.cFileName.len());
        let name = &data.cFileName[..len];
        let is_dot = name == [b'.' as u16] || name == [b'.' as u16, b'.' as u16];
        if !is_dot && !name.is_empty() {
            out.push(Entry {
                name: OsString::from_wide(name),
                attributes: data.dwFileAttributes,
                size: (u64::from(data.nFileSizeHigh) << 32) | u64::from(data.nFileSizeLow),
                modified: filetime_to_unix(
                    data.ftLastWriteTime.dwLowDateTime,
                    data.ftLastWriteTime.dwHighDateTime,
                ),
                reparse_tag: data.dwReserved0,
            });
        }
        // SAFETY: `handle` came from a successful FindFirstFileExW and `data` is valid.
        if let Err(e) = unsafe { FindNextFileW(handle, &mut data) } {
            // Anything but "no more files" means the listing is incomplete (e.g. a network
            // drop); report the folder as unreadable instead of passing off a partial list.
            failure = (win32_code(&e) != ERROR_NO_MORE_FILES).then(|| win32_code(&e));
            break;
        }
    }
    // SAFETY: closing the handle opened above exactly once.
    let _ = unsafe { FindClose(handle) };
    match failure {
        Some(code) => Err(io::Error::from_raw_os_error(code)),
        None => Ok(out),
    }
}

/// The Win32 error code inside a `windows::core::Error` (HRESULT_FROM_WIN32 form).
fn win32_code(e: &windows::core::Error) -> i32 {
    let hr = e.code().0 as u32;
    if hr & 0xFFFF_0000 == 0x8007_0000 { (hr & 0xFFFF) as i32 } else { hr as i32 }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn filetime_converts() {
        assert_eq!(filetime_to_unix(0, 0), 0);
        // 1970-01-01T00:00:01Z
        let ticks = FILETIME_UNIX_EPOCH + 10_000_000;
        assert_eq!(filetime_to_unix(ticks as u32, (ticks >> 32) as u32), 1);
    }

    #[test]
    fn lists_windows_dir() {
        let entries = read_dir(Path::new("C:\\Windows")).unwrap();
        assert!(entries.iter().any(|e| e.name == "System32" && e.is_dir()));
        assert!(entries.iter().all(|e| e.name != "." && e.name != ".."));
    }

    #[test]
    fn missing_dir_is_an_error() {
        assert!(read_dir(Path::new("C:\\definitely-not-here-\u{130}")).is_err());
    }
}
