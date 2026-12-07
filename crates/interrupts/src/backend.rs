//! The registry access the service uses, behind a trait so tests never touch real device keys.

use core_types::{InterruptField, InterruptSettings};

use crate::settings;

pub trait SettingsBackend {
    /// Same contract as [`settings::read`]: (values, access_denied).
    fn read(&self, id: &str) -> (InterruptSettings, bool);
    /// `(active processor groups, active CPU mask of group 0)`.
    fn processor_layout(&self) -> (u16, u64) {
        settings::processor_layout()
    }
    /// `None` deletes the value (an absent key or value is fine). `Some(v)` creates keys as
    /// needed and writes a REG_DWORD (Affinity: DevicePolicy 4 plus a REG_BINARY mask).
    fn write(&self, id: &str, field: InterruptField, value: Option<u64>) -> Result<(), String>;
    /// Writes the raw affinity values exactly: `None` deletes that value (`DevicePolicy`, `AssignmentSetOverride`).
    fn restore_affinity(&self, id: &str, policy: Option<u32>, mask: Option<u64>) -> Result<(), String>;
    /// Fields whose value exists but isn't a REG_DWORD: `read` shows them as absent, so they must
    /// not be changed or treated as absent. For Affinity it means `AssignmentSetOverride` or
    /// `DevicePolicy` exists but can't be parsed.
    fn unreadable(&self, _id: &str) -> Vec<InterruptField> {
        Vec::new()
    }
}

/// The real registry.
pub struct RealBackend;

impl SettingsBackend for RealBackend {
    fn read(&self, id: &str) -> (InterruptSettings, bool) {
        settings::read(id)
    }

    fn write(&self, id: &str, field: InterruptField, value: Option<u64>) -> Result<(), String> {
        settings::write(id, field, value)
    }

    fn restore_affinity(&self, id: &str, policy: Option<u32>, mask: Option<u64>) -> Result<(), String> {
        settings::restore_affinity(id, policy, mask)
    }

    fn unreadable(&self, id: &str) -> Vec<InterruptField> {
        settings::unreadable(id)
    }
}
