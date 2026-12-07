//! System Restore points. The app doesn't call `SRSetRestorePointW` itself: that API needs COM
//! security set for the whole process, which Tauri's webview host has already fixed. Instead the
//! app starts itself again with [`HELPER_FLAG`]; that short-lived process (see `main.rs`) does only
//! this one job and prints one JSON line.

use serde_json::Value;

pub const HELPER_FLAG: &str = "--create-restore-point";
/// Fixed: the helper takes no argument besides the flag, so nothing from the UI reaches it.
pub const DESCRIPTION: &str = "Optimizer: before applying tweaks";

const UNEXPECTED: &str = "The restore point helper gave an unexpected answer.";
#[cfg(windows)]
const DISABLED: &str = "System Protection is turned off for this PC's system drive. Turn it on in System Properties > System Protection.";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RestorePointOutcome {
    /// The newest restore point on the PC after the call.
    pub sequence: i64,
    /// False when Windows skipped creating one (it makes at most one per 24 hours).
    pub created: bool,
}

/// Reads the helper's output: the last non-empty line is the JSON answer.
fn parse_reply(output: &str) -> Result<RestorePointOutcome, String> {
    let line = output.lines().rev().map(str::trim).find(|l| !l.is_empty()).ok_or(UNEXPECTED)?;
    let v: Value = serde_json::from_str(line).map_err(|_| UNEXPECTED.to_owned())?;
    match v.get("ok").and_then(Value::as_bool) {
        Some(true) => v
            .get("sequence")
            .and_then(Value::as_i64)
            .map(|sequence| RestorePointOutcome {
                sequence,
                created: v.get("created").and_then(Value::as_bool).unwrap_or(false),
            })
            .ok_or_else(|| UNEXPECTED.to_owned()),
        Some(false) => Err(v.get("message").and_then(Value::as_str).filter(|m| !m.is_empty()).unwrap_or(UNEXPECTED).to_owned()),
        None => Err(UNEXPECTED.to_owned()),
    }
}

/// Entry point of the helper process. Prints exactly one JSON line to stdout and returns the exit code.
#[cfg(windows)]
pub fn run_helper() -> i32 {
    use std::io::Write;

    let (reply, code) = match create_in_this_process() {
        Ok((sequence, created)) => (serde_json::json!({"ok": true, "sequence": sequence, "created": created}), 0),
        Err((status, message)) => (serde_json::json!({"ok": false, "status": status, "message": message}), 1),
    };
    let _ = writeln!(std::io::stdout(), "{reply}");
    code
}

#[cfg(windows)]
fn win_message(code: u32) -> String {
    use windows::Win32::Foundation::WIN32_ERROR;

    windows::core::Error::from(WIN32_ERROR(code).to_hresult()).message()
}

/// The text to show for a failed Windows call: the system's message, or the code when there is none.
#[cfg_attr(not(windows), allow(dead_code))]
fn failure_text(code: u32, message: &str) -> String {
    let message = message.trim();
    if !message.is_empty() {
        message.to_owned()
    } else if code == 0x8004_1003 {
        "Windows denied access to System Restore (error 0x80041003).".to_owned()
    } else {
        format!("Windows reported error 0x{code:08X}.")
    }
}

/// A failed COM/WMI call as (HRESULT, non-empty message).
#[cfg(windows)]
fn com_failure(e: windows::core::Error) -> (u32, String) {
    let code = u32::from_ne_bytes(e.code().0.to_ne_bytes());
    (code, failure_text(code, &e.message()))
}

/// The highest restore point sequence number Windows lists (0 when there are none).
#[cfg(windows)]
fn newest_sequence(services: &windows::Win32::System::Wmi::IWbemServices) -> Result<i64, (u32, String)> {
    use windows::Win32::System::Variant::VARIANT;
    use windows::Win32::System::Wmi::{
        IWbemClassObject, IWbemContext, WBEM_FLAG_FORWARD_ONLY, WBEM_FLAG_RETURN_IMMEDIATELY, WBEM_INFINITE,
    };
    use windows::core::{BSTR, w};

    let fail = com_failure;
    // SAFETY: plain WMI calls; the enumerator and objects are COM smart pointers released on drop.
    unsafe {
        let rows = services
            .ExecQuery(
                &BSTR::from("WQL"),
                &BSTR::from("SELECT SequenceNumber FROM SystemRestore"),
                WBEM_FLAG_FORWARD_ONLY | WBEM_FLAG_RETURN_IMMEDIATELY,
                None::<&IWbemContext>,
            )
            .map_err(fail)?;
        let mut newest = 0i64;
        loop {
            let mut row: [Option<IWbemClassObject>; 1] = [None];
            let mut returned = 0u32;
            rows.Next(WBEM_INFINITE, &mut row, &mut returned).ok().map_err(fail)?;
            let Some(row) = row[0].take().filter(|_| returned > 0) else { break };
            let mut value = VARIANT::default();
            row.Get(w!("SequenceNumber"), 0, &mut value, None, None).map_err(fail)?;
            if let Ok(n) = u32::try_from(&value) {
                newest = newest.max(i64::from(n));
            }
        }
        Ok(newest)
    }
}

#[cfg(windows)]
const POLL_ATTEMPTS: u32 = 21;
#[cfg(windows)]
const POLL_INTERVAL: std::time::Duration = std::time::Duration::from_millis(500);

/// Re-reads the newest sequence until it is above `before` or `attempts` reads were made.
/// Returns the last value read. The first read happens immediately; `pause` runs between reads.
#[cfg_attr(not(windows), allow(dead_code))]
pub(crate) fn wait_for_newer<E>(
    before: i64,
    attempts: u32,
    mut read: impl FnMut() -> Result<i64, E>,
    mut pause: impl FnMut(),
) -> Result<i64, E> {
    let attempts = attempts.max(1);
    let mut last = before;
    for i in 0..attempts {
        last = read()?;
        if last > before {
            return Ok(last);
        }
        if i + 1 < attempts {
            pause();
        }
    }
    Ok(last)
}

/// Creates the restore point through WMI (`ROOT\DEFAULT:SystemRestore.CreateRestorePoint`).
///
/// `SRSetRestorePointW` is not used: on Windows 8 and later it runs the shadow copy
/// asynchronously inside the calling process, which this short-lived helper would end too early,
/// and it still reports success. With WMI the provider host does the work and the call returns
/// when it is done.
///
/// Windows may list the new point a few seconds after the call returns, so the app waits up to
/// ~10 s before calling it skipped.
///
/// Returns the newest sequence number and whether a new restore point was made (Windows makes at
/// most one every 24 hours and quietly skips the rest). `Err` carries the status code (0 when
/// there is none) and the message to show.
#[cfg(windows)]
fn create_in_this_process() -> Result<(i64, bool), (u32, String)> {
    use windows::Win32::Foundation::ERROR_SERVICE_DISABLED;
    use windows::Win32::System::Com::{
        CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoInitializeSecurity, CoSetProxyBlanket,
        EOAC_NONE, RPC_C_AUTHN_LEVEL_CALL, RPC_C_AUTHN_LEVEL_DEFAULT, RPC_C_IMP_LEVEL_IMPERSONATE,
    };
    use windows::Win32::System::Rpc::{RPC_C_AUTHN_WINNT, RPC_C_AUTHZ_NONE};
    use windows::Win32::System::Variant::VARIANT;
    use windows::Win32::System::Wmi::{IWbemClassObject, IWbemContext, IWbemLocator, WBEM_GENERIC_FLAG_TYPE, WbemLocator};
    use windows::core::{BSTR, PCWSTR, w};

    let fail = com_failure;

    // SAFETY: plain COM initialisation on this thread, which lives until the process exits.
    unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }.ok().map_err(fail)?;
    // The usual security setup of a WMI client.
    // SAFETY: no descriptor or other pointers are passed.
    unsafe {
        CoInitializeSecurity(
            None,
            -1,
            None,
            None,
            RPC_C_AUTHN_LEVEL_DEFAULT,
            RPC_C_IMP_LEVEL_IMPERSONATE,
            None,
            EOAC_NONE,
            None,
        )
    }
    .map_err(fail)?;

    // SAFETY: standard WMI client calls; every interface is a smart pointer released on drop and
    // every BSTR/VARIANT outlives the call that uses it.
    unsafe {
        let locator: IWbemLocator = CoCreateInstance(&WbemLocator, None, CLSCTX_INPROC_SERVER).map_err(fail)?;
        let services = locator
            .ConnectServer(&BSTR::from(r"ROOT\DEFAULT"), &BSTR::new(), &BSTR::new(), &BSTR::new(), 0, &BSTR::new(), None::<&IWbemContext>)
            .map_err(fail)?;
        CoSetProxyBlanket(
            &services,
            RPC_C_AUTHN_WINNT,
            RPC_C_AUTHZ_NONE,
            PCWSTR::null(),
            RPC_C_AUTHN_LEVEL_CALL,
            RPC_C_IMP_LEVEL_IMPERSONATE,
            None,
            EOAC_NONE,
        )
        .map_err(fail)?;

        let before = newest_sequence(&services)?;

        let mut class: Option<IWbemClassObject> = None;
        services
            .GetObject(&BSTR::from("SystemRestore"), WBEM_GENERIC_FLAG_TYPE(0), None::<&IWbemContext>, Some(&mut class), None)
            .map_err(fail)?;
        let class = class.ok_or((0, "Windows returned no restore point class".to_owned()))?;
        let (mut in_signature, mut out_signature): (Option<IWbemClassObject>, Option<IWbemClassObject>) = (None, None);
        class.GetMethod(w!("CreateRestorePoint"), 0, &mut in_signature, &mut out_signature).map_err(fail)?;
        let params = in_signature.ok_or((0, "Windows returned no restore point method".to_owned()))?.SpawnInstance(0).map_err(fail)?;
        // 12 = MODIFY_SETTINGS, 100 = BEGIN_SYSTEM_CHANGE.
        params.Put(w!("Description"), 0, &VARIANT::from(DESCRIPTION), 0).map_err(fail)?;
        params.Put(w!("RestorePointType"), 0, &VARIANT::from(12i32), 0).map_err(fail)?;
        params.Put(w!("EventType"), 0, &VARIANT::from(100i32), 0).map_err(fail)?;

        let mut out: Option<IWbemClassObject> = None;
        services
            .ExecMethod(
                &BSTR::from("SystemRestore"),
                &BSTR::from("CreateRestorePoint"),
                WBEM_GENERIC_FLAG_TYPE(0),
                None::<&IWbemContext>,
                &params,
                Some(&mut out),
                None,
            )
            .map_err(fail)?;
        let out = out.ok_or((0, "Windows returned no result".to_owned()))?;
        let mut result = VARIANT::default();
        out.Get(w!("ReturnValue"), 0, &mut result, None, None).map_err(fail)?;
        let code = u32::try_from(&result).map_err(fail)?;
        if code != 0 {
            let message = if code == ERROR_SERVICE_DISABLED.0 { DISABLED.to_owned() } else { failure_text(code, &win_message(code)) };
            return Err((code, message));
        }

        let after = wait_for_newer(before, POLL_ATTEMPTS, || newest_sequence(&services), || std::thread::sleep(POLL_INTERVAL))?;
        Ok((after, after > before))
    }
}

/// Runs the helper (this executable with [`HELPER_FLAG`]), waits up to three minutes and reads its answer.
#[cfg(windows)]
pub fn create() -> Result<RestorePointOutcome, String> {
    use std::io::Read;
    use std::os::windows::process::CommandExt;
    use std::process::{Command, Stdio};
    use std::time::{Duration, Instant};

    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    const TIMEOUT: Duration = Duration::from_secs(180);

    let exe = std::env::current_exe().map_err(|e| format!("Couldn't find this program to start the helper: {e}"))?;
    let mut child = Command::new(exe)
        .arg(HELPER_FLAG)
        .creation_flags(CREATE_NO_WINDOW)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("Couldn't start the restore point helper: {e}"))?;
    let mut stdout = child.stdout.take().ok_or(UNEXPECTED)?;
    let stderr = child.stderr.take();
    let reader = std::thread::spawn(move || {
        let mut text = String::new();
        let _ = stdout.read_to_string(&mut text);
        text
    });
    let err_reader = std::thread::spawn(move || {
        let mut text = String::new();
        if let Some(mut stderr) = stderr {
            let _ = stderr.read_to_string(&mut text);
        }
        text
    });

    let deadline = Instant::now() + TIMEOUT;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if Instant::now() >= deadline => {
                let _ = child.kill();
                let _ = child.wait();
                return Err("Creating the restore point took too long.".to_owned());
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(100)),
            Err(e) => return Err(format!("Couldn't wait for the restore point helper: {e}")),
        }
    };
    let output = reader.join().map_err(|_| UNEXPECTED.to_owned())?;
    let err_text = err_reader.join().unwrap_or_default();
    parse_reply(&output).map_err(|e| if e == UNEXPECTED { describe_unexpected(status.code(), &output, &err_text) } else { e })
}

/// Adds what the helper actually did to UNEXPECTED, for diagnosis.
#[cfg_attr(not(windows), allow(dead_code))]
fn describe_unexpected(exit_code: Option<i32>, stdout: &str, stderr: &str) -> String {
    fn tidy(text: &str) -> String {
        let joined = text.split_whitespace().collect::<Vec<_>>().join(" ");
        if joined.is_empty() {
            return "empty".to_owned();
        }
        let count = joined.chars().count();
        joined.chars().skip(count.saturating_sub(300)).collect()
    }
    let code = exit_code.map_or_else(|| "none".to_owned(), |c| c.to_string());
    format!("{UNEXPECTED} (exit code {code}; output: {}; error output: {})", tidy(stdout), tidy(stderr))
}

#[cfg(not(windows))]
pub fn run_helper() -> i32 {
    1
}

#[cfg(not(windows))]
pub fn create() -> Result<RestorePointOutcome, String> {
    Err("Windows only".to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn failure_text_prefers_the_system_message() {
        assert_eq!(failure_text(5, " Access is denied.\r\n"), "Access is denied.");
    }

    #[test]
    fn failure_text_explains_wbem_access_denied() {
        assert_eq!(failure_text(0x8004_1003, ""), "Windows denied access to System Restore (error 0x80041003).");
    }

    #[test]
    fn failure_text_falls_back_to_the_code() {
        assert_eq!(failure_text(0x8004_1010, "  "), "Windows reported error 0x80041010.");
    }

    #[test]
    fn wait_returns_at_once_when_first_read_is_newer() {
        let (mut reads, mut pauses) = (0, 0);
        let r: Result<i64, ()> = wait_for_newer(5, 21, || { reads += 1; Ok(6) }, || pauses += 1);
        assert_eq!(r, Ok(6));
        assert_eq!((reads, pauses), (1, 0));
    }

    #[test]
    fn wait_returns_the_third_read_when_it_is_newer() {
        let (mut reads, mut pauses) = (0, 0);
        let r: Result<i64, ()> = wait_for_newer(5, 21, || { reads += 1; Ok(if reads == 3 { 9 } else { 5 }) }, || pauses += 1);
        assert_eq!(r, Ok(9));
        assert_eq!((reads, pauses), (3, 2));
    }

    #[test]
    fn wait_gives_up_with_the_last_value() {
        let (mut reads, mut pauses) = (0, 0);
        let r: Result<i64, ()> = wait_for_newer(5, 4, || { reads += 1; Ok(5) }, || pauses += 1);
        assert_eq!(r, Ok(5));
        assert_eq!((reads, pauses), (4, 3));
    }

    #[test]
    fn wait_propagates_a_read_error() {
        let mut reads = 0;
        let r = wait_for_newer(5, 21, || { reads += 1; if reads == 2 { Err("boom") } else { Ok(5) } }, || {});
        assert_eq!(r, Err("boom"));
    }

    #[test]
    fn reads_the_ok_line() {
        assert_eq!(
            parse_reply("{\"ok\":true,\"sequence\":42,\"created\":true}\r\n"),
            Ok(RestorePointOutcome { sequence: 42, created: true })
        );
        // A missing "created" counts as not created.
        assert_eq!(parse_reply("{\"ok\":true,\"sequence\":42}"), Ok(RestorePointOutcome { sequence: 42, created: false }));
        // Noise before the answer is ignored.
        assert_eq!(parse_reply("warming up\n{\"ok\":true,\"sequence\":7}\n\n"), Ok(RestorePointOutcome { sequence: 7, created: false }));
    }

    #[test]
    fn reads_the_failure_line() {
        let line = r#"{"ok":false,"status":1058,"message":"System Protection is turned off."}"#;
        assert_eq!(parse_reply(line), Err("System Protection is turned off.".to_owned()));
        assert_eq!(parse_reply(r#"{"ok":false}"#), Err(UNEXPECTED.to_owned()));
    }

    #[test]
    fn describes_the_unexpected_answer() {
        assert_eq!(
            describe_unexpected(Some(101), "", "thread 'main' panicked\n  at x"),
            "The restore point helper gave an unexpected answer. (exit code 101; output: empty; error output: thread 'main' panicked at x)"
        );
        assert!(describe_unexpected(None, "a", " ").contains("exit code none; output: a; error output: empty)"));
        let long = "é".repeat(400);
        let d = describe_unexpected(Some(1), &long, "");
        assert!(d.contains(&format!("output: {}; error", "é".repeat(300))));
    }

    #[test]
    fn garbage_is_an_error() {
        for bad in ["", "   \n", "not json", "{}", r#"{"ok":true}"#, r#"{"ok":"yes","sequence":1}"#, "[1]"] {
            assert_eq!(parse_reply(bad), Err(UNEXPECTED.to_owned()), "{bad:?}");
        }
    }
}
