//! Device handles and the IOCTL plumbing. Only requests answered by the hub/controller driver
//! from its own state are issued; nothing here reaches the attached device.

use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, Ordering};

use windows::Win32::Foundation::{CloseHandle, ERROR_ACCESS_DENIED, ERROR_INSUFFICIENT_BUFFER, ERROR_MORE_DATA, GENERIC_WRITE, HANDLE};
use windows::Win32::Storage::FileSystem::{CreateFileW, FILE_ATTRIBUTE_NORMAL, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING};
use windows::Win32::System::IO::DeviceIoControl;
use windows::core::PCWSTR;

/// Set once any handle had to be reopened with `GENERIC_WRITE` (diagnostics only).
pub(crate) static WRITE_FALLBACK_USED: AtomicBool = AtomicBool::new(false);

/// Largest variable-length reply accepted.
const MAX_REPLY: usize = 64 * 1024;

/// Win32 error code of a `windows` error (the HRESULT-wrapped low word when it is a Win32 failure).
fn win32_code(e: &windows::core::Error) -> u32 {
    let h = e.code().0 as u32;
    if h >> 16 == 0x8007 { h & 0xFFFF } else { h }
}

struct Handle(HANDLE);

impl Drop for Handle {
    fn drop(&mut self) {
        // SAFETY: the handle came from CreateFileW and is closed exactly once here.
        unsafe {
            let _ = CloseHandle(self.0);
        }
    }
}

fn open_path(path: &str, access: u32) -> Result<Handle, u32> {
    let wide: Vec<u16> = path.encode_utf16().chain(std::iter::once(0)).collect();
    // SAFETY: `wide` is NUL-terminated and outlives the call; no security attributes or template.
    unsafe {
        CreateFileW(
            PCWSTR(wide.as_ptr()),
            access,
            FILE_SHARE_READ | FILE_SHARE_WRITE,
            None,
            OPEN_EXISTING,
            FILE_ATTRIBUTE_NORMAL,
            None,
        )
    }
    .map(Handle)
    .map_err(|e| win32_code(&e))
}

/// An open hub or host-controller device. Starts with access 0 and upgrades to `GENERIC_WRITE`
/// once if a request is denied (what usbview does); never needs elevation.
pub(crate) struct Dev {
    path: String,
    handle: Handle,
    write: bool,
}

impl Dev {
    /// Opens `\\.\<name>`; `name` may carry a `\??\` or `\\?\` prefix.
    pub(crate) fn open(name: &str) -> Result<Dev, u32> {
        let bare = ["\\??\\", "\\\\?\\", "\\\\.\\"].iter().find_map(|p| name.strip_prefix(p)).unwrap_or(name);
        let path = format!("\\\\.\\{bare}");
        match open_path(&path, 0) {
            Ok(handle) => Ok(Dev { path, handle, write: false }),
            Err(_) => {
                let handle = open_path(&path, GENERIC_WRITE.0)?;
                WRITE_FALLBACK_USED.store(true, Ordering::Relaxed);
                Ok(Dev { path, handle, write: true })
            }
        }
    }

    fn raw(&self, code: u32, buf: &mut [u8]) -> Result<u32, u32> {
        let mut returned = 0u32;
        let ptr = buf.as_mut_ptr();
        // SAFETY: `ptr`/`len` describe `buf`, which is live for the call. Input and output share the
        // buffer, as the USB hub IOCTLs expect (buffered I/O); no reference aliasing is created.
        unsafe {
            DeviceIoControl(
                self.handle.0,
                code,
                Some(ptr.cast::<c_void>().cast_const()),
                buf.len() as u32,
                Some(ptr.cast::<c_void>()),
                buf.len() as u32,
                Some(&mut returned),
                None,
            )
        }
        .map(|()| returned)
        .map_err(|e| win32_code(&e))
    }

    /// One IOCTL with `buf` as both input and output. Returns bytes written by the driver.
    pub(crate) fn ioctl(&mut self, code: u32, buf: &mut [u8]) -> Result<u32, u32> {
        let first = self.raw(code, buf);
        if first == Err(ERROR_ACCESS_DENIED.0) && !self.write {
            let handle = open_path(&self.path, GENERIC_WRITE.0)?;
            WRITE_FALLBACK_USED.store(true, Ordering::Relaxed);
            self.handle = handle;
            self.write = true;
            return self.raw(code, buf);
        }
        first
    }

    /// Two-call pattern for variable-length replies: a header-only call reads `ActualLength`, then the
    /// full buffer is allocated (rejecting 0 or > 64 KiB) and the request repeated.
    /// `index` is the `ConnectionIndex` (offset 0) when the structure has one.
    pub(crate) fn query_var(&mut self, code: u32, index: Option<u32>, actual_off: usize, name_off: usize) -> Result<Vec<u8>, u32> {
        let mut hdr = vec![0u8; name_off + 2];
        if let Some(i) = index {
            put_u32(&mut hdr, 0, i);
        }
        match self.ioctl(code, &mut hdr) {
            Ok(_) => {}
            Err(e) if e == ERROR_INSUFFICIENT_BUFFER.0 || e == ERROR_MORE_DATA.0 => {}
            Err(e) => return Err(e),
        }
        let actual = get_u32(&hdr, actual_off).unwrap_or(0) as usize;
        if actual == 0 || actual > MAX_REPLY {
            return Err(ERROR_INSUFFICIENT_BUFFER.0);
        }
        if actual <= hdr.len() {
            return Ok(hdr);
        }
        let mut buf = vec![0u8; actual];
        if let Some(i) = index {
            put_u32(&mut buf, 0, i);
        }
        self.ioctl(code, &mut buf)?;
        Ok(buf)
    }
}

pub(crate) fn put_u32(buf: &mut [u8], off: usize, v: u32) {
    if let Some(dst) = buf.get_mut(off..off + 4) {
        dst.copy_from_slice(&v.to_le_bytes());
    }
}

pub(crate) fn get_u32(buf: &[u8], off: usize) -> Option<u32> {
    Some(u32::from_le_bytes(buf.get(off..off.checked_add(4)?)?.try_into().ok()?))
}

pub(crate) fn get_u16(buf: &[u8], off: usize) -> Option<u16> {
    Some(u16::from_le_bytes(buf.get(off..off.checked_add(2)?)?.try_into().ok()?))
}

pub(crate) fn get_u8(buf: &[u8], off: usize) -> Option<u8> {
    buf.get(off).copied()
}
