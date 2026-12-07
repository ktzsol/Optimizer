//! PCI device enumeration through SetupAPI (read-only).

use core_types::AppError;
use windows::Win32::Devices::DeviceAndDriverInstallation::{
    DIGCF_ALLCLASSES, DIGCF_PRESENT, HDEVINFO, SP_DEVINFO_DATA, SetupDiDestroyDeviceInfoList, SetupDiEnumDeviceInfo,
    SetupDiGetClassDevsW, SetupDiGetDevicePropertyW,
};
use windows::Win32::Devices::Properties::{
    DEVPKEY_Device_Class, DEVPKEY_Device_DeviceDesc, DEVPKEY_Device_FriendlyName, DEVPKEY_Device_InstanceId,
    DEVPKEY_Device_LocationInfo, DEVPKEY_Device_Manufacturer, DEVPKEY_Device_ProblemCode, DEVPKEY_Device_Service,
    DEVPROP_TYPE_STRING, DEVPROP_TYPE_UINT32, DEVPROPTYPE,
};
use windows::Win32::Foundation::{DEVPROPKEY, ERROR_NO_MORE_ITEMS};
use windows::core::{GUID, w};

/// `DEVPKEY_PciDevice_InterruptSupport` (pciprop.h: seed {3AB22E31-8264-4b4e-9AF5-A8D2D8E33E62}, pid 14).
const PCI_INTERRUPT_SUPPORT: DEVPROPKEY =
    DEVPROPKEY { fmtid: GUID::from_u128(0x3ab22e31_8264_4b4e_9af5_a8d2d8e33e62), pid: 14 };
/// `DEVPKEY_PciDevice_InterruptMessageMaximum` (pciprop.h: same seed, pid 15).
const PCI_INTERRUPT_MESSAGE_MAXIMUM: DEVPROPKEY =
    DEVPROPKEY { fmtid: GUID::from_u128(0x3ab22e31_8264_4b4e_9af5_a8d2d8e33e62), pid: 15 };

/// What SetupAPI reports about one device, before resources and registry values are added.
pub struct RawDevice {
    pub dev_inst: u32,
    pub id: String,
    pub name: String,
    pub class: Option<String>,
    pub service: Option<String>,
    pub manufacturer: Option<String>,
    pub location: Option<String>,
    pub problem_code: Option<u32>,
    pub support_bits: Option<u32>,
    pub max_messages: Option<u32>,
}

/// Owns an `HDEVINFO` and destroys it on drop.
struct DevInfoSet(HDEVINFO);

impl Drop for DevInfoSet {
    fn drop(&mut self) {
        // SAFETY: the handle came from SetupDiGetClassDevsW and is destroyed exactly once.
        unsafe {
            let _ = SetupDiDestroyDeviceInfoList(self.0);
        }
    }
}

fn property(set: HDEVINFO, data: &SP_DEVINFO_DATA, key: &DEVPROPKEY) -> Option<(DEVPROPTYPE, Vec<u8>)> {
    let mut ty = DEVPROPTYPE(0);
    let mut required = 0u32;
    // SAFETY: size query with no buffer; all pointers refer to live locals.
    // The call is expected to fail with ERROR_INSUFFICIENT_BUFFER, so its result is ignored.
    unsafe {
        let _ = SetupDiGetDevicePropertyW(set, data, key, &mut ty, None, Some(&mut required), 0);
    }
    if required == 0 || required > 64 * 1024 {
        return None;
    }
    let mut buf = vec![0u8; required as usize];
    // SAFETY: `buf` is `required` bytes long and outlives the call.
    unsafe { SetupDiGetDevicePropertyW(set, data, key, &mut ty, Some(&mut buf), Some(&mut required), 0) }.ok()?;
    buf.truncate((required as usize).min(buf.len()));
    Some((ty, buf))
}

fn string_prop(set: HDEVINFO, data: &SP_DEVINFO_DATA, key: &DEVPROPKEY) -> Option<String> {
    let (ty, bytes) = property(set, data, key)?;
    if ty != DEVPROP_TYPE_STRING {
        return None;
    }
    let units: Vec<u16> = bytes.as_chunks::<2>().0.iter().map(|c| u16::from_le_bytes(*c)).collect();
    let end = units.iter().position(|u| *u == 0).unwrap_or(units.len());
    let text = String::from_utf16_lossy(&units[..end]);
    let text = text.trim();
    (!text.is_empty()).then(|| text.to_owned())
}

fn u32_prop(set: HDEVINFO, data: &SP_DEVINFO_DATA, key: &DEVPROPKEY) -> Option<u32> {
    let (ty, bytes) = property(set, data, key)?;
    if ty != DEVPROP_TYPE_UINT32 {
        return None;
    }
    Some(u32::from_le_bytes(bytes.get(..4)?.try_into().ok()?))
}

/// Enumerates present devices under the PCI enumerator. Devices without an instance id are skipped.
pub fn enumerate() -> Result<Vec<RawDevice>, AppError> {
    // SAFETY: plain query call; the returned handle is owned by `DevInfoSet`.
    let set = unsafe { SetupDiGetClassDevsW(None, w!("PCI"), None, DIGCF_ALLCLASSES | DIGCF_PRESENT) }
        .map_err(|e| AppError::Os(format!("SetupDiGetClassDevsW failed: {e}")))?;
    let set = DevInfoSet(set);

    let mut out = Vec::new();
    let mut index = 0u32;
    loop {
        let mut data = SP_DEVINFO_DATA { cbSize: size_of::<SP_DEVINFO_DATA>() as u32, ..Default::default() };
        // SAFETY: `data.cbSize` is set; `data` outlives the call.
        match unsafe { SetupDiEnumDeviceInfo(set.0, index, &mut data) } {
            Ok(()) => {}
            Err(e) if e.code() == ERROR_NO_MORE_ITEMS.to_hresult() => break,
            Err(e) => return Err(AppError::Os(format!("SetupDiEnumDeviceInfo failed: {e}"))),
        }
        index += 1;
        let Some(id) = string_prop(set.0, &data, &DEVPKEY_Device_InstanceId) else { continue };
        let name = string_prop(set.0, &data, &DEVPKEY_Device_FriendlyName)
            .or_else(|| string_prop(set.0, &data, &DEVPKEY_Device_DeviceDesc))
            .unwrap_or_else(|| id.clone());
        out.push(RawDevice {
            dev_inst: data.DevInst,
            name,
            class: string_prop(set.0, &data, &DEVPKEY_Device_Class),
            service: string_prop(set.0, &data, &DEVPKEY_Device_Service),
            manufacturer: string_prop(set.0, &data, &DEVPKEY_Device_Manufacturer),
            location: string_prop(set.0, &data, &DEVPKEY_Device_LocationInfo),
            problem_code: u32_prop(set.0, &data, &DEVPKEY_Device_ProblemCode).filter(|c| *c != 0),
            support_bits: u32_prop(set.0, &data, &PCI_INTERRUPT_SUPPORT),
            max_messages: u32_prop(set.0, &data, &PCI_INTERRUPT_MESSAGE_MAXIMUM),
            id,
        });
    }
    Ok(out)
}
