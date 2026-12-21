//! Extra per-disk readings for the Disk detail view: PCIe / SATA link, sector sizes, TRIM, write cache,
//! volumes, temperature thresholds, the full NVMe SMART / Health log and the SATA SMART attribute table.
//!
//! Everything is read-only. The storage property queries, the volume extents query and the NVMe log queries
//! use handles opened with desired access 0 (or GENERIC_READ for the existing NVMe fallback). The only
//! read/write disk handle is the elevated SATA fallback (`ata_read`), which sends one of three whitelisted
//! read commands and nothing else. Parsers work on raw little-endian bytes and never panic.
//!
//! `live` is the polling-friendly NVMe health read: it finds the NVMe drives with the `StorageDeviceProperty` query only
//! (the descriptor's first 40 bytes; the vendor / serial strings behind them are never requested) and then reads only
//! the SMART / Health log page of each. Never SMART / ATA commands, never WMI.

use std::collections::HashMap;
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use core_types::{DiskInfo, DiskLive, DiskVolume, NvmeHealthLog, NvmeTempSensor, SmartAttribute, SmartStatus};
use windows::Win32::Devices::DeviceAndDriverInstallation::{
    CM_Get_Device_ID_Size, CM_Get_Device_IDW, CM_Get_DevNode_PropertyW, CM_Get_Parent, CR_SUCCESS, DIGCF_DEVICEINTERFACE,
    DIGCF_PRESENT, SP_DEVICE_INTERFACE_DATA, SP_DEVICE_INTERFACE_DETAIL_DATA_W, SP_DEVINFO_DATA, SetupDiDestroyDeviceInfoList,
    SetupDiEnumDeviceInterfaces, SetupDiGetClassDevsW, SetupDiGetDeviceInterfaceDetailW,
};
use windows::Win32::Devices::Properties::{DEVPROP_TYPE_BYTE, DEVPROP_TYPE_UINT16, DEVPROP_TYPE_UINT32, DEVPROPTYPE};
use windows::Win32::Foundation::{DEVPROPKEY, ERROR_MORE_DATA, GENERIC_READ, GENERIC_WRITE};
use windows::Win32::Storage::FileSystem::{
    FindFirstVolumeW, FindNextVolumeW, FindVolumeClose, GetDiskFreeSpaceExW, GetVolumeInformationW,
    GetVolumePathNamesForVolumeNameW, IOCTL_VOLUME_GET_VOLUME_DISK_EXTENTS,
};
use windows::Win32::System::IO::DeviceIoControl;
use windows::Win32::System::Ioctl::{
    AtaDataTypeIdentify, GUID_DEVINTERFACE_DISK, IOCTL_STORAGE_GET_DEVICE_NUMBER, IOCTL_STORAGE_QUERY_PROPERTY,
    PropertyStandardQuery, ProtocolTypeAta, SMART_RCV_DRIVE_DATA, StorageAccessAlignmentProperty, StorageDeviceProperty,
    StorageDeviceProtocolSpecificProperty, StorageDeviceTemperatureProperty, StorageDeviceTrimProperty,
    StorageDeviceWriteCacheProperty,
};
use windows::core::{GUID, PCWSTR};

use super::disks;
use super::nvme::{self, Handle};
use crate::com::ComGuard;
use crate::wmi::{Wmi, cell};

/// Longest wait for one disk's IOCTL work (and for the device and volume enumerations).
const IO_TIMEOUT: Duration = Duration::from_secs(3);
/// Budget of the MSFT_PhysicalDisk read.
const DISK_LIST_BUDGET: Duration = Duration::from_secs(10);
/// Budget of the two `ROOT\WMI` SMART queries together.
const SMART_WMI_BUDGET: Duration = Duration::from_secs(5);
/// Keys for `nvme::run_bounded_with` that stand in for a disk number (real numbers are small).
const KEY_DEVICE_MAP: u32 = u32::MAX - 100;
const KEY_VOLUMES: u32 = u32::MAX - 101;
/// The NVMe enumeration of `live`.
const KEY_LIVE_ENUM: u32 = u32::MAX - 102;
/// Keys of the per-disk health reads of `live`: `LIVE_KEY_BASE + disk number`, a range of their own so a live read never
/// collides with the `disk_info` / `disk_health` probe of the same disk (which uses the plain disk number).
const LIVE_KEY_BASE: u32 = u32::MAX - 1000;
/// Longest wait for one disk's live health read.
const LIVE_TIMEOUT: Duration = Duration::from_secs(1);
/// The NVMe drive list of `live` is read again after this long (or sooner when a listed drive no longer opens).
const LIVE_ENUM_EVERY: Duration = Duration::from_secs(300);
/// `\\.\PhysicalDrive0..MAX_LIVE_DISKS` are tried for the NVMe list.
const MAX_LIVE_DISKS: u32 = 32;
/// `STORAGE_BUS_TYPE::BusTypeNvme`.
const BUS_TYPE_NVME: u32 = 17;
/// Bytes of `STORAGE_DEVICE_DESCRIPTOR` up to and including `BusType` (u32 at offset 28).
const DESCRIPTOR_BUS_END: usize = 32;

/// DEVPKEY_PciDevice_* property set (pciprop.h).
const PCI_DEVICE_PROPS: GUID = GUID::from_u128(0x3ab22e31_8264_4b4e_9af5_a8d2d8e33e62);
const PCI_CURRENT_LINK_SPEED: u32 = 9;
const PCI_CURRENT_LINK_WIDTH: u32 = 10;
const PCI_MAX_LINK_SPEED: u32 = 11;
const PCI_MAX_LINK_WIDTH: u32 = 12;
/// Parent hops searched for the PCI function above a disk.
const MAX_PCI_HOPS: usize = 8;

// ---------------------------------------------------------------------------------------------------------
// Pure parsers
// ---------------------------------------------------------------------------------------------------------

fn u16_at(b: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_le_bytes(b.get(at..at.checked_add(2)?)?.try_into().ok()?))
}

fn u32_at(b: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes(b.get(at..at.checked_add(4)?)?.try_into().ok()?))
}

fn u128_at(b: &[u8], at: usize) -> Option<u128> {
    Some(u128::from_le_bytes(b.get(at..at.checked_add(16)?)?.try_into().ok()?))
}

/// The NVMe SMART / Health Information log page (512 bytes; at least the first 232 are used).
pub(crate) fn parse_health_log(buf: &[u8]) -> Option<NvmeHealthLog> {
    if buf.len() < 232 {
        return None;
    }
    let count = |at: usize| u128_at(buf, at).map(|v| u64::try_from(v).unwrap_or(u64::MAX));
    let kelvin_c = |at: usize| u16_at(buf, at).filter(|k| *k != 0).map(|k| i32::from(k) - 273);
    let temp_sensors = (0..8usize)
        .filter_map(|i| Some(NvmeTempSensor { index: u8::try_from(i + 1).ok()?, temp_c: kelvin_c(200 + 2 * i)? }))
        .collect();
    Some(NvmeHealthLog {
        critical_warning: *buf.first()?,
        composite_temp_c: kelvin_c(1),
        available_spare_pct: *buf.get(3)?,
        spare_threshold_pct: *buf.get(4)?,
        percentage_used: *buf.get(5)?,
        data_units_read: count(32)?,
        data_units_written: count(48)?,
        host_read_commands: count(64)?,
        host_write_commands: count(80)?,
        controller_busy_minutes: count(96)?,
        power_cycles: count(112)?,
        power_on_hours: count(128)?,
        unsafe_shutdowns: count(144)?,
        media_errors: count(160)?,
        error_log_entries: count(176)?,
        warning_temp_minutes: u32_at(buf, 192)?,
        critical_temp_minutes: u32_at(buf, 196)?,
        temp_sensors,
        thermal_transitions_1: u32_at(buf, 216)?,
        thermal_transitions_2: u32_at(buf, 220)?,
        thermal_time_1_s: u32_at(buf, 224)?,
        thermal_time_2_s: u32_at(buf, 228)?,
    })
}

/// `STORAGE_DEVICE_DESCRIPTOR.BusType`: Version 0, Size 4, DeviceType 8, DeviceTypeModifier 9, RemovableMedia 10,
/// CommandQueueing 11, Vendor / Product / Revision / Serial offsets 12 / 16 / 20 / 24, BusType (u32) 28
/// (winioctl.h; the `windows` crate struct has the same order). `None` for fewer than 32 bytes.
pub(crate) fn descriptor_bus_type(buf: &[u8]) -> Option<u32> {
    if buf.len() < DESCRIPTOR_BUS_END {
        return None;
    }
    u32_at(buf, 28)
}

/// STORAGE_ACCESS_ALIGNMENT_DESCRIPTOR: (logical, physical) bytes per sector; 0 -> `None`.
pub(crate) fn parse_alignment(buf: &[u8]) -> (Option<u32>, Option<u32>) {
    if u32_at(buf, 4).is_none_or(|size| size < 24) {
        return (None, None);
    }
    let nonzero = |at: usize| u32_at(buf, at).filter(|v| *v != 0);
    (nonzero(16), nonzero(20))
}

/// STORAGE_DEVICE_TRIM_DESCRIPTOR: TrimEnabled.
pub(crate) fn parse_trim(buf: &[u8]) -> Option<bool> {
    buf.get(8).map(|v| *v != 0)
}

/// STORAGE_WRITE_CACHE_PROPERTY: WriteCacheEnabled 1 = disabled, 2 = enabled, 0 = unknown.
pub(crate) fn parse_write_cache(buf: &[u8]) -> Option<bool> {
    match u32_at(buf, 12)? {
        1 => Some(false),
        2 => Some(true),
        _ => None,
    }
}

/// A plausible temperature in degrees C from the descriptor's i16; 0, 0x8000 and out-of-range -> `None`.
fn descriptor_temp(buf: &[u8], at: usize) -> Option<i32> {
    let raw = i16::from_le_bytes(buf.get(at..at.checked_add(2)?)?.try_into().ok()?);
    let c = i32::from(raw);
    (raw != 0 && raw != i16::MIN && (-40..=200).contains(&c)).then_some(c)
}

/// STORAGE_TEMPERATURE_DATA_DESCRIPTOR: (warning, critical) thresholds.
pub(crate) fn parse_temperature_desc(buf: &[u8]) -> (Option<i32>, Option<i32>) {
    (descriptor_temp(buf, 10), descriptor_temp(buf, 8))
}

/// NVMe Identify Controller WCTEMP / CCTEMP (Kelvin): (warning, critical) in degrees C.
pub(crate) fn parse_identify_thresholds(identify: &[u8]) -> (Option<i32>, Option<i32>) {
    let at = |off: usize| u16_at(identify, off).filter(|k| *k != 0).map(|k| i32::from(k) - 273);
    (at(266), at(268))
}

/// `DEVPKEY_PciDevice_*LinkSpeed` code -> PCIe generation.
pub(crate) fn pcie_gen_from_speed(code: u32) -> Option<u8> {
    u8::try_from(code).ok().filter(|g| (1..=6).contains(g))
}

/// `DEVPKEY_PciDevice_*LinkWidth` -> lanes.
pub(crate) fn pcie_width(code: u32) -> Option<u8> {
    u8::try_from(code).ok().filter(|w| (1..=32).contains(w))
}

/// ATA IDENTIFY DEVICE (512 bytes): (current, maximum) SATA speed in Gbps from words 77 and 76.
pub(crate) fn parse_ata_identify_sata(words: &[u8]) -> (Option<f32>, Option<f32>) {
    let word = |n: usize| u16_at(words, n * 2).filter(|w| *w != 0x0000 && *w != 0xFFFF);
    let gbps = |gen_: u16| match gen_ {
        1 => Some(1.5),
        2 => Some(3.0),
        3 => Some(6.0),
        _ => None,
    };
    let max = word(76).and_then(|w| gbps(if w & 0b1000 != 0 { 3 } else if w & 0b100 != 0 { 2 } else if w & 0b10 != 0 { 1 } else { 0 }));
    let current = word(77).and_then(|w| gbps((w >> 1) & 0b111));
    (current, max)
}

/// English names of the common SMART attribute ids.
fn smart_name(id: u8) -> Option<&'static str> {
    Some(match id {
        1 => "Raw read error rate",
        2 => "Throughput performance",
        3 => "Spin-up time",
        4 => "Start/stop count",
        5 => "Reallocated sectors count",
        7 => "Seek error rate",
        8 => "Seek time performance",
        9 => "Power-on hours",
        10 => "Spin retry count",
        11 => "Recalibration retries",
        12 => "Power cycle count",
        177 => "Wear leveling count",
        183 => "SATA downshift error count",
        184 => "End-to-end error",
        187 => "Reported uncorrectable errors",
        188 => "Command timeout",
        189 => "High fly writes",
        190 => "Airflow temperature",
        191 => "G-sense error rate",
        192 => "Power-off retract count",
        193 => "Load/unload cycle count",
        194 => "Temperature",
        195 => "Hardware ECC recovered",
        196 => "Reallocation event count",
        197 => "Current pending sectors",
        198 => "Offline uncorrectable",
        199 => "UDMA CRC error count",
        200 => "Write error rate",
        202 => "Percentage of life used",
        231 => "SSD life left",
        233 => "Media wearout indicator",
        241 => "Total LBAs written",
        242 => "Total LBAs read",
        _ => return None,
    })
}

/// The ATA SMART attribute table (30 entries of 12 bytes from offset 2); `thresholds` is the matching
/// thresholds page (id at +0, threshold at +1 of each entry). Entries with id 0 are skipped.
pub(crate) fn parse_smart(data: &[u8; 512], thresholds: Option<&[u8; 512]>) -> Vec<SmartAttribute> {
    let threshold_of = |id: u8| {
        thresholds.and_then(|t| {
            t[2..2 + 30 * 12].as_chunks::<12>().0.iter().find(|e| e[0] == id).map(|e| e[1])
        })
    };
    data[2..2 + 30 * 12]
        .as_chunks::<12>().0
        .iter()
        .filter(|e| e[0] != 0)
        .map(|e| {
            let flags = u16::from_le_bytes([e[1], e[2]]);
            let mut raw = [0u8; 8];
            raw[..6].copy_from_slice(&e[5..11]);
            SmartAttribute {
                id: e[0],
                name: smart_name(e[0]).map(str::to_owned),
                pre_fail: flags & 1 != 0,
                flags,
                current: e[3],
                worst: e[4],
                threshold: threshold_of(e[0]),
                raw: u64::from_le_bytes(raw),
            }
        })
        .collect()
}

/// IOCTL_VOLUME_GET_VOLUME_DISK_EXTENTS answer -> disk numbers (count u32 at 0, extents from 8, stride 24).
pub(crate) fn parse_disk_extents(buf: &[u8]) -> Vec<u32> {
    let Some(count) = u32_at(buf, 0) else { return Vec::new() };
    let mut out = Vec::new();
    for i in 0..count as usize {
        let Some(at) = i.checked_mul(24).and_then(|o| o.checked_add(8)) else { break };
        match u32_at(buf, at) {
            Some(n) => out.push(n),
            None => break,
        }
    }
    out
}

/// A WMI `InstanceName` without its trailing `_<digits>`: the PnP instance id of the disk.
pub(crate) fn strip_instance_suffix(name: &str) -> &str {
    match name.rfind('_') {
        Some(i) if i + 1 < name.len() && name[i + 1..].bytes().all(|c| c.is_ascii_digit()) => &name[..i],
        _ => name,
    }
}

/// Everything that decides the SMART status of one disk.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum WmiSmart {
    /// The queries ran (zero or more rows).
    Queried,
    /// WMI refused access.
    Denied,
    /// Any other WMI error.
    Failed,
}

/// Pure status resolution. `has_table`: at least one attribute was read; `row_found`: a WMI row mapped to the
/// disk; `io_failed`: the disk's IOCTL worker timed out or died.
pub(crate) fn resolve_smart_status(
    is_sata: bool,
    has_table: bool,
    row_found: bool,
    wmi: WmiSmart,
    elevated: bool,
    io_failed: bool,
) -> SmartStatus {
    if !is_sata {
        return SmartStatus::NotApplicable;
    }
    if has_table {
        return SmartStatus::Ok;
    }
    if io_failed {
        return SmartStatus::Failed;
    }
    match wmi {
        WmiSmart::Denied if !elevated => SmartStatus::NeedsAdmin,
        WmiSmart::Denied | WmiSmart::Failed => SmartStatus::Failed,
        WmiSmart::Queried if row_found => SmartStatus::NotReported,
        WmiSmart::Queried if !elevated => SmartStatus::NeedsAdmin,
        WmiSmart::Queried => SmartStatus::NotReported,
    }
}

// ---------------------------------------------------------------------------------------------------------
// Whitelisted ATA reads (elevated SATA fallback)
// ---------------------------------------------------------------------------------------------------------

/// ATA IDENTIFY DEVICE.
const ATA_IDENTIFY: u8 = 0xEC;
/// ATA SMART command.
const ATA_SMART: u8 = 0xB0;
/// SMART feature: READ ATTRIBUTE VALUES.
const SMART_READ_ATTRIBUTES: u8 = 0xD0;
/// SMART feature: READ ATTRIBUTE THRESHOLDS.
const SMART_READ_THRESHOLDS: u8 = 0xD1;

/// The IDEREGS block (features, sector count, sector number, cyl low, cyl high, drive/head, command, reserved)
/// for the only three commands this module may send; `None` for everything else, which is never sent.
pub(crate) fn ata_read_regs(command: u8, feature: u8) -> Option<[u8; 8]> {
    match (command, feature) {
        (ATA_IDENTIFY, 0) => Some([0, 1, 1, 0, 0, 0xA0, ATA_IDENTIFY, 0]),
        (ATA_SMART, SMART_READ_ATTRIBUTES | SMART_READ_THRESHOLDS) => Some([feature, 1, 1, 0x4F, 0xC2, 0xA0, ATA_SMART, 0]),
        _ => None,
    }
}

/// Offset of `bBuffer` in SENDCMDINPARAMS.
const SEND_IN_BUFFER: usize = 32;
/// Offset of `bBuffer` in SENDCMDOUTPARAMS.
const SEND_OUT_BUFFER: usize = 16;

/// The single place that sends `SMART_RCV_DRIVE_DATA`. Needs a handle with GENERIC_READ | GENERIC_WRITE (the
/// IOCTL's access bits); only the whitelisted read commands of `ata_read_regs` get through. Returns the 512
/// data bytes.
fn ata_read(h: &Handle, command: u8, feature: u8) -> Option<[u8; 512]> {
    let regs = ata_read_regs(command, feature)?;
    let mut input = [0u8; SEND_IN_BUFFER + 8];
    input[0..4].copy_from_slice(&512u32.to_le_bytes());
    input[4..12].copy_from_slice(&regs);
    let mut out = vec![0u8; SEND_OUT_BUFFER + 512];
    let mut returned = 0u32;
    // SAFETY: both buffers are live for the call and their lengths are passed exactly.
    unsafe {
        DeviceIoControl(
            h.0,
            SMART_RCV_DRIVE_DATA,
            Some(input.as_ptr().cast()),
            input.len() as u32,
            Some(out.as_mut_ptr().cast()),
            out.len() as u32,
            Some(&mut returned),
            None,
        )
    }
    .ok()?;
    // bDriverError at +4: non-zero means the driver rejected the command.
    if (returned as usize) < SEND_OUT_BUFFER + 512 || out[4] != 0 {
        return None;
    }
    out[SEND_OUT_BUFFER..SEND_OUT_BUFFER + 512].try_into().ok()
}

// ---------------------------------------------------------------------------------------------------------
// Windows collection
// ---------------------------------------------------------------------------------------------------------

/// One `IOCTL_STORAGE_QUERY_PROPERTY` (standard query) on an access-0 handle; the descriptor bytes.
fn query_property(h: &Handle, property_id: i32, out_len: usize) -> Option<Vec<u8>> {
    // STORAGE_PROPERTY_QUERY: PropertyId, QueryType, one byte of AdditionalParameters (padded).
    let mut input = [0u8; 12];
    input[0..4].copy_from_slice(&(property_id as u32).to_le_bytes());
    input[4..8].copy_from_slice(&(PropertyStandardQuery.0 as u32).to_le_bytes());
    let mut out = vec![0u8; out_len];
    let mut returned = 0u32;
    // SAFETY: both buffers are live for the call and their lengths are passed exactly.
    unsafe {
        DeviceIoControl(
            h.0,
            IOCTL_STORAGE_QUERY_PROPERTY,
            Some(input.as_ptr().cast()),
            input.len() as u32,
            Some(out.as_mut_ptr().cast()),
            out_len as u32,
            Some(&mut returned),
            None,
        )
    }
    .ok()?;
    out.truncate((returned as usize).min(out_len));
    Some(out)
}

/// A disk device node found through `GUID_DEVINTERFACE_DISK`.
#[derive(Debug, Clone)]
struct DevNode {
    devinst: u32,
    instance_id: String,
}

/// Instance id of a device node.
fn device_id(devinst: u32) -> Option<String> {
    let mut len = 0u32;
    // SAFETY: the out pointer refers to a live local.
    if unsafe { CM_Get_Device_ID_Size(&mut len, devinst, 0) } != CR_SUCCESS || len == 0 || len > 4096 {
        return None;
    }
    let mut buf = vec![0u16; len as usize + 1];
    // SAFETY: `buf` is a writable slice that outlives the call.
    if unsafe { CM_Get_Device_IDW(devinst, &mut buf, 0) } != CR_SUCCESS {
        return None;
    }
    let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    Some(String::from_utf16_lossy(&buf[..end]))
}

/// Closes the device information set on drop.
struct DevInfoSet(windows::Win32::Devices::DeviceAndDriverInstallation::HDEVINFO);

impl Drop for DevInfoSet {
    fn drop(&mut self) {
        // SAFETY: the set came from SetupDiGetClassDevsW and is destroyed exactly once.
        let _ = unsafe { SetupDiDestroyDeviceInfoList(self.0) };
    }
}

/// Disk number -> device node, for every present disk interface. Opens each interface path with access 0.
fn device_map() -> HashMap<u32, DevNode> {
    let mut map = HashMap::new();
    let guid = GUID_DEVINTERFACE_DISK;
    // SAFETY: `guid` is a live local; the returned set is owned by `DevInfoSet`.
    let Ok(set) = (unsafe { SetupDiGetClassDevsW(Some(&raw const guid), PCWSTR::null(), None, DIGCF_PRESENT | DIGCF_DEVICEINTERFACE) })
    else {
        return map;
    };
    let set = DevInfoSet(set);
    for index in 0..256u32 {
        let mut iface = SP_DEVICE_INTERFACE_DATA { cbSize: size_of::<SP_DEVICE_INTERFACE_DATA>() as u32, ..Default::default() };
        // SAFETY: `iface.cbSize` is set; all pointers refer to live locals.
        if unsafe { SetupDiEnumDeviceInterfaces(set.0, None, &raw const guid, index, &mut iface) }.is_err() {
            break;
        }
        let mut required = 0u32;
        // SAFETY: size query without a buffer; an insufficient-buffer failure is expected.
        let _ = unsafe { SetupDiGetDeviceInterfaceDetailW(set.0, &raw const iface, None, 0, Some(&mut required), None) };
        if required == 0 || required > 64 * 1024 {
            continue;
        }
        // u64 elements keep the buffer 8-byte aligned for the detail structure.
        let mut buf = vec![0u64; (required as usize).div_ceil(8)];
        let detail = buf.as_mut_ptr().cast::<SP_DEVICE_INTERFACE_DETAIL_DATA_W>();
        // SAFETY: `buf` is at least `required` bytes and aligned; cbSize is the fixed header size the API demands.
        unsafe { (*detail).cbSize = size_of::<SP_DEVICE_INTERFACE_DETAIL_DATA_W>() as u32 };
        let mut data = SP_DEVINFO_DATA { cbSize: size_of::<SP_DEVINFO_DATA>() as u32, ..Default::default() };
        // SAFETY: `detail` points to `required` writable bytes; `data.cbSize` is set.
        if unsafe { SetupDiGetDeviceInterfaceDetailW(set.0, &raw const iface, Some(detail), required, None, Some(&mut data)) }
            .is_err()
        {
            continue;
        }
        // SAFETY: `buf` owns `required` initialised bytes (zeroed, then written by the API).
        let bytes = unsafe { std::slice::from_raw_parts(buf.as_ptr().cast::<u8>(), (required as usize).min(buf.len() * 8)) };
        let Some(path_bytes) = bytes.get(std::mem::offset_of!(SP_DEVICE_INTERFACE_DETAIL_DATA_W, DevicePath)..) else {
            continue;
        };
        let mut path: Vec<u16> = path_bytes.as_chunks::<2>().0.iter().map(|p| u16::from_le_bytes(*p)).take_while(|&c| c != 0).collect();
        if path.is_empty() {
            continue;
        }
        path.push(0);
        let Ok(handle) = nvme::open_path(&path, 0) else { continue };
        let mut out = [0u8; 12];
        let mut returned = 0u32;
        // SAFETY: the output buffer is live for the call and its length is passed exactly.
        let ok = unsafe {
            DeviceIoControl(handle.0, IOCTL_STORAGE_GET_DEVICE_NUMBER, None, 0, Some(out.as_mut_ptr().cast()), 12, Some(&mut returned), None)
        };
        if ok.is_err() || returned < 12 {
            continue;
        }
        let Some(number) = u32_at(&out, 4) else { continue };
        let Some(instance_id) = device_id(data.DevInst) else { continue };
        map.entry(number).or_insert(DevNode { devinst: data.DevInst, instance_id });
    }
    map
}

/// One `DEVPKEY_PciDevice_*` value (UINT32, UINT16 or BYTE widened).
fn pci_property(devinst: u32, pid: u32) -> Option<u32> {
    let key = DEVPROPKEY { fmtid: PCI_DEVICE_PROPS, pid };
    let mut ty = DEVPROPTYPE(0);
    let mut buf = [0u8; 8];
    let mut size = buf.len() as u32;
    // SAFETY: all pointers refer to live locals and `size` is the buffer length.
    let cr = unsafe { CM_Get_DevNode_PropertyW(devinst, &key, &mut ty, Some(buf.as_mut_ptr()), &mut size, 0) };
    if cr != CR_SUCCESS {
        return None;
    }
    match ty {
        t if t == DEVPROP_TYPE_UINT32 && size >= 4 => u32_at(&buf, 0),
        t if t == DEVPROP_TYPE_UINT16 && size >= 2 => u16_at(&buf, 0).map(u32::from),
        t if t == DEVPROP_TYPE_BYTE && size >= 1 => Some(u32::from(buf[0])),
        _ => None,
    }
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
struct PcieLink {
    gen_: Option<u8>,
    width: Option<u8>,
    gen_max: Option<u8>,
    width_max: Option<u8>,
}

/// The PCIe link of the nearest `PCI\` ancestor of a disk device node (at most `MAX_PCI_HOPS` hops up).
fn pcie_link(devinst: u32) -> PcieLink {
    let mut cur = devinst;
    for _ in 0..MAX_PCI_HOPS {
        let mut parent = 0u32;
        // SAFETY: the out pointer refers to a live local.
        if unsafe { CM_Get_Parent(&mut parent, cur, 0) } != CR_SUCCESS {
            break;
        }
        let Some(id) = device_id(parent) else { break };
        if id.get(..4).is_some_and(|p| p.eq_ignore_ascii_case("PCI\\")) {
            let get = |pid| pci_property(parent, pid);
            return PcieLink {
                gen_: get(PCI_CURRENT_LINK_SPEED).and_then(pcie_gen_from_speed),
                width: get(PCI_CURRENT_LINK_WIDTH).and_then(pcie_width),
                gen_max: get(PCI_MAX_LINK_SPEED).and_then(pcie_gen_from_speed),
                width_max: get(PCI_MAX_LINK_WIDTH).and_then(pcie_width),
            };
        }
        cur = parent;
    }
    PcieLink::default()
}

/// NUL-terminated UTF-16 buffer -> text up to the first NUL.
fn from_wide(buf: &[u16]) -> String {
    let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    String::from_utf16_lossy(&buf[..end])
}

/// Disk numbers an open volume spans; retries once with a larger buffer on ERROR_MORE_DATA.
fn volume_disks(h: &Handle) -> Vec<u32> {
    let mut size = 8 + 24 * 8;
    for _ in 0..2 {
        let mut out = vec![0u8; size];
        let mut returned = 0u32;
        // SAFETY: the output buffer is live for the call and its length is passed exactly.
        let r = unsafe {
            DeviceIoControl(
                h.0,
                IOCTL_VOLUME_GET_VOLUME_DISK_EXTENTS,
                None,
                0,
                Some(out.as_mut_ptr().cast()),
                size as u32,
                Some(&mut returned),
                None,
            )
        };
        match r {
            Ok(()) => return parse_disk_extents(&out[..(returned as usize).min(size)]),
            Err(e) if e.code() == ERROR_MORE_DATA.to_hresult() => {
                let count = u32_at(&out, 0).unwrap_or(0) as usize;
                size = 8 + 24 * count.clamp(1, 1024);
            }
            Err(_) => return Vec::new(),
        }
    }
    Vec::new()
}

/// Mount points, label, file system and size of one volume (`name` is the NUL-terminated `\\?\Volume{..}\`).
fn volume_details(name: &[u16]) -> DiskVolume {
    let mut mount_points = Vec::new();
    let mut buf = vec![0u16; 1024];
    let mut len = 0u32;
    // SAFETY: `name` is NUL-terminated; `buf` and `len` are live for the call.
    if unsafe { GetVolumePathNamesForVolumeNameW(PCWSTR(name.as_ptr()), Some(&mut buf), &mut len) }.is_ok() {
        mount_points = buf.split(|&c| c == 0).take_while(|s| !s.is_empty()).map(String::from_utf16_lossy).collect();
    }
    let mut label = [0u16; 261];
    let mut fs = [0u16; 261];
    // SAFETY: `name` is NUL-terminated; both buffers are live for the call.
    let info = unsafe { GetVolumeInformationW(PCWSTR(name.as_ptr()), Some(&mut label), None, None, None, Some(&mut fs)) };
    let (label, file_system) = if info.is_ok() {
        let nonempty = |s: String| (!s.trim().is_empty()).then_some(s);
        (nonempty(from_wide(&label)), nonempty(from_wide(&fs)))
    } else {
        (None, None)
    };
    let mut total = 0u64;
    // SAFETY: `name` is NUL-terminated; `total` is a live local.
    let size_bytes = unsafe { GetDiskFreeSpaceExW(PCWSTR(name.as_ptr()), None, Some(&mut total), None) }
        .ok()
        .and_then(|()| (total > 0).then_some(total));
    DiskVolume { mount_points, label, file_system, size_bytes }
}

/// Every volume with the disks it spans: (disk number, volume) pairs. Volumes that cannot be opened are skipped.
fn volumes() -> Vec<(u32, DiskVolume)> {
    let mut out = Vec::new();
    let mut name = [0u16; 260];
    // SAFETY: `name` is a writable buffer that outlives the call.
    let Ok(find) = (unsafe { FindFirstVolumeW(&mut name) }) else { return out };
    loop {
        let len = name.iter().position(|&c| c == 0).unwrap_or(name.len());
        let with_slash: Vec<u16> = name[..len].iter().copied().chain(std::iter::once(0)).collect();
        // Opening the volume device needs the path without its trailing backslash.
        let mut open_path: Vec<u16> = name[..len].to_vec();
        if open_path.last() == Some(&u16::from(b'\\')) {
            open_path.pop();
        }
        open_path.push(0);
        if let Ok(h) = nvme::open_path(&open_path, 0) {
            let disks = volume_disks(&h);
            if !disks.is_empty() {
                let details = volume_details(&with_slash);
                out.extend(disks.into_iter().map(|d| (d, details.clone())));
            }
        }
        // SAFETY: `find` is a live volume search handle; `name` is a writable buffer.
        if unsafe { FindNextVolumeW(find, &mut name) }.is_err() {
            break;
        }
    }
    // SAFETY: `find` came from FindFirstVolumeW and is closed exactly once.
    let _ = unsafe { FindVolumeClose(find) };
    out
}

/// SATA SMART tables read through WMI: disk number -> (attribute page, thresholds page), plus how the
/// queries went.
struct WmiTables {
    tables: HashMap<u32, (Vec<u8>, Option<Vec<u8>>)>,
    state: WmiSmart,
}

fn wmi_error_state(e: &str) -> WmiSmart {
    let low = e.to_ascii_lowercase();
    if low.contains("80041003") || low.contains("80070005") { WmiSmart::Denied } else { WmiSmart::Failed }
}

/// `MSStorageDriver_FailurePredictData` / `..Thresholds` of `ROOT\WMI`, mapped to disk numbers through the
/// device instance ids. The calling thread must hold a `ComGuard`.
fn read_wmi_smart(devices: &HashMap<u32, DevNode>) -> WmiTables {
    let mut result = WmiTables { tables: HashMap::new(), state: WmiSmart::Queried };
    let deadline = Instant::now() + SMART_WMI_BUDGET;
    let wmi = match Wmi::connect(r"ROOT\WMI") {
        Ok(w) => w,
        Err(e) => {
            result.state = wmi_error_state(&format!("{:?}", e.code()));
            return result;
        }
    };
    let query = |class: &str| wmi.query(&format!("SELECT InstanceName, VendorSpecific FROM {class}"), &["InstanceName", "VendorSpecific"], deadline);
    let data = match query("MSStorageDriver_FailurePredictData") {
        Ok(r) => r,
        Err(e) => {
            result.state = wmi_error_state(&e);
            return result;
        }
    };
    let thresholds = query("MSStorageDriver_FailurePredictThresholds").unwrap_or_default();
    let page_for = |rows: &[Vec<crate::wmi::Val>], instance: &str| -> Option<Vec<u8>> {
        rows.iter()
            .find(|r| cell(r, 0).string().is_some_and(|n| strip_instance_suffix(&n).eq_ignore_ascii_case(instance)))
            .and_then(|r| cell(r, 1).bytes())
    };
    for (number, node) in devices {
        if let Some(page) = page_for(&data, &node.instance_id) {
            result.tables.insert(*number, (page, page_for(&thresholds, &node.instance_id)));
        }
    }
    result
}

fn page_512(bytes: &[u8]) -> Option<&[u8; 512]> {
    bytes.get(..512)?.try_into().ok()
}

/// Everything read from one disk's own handle.
#[derive(Debug, Default)]
struct DiskIo {
    logical_sector: Option<u32>,
    physical_sector: Option<u32>,
    trim: Option<bool>,
    write_cache: Option<bool>,
    temp_warning: Option<i32>,
    temp_critical: Option<i32>,
    nvme_log: Option<NvmeHealthLog>,
    sata_gbps: Option<f32>,
    sata_gbps_max: Option<f32>,
    attributes: Vec<SmartAttribute>,
}

/// The IOCTL work for one disk. Runs on a bounded worker thread.
fn probe_disk_io(number: u32, is_nvme: bool, is_sata: bool, elevated: bool, wmi_attributes: Vec<SmartAttribute>) -> DiskIo {
    let mut io = DiskIo { attributes: wmi_attributes, ..DiskIo::default() };
    if let Ok(h) = nvme::open(number, 0) {
        if let Some(b) = query_property(&h, StorageAccessAlignmentProperty.0, 64) {
            (io.logical_sector, io.physical_sector) = parse_alignment(&b);
        }
        io.trim = query_property(&h, StorageDeviceTrimProperty.0, 64).and_then(|b| parse_trim(&b));
        io.write_cache = query_property(&h, StorageDeviceWriteCacheProperty.0, 64).and_then(|b| parse_write_cache(&b));
        if let Some(b) = query_property(&h, StorageDeviceTemperatureProperty.0, 512) {
            (io.temp_warning, io.temp_critical) = parse_temperature_desc(&b);
        }
        if is_sata
            && let Ok(identify) = nvme::run_protocol_query(
                &h,
                ProtocolTypeAta.0,
                StorageDeviceProtocolSpecificProperty.0,
                AtaDataTypeIdentify.0,
                0,
                512,
            )
        {
            (io.sata_gbps, io.sata_gbps_max) = parse_ata_identify_sata(&identify);
        }
    }
    if is_nvme {
        let raw = nvme::read_raw(number);
        io.nvme_log = raw.health.as_deref().and_then(parse_health_log);
        if io.temp_warning.is_none() && io.temp_critical.is_none() {
            (io.temp_warning, io.temp_critical) = raw.identify.as_deref().map_or((None, None), parse_identify_thresholds);
        }
    }
    if is_sata && elevated && (io.sata_gbps.is_none() || io.attributes.is_empty()) {
        sata_fallback(number, &mut io);
    }
    io
}

/// Elevated SATA fallback: the only read/write disk handle in this module. It lives for this function only
/// and is used for the whitelisted read commands of `ata_read`.
fn sata_fallback(number: u32, io: &mut DiskIo) {
    let Ok(h) = nvme::open(number, GENERIC_READ.0 | GENERIC_WRITE.0) else { return };
    if io.sata_gbps.is_none()
        && let Some(identify) = ata_read(&h, ATA_IDENTIFY, 0)
    {
        (io.sata_gbps, io.sata_gbps_max) = parse_ata_identify_sata(&identify);
    }
    if io.attributes.is_empty()
        && let Some(data) = ata_read(&h, ATA_SMART, SMART_READ_ATTRIBUTES)
    {
        let thresholds = ata_read(&h, ATA_SMART, SMART_READ_THRESHOLDS);
        io.attributes = parse_smart(&data, thresholds.as_ref());
    }
    // `h` is closed here.
}

/// Runs `f` on a bounded worker; a timeout, a panic or a skipped (still stuck) disk gives `None`.
fn bounded<T: Send + 'static>(key: u32, f: impl FnOnce() -> T + Send + 'static) -> Option<T> {
    nvme::run_bounded_with(key, IO_TIMEOUT, f).ok()
}

fn is_elevated() -> bool {
    // SAFETY: plain query of the process token; no arguments.
    unsafe { windows::Win32::UI::Shell::IsUserAnAdmin().as_bool() }
}

/// Blocking; the caller serialises it. Same disk order as `disk_details`. `Err` only when MSFT_PhysicalDisk
/// cannot be read.
pub(super) fn collect() -> Result<Vec<DiskInfo>, String> {
    // Declared first so the WMI objects below are dropped before it.
    let _com = ComGuard::new().map_err(|e| format!("COM: {e}"))?;
    let rows = {
        let wmi = Wmi::connect(r"ROOT\Microsoft\Windows\Storage").map_err(|e| format!("Storage WMI: {:?}", e.code()))?;
        disks::read_disk_rows(&wmi, Instant::now() + DISK_LIST_BUDGET).map_err(|e| format!("MSFT_PhysicalDisk: {e}"))?
    };
    let elevated = is_elevated();
    let numbered: Vec<Option<u32>> = rows.iter().map(|r| r.device_id.as_deref().and_then(|d| d.trim().parse::<u32>().ok())).collect();
    let bus_of = |r: &disks::DiskRow| r.spec.bus_type.clone();
    let any_numbered = numbered.iter().any(Option::is_some);
    let any_sata = rows.iter().zip(&numbered).any(|(r, n)| n.is_some() && bus_of(r).as_deref() == Some("SATA"));

    let devices = if any_numbered { bounded(KEY_DEVICE_MAP, device_map).unwrap_or_default() } else { HashMap::new() };
    let all_volumes = if any_numbered { bounded(KEY_VOLUMES, volumes).unwrap_or_default() } else { Vec::new() };
    let wmi_smart = if any_sata { read_wmi_smart(&devices) } else { WmiTables { tables: HashMap::new(), state: WmiSmart::Queried } };

    let mut out = Vec::with_capacity(rows.len());
    for (row, number) in rows.into_iter().zip(numbered) {
        let bus = bus_of(&row);
        let is_nvme = bus.as_deref() == Some("NVMe");
        let is_sata = bus.as_deref() == Some("SATA");
        let mut info = DiskInfo {
            disk_number: number,
            model: row.spec.model,
            size_bytes: row.spec.size_bytes,
            firmware: row.spec.firmware,
            interface: bus,
            pcie_gen: None,
            pcie_width: None,
            pcie_gen_max: None,
            pcie_width_max: None,
            sata_gbps: None,
            sata_gbps_max: None,
            logical_sector_bytes: None,
            physical_sector_bytes: None,
            trim_enabled: None,
            write_cache_enabled: None,
            volumes: Vec::new(),
            temp_warning_c: None,
            temp_critical_c: None,
            nvme_log: None,
            smart_status: SmartStatus::NotApplicable,
            smart_attributes: Vec::new(),
        };
        let Some(n) = number else {
            info.smart_status = resolve_smart_status(is_sata, false, false, wmi_smart.state, elevated, false);
            out.push(info);
            continue;
        };
        info.volumes = all_volumes.iter().filter(|(d, _)| *d == n).map(|(_, v)| v.clone()).collect();
        if is_nvme && let Some(node) = devices.get(&n) {
            let link = pcie_link(node.devinst);
            (info.pcie_gen, info.pcie_width, info.pcie_gen_max, info.pcie_width_max) =
                (link.gen_, link.width, link.gen_max, link.width_max);
        }
        let wmi_table = wmi_smart.tables.get(&n);
        let wmi_attributes = wmi_table
            .and_then(|(data, thr)| page_512(data).map(|d| parse_smart(d, thr.as_deref().and_then(page_512))))
            .unwrap_or_default();
        let io = bounded(n, move || probe_disk_io(n, is_nvme, is_sata, elevated, wmi_attributes));
        let io_failed = io.is_none();
        let io = io.unwrap_or_default();
        info.logical_sector_bytes = io.logical_sector;
        info.physical_sector_bytes = io.physical_sector;
        info.trim_enabled = io.trim;
        info.write_cache_enabled = io.write_cache;
        info.temp_warning_c = io.temp_warning;
        info.temp_critical_c = io.temp_critical;
        info.nvme_log = io.nvme_log;
        info.sata_gbps = io.sata_gbps;
        info.sata_gbps_max = io.sata_gbps_max;
        info.smart_status =
            resolve_smart_status(is_sata, !io.attributes.is_empty(), wmi_table.is_some(), wmi_smart.state, elevated, io_failed);
        info.smart_attributes = io.attributes;
        out.push(info);
    }
    Ok(out)
}

/// NVMe drives found by a plain `StorageDeviceProperty` query on `\\.\PhysicalDrive0..32` (desired access 0). Only the
/// first 40 bytes of the descriptor are requested, which leaves out the vendor, product and serial strings.
fn enumerate_nvme() -> Vec<u32> {
    (0..MAX_LIVE_DISKS)
        .filter(|n| {
            let Ok(h) = nvme::open(*n, 0) else { return false };
            query_property(&h, StorageDeviceProperty.0, 40).and_then(|b| descriptor_bus_type(&b)) == Some(BUS_TYPE_NVME)
        })
        .collect()
}

/// The cached NVMe drive list with when it was read and whether a listed drive failed to open since.
struct LiveDisks {
    at: Instant,
    disks: Vec<u32>,
    stale: bool,
}

static LIVE_DISKS: Mutex<Option<LiveDisks>> = Mutex::new(None);

fn live_disks() -> MutexGuard<'static, Option<LiveDisks>> {
    LIVE_DISKS.lock().unwrap_or_else(PoisonError::into_inner)
}

/// A listed drive whose health read failed (it opened, but the log did not come back) marks the list stale at most this
/// often, so a drive that keeps failing does not make every poll enumerate again.
const FAILED_RECHECK: Duration = Duration::from_secs(60);

/// When a failed health read last marked the list stale. Kept apart from the list, which a re-enumeration replaces.
static FAILED_MARK: Mutex<Option<Instant>> = Mutex::new(None);

/// Pure. Whether a failed health read may mark the list stale now: it has not within `FAILED_RECHECK`.
fn failed_mark_due(last: Option<Instant>, now: Instant) -> bool {
    last.is_none_or(|at| now.saturating_duration_since(at) >= FAILED_RECHECK)
}

/// Pure. Whether the NVMe drive list has to be read again: none yet, marked stale, or older than `LIVE_ENUM_EVERY`.
fn enum_due(cache: Option<(Instant, bool)>, now: Instant) -> bool {
    cache.is_none_or(|(at, stale)| stale || now.saturating_duration_since(at) >= LIVE_ENUM_EVERY)
}

/// Pure. The bounded-worker key of the live health read of disk `n`.
fn live_key(n: u32) -> u32 {
    LIVE_KEY_BASE + n
}

/// The NVMe disk numbers. A timed-out, failed or already running enumeration falls back to the stale list, or to an
/// empty one when there is none; the enumeration itself is bounded and its lock is not held while it runs.
fn nvme_disks() -> Vec<u32> {
    let (cache, listed) = {
        let g = live_disks();
        (g.as_ref().map(|c| (c.at, c.stale)), g.as_ref().map(|c| c.disks.clone()))
    };
    if !enum_due(cache, Instant::now()) {
        return listed.unwrap_or_default();
    }
    match bounded(KEY_LIVE_ENUM, enumerate_nvme) {
        Some(disks) => {
            *live_disks() = Some(LiveDisks { at: Instant::now(), disks: disks.clone(), stale: false });
            disks
        }
        None => listed.unwrap_or_default(),
    }
}

/// Pure. One drive's live entry: the parsed log, or `None` for any failure (never zeros).
fn disk_live_entry(disk_number: u32, outcome: Result<nvme::HealthRead, nvme::QueryError>) -> DiskLive {
    let health = match outcome {
        Ok(nvme::HealthRead::Payload(p)) => parse_health_log(&p),
        Ok(nvme::HealthRead::Failed | nvme::HealthRead::Gone) | Err(_) => None,
    };
    DiskLive { disk_number, health }
}

/// Blocking; never panics, never fails. The SMART / Health log of every NVMe drive, ordered by disk number. Does not
/// take the `disk_info` lock and uses its own bounded-worker keys, so a slow `disk_info` never stalls it.
pub(super) fn live() -> Vec<DiskLive> {
    let mut disks = nvme_disks();
    disks.sort_unstable();
    disks.dedup();
    let (mut gone, mut failed) = (false, false);
    let out = disks
        .into_iter()
        .map(|n| {
            let outcome = nvme::run_bounded_with(live_key(n), LIVE_TIMEOUT, move || nvme::read_health_only(n));
            gone |= matches!(outcome, Ok(nvme::HealthRead::Gone));
            failed |= matches!(outcome, Ok(nvme::HealthRead::Failed));
            disk_live_entry(n, outcome)
        })
        .collect();
    let now = Instant::now();
    if failed && !gone {
        // Only a drive that opens but returns no log; rate-limited so a persistent failure is not re-enumerated every poll.
        let mut mark = FAILED_MARK.lock().unwrap_or_else(PoisonError::into_inner);
        if failed_mark_due(*mark, now) {
            *mark = Some(now);
        } else {
            failed = false;
        }
    }
    if (gone || failed)
        && let Some(c) = live_disks().as_mut()
    {
        c.stale = true;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn health_buf() -> Vec<u8> {
        let mut b = vec![0u8; 512];
        b[0] = 0b100;
        b[1..3].copy_from_slice(&313u16.to_le_bytes());
        b[3] = 99;
        b[4] = 10;
        b[5] = 4;
        b[32..48].copy_from_slice(&1000u128.to_le_bytes());
        b[48..64].copy_from_slice(&u128::MAX.to_le_bytes());
        b[64..80].copy_from_slice(&11u128.to_le_bytes());
        b[80..96].copy_from_slice(&12u128.to_le_bytes());
        b[96..112].copy_from_slice(&13u128.to_le_bytes());
        b[112..128].copy_from_slice(&14u128.to_le_bytes());
        b[128..144].copy_from_slice(&15u128.to_le_bytes());
        b[144..160].copy_from_slice(&16u128.to_le_bytes());
        b[160..176].copy_from_slice(&17u128.to_le_bytes());
        b[176..192].copy_from_slice(&18u128.to_le_bytes());
        b[192..196].copy_from_slice(&19u32.to_le_bytes());
        b[196..200].copy_from_slice(&20u32.to_le_bytes());
        b[200..202].copy_from_slice(&310u16.to_le_bytes());
        b[204..206].copy_from_slice(&320u16.to_le_bytes());
        b[214..216].copy_from_slice(&330u16.to_le_bytes());
        b[216..220].copy_from_slice(&21u32.to_le_bytes());
        b[220..224].copy_from_slice(&22u32.to_le_bytes());
        b[224..228].copy_from_slice(&23u32.to_le_bytes());
        b[228..232].copy_from_slice(&24u32.to_le_bytes());
        b
    }

    #[test]
    fn health_log_fields() {
        let h = parse_health_log(&health_buf()).unwrap();
        assert_eq!((h.critical_warning, h.composite_temp_c), (4, Some(40)));
        assert_eq!((h.available_spare_pct, h.spare_threshold_pct, h.percentage_used), (99, 10, 4));
        assert_eq!((h.data_units_read, h.data_units_written), (1000, u64::MAX));
        assert_eq!((h.host_read_commands, h.host_write_commands, h.controller_busy_minutes), (11, 12, 13));
        assert_eq!((h.power_cycles, h.power_on_hours, h.unsafe_shutdowns), (14, 15, 16));
        assert_eq!((h.media_errors, h.error_log_entries), (17, 18));
        assert_eq!((h.warning_temp_minutes, h.critical_temp_minutes), (19, 20));
        assert_eq!((h.thermal_transitions_1, h.thermal_transitions_2, h.thermal_time_1_s, h.thermal_time_2_s), (21, 22, 23, 24));
        // Sensors 1, 3 and 8 are present; the zero ones are dropped.
        let sensors: Vec<(u8, i32)> = h.temp_sensors.iter().map(|s| (s.index, s.temp_c)).collect();
        assert_eq!(sensors, vec![(1, 37), (3, 47), (8, 57)]);
    }

    #[test]
    fn health_log_zero_temperature_and_short() {
        let mut b = health_buf();
        b[1..3].fill(0);
        assert_eq!(parse_health_log(&b).unwrap().composite_temp_c, None);
        assert!(parse_health_log(&b[..231]).is_none());
        assert!(parse_health_log(&b[..232]).is_some());
        assert!(parse_health_log(&[]).is_none());
    }

    fn desc(size: u32, len: usize) -> Vec<u8> {
        let mut b = vec![0u8; len];
        b[4..8].copy_from_slice(&size.to_le_bytes());
        b
    }

    #[test]
    fn alignment() {
        let mut b = desc(28, 28);
        b[16..20].copy_from_slice(&512u32.to_le_bytes());
        b[20..24].copy_from_slice(&4096u32.to_le_bytes());
        assert_eq!(parse_alignment(&b), (Some(512), Some(4096)));
        b[20..24].fill(0);
        assert_eq!(parse_alignment(&b), (Some(512), None));
        let mut small = desc(16, 28);
        small[16..20].copy_from_slice(&512u32.to_le_bytes());
        assert_eq!(parse_alignment(&small), (None, None));
        assert_eq!(parse_alignment(&b[..20]), (Some(512), None));
        assert_eq!(parse_alignment(&[]), (None, None));
    }

    #[test]
    fn trim_and_write_cache() {
        let mut t = vec![0u8; 12];
        assert_eq!(parse_trim(&t), Some(false));
        t[8] = 1;
        assert_eq!(parse_trim(&t), Some(true));
        assert_eq!(parse_trim(&t[..8]), None);
        let mut w = vec![0u8; 28];
        assert_eq!(parse_write_cache(&w), None);
        w[12..16].copy_from_slice(&1u32.to_le_bytes());
        assert_eq!(parse_write_cache(&w), Some(false));
        w[12..16].copy_from_slice(&2u32.to_le_bytes());
        assert_eq!(parse_write_cache(&w), Some(true));
        w[12..16].copy_from_slice(&3u32.to_le_bytes());
        assert_eq!(parse_write_cache(&w), None);
        assert_eq!(parse_write_cache(&w[..15]), None);
    }

    #[test]
    fn temperature_descriptor() {
        let mut b = vec![0u8; 32];
        b[8..10].copy_from_slice(&85i16.to_le_bytes());
        b[10..12].copy_from_slice(&70i16.to_le_bytes());
        assert_eq!(parse_temperature_desc(&b), (Some(70), Some(85)));
        b[8..10].copy_from_slice(&i16::MIN.to_le_bytes());
        b[10..12].copy_from_slice(&0i16.to_le_bytes());
        assert_eq!(parse_temperature_desc(&b), (None, None));
        b[8..10].copy_from_slice(&201i16.to_le_bytes());
        b[10..12].copy_from_slice(&(-41i16).to_le_bytes());
        assert_eq!(parse_temperature_desc(&b), (None, None));
        b[8..10].copy_from_slice(&200i16.to_le_bytes());
        b[10..12].copy_from_slice(&(-40i16).to_le_bytes());
        assert_eq!(parse_temperature_desc(&b), (Some(-40), Some(200)));
        assert_eq!(parse_temperature_desc(&b[..11]), (None, Some(200)));
    }

    #[test]
    fn identify_thresholds() {
        let mut b = vec![0u8; 4096];
        b[266..268].copy_from_slice(&343u16.to_le_bytes());
        b[268..270].copy_from_slice(&353u16.to_le_bytes());
        assert_eq!(parse_identify_thresholds(&b), (Some(70), Some(80)));
        b[266..268].fill(0);
        assert_eq!(parse_identify_thresholds(&b), (None, Some(80)));
        assert_eq!(parse_identify_thresholds(&b[..267]), (None, None));
    }

    #[test]
    fn pcie_codes() {
        assert_eq!(pcie_gen_from_speed(1), Some(1));
        assert_eq!(pcie_gen_from_speed(4), Some(4));
        assert_eq!(pcie_gen_from_speed(6), Some(6));
        assert_eq!(pcie_gen_from_speed(0), None);
        assert_eq!(pcie_gen_from_speed(7), None);
        assert_eq!(pcie_gen_from_speed(260), None);
        assert_eq!(pcie_width(4), Some(4));
        assert_eq!(pcie_width(32), Some(32));
        assert_eq!(pcie_width(0), None);
        assert_eq!(pcie_width(33), None);
    }

    fn identify_words(w76: u16, w77: u16) -> Vec<u8> {
        let mut b = vec![0u8; 512];
        b[152..154].copy_from_slice(&w76.to_le_bytes());
        b[154..156].copy_from_slice(&w77.to_le_bytes());
        b
    }

    #[test]
    fn sata_speed_words() {
        // Supports Gen1..Gen3, running at Gen3.
        assert_eq!(parse_ata_identify_sata(&identify_words(0b1110, 0b0110)), (Some(6.0), Some(6.0)));
        // Supports Gen1..Gen2, running at Gen1.
        assert_eq!(parse_ata_identify_sata(&identify_words(0b0110, 0b0010)), (Some(1.5), Some(3.0)));
        assert_eq!(parse_ata_identify_sata(&identify_words(0b0010, 0b0100)), (Some(3.0), Some(1.5)));
        // Absent / not-implemented words.
        assert_eq!(parse_ata_identify_sata(&identify_words(0, 0)), (None, None));
        assert_eq!(parse_ata_identify_sata(&identify_words(0xFFFF, 0xFFFF)), (None, None));
        assert_eq!(parse_ata_identify_sata(&identify_words(0b1000, 0b1000)), (None, Some(6.0)));
        assert_eq!(parse_ata_identify_sata(&[0u8; 100]), (None, None));
    }

    fn smart_page(entries: &[(u8, u16, u8, u8, u64)]) -> [u8; 512] {
        let mut p = [0u8; 512];
        p[0] = 0x10;
        for (i, (id, flags, cur, worst, raw)) in entries.iter().enumerate() {
            let at = 2 + i * 12;
            p[at] = *id;
            p[at + 1..at + 3].copy_from_slice(&flags.to_le_bytes());
            p[at + 3] = *cur;
            p[at + 4] = *worst;
            p[at + 5..at + 11].copy_from_slice(&raw.to_le_bytes()[..6]);
        }
        p
    }

    fn threshold_page(entries: &[(u8, u8)]) -> [u8; 512] {
        let mut p = [0u8; 512];
        for (i, (id, thr)) in entries.iter().enumerate() {
            p[2 + i * 12] = *id;
            p[3 + i * 12] = *thr;
        }
        p
    }

    #[test]
    fn smart_table() {
        let data = smart_page(&[
            (5, 0x0033, 100, 100, 0),
            (0, 0, 9, 9, 9),
            (9, 0x0032, 97, 97, 0x0001_0000_0000 + 1234),
            (200, 0x0002, 50, 40, 7),
        ]);
        let thr = threshold_page(&[(5, 36), (9, 0)]);
        let a = parse_smart(&data, Some(&thr));
        assert_eq!(a.iter().map(|x| x.id).collect::<Vec<_>>(), vec![5, 9, 200]);
        assert_eq!(a[0].name.as_deref(), Some("Reallocated sectors count"));
        assert!(a[0].pre_fail);
        assert_eq!((a[0].current, a[0].worst, a[0].threshold, a[0].raw), (100, 100, Some(36), 0));
        assert_eq!(a[1].name.as_deref(), Some("Power-on hours"));
        assert!(!a[1].pre_fail);
        assert_eq!(a[1].flags, 0x0032);
        assert_eq!(a[1].raw, 0x0001_0000_0000 + 1234);
        assert_eq!(a[1].threshold, Some(0));
        // 200 is known; id missing from the thresholds page -> None.
        assert_eq!(a[2].threshold, None);
        // Without a thresholds page every threshold is None.
        assert!(parse_smart(&data, None).iter().all(|x| x.threshold.is_none()));
    }

    #[test]
    fn smart_raw_is_48_bit_and_unknown_id_has_no_name() {
        let mut data = smart_page(&[(254, 0, 1, 1, 0)]);
        data[2 + 5..2 + 11].fill(0xFF);
        data[2 + 11] = 0xAA; // reserved byte after the raw value is not part of it
        let a = parse_smart(&data, None);
        assert_eq!(a[0].raw, 0x0000_FFFF_FFFF_FFFF);
        assert_eq!(a[0].name, None);
    }

    #[test]
    fn disk_extents() {
        let mut b = vec![0u8; 8 + 24 * 2];
        b[0..4].copy_from_slice(&2u32.to_le_bytes());
        b[8..12].copy_from_slice(&3u32.to_le_bytes());
        b[8 + 24..12 + 24].copy_from_slice(&5u32.to_le_bytes());
        assert_eq!(parse_disk_extents(&b), vec![3, 5]);
        // The count claims more entries than the buffer holds.
        b[0..4].copy_from_slice(&9u32.to_le_bytes());
        assert_eq!(parse_disk_extents(&b), vec![3, 5]);
        assert!(parse_disk_extents(&[1, 0]).is_empty());
        let mut huge = vec![0u8; 8];
        huge[0..4].copy_from_slice(&u32::MAX.to_le_bytes());
        assert!(parse_disk_extents(&huge).is_empty());
    }

    #[test]
    fn instance_suffix() {
        assert_eq!(strip_instance_suffix(r"SCSI\Disk&Ven_ATA\4&1&0&000000_0"), r"SCSI\Disk&Ven_ATA\4&1&0&000000");
        assert_eq!(strip_instance_suffix(r"X\Y_12"), r"X\Y");
        assert_eq!(strip_instance_suffix(r"X\Ven_ATA"), r"X\Ven_ATA");
        assert_eq!(strip_instance_suffix("A_"), "A_");
        assert_eq!(strip_instance_suffix(""), "");
    }

    #[test]
    fn smart_status_table() {
        use SmartStatus::{NeedsAdmin, NotApplicable, NotReported, Ok};
        use WmiSmart::{Denied, Queried};
        assert_eq!(resolve_smart_status(false, false, false, Queried, true, false), NotApplicable);
        assert_eq!(resolve_smart_status(false, true, true, Queried, true, false), NotApplicable);
        assert_eq!(resolve_smart_status(true, true, true, Queried, false, false), Ok);
        assert_eq!(resolve_smart_status(true, false, false, Denied, false, false), NeedsAdmin);
        assert_eq!(resolve_smart_status(true, false, false, Queried, false, false), NeedsAdmin);
        assert_eq!(resolve_smart_status(true, false, false, Queried, true, false), NotReported);
        assert_eq!(resolve_smart_status(true, false, true, Queried, true, false), NotReported);
        assert_eq!(resolve_smart_status(true, false, false, WmiSmart::Failed, true, false), SmartStatus::Failed);
        assert_eq!(resolve_smart_status(true, false, false, Denied, true, false), SmartStatus::Failed);
        assert_eq!(resolve_smart_status(true, false, false, Queried, true, true), SmartStatus::Failed);
    }

    #[test]
    fn wmi_error_classification() {
        assert_eq!(wmi_error_state("HRESULT(0x80041003)"), WmiSmart::Denied);
        assert_eq!(wmi_error_state("HRESULT(0x80070005)"), WmiSmart::Denied);
        assert_eq!(wmi_error_state("HRESULT(0x8004100E)"), WmiSmart::Failed);
        assert_eq!(wmi_error_state("timed out"), WmiSmart::Failed);
    }

    #[test]
    fn only_whitelisted_ata_reads_are_built() {
        assert_eq!(ata_read_regs(0xEC, 0), Some([0, 1, 1, 0, 0, 0xA0, 0xEC, 0]));
        assert_eq!(ata_read_regs(0xB0, 0xD0), Some([0xD0, 1, 1, 0x4F, 0xC2, 0xA0, 0xB0, 0]));
        assert_eq!(ata_read_regs(0xB0, 0xD1), Some([0xD1, 1, 1, 0x4F, 0xC2, 0xA0, 0xB0, 0]));
        // Every other command / feature pair is rejected: SMART enable/disable/save (D8, D9, D3), execute
        // off-line immediate (D4), return status (DA), identify with a feature, writes and erases.
        for feature in 0..=255u8 {
            if feature != 0xD0 && feature != 0xD1 {
                assert_eq!(ata_read_regs(0xB0, feature), None, "SMART feature {feature:#x}");
            }
            if feature != 0 {
                assert_eq!(ata_read_regs(0xEC, feature), None);
            }
        }
        for command in 0..=255u8 {
            if command != 0xEC && command != 0xB0 {
                for feature in [0u8, 0xD0, 0xD1] {
                    assert_eq!(ata_read_regs(command, feature), None, "command {command:#x}");
                }
            }
        }
    }

    #[test]
    fn page_512_needs_a_full_page() {
        assert!(page_512(&[0u8; 511]).is_none());
        assert!(page_512(&[0u8; 512]).is_some());
        assert!(page_512(&[0u8; 600]).is_some());
    }

    /// Which SATA path answers on this PC: the access-0 ATA identify query and the WMI SMART tables.
    fn print_sata_paths(numbers: &[u32]) {
        let _com = ComGuard::new().expect("COM");
        let devices = device_map();
        let wmi = read_wmi_smart(&devices);
        println!("sata paths: wmi state={:?} tables for disks {:?}", wmi.state, wmi.tables.keys().collect::<Vec<_>>());
        for n in numbers {
            let identify = nvme::open(*n, 0).map(|h| {
                nvme::run_protocol_query(&h, ProtocolTypeAta.0, StorageDeviceProtocolSpecificProperty.0, AtaDataTypeIdentify.0, 0, 512)
                    .map(|b| parse_ata_identify_sata(&b))
            });
            println!("sata paths: disk {n} access-0 ATA identify (current, max) = {identify:?}");
            if is_elevated() {
                let mut io = DiskIo::default();
                sata_fallback(*n, &mut io);
                println!(
                    "sata paths: disk {n} elevated SMART_RCV_DRIVE_DATA fallback: gbps=({:?}, {:?}) attributes={}",
                    io.sata_gbps,
                    io.sata_gbps_max,
                    io.attributes.len()
                );
            }
        }
    }

    #[test]
    #[ignore = "reads the live machine; run unelevated and with sudo"]
    fn disk_info_live() {
        let start = Instant::now();
        let result = super::super::disk_info();
        let ms = start.elapsed().as_millis();
        match result {
            Err(e) => println!("disk_info_live: Err({e}) in {ms} ms"),
            Ok(disks) => {
                println!("disk_info_live: elevated={} disks={} elapsed_ms={ms}", is_elevated(), disks.len());
                let sata: Vec<u32> = disks.iter().filter(|d| d.interface.as_deref() == Some("SATA")).filter_map(|d| d.disk_number).collect();
                print_sata_paths(&sata);
                for d in &disks {
                    println!("{:?}", DiskInfo { smart_attributes: Vec::new(), ..d.clone() });
                    println!("  smart attributes: {}", d.smart_attributes.len());
                    for a in &d.smart_attributes {
                        println!("    {a:?}");
                    }
                }
            }
        }
    }

    /// A 36-byte STORAGE_DEVICE_DESCRIPTOR prefix with the given bus type (the string offsets are never read).
    fn descriptor(bus: u32) -> Vec<u8> {
        let mut b = vec![0u8; 36];
        b[0..4].copy_from_slice(&36u32.to_le_bytes()); // Version
        b[4..8].copy_from_slice(&120u32.to_le_bytes()); // Size
        b[8] = 0; // DeviceType
        b[10] = 0; // RemovableMedia
        b[12..16].copy_from_slice(&40u32.to_le_bytes()); // VendorIdOffset
        b[16..20].copy_from_slice(&50u32.to_le_bytes()); // ProductIdOffset
        b[24..28].copy_from_slice(&90u32.to_le_bytes()); // SerialNumberOffset
        b[28..32].copy_from_slice(&bus.to_le_bytes());
        b
    }

    #[test]
    fn descriptor_bus_type_reads_offset_28() {
        assert_eq!(descriptor_bus_type(&descriptor(17)), Some(17));
        assert_eq!(descriptor_bus_type(&descriptor(11)), Some(11));
        // Exactly 32 bytes are enough; the strings behind are not needed.
        assert_eq!(descriptor_bus_type(&descriptor(17)[..32]), Some(17));
        // The constant is the `windows` crate's BusTypeNvme.
        assert_eq!(BUS_TYPE_NVME as i32, windows::Win32::Storage::FileSystem::BusTypeNvme.0);
        // Header-only and short answers: no bus type.
        assert_eq!(descriptor_bus_type(&descriptor(17)[..31]), None);
        assert_eq!(descriptor_bus_type(&descriptor(17)[..8]), None);
        assert_eq!(descriptor_bus_type(&[]), None);
    }

    #[test]
    fn descriptor_layout_matches_the_windows_struct() {
        use std::mem::offset_of;
        use windows::Win32::System::Ioctl::STORAGE_DEVICE_DESCRIPTOR;
        assert_eq!(offset_of!(STORAGE_DEVICE_DESCRIPTOR, BusType), 28);
        assert_eq!(offset_of!(STORAGE_DEVICE_DESCRIPTOR, SerialNumberOffset), 24);
        assert_eq!(offset_of!(STORAGE_DEVICE_DESCRIPTOR, RawPropertiesLength), DESCRIPTOR_BUS_END);
    }

    #[test]
    fn live_keys_have_a_range_of_their_own() {
        let snapshot = [KEY_DEVICE_MAP, KEY_VOLUMES, KEY_LIVE_ENUM];
        for n in 0..MAX_LIVE_DISKS {
            let k = live_key(n);
            assert_ne!(k, n);
            assert!(!snapshot.contains(&k), "live key {k} collides");
            // Clear of the keys the nvme tests and the real disk numbers use, and of the enumeration keys.
            assert!(k < u32::MAX - 102 && k > 1_000_000, "live key {k} out of range");
        }
        assert_eq!(live_key(0), LIVE_KEY_BASE);
        const { assert!(KEY_LIVE_ENUM != KEY_DEVICE_MAP && KEY_LIVE_ENUM != KEY_VOLUMES) };
    }

    #[test]
    fn a_held_live_read_does_not_block_the_snapshot_probe_of_that_disk() {
        let n = 29;
        // The live key of disk 29 stays busy until the test releases it (no sleeping closure, no wall-clock margin).
        let (release, hold) = std::sync::mpsc::channel::<()>();
        let held = nvme::run_bounded_with(live_key(n), Duration::from_millis(30), move || {
            let _ = hold.recv();
        });
        assert!(matches!(held, Err(nvme::QueryError::TimedOut)));
        // Another live read of the same disk is skipped ...
        assert!(matches!(nvme::run_bounded_with(live_key(n), Duration::from_millis(30), || 1), Err(nvme::QueryError::TimedOut)));
        // ... but the snapshot key of that disk is free.
        assert_eq!(nvme::run_bounded_with(n, Duration::from_secs(2), || 7).unwrap(), 7);
        // Release the held read, then wait until its key is free again.
        release.send(()).unwrap();
        let start = Instant::now();
        let mut result = None;
        while start.elapsed() < Duration::from_secs(10) {
            match nvme::run_bounded_with(live_key(n), Duration::from_secs(2), || 2) {
                Ok(v) => {
                    result = Some(v);
                    break;
                }
                Err(_) => std::thread::sleep(Duration::from_millis(10)),
            }
        }
        assert_eq!(result, Some(2));
    }

    #[test]
    fn a_failing_drive_marks_the_list_stale_at_most_once_a_minute() {
        let t0 = Instant::now();
        assert!(failed_mark_due(None, t0));
        assert!(!failed_mark_due(Some(t0), t0 + Duration::from_secs(5)));
        assert!(!failed_mark_due(Some(t0), t0 + Duration::from_secs(59)));
        assert!(failed_mark_due(Some(t0), t0 + Duration::from_secs(60)));
    }

    #[test]
    fn a_failed_live_read_is_none_never_zeros() {
        let ok = disk_live_entry(3, Ok(nvme::HealthRead::Payload(health_buf())));
        assert_eq!(ok.disk_number, 3);
        assert_eq!(ok.health.as_ref().and_then(|h| h.composite_temp_c), Some(40));
        for outcome in [
            Err(nvme::QueryError::TimedOut),
            Err(nvme::QueryError::AccessDenied),
            Err(nvme::QueryError::Failed("probe panicked".to_owned())),
            Ok(nvme::HealthRead::Failed),
            Ok(nvme::HealthRead::Gone),
            Ok(nvme::HealthRead::Payload(vec![0; 100])),
            Ok(nvme::HealthRead::Payload(Vec::new())),
        ] {
            let e = disk_live_entry(5, outcome);
            assert_eq!((e.disk_number, e.health), (5, None));
        }
    }

    #[test]
    fn the_nvme_list_is_read_again_when_due() {
        let t0 = Instant::now();
        assert!(enum_due(None, t0));
        assert!(!enum_due(Some((t0, false)), t0 + Duration::from_secs(299)));
        assert!(enum_due(Some((t0, false)), t0 + Duration::from_secs(300)));
        // A listed drive that failed to open forces the next sample to look again.
        assert!(enum_due(Some((t0, true)), t0 + Duration::from_secs(1)));
    }

    /// Live probe of `disk_live`'s enumeration on the real machine: the bus type of every PhysicalDrive.
    #[test]
    #[ignore = "reads the live machine"]
    fn live_enumeration_probe() {
        for n in 0..MAX_LIVE_DISKS {
            let Ok(h) = nvme::open(n, 0) else { continue };
            for len in [40usize, 64, 1024] {
                let b = query_property(&h, StorageDeviceProperty.0, len);
                println!("PhysicalDrive{n}: out_len={len} returned={:?} bus={:?}", b.as_ref().map(Vec::len), b.as_deref().and_then(descriptor_bus_type));
            }
        }
        println!("enumerate_nvme = {:?}", enumerate_nvme());
    }
}
