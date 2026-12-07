//! Installs the PawnIO driver for the installer: downloads the pinned official `PawnIO_setup.exe`,
//! checks its SHA-256 and runs it silently. Nothing is executed unless the hash matches. The NSIS
//! installer runs this through the app's `--install-pawnio` flag; failure never fails the install.

use std::fmt::Write as _;
use std::str::FromStr;
use std::time::Duration;

use sha2::{Digest, Sha256};

pub const INSTALL_FLAG: &str = "--install-pawnio";
pub const SETUP_VERSION: &str = "2.2.0";
pub const SETUP_URL: &str = "https://github.com/namazso/PawnIO.Setup/releases/download/2.2.0/PawnIO_setup.exe";
pub const SETUP_SHA256: &str = "1f519a22e47187f70a1379a48ca604981c4fcf694f4e65b734aaa74a9fba3032";
pub const MAX_SETUP_BYTES: usize = 32 * 1024 * 1024;

/// Process exit codes returned by `run_install` (the NSIS hook reads them).
/// Installed now, or already at least `SETUP_VERSION`.
pub const EXIT_OK: i32 = 0;
/// Installed; PawnIO says a restart is needed.
pub const EXIT_REBOOT: i32 = 3010;
/// The setup ran and failed, timed out, or could not be started / written.
pub const EXIT_FAILED: i32 = 1;
/// Offline, download failed or hash mismatch: nothing was run.
pub const EXIT_DOWNLOAD: i32 = 2;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SetupExit {
    Ok,
    Reboot,
    Failed(i32),
}

pub fn classify_setup_exit(code: i32) -> SetupExit {
    match code {
        0 => SetupExit::Ok,
        3010 => SetupExit::Reboot,
        other => SetupExit::Failed(other),
    }
}

fn parse_version(v: &str) -> Option<[u32; 4]> {
    let mut out = [0u32; 4];
    for (i, part) in v.split('.').enumerate() {
        let n = u32::from_str(part.trim()).ok()?;
        *out.get_mut(i)? = n;
    }
    Some(out)
}

/// True when `installed` is at least `required` (numeric dotted compare, padded to 4 parts).
/// An unparseable version is never satisfying, so a garbage `DisplayVersion` triggers an upgrade.
pub fn version_satisfies(installed: &str, required: &str) -> bool {
    match (parse_version(installed), parse_version(required)) {
        (Some(i), Some(r)) => i >= r,
        _ => false,
    }
}

pub fn sha256_matches(bytes: &[u8], expected_hex: &str) -> bool {
    let digest = Sha256::digest(bytes);
    let mut hex = String::with_capacity(64);
    for b in digest.iter() {
        let _ = write!(hex, "{b:02x}");
    }
    hex.eq_ignore_ascii_case(expected_hex)
}

/// Downloads, verifies and runs the PawnIO setup. Returns one of the `EXIT_*` codes.
pub fn run_install() -> i32 {
    if let Some(v) = super::pawnio::installed_version()
        && version_satisfies(&v, SETUP_VERSION)
    {
        return EXIT_OK;
    }
    let req = net::Request { url: SETUP_URL, max_bytes: MAX_SETUP_BYTES, timeout: Duration::from_secs(60), headers: &[] };
    let Ok(bytes) = net::get_following_redirects(&req, net::MAX_REDIRECTS) else {
        return EXIT_DOWNLOAD;
    };
    if !sha256_matches(&bytes, SETUP_SHA256) {
        return EXIT_DOWNLOAD;
    }
    run_verified(&bytes)
}

fn run_verified(bytes: &[u8]) -> i32 {
    use std::os::windows::process::CommandExt;
    use std::process::{Command, Stdio};
    use std::time::Instant;

    const CREATE_NO_WINDOW: u32 = 0x0800_0000;

    // A fixed private folder next to the (admin-only) install dir: no shared temp directory, and a
    // leftover from a killed run is cleaned up next time.
    let Some(dir) = std::env::current_exe().ok().and_then(|p| p.parent().map(|d| d.join("pawnio-setup"))) else {
        return EXIT_FAILED;
    };
    if dir.exists() && std::fs::remove_dir_all(&dir).is_err() {
        return EXIT_FAILED;
    }
    if std::fs::create_dir(&dir).is_err() {
        return EXIT_FAILED;
    }
    let exe = dir.join("PawnIO_setup.exe");
    let code = if std::fs::write(&exe, bytes).is_err() {
        EXIT_FAILED
    } else {
        match Command::new(&exe)
            .args(["-install", "-silent"])
            .current_dir(&dir)
            .creation_flags(CREATE_NO_WINDOW)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
        {
            Err(_) => EXIT_FAILED,
            Ok(mut child) => {
                let start = Instant::now();
                loop {
                    match child.try_wait() {
                        Ok(Some(status)) => {
                            break match classify_setup_exit(status.code().unwrap_or(-1)) {
                                SetupExit::Ok => EXIT_OK,
                                SetupExit::Reboot => EXIT_REBOOT,
                                SetupExit::Failed(_) => EXIT_FAILED,
                            };
                        }
                        Ok(None) if start.elapsed() < Duration::from_secs(180) => {
                            std::thread::sleep(Duration::from_millis(250));
                        }
                        _ => {
                            let _ = child.kill();
                            let _ = child.wait();
                            break EXIT_FAILED;
                        }
                    }
                }
            }
        }
    };
    let _ = std::fs::remove_dir_all(&dir);
    code
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classify() {
        assert_eq!(classify_setup_exit(0), SetupExit::Ok);
        assert_eq!(classify_setup_exit(3010), SetupExit::Reboot);
        assert_eq!(classify_setup_exit(1), SetupExit::Failed(1));
        assert_eq!(classify_setup_exit(-1), SetupExit::Failed(-1));
        assert_eq!(classify_setup_exit(1603), SetupExit::Failed(1603));
    }

    #[test]
    fn versions() {
        assert!(version_satisfies("2.2.0", "2.2.0"));
        assert!(version_satisfies("2.2.0.0", "2.2.0"));
        assert!(version_satisfies("2.10.0", "2.2.0"));
        assert!(!version_satisfies("2.1.0", "2.2.0"));
        assert!(!version_satisfies("", "2.2.0"));
        assert!(!version_satisfies("abc", "2.2.0"));
        assert!(version_satisfies("2.2", "2.2.0"));
        assert!(version_satisfies("3", "2.2.0"));
        assert!(!version_satisfies("2.1.9.9", "2.2.0"));
        assert!(!version_satisfies("2..0", "2.2.0"));
    }

    #[test]
    fn sha256() {
        let abc = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
        assert!(sha256_matches(b"abc", abc));
        assert!(sha256_matches(b"abc", &abc.to_uppercase()));
        assert!(!sha256_matches(b"abd", abc));
        assert!(!sha256_matches(b"abc", ""));
        assert!(!sha256_matches(b"abc", SETUP_SHA256));
    }

    #[test]
    #[ignore = "contacts the network"]
    fn live_pawnio_setup_download_matches_pin() {
        let req = net::Request {
            url: SETUP_URL,
            max_bytes: MAX_SETUP_BYTES,
            timeout: Duration::from_secs(60),
            headers: &[],
        };
        let bytes = net::get_following_redirects(&req, net::MAX_REDIRECTS).expect("download");
        assert!(sha256_matches(&bytes, SETUP_SHA256), "downloaded {} bytes, hash differs from the pin", bytes.len());
    }
}
