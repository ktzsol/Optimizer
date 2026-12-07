use std::sync::atomic::AtomicBool;

use core_types::UpdateItem;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProviderError {
    Cancelled,
    Failed(String),
}

/// What one provider check found.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct CheckOutput {
    pub items: Vec<UpdateItem>,
    /// More updates were offered than `items` holds.
    pub truncated: bool,
}

impl From<Vec<UpdateItem>> for CheckOutput {
    fn from(items: Vec<UpdateItem>) -> Self {
        Self { items, truncated: false }
    }
}

pub trait UpdateProvider: Send + Sync {
    fn name(&self) -> &'static str;
    /// Blocking; must return promptly (< ~1 s) after `cancel` becomes true.
    fn check(&self, cancel: &AtomicBool) -> Result<CheckOutput, ProviderError>;
}
