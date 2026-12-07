//! Thin, handle-relative file primitives for the cleanup executor.
//!
//! Everything the executor touches is opened relative to a directory handle it already holds
//! (`NtCreateFile` with `RootDirectory`) and inspected through the opened handle, so a path that
//! is swapped for a junction or symlink after it was listed can never redirect an elevated
//! delete. Names are raw UTF-16 straight from the directory listing.

use std::ffi::c_void;
use std::mem::size_of;

use windows::Wdk::Foundation::OBJECT_ATTRIBUTES;
use windows::Wdk::Storage::FileSystem::{
    FILE_DIRECTORY_FILE, FILE_NON_DIRECTORY_FILE, FILE_OPEN, FILE_OPEN_REPARSE_POINT, FILE_SYNCHRONOUS_IO_NONALERT,
    FileDispositionInformationEx, NTCREATEFILE_CREATE_OPTIONS, NtCreateFile, NtSetInformationFile,
};
use windows::Win32::Foundation::{CloseHandle, HANDLE, OBJECT_ATTRIBUTE_FLAGS, UNICODE_STRING};
use windows::Win32::Storage::FileSystem::{
    FILE_ACCESS_RIGHTS, FILE_ATTRIBUTE_TAG_INFO, FILE_FLAGS_AND_ATTRIBUTES, FILE_ID_BOTH_DIR_INFO,
    FILE_NAME_NORMALIZED, FILE_SHARE_MODE, FILE_STANDARD_INFO, FileAttributeTagInfo,
    FileIdBothDirectoryInfo, FileIdBothDirectoryRestartInfo, FileStandardInfo, GetFileInformationByHandleEx,
    GetFinalPathNameByHandleW,
};
use windows::Win32::System::IO::IO_STATUS_BLOCK;
use windows::core::PWSTR;

pub const ATTR_DIRECTORY: u32 = 0x10;
pub const ATTR_REPARSE_POINT: u32 = 0x400;

pub const TAG_MOUNT_POINT: u32 = 0xA000_0003;
pub const TAG_SYMLINK: u32 = 0xA000_000C;

/// An NTSTATUS (negative = failure) or a Win32 failure mapped into one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Status(pub i32);

impl Status {
    pub const SHARING_VIOLATION: Status = Status(0xC000_0043_u32 as i32);
    pub const ACCESS_DENIED: Status = Status(0xC000_0022_u32 as i32);
    pub const DELETE_PENDING: Status = Status(0xC000_0056_u32 as i32);
    pub const CANNOT_DELETE: Status = Status(0xC000_0121_u32 as i32);
    pub const NAME_NOT_FOUND: Status = Status(0xC000_0034_u32 as i32);
    pub const PATH_NOT_FOUND: Status = Status(0xC000_003A_u32 as i32);
    pub const UNSUCCESSFUL: Status = Status(0xC000_0001_u32 as i32);

    pub fn is_missing(self) -> bool {
        self == Self::NAME_NOT_FOUND || self == Self::PATH_NOT_FOUND
    }
}

fn from_win32(e: &windows::core::Error) -> Status {
    // HRESULT_FROM_WIN32 -> keep the code visible but make it a failure NTSTATUS-shaped value.
    let hr = e.code().0 as u32;
    if hr & 0xFFFF_0000 == 0x8007_0000 {
        match hr & 0xFFFF {
            5 => Status::ACCESS_DENIED,
            32 | 33 => Status::SHARING_VIOLATION,
            2 | 3 => Status::NAME_NOT_FOUND,
            _ => Status::UNSUCCESSFUL,
        }
    } else {
        Status::UNSUCCESSFUL
    }
}

/// A file or directory handle, closed on drop.
pub struct Handle(HANDLE);

impl Handle {
    pub fn raw(&self) -> HANDLE {
        self.0
    }
}

impl Drop for Handle {
    fn drop(&mut self) {
        // SAFETY: the handle was returned by NtCreateFile and is closed exactly once.
        let _ = unsafe { CloseHandle(self.0) };
    }
}

// Access rights (winnt.h): the few the executor needs.
const FILE_LIST_DIRECTORY: u32 = 0x0001;
const FILE_TRAVERSE: u32 = 0x0020;
const FILE_READ_ATTRIBUTES: u32 = 0x0080;
const DELETE: u32 = 0x0001_0000;
const SYNCHRONIZE: u32 = 0x0010_0000;

const SHARE_READ_WRITE: u32 = 0x1 | 0x2;
const SHARE_ALL: u32 = 0x1 | 0x2 | 0x4;

/// What the executor wants to do with an opened object.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Intent {
    /// Pass-through directory used only to walk to the root (traverse + attributes).
    Walk,
    /// List a directory; `delete` also requests DELETE so it can be removed through this handle.
    ListDir { delete: bool },
    /// Inspect a file or link without being able to change it.
    InspectFile,
    /// Inspect a file or directory (attributes only, no data or delete access); share mode allows
    /// everyone else, including a move or delete, so it never blocks the shell.
    InspectAny,
    /// Delete a file or link through this handle; share mode 0 so nobody else has it open.
    DeleteFile,
}

fn parameters(intent: Intent) -> (u32, u32, NTCREATEFILE_CREATE_OPTIONS) {
    let sync = FILE_SYNCHRONOUS_IO_NONALERT.0 | FILE_OPEN_REPARSE_POINT.0;
    match intent {
        Intent::Walk => (
            FILE_TRAVERSE | FILE_READ_ATTRIBUTES | SYNCHRONIZE,
            SHARE_READ_WRITE,
            NTCREATEFILE_CREATE_OPTIONS(sync | FILE_DIRECTORY_FILE.0),
        ),
        Intent::ListDir { delete } => (
            FILE_LIST_DIRECTORY | FILE_READ_ATTRIBUTES | SYNCHRONIZE | if delete { DELETE } else { 0 },
            SHARE_READ_WRITE,
            NTCREATEFILE_CREATE_OPTIONS(sync | FILE_DIRECTORY_FILE.0),
        ),
        Intent::InspectFile => (
            FILE_READ_ATTRIBUTES | SYNCHRONIZE,
            SHARE_ALL,
            NTCREATEFILE_CREATE_OPTIONS(sync | FILE_NON_DIRECTORY_FILE.0),
        ),
        Intent::InspectAny => (FILE_READ_ATTRIBUTES | SYNCHRONIZE, SHARE_ALL, NTCREATEFILE_CREATE_OPTIONS(sync)),
        Intent::DeleteFile => (
            DELETE | FILE_READ_ATTRIBUTES | SYNCHRONIZE,
            0,
            NTCREATEFILE_CREATE_OPTIONS(sync | FILE_NON_DIRECTORY_FILE.0),
        ),
    }
}

/// Opens `name` (a single path component, raw UTF-16) inside `parent`; with `parent == None`
/// `name` is an absolute NT path such as `\??\C:\`. Never creates anything, never follows a
/// reparse point in the last component.
pub fn open(parent: Option<&Handle>, name: &[u16], intent: Intent) -> Result<Handle, Status> {
    if parent.is_some() {
        // A relative open must name exactly one child: an empty name would open the parent
        // itself and a separator would let the path walk through (and follow) other objects.
        let dots = name == [b'.' as u16] || name == [b'.' as u16, b'.' as u16];
        if name.is_empty() || dots || name.contains(&(b'\\' as u16)) || name.contains(&(b'/' as u16)) {
            return Err(Status::UNSUCCESSFUL);
        }
    }
    let (access, share, options) = parameters(intent);
    open_with(parent, name, access, share, options)
}

fn open_with(
    parent: Option<&Handle>,
    name: &[u16],
    access: u32,
    share: u32,
    options: NTCREATEFILE_CREATE_OPTIONS,
) -> Result<Handle, Status> {
    let bytes = name.len().checked_mul(2).and_then(|n| u16::try_from(n).ok()).ok_or(Status::UNSUCCESSFUL)?;
    let unicode = UNICODE_STRING { Length: bytes, MaximumLength: bytes, Buffer: PWSTR(name.as_ptr().cast_mut()) };
    let attributes = OBJECT_ATTRIBUTES {
        Length: size_of::<OBJECT_ATTRIBUTES>() as u32,
        RootDirectory: parent.map_or(HANDLE::default(), Handle::raw),
        ObjectName: &unicode,
        Attributes: OBJECT_ATTRIBUTE_FLAGS(0),
        SecurityDescriptor: std::ptr::null(),
        SecurityQualityOfService: std::ptr::null(),
    };
    let mut handle = HANDLE::default();
    let mut io = IO_STATUS_BLOCK::default();
    // SAFETY: `attributes` and `unicode` outlive the call, `name` is not modified, and the
    // out pointers reference live locals. FILE_OPEN never creates.
    let status = unsafe {
        NtCreateFile(
            &mut handle,
            FILE_ACCESS_RIGHTS(access),
            &attributes,
            &mut io,
            None,
            FILE_FLAGS_AND_ATTRIBUTES(0),
            FILE_SHARE_MODE(share),
            FILE_OPEN,
            options,
            None,
            0,
        )
    };
    if status.0 < 0 { Err(Status(status.0)) } else { Ok(Handle(handle)) }
}

/// File attributes and, for reparse points, the reparse tag.
pub fn attribute_tag(h: &Handle) -> Result<(u32, u32), Status> {
    let mut info = FILE_ATTRIBUTE_TAG_INFO::default();
    // SAFETY: `info` is a correctly sized out buffer for this information class.
    unsafe {
        GetFileInformationByHandleEx(
            h.raw(),
            FileAttributeTagInfo,
            (&mut info as *mut FILE_ATTRIBUTE_TAG_INFO).cast::<c_void>(),
            size_of::<FILE_ATTRIBUTE_TAG_INFO>() as u32,
        )
    }
    .map_err(|e| from_win32(&e))?;
    Ok((info.FileAttributes, info.ReparseTag))
}

/// Allocated size, link count and delete-pending state.
pub struct Standard {
    pub allocation: u64,
    pub links: u32,
    pub delete_pending: bool,
}

pub fn standard(h: &Handle) -> Result<Standard, Status> {
    let mut info = FILE_STANDARD_INFO::default();
    // SAFETY: as above.
    unsafe {
        GetFileInformationByHandleEx(
            h.raw(),
            FileStandardInfo,
            (&mut info as *mut FILE_STANDARD_INFO).cast::<c_void>(),
            size_of::<FILE_STANDARD_INFO>() as u32,
        )
    }
    .map_err(|e| from_win32(&e))?;
    Ok(Standard {
        allocation: info.AllocationSize.max(0) as u64,
        links: info.NumberOfLinks,
        delete_pending: info.DeletePending,
    })
}

/// One entry of a directory listing.
#[derive(Debug, Clone)]
pub struct DirEntry {
    /// Raw UTF-16 name, exactly as the file system returned it.
    pub name: Vec<u16>,
    pub attributes: u32,
    /// Allocated size in bytes (what deleting it frees).
    pub allocation: u64,
    /// Newest of creation / last-write / change time, 100 ns ticks since 1601.
    pub newest: i64,
}

impl DirEntry {
    pub fn is_dir(&self) -> bool {
        self.attributes & ATTR_DIRECTORY != 0
    }
}

/// Lists a directory through its handle. The whole listing is read before returning, so the
/// caller may delete freely afterwards. `.` and `..` are skipped.
pub fn list(dir: &Handle) -> Result<Vec<DirEntry>, Status> {
    const BUFFER_BYTES: usize = 64 * 1024;
    let mut buffer = vec![0u64; BUFFER_BYTES / 8];
    let mut out = Vec::new();
    let mut first = true;
    loop {
        let class = if first { FileIdBothDirectoryRestartInfo } else { FileIdBothDirectoryInfo };
        first = false;
        // SAFETY: the buffer is 8-byte aligned and BUFFER_BYTES long.
        let result = unsafe {
            GetFileInformationByHandleEx(dir.raw(), class, buffer.as_mut_ptr().cast::<c_void>(), BUFFER_BYTES as u32)
        };
        if let Err(e) = result {
            // ERROR_NO_MORE_FILES (18) ends the listing; anything else is a real failure.
            if e.code().0 as u32 == 0x8007_0012 {
                break;
            }
            return Err(from_win32(&e));
        }
        let base = buffer.as_ptr().cast::<u8>();
        let mut offset = 0usize;
        loop {
            // SAFETY: the kernel filled `buffer` with a chain of FILE_ID_BOTH_DIR_INFO records;
            // offsets come from NextEntryOffset and stay inside the buffer. Reads are unaligned-safe.
            let (info, name) = unsafe {
                let record = base.add(offset);
                let info = record.cast::<FILE_ID_BOTH_DIR_INFO>().read_unaligned();
                let name_ptr = record.add(std::mem::offset_of!(FILE_ID_BOTH_DIR_INFO, FileName)).cast::<u16>();
                let name = std::slice::from_raw_parts(name_ptr, info.FileNameLength as usize / 2).to_vec();
                (info, name)
            };
            let dot = name == [b'.' as u16] || name == [b'.' as u16, b'.' as u16];
            if !dot && !name.is_empty() {
                out.push(DirEntry {
                    name,
                    attributes: info.FileAttributes,
                    allocation: info.AllocationSize.max(0) as u64,
                    newest: info.CreationTime.max(info.LastWriteTime).max(info.ChangeTime),
                });
            }
            if info.NextEntryOffset == 0 {
                break;
            }
            offset += info.NextEntryOffset as usize;
        }
    }
    Ok(out)
}

/// `FILE_DISPOSITION_DELETE | FILE_DISPOSITION_IGNORE_READONLY_ATTRIBUTE` (files, links).
pub const DELETE_FILE_FLAGS: u32 = 0x1 | 0x10;
/// Adds POSIX semantics so a directory some other program briefly holds open doesn't end up
/// delete-pending.
pub const DELETE_DIR_FLAGS: u32 = 0x1 | 0x2 | 0x10;

/// Marks the object behind `h` for deletion (needs DELETE access); it disappears when the last
/// handle closes.
pub fn set_delete(h: &Handle, flags: u32) -> Result<(), Status> {
    let mut io = IO_STATUS_BLOCK::default();
    // SAFETY: FileDispositionInformationEx takes a struct holding one u32 of flags.
    let status = unsafe {
        NtSetInformationFile(
            h.raw(),
            &mut io,
            (&flags as *const u32).cast::<c_void>(),
            size_of::<u32>() as u32,
            FileDispositionInformationEx,
        )
    };
    if status.0 < 0 { Err(Status(status.0)) } else { Ok(()) }
}

/// Normalised DOS path of an opened object with any `\\?\` prefix removed.
pub fn final_path(h: &Handle) -> Option<String> {
    let mut buffer = vec![0u16; 4096];
    // FILE_NAME_NORMALIZED and VOLUME_NAME_DOS are both 0: the normalised DOS-style path.
    // SAFETY: `buffer` is writable for its full length.
    let len = unsafe { GetFinalPathNameByHandleW(h.raw(), &mut buffer, FILE_NAME_NORMALIZED) } as usize;
    if len == 0 || len >= buffer.len() {
        return None;
    }
    let path = String::from_utf16_lossy(&buffer[..len]);
    Some(path.strip_prefix(r"\\?\").unwrap_or(&path).to_owned())
}
