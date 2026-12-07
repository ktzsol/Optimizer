//! Lists the volumes that have a drive letter.

use core_types::{DriveInfo, DriveKind, DriveMedia};
use windows::Win32::Storage::FileSystem::{GetDiskFreeSpaceExW, GetDriveTypeW, GetLogicalDrives, GetVolumeInformationW};
use windows::Win32::System::Diagnostics::Debug::{SEM_FAILCRITICALERRORS, SetThreadErrorMode, THREAD_ERROR_MODE};
use windows::core::PCWSTR;

const DRIVE_REMOVABLE: u32 = 2;
const DRIVE_FIXED: u32 = 3;
const DRIVE_REMOTE: u32 = 4;
const DRIVE_CDROM: u32 = 5;
const DRIVE_RAMDISK: u32 = 6;

fn from_wide(buf: &[u16]) -> String {
    let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    String::from_utf16_lossy(&buf[..len])
}

/// Suppresses the "insert a disk" dialog for empty drives while alive.
struct NoCriticalErrorDialogs(THREAD_ERROR_MODE);

impl NoCriticalErrorDialogs {
    fn new() -> Self {
        let mut previous = THREAD_ERROR_MODE(0);
        // SAFETY: plain thread-state call; `previous` is a valid out pointer and the old mode
        // is restored in `drop`.
        let _ = unsafe { SetThreadErrorMode(SEM_FAILCRITICALERRORS, Some(&mut previous)) };
        Self(previous)
    }
}

impl Drop for NoCriticalErrorDialogs {
    fn drop(&mut self) {
        // SAFETY: as above.
        let _ = unsafe { SetThreadErrorMode(self.0, None) };
    }
}

fn kind_of(code: u32) -> Option<DriveKind> {
    match code {
        DRIVE_REMOVABLE => Some(DriveKind::Removable),
        DRIVE_FIXED => Some(DriveKind::Fixed),
        DRIVE_REMOTE => Some(DriveKind::Network),
        DRIVE_CDROM => Some(DriveKind::Optical),
        DRIVE_RAMDISK => Some(DriveKind::RamDisk),
        1 => None, // no such root
        _ => Some(DriveKind::Unknown),
    }
}

fn system_drive_letter() -> Option<char> {
    std::env::var("SystemRoot").ok()?.chars().next().map(|c| c.to_ascii_uppercase())
}

/// Whether the device behind `drive_id` (`E:`) incurs a seek penalty (a spinning disk does).
/// `None` when it can't be determined.
#[cfg(windows)]
fn seek_penalty(drive_id: &str) -> Option<bool> {
    use windows::Win32::Foundation::{CloseHandle, HANDLE};
    use windows::Win32::Storage::FileSystem::{
        CreateFileW, FILE_FLAGS_AND_ATTRIBUTES, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING,
    };
    use windows::Win32::System::IO::DeviceIoControl;
    use windows::Win32::System::Ioctl::{
        DEVICE_SEEK_PENALTY_DESCRIPTOR, IOCTL_STORAGE_QUERY_PROPERTY, PropertyStandardQuery, STORAGE_PROPERTY_QUERY,
        StorageDeviceSeekPenaltyProperty,
    };

    struct Handle(HANDLE);
    impl Drop for Handle {
        fn drop(&mut self) {
            // SAFETY: the handle was returned by CreateFileW and is closed exactly once.
            let _ = unsafe { CloseHandle(self.0) };
        }
    }

    let path = core_types::wide(format!(r"\\.\{}", drive_id.trim_end_matches('\\')));
    // SAFETY: `path` is NUL-terminated and outlives the call.
    let handle = unsafe {
        CreateFileW(
            PCWSTR(path.as_ptr()),
            0,
            FILE_SHARE_READ | FILE_SHARE_WRITE,
            None,
            OPEN_EXISTING,
            FILE_FLAGS_AND_ATTRIBUTES(0),
            None,
        )
    }
    .ok()?;
    let handle = Handle(handle);

    let query = STORAGE_PROPERTY_QUERY {
        PropertyId: StorageDeviceSeekPenaltyProperty,
        QueryType: PropertyStandardQuery,
        ..Default::default()
    };
    let mut out = DEVICE_SEEK_PENALTY_DESCRIPTOR::default();
    let mut returned = 0u32;
    // SAFETY: input and output point at live locals of exactly the sizes passed.
    unsafe {
        DeviceIoControl(
            handle.0,
            IOCTL_STORAGE_QUERY_PROPERTY,
            Some(std::ptr::from_ref(&query).cast()),
            std::mem::size_of::<STORAGE_PROPERTY_QUERY>() as u32,
            Some(std::ptr::from_mut(&mut out).cast()),
            std::mem::size_of::<DEVICE_SEEK_PENALTY_DESCRIPTOR>() as u32,
            Some(&mut returned),
            None,
        )
    }
    .ok()?;
    if (returned as usize) < std::mem::size_of::<DEVICE_SEEK_PENALTY_DESCRIPTOR>() {
        return None;
    }
    Some(out.IncursSeekPenalty)
}

#[cfg(not(windows))]
fn seek_penalty(_drive_id: &str) -> Option<bool> {
    None
}

/// Media of a drive from its kind and seek-penalty answer. Only fixed drives are classified.
pub(crate) fn media_of(kind: DriveKind, seek_penalty: Option<bool>) -> DriveMedia {
    match (kind, seek_penalty) {
        (DriveKind::Fixed, Some(true)) => DriveMedia::Hdd,
        (DriveKind::Fixed, Some(false)) => DriveMedia::Ssd,
        _ => DriveMedia::Unknown,
    }
}

/// Every lettered volume, in letter order.
pub fn list_drives() -> Vec<DriveInfo> {
    let _guard = NoCriticalErrorDialogs::new();
    // SAFETY: no arguments.
    let mask = unsafe { GetLogicalDrives() };
    let system = system_drive_letter();
    let mut drives = Vec::new();
    for i in 0..26u32 {
        if mask & (1 << i) == 0 {
            continue;
        }
        let letter = char::from(b'A' + i as u8);
        let root = format!("{letter}:\\");
        let root_w = core_types::wide(&root);
        // SAFETY: `root_w` is NUL-terminated and outlives the call.
        let Some(kind) = kind_of(unsafe { GetDriveTypeW(PCWSTR(root_w.as_ptr())) }) else { continue };

        let mut label = [0u16; 261];
        let mut fs = [0u16; 261];
        // SAFETY: buffers are valid for the lengths implied by the slices.
        let ready = unsafe {
            GetVolumeInformationW(PCWSTR(root_w.as_ptr()), Some(&mut label), None, None, None, Some(&mut fs))
        }
        .is_ok();

        let (mut free, mut total) = (0u64, 0u64);
        // SAFETY: out pointers reference live locals.
        let sized = unsafe { GetDiskFreeSpaceExW(PCWSTR(root_w.as_ptr()), None, Some(&mut total), Some(&mut free)) }
            .is_ok();

        let (scannable, reason) = if !ready {
            (false, Some("Not ready (no media, locked, or unreadable)".to_owned()))
        } else if !sized {
            (false, Some("Size could not be read".to_owned()))
        } else {
            (true, None)
        };
        let id = format!("{letter}:");
        let media = if kind == DriveKind::Fixed {
            let penalty = std::panic::catch_unwind(|| seek_penalty(&format!("{letter}:"))).unwrap_or(None);
            media_of(kind, penalty)
        } else {
            DriveMedia::Unknown
        };
        drives.push(DriveInfo {
            id,
            label: from_wide(&label),
            fs: from_wide(&fs),
            kind,
            media,
            total,
            free,
            used: total.saturating_sub(free),
            is_system: system == Some(letter),
            scannable,
            not_scannable_reason: reason,
        });
    }
    drives
}

/// File system name of the volume at `drive` (e.g. `C:`), or `None` when it isn't ready.
pub(crate) fn file_system(drive: &str) -> Option<String> {
    let _guard = NoCriticalErrorDialogs::new();
    let root = core_types::wide(format!("{}\\", drive.trim_end_matches('\\')));
    let mut fs = [0u16; 261];
    // SAFETY: `root` is NUL-terminated and `fs` is writable for its length.
    unsafe { GetVolumeInformationW(PCWSTR(root.as_ptr()), None, None, None, None, Some(&mut fs)) }.ok()?;
    Some(from_wide(&fs))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lists_the_system_drive() {
        let drives = list_drives();
        let sys = drives.iter().find(|d| d.is_system).expect("system drive");
        assert_eq!(sys.kind, DriveKind::Fixed);
        assert!(sys.scannable && sys.total > 0 && sys.used <= sys.total);
        assert!(sys.id.len() == 2 && sys.id.ends_with(':'));
        assert_eq!(sys.fs, "NTFS");
        assert_eq!(drives.iter().filter(|d| d.is_system).count(), 1);
    }

    #[test]
    fn media_mapping() {
        assert_eq!(media_of(DriveKind::Fixed, Some(true)), DriveMedia::Hdd);
        assert_eq!(media_of(DriveKind::Fixed, Some(false)), DriveMedia::Ssd);
        assert_eq!(media_of(DriveKind::Fixed, None), DriveMedia::Unknown);
        for kind in [DriveKind::Removable, DriveKind::Network, DriveKind::Optical, DriveKind::RamDisk, DriveKind::Unknown] {
            assert_eq!(media_of(kind, Some(true)), DriveMedia::Unknown);
            assert_eq!(media_of(kind, Some(false)), DriveMedia::Unknown);
            assert_eq!(media_of(kind, None), DriveMedia::Unknown);
        }
    }

    #[cfg(windows)]
    #[test]
    fn system_drive_media_is_detected_when_possible() {
        let drives = list_drives();
        let sys = drives.iter().find(|d| d.is_system).expect("system drive");
        if sys.media == DriveMedia::Unknown {
            println!("skipped: media of {} could not be detected on this machine", sys.id);
            return;
        }
        println!("system drive {} media: {:?}", sys.id, sys.media);
    }

    #[test]
    fn kind_mapping() {
        assert_eq!(kind_of(3), Some(DriveKind::Fixed));
        assert_eq!(kind_of(1), None);
        assert_eq!(kind_of(0), Some(DriveKind::Unknown));
    }
}

