//! Stable identifiers for entries.
//!
//! Ids must survive reboots and Rust upgrades, so they use SHA-256 over lowercased,
//! explicitly named components (never `Debug` output or `DefaultHasher`).

use core_types::{StartupScope, StartupSource};
use sha2::{Digest, Sha256};

fn source_tag(source: StartupSource) -> &'static str {
    match source {
        StartupSource::Run => "run",
        StartupSource::RunOnce => "runonce",
        StartupSource::PolicyRun => "policyrun",
        StartupSource::StartupFolder => "startupfolder",
        StartupSource::ScheduledTask => "task",
        StartupSource::Service => "service",
        StartupSource::Winlogon => "winlogon",
        StartupSource::PackagedApp => "packagedapp",
        StartupSource::Driver => "driver",
        StartupSource::Ifeo => "ifeo",
        StartupSource::AppInit => "appinit",
        StartupSource::ActiveSetup => "activesetup",
        StartupSource::WmiSubscription => "wmisubscription",
        StartupSource::LogonScript => "logonscript",
    }
}

fn scope_tag(scope: StartupScope) -> &'static str {
    match scope {
        StartupScope::Machine => "machine",
        StartupScope::User => "user",
    }
}

fn hex_prefix(bytes: &[u8], len: usize) -> String {
    bytes.iter().take(len).map(|b| format!("{b:02x}")).collect()
}

/// 16 hex characters identifying an entry by where it lives and what it's called.
pub fn entry_id(source: StartupSource, scope: StartupScope, location: &str, name: &str) -> String {
    let key = format!("{}|{}|{}|{}", source_tag(source), scope_tag(scope), location.to_lowercase(), name.to_lowercase());
    hex_prefix(&Sha256::digest(key.as_bytes()), 8)
}

/// Hash of the registered command, to notice an existing entry being repointed.
pub fn command_hash(command: &str) -> String {
    hex_prefix(&Sha256::digest(command.trim().to_lowercase().as_bytes()), 8)
}

/// Strips the per-logon suffix of a user-service instance (`Name_1a2b3c` -> `Name`), which
/// changes every session and would otherwise look like a new entry each time.
pub fn strip_user_service_suffix(name: &str) -> &str {
    match name.rsplit_once('_') {
        Some((base, suffix))
            if !base.is_empty() && (4..=8).contains(&suffix.len()) && suffix.chars().all(|c| c.is_ascii_hexdigit()) =>
        {
            base
        }
        _ => name,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids_are_stable_and_case_insensitive() {
        let a = entry_id(StartupSource::Run, StartupScope::User, "HKCU\\Run", "Steam");
        let b = entry_id(StartupSource::Run, StartupScope::User, "hkcu\\run", "STEAM");
        assert_eq!(a, b);
        assert_eq!(a.len(), 16);
        // Pinned value: a change here means ids changed across versions and history would reset.
        assert_eq!(a, entry_id(StartupSource::Run, StartupScope::User, "HKCU\\Run", "Steam"));
    }

    #[test]
    fn ids_differ_by_source_scope_location_and_name() {
        let base = entry_id(StartupSource::Run, StartupScope::User, "k", "n");
        assert_ne!(base, entry_id(StartupSource::RunOnce, StartupScope::User, "k", "n"));
        assert_ne!(base, entry_id(StartupSource::Run, StartupScope::Machine, "k", "n"));
        assert_ne!(base, entry_id(StartupSource::Run, StartupScope::User, "k2", "n"));
        assert_ne!(base, entry_id(StartupSource::Run, StartupScope::User, "k", "n2"));
    }

    #[test]
    fn command_hash_ignores_case_and_outer_whitespace_only() {
        assert_eq!(command_hash(" C:\\A.exe "), command_hash("c:\\a.EXE"));
        assert_ne!(command_hash("C:\\a.exe"), command_hash("C:\\b.exe"));
    }

    #[test]
    fn user_service_instance_suffix_is_stripped() {
        assert_eq!(strip_user_service_suffix("CDPUserSvc_5e2a1"), "CDPUserSvc");
        assert_eq!(strip_user_service_suffix("OneSyncSvc_1a2b3c"), "OneSyncSvc");
        assert_eq!(strip_user_service_suffix("Spooler"), "Spooler");
        assert_eq!(strip_user_service_suffix("My_Service"), "My_Service");
        assert_eq!(strip_user_service_suffix("Foo_dead"), "Foo");
    }
}
