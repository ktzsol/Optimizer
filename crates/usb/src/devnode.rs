//! Devnode identity through SetupAPI / CfgMgr32 (read-only), matched to ports by driver key.

use std::collections::HashMap;

use core_types::UsbPowerState;
use windows::Win32::Devices::DeviceAndDriverInstallation::{
    CM_DEVNODE_STATUS_FLAGS, CM_Get_Child, CM_Get_Device_ID_Size, CM_Get_Device_IDW, CM_Get_Parent, CM_Get_DevNode_Status, CM_PROB, CM_Get_Sibling, CR_SUCCESS, DIGCF_ALLCLASSES, DIGCF_PRESENT, HDEVINFO, SP_DEVINFO_DATA,
    SetupDiDestroyDeviceInfoList, SetupDiEnumDeviceInfo, SetupDiGetClassDevsW, SetupDiGetDevicePropertyW,
};
use windows::Win32::Devices::Properties::{
    DEVPKEY_Device_BusReportedDeviceDesc, DEVPKEY_Device_DeviceDesc, DEVPKEY_Device_Driver, DEVPKEY_Device_FriendlyName,
    DEVPKEY_Device_InstanceId, DEVPKEY_Device_Manufacturer, DEVPKEY_Device_PowerData, DEVPKEY_Device_Service, DEVPROP_TYPE_BINARY,
    DEVPROP_TYPE_STRING, DEVPROPTYPE,
};
use windows::Win32::Foundation::{DEVPROPKEY, ERROR_NO_MORE_ITEMS};
use windows::core::PCWSTR;

use crate::model::utf16_tail;

/// `DN_HAS_PROBLEM` from cfg.h.
const DN_HAS_PROBLEM: u32 = 0x0000_0400;
const MAX_FUNCTIONS: usize = 16;
const MAX_CHILD_WALK: usize = 256;

/// Owns an `HDEVINFO` and destroys it on drop.
pub(crate) struct DevInfoSet(pub(crate) HDEVINFO);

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
    // SAFETY: size query with no buffer; all pointers refer to live locals. Failure with
    // ERROR_INSUFFICIENT_BUFFER is expected, so the result is ignored.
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

pub(crate) fn string_prop(set: HDEVINFO, data: &SP_DEVINFO_DATA, key: &DEVPROPKEY) -> Option<String> {
    let (ty, bytes) = property(set, data, key)?;
    if ty != DEVPROP_TYPE_STRING {
        return None;
    }
    utf16_tail(&bytes, 0).map(|s| s.trim().to_owned()).filter(|s| !s.is_empty())
}

pub(crate) fn controller_name(set: HDEVINFO, data: &SP_DEVINFO_DATA) -> String {
    string_prop(set, data, &DEVPKEY_Device_FriendlyName)
        .or_else(|| string_prop(set, data, &DEVPKEY_Device_DeviceDesc))
        .unwrap_or_else(|| "USB host controller".to_owned())
}

/// Identity of a matched devnode.
#[derive(Default)]
pub(crate) struct DevInfo {
    pub name: Option<String>,
    pub manufacturer: Option<String>,
    pub instance_id: Option<String>,
    pub service: Option<String>,
    pub problem_code: Option<u32>,
    pub power_state: Option<UsbPowerState>,
    pub functions: Vec<String>,
}

/// All present devnodes, indexed by driver key (lowercase) and by `DevInst`.
pub(crate) struct DevIndex {
    set: Option<DevInfoSet>,
    by_driver: HashMap<String, u32>,
    by_inst: HashMap<u32, SP_DEVINFO_DATA>,
}

impl DevIndex {
    pub(crate) fn empty() -> DevIndex {
        DevIndex { set: None, by_driver: HashMap::new(), by_inst: HashMap::new() }
    }

    /// Built once per `collect()`. `Err` carries a short reason when enumeration is impossible.
    pub(crate) fn build() -> Result<DevIndex, String> {
        // SAFETY: plain query call; the returned handle is owned by `DevInfoSet`.
        let set = unsafe { SetupDiGetClassDevsW(None, PCWSTR::null(), None, DIGCF_ALLCLASSES | DIGCF_PRESENT) }
            .map_err(|e| format!("SetupDiGetClassDevsW failed: {e}"))?;
        let set = DevInfoSet(set);
        let mut by_driver = HashMap::new();
        let mut by_inst = HashMap::new();
        let mut index = 0u32;
        loop {
            let mut data = SP_DEVINFO_DATA { cbSize: size_of::<SP_DEVINFO_DATA>() as u32, ..Default::default() };
            // SAFETY: `data.cbSize` is set; `data` outlives the call.
            match unsafe { SetupDiEnumDeviceInfo(set.0, index, &mut data) } {
                Ok(()) => {}
                Err(e) if e.code() == ERROR_NO_MORE_ITEMS.to_hresult() => break,
                Err(e) => return Err(format!("SetupDiEnumDeviceInfo failed: {e}")),
            }
            index += 1;
            by_inst.insert(data.DevInst, data);
            if let Some(key) = string_prop(set.0, &data, &DEVPKEY_Device_Driver) {
                by_driver.insert(key.to_lowercase(), data.DevInst);
            }
        }
        Ok(DevIndex { set: Some(set), by_driver, by_inst })
    }

    /// Identity of the devnode owning `driver_key`, if present.
    pub(crate) fn lookup(&self, driver_key: &str) -> Option<DevInfo> {
        let set = self.set.as_ref()?.0;
        let inst = *self.by_driver.get(&driver_key.to_lowercase())?;
        let data = self.by_inst.get(&inst)?;
        let mut problem = CM_PROB(0);
        let mut status = CM_DEVNODE_STATUS_FLAGS(0);
        // SAFETY: both out pointers refer to live locals.
        let cr = unsafe { CM_Get_DevNode_Status(&mut status, &mut problem, inst, 0) };
        Some(DevInfo {
            name: string_prop(set, data, &DEVPKEY_Device_FriendlyName)
                .or_else(|| string_prop(set, data, &DEVPKEY_Device_BusReportedDeviceDesc))
                .or_else(|| string_prop(set, data, &DEVPKEY_Device_DeviceDesc)),
            manufacturer: string_prop(set, data, &DEVPKEY_Device_Manufacturer),
            instance_id: string_prop(set, data, &DEVPKEY_Device_InstanceId),
            service: string_prop(set, data, &DEVPKEY_Device_Service),
            problem_code: (cr == CR_SUCCESS && status.0 & DN_HAS_PROBLEM != 0).then_some(problem.0),
            power_state: power_state(set, data),
            functions: self.children(set, inst),
        })
    }

    fn children(&self, set: HDEVINFO, inst: u32) -> Vec<String> {
        let mut out = Vec::new();
        let mut child = 0u32;
        // SAFETY: out pointer refers to a live local.
        if unsafe { CM_Get_Child(&mut child, inst, 0) } != CR_SUCCESS {
            return out;
        }
        for _ in 0..MAX_CHILD_WALK {
            if let Some(data) = self.by_inst.get(&child) {
                let name = string_prop(set, data, &DEVPKEY_Device_FriendlyName)
                    .or_else(|| string_prop(set, data, &DEVPKEY_Device_DeviceDesc));
                if let Some(name) = name {
                    out.push(name);
                    if out.len() >= MAX_FUNCTIONS {
                        break;
                    }
                }
            }
            let mut next = 0u32;
            // SAFETY: out pointer refers to a live local.
            if unsafe { CM_Get_Sibling(&mut next, child, 0) } != CR_SUCCESS {
                break;
            }
            child = next;
        }
        out
    }
}

const MAX_ANCESTORS: usize = 16;

/// Instance ids of the parents of `devinst`, nearest first; stops at the first failure (max 16 hops).
pub(crate) fn ancestor_ids(devinst: u32) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = devinst;
    for _ in 0..MAX_ANCESTORS {
        let mut parent = 0u32;
        // SAFETY: out pointer refers to a live local.
        if unsafe { CM_Get_Parent(&mut parent, cur, 0) } != CR_SUCCESS {
            break;
        }
        let mut len = 0u32;
        // SAFETY: out pointer refers to a live local.
        if unsafe { CM_Get_Device_ID_Size(&mut len, parent, 0) } != CR_SUCCESS || len == 0 || len > 4096 {
            break;
        }
        let mut buf = vec![0u16; len as usize + 1];
        // SAFETY: `buf` is a writable slice of `len + 1` UTF-16 units that outlives the call.
        if unsafe { CM_Get_Device_IDW(parent, &mut buf, 0) } != CR_SUCCESS {
            break;
        }
        let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
        out.push(String::from_utf16_lossy(&buf[..end]));
        cur = parent;
    }
    out
}

/// `CM_POWER_DATA.PD_MostRecentPowerState` (offset 4) mapped from `DEVICE_POWER_STATE` 1..=4.
fn power_state(set: HDEVINFO, data: &SP_DEVINFO_DATA) -> Option<UsbPowerState> {
    let (ty, bytes) = property(set, data, &DEVPKEY_Device_PowerData)?;
    if ty != DEVPROP_TYPE_BINARY {
        return None;
    }
    let raw = crate::ioctl::get_u32(&bytes, 4)?;
    Some(match raw {
        1 => UsbPowerState::D0,
        2 => UsbPowerState::D1,
        3 => UsbPowerState::D2,
        4 => UsbPowerState::D3,
        _ => UsbPowerState::Unknown,
    })
}
