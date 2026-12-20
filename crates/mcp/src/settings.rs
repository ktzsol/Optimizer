//! The four persisted settings (`mcp.*` keys of the existing `settings` table).

use core_types::{McpActivityEntry, hex, lock};
use store::SharedStore;

pub(crate) const KEY_ENABLED: &str = "mcp.enabled";
pub(crate) const KEY_WRITE: &str = "mcp.write_enabled";
pub(crate) const KEY_TOKEN: &str = "mcp.token";
pub(crate) const KEY_ACTIVITY: &str = "mcp.activity";

/// Most activity entries kept.
pub(crate) const ACTIVITY_CAP: usize = 100;

fn read(store: &SharedStore, key: &str) -> Option<String> {
    match lock(store).setting_get(key) {
        Ok(value) => value,
        Err(e) => {
            eprintln!("could not read the setting {key}: {e}");
            None
        }
    }
}

/// Writes one setting; a store error is logged and never fails the caller.
pub(crate) fn write(store: &SharedStore, key: &str, value: &str) {
    if let Err(e) = lock(store).setting_set(key, value) {
        eprintln!("could not save the setting {key}: {e}");
    }
}

pub(crate) fn read_flag(store: &SharedStore, key: &str) -> bool {
    read(store, key).as_deref() == Some("1")
}

pub(crate) fn write_flag(store: &SharedStore, key: &str, on: bool) {
    write(store, key, if on { "1" } else { "0" });
}

/// 32 random bytes as 64 lowercase hex characters; None if the system has no random source.
pub(crate) fn new_token() -> Option<String> {
    let mut bytes = [0u8; 32];
    getrandom::fill(&mut bytes).ok()?;
    Some(hex(&bytes))
}

pub(crate) fn is_valid_token(token: &str) -> bool {
    token.len() == 64 && token.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

/// The stored token when it is well formed; otherwise a new one is made and saved. Empty only when the system has no
/// random source (nothing can connect then).
pub fn ensure_token(store: &SharedStore) -> String {
    if let Some(token) = read(store, KEY_TOKEN).filter(|t| is_valid_token(t)) {
        return token;
    }
    match new_token() {
        Some(token) => {
            write(store, KEY_TOKEN, &token);
            token
        }
        None => {
            eprintln!("no random source for the MCP token");
            String::new()
        }
    }
}

pub(crate) fn load_activity(store: &SharedStore) -> Vec<McpActivityEntry> {
    let mut entries: Vec<McpActivityEntry> =
        read(store, KEY_ACTIVITY).and_then(|text| serde_json::from_str(&text).ok()).unwrap_or_default();
    entries.truncate(ACTIVITY_CAP);
    entries
}

pub(crate) fn save_activity(store: &SharedStore, entries: &[McpActivityEntry]) {
    match serde_json::to_string(entries) {
        Ok(text) => write(store, KEY_ACTIVITY, &text),
        Err(e) => eprintln!("could not encode the MCP activity: {e}"),
    }
}
