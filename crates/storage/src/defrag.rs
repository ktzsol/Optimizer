//! Runs Windows' `defrag.exe` on one volume and turns its console output into progress.

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum LineEvent {
    Percent(u8),
    Error(String),
    Other,
}

/// The `0x........` code in a trailing `(0x89000001)`-style marker, parentheses included.
fn error_code(line: &str) -> Option<&str> {
    let mut from = 0;
    while let Some(i) = line[from..].find("(0x") {
        let start = from + i;
        let hex_start = start + 3;
        if let Some(hex) = line.get(hex_start..hex_start + 8)
            && hex.bytes().all(|b| b.is_ascii_hexdigit())
            && line.get(hex_start + 8..hex_start + 9) == Some(")")
        {
            return Some(&line[start..hex_start + 9]);
        }
        from = start + 3;
    }
    None
}

/// Classifies one line of defrag output. Its error text is localized but its error code is not.
pub(crate) fn parse_line(line: &str) -> LineEvent {
    let line = line.trim();
    if let Some(code) = error_code(line) {
        return LineEvent::Error(if line.is_ascii() {
            line.to_owned()
        } else {
            format!("Windows defrag reported an error {code}")
        });
    }
    // Report lines like "Total fragmented space = 12%" are results, not progress.
    if line.contains('=') {
        return LineEvent::Other;
    }
    let Some(pct) = line.rfind('%') else { return LineEvent::Other };
    // Locales put a (non-breaking) space between the number and the sign ("2 %", "2\u{a0}%"). Defrag writes
    // in the OEM code page, so a non-breaking space byte can arrive as U+FFFD after lossy decoding.
    let is_separator = |c: char| c.is_whitespace() || c == '\u{fffd}';
    let before = line[..pct].trim_end_matches(is_separator);
    let digits = before.chars().rev().take_while(char::is_ascii_digit).count();
    if digits > 0 {
        return percent_from(&before[before.len() - digits..], digits);
    }
    // Turkish writes the sign first ("%2"): digits directly after the '%', no separator.
    let after = &line[pct + 1..];
    let digits = after.chars().take_while(char::is_ascii_digit).count();
    if digits == 0 {
        return LineEvent::Other;
    }
    percent_from(&after[..digits], digits)
}

/// A whole contiguous digit run of 1..=3 digits and a value of at most 100 is a percent.
fn percent_from(run: &str, digits: usize) -> LineEvent {
    if digits > 3 {
        return LineEvent::Other;
    }
    match run.parse::<u32>() {
        Ok(n) if n <= 100 => LineEvent::Percent(n as u8),
        _ => LineEvent::Other,
    }
}

/// Type of the job body: reports percents through `progress`, returns Err(user message) on failure.
pub(crate) type DefragRunner = Box<dyn FnOnce(&dyn Fn(u8)) -> Result<(), String> + Send + 'static>;

/// Production operations: `/O` is Windows' "proper optimization for each media type": Windows picks
/// the operation from its own media detection (defrag on hard disks, retrim on SSDs). `/U` prints progress. No `/H`: defrag's
/// default low priority keeps the PC usable while it runs.
pub(crate) const DEFRAG_OPS: &[&str] = &["/O", "/U"];

#[cfg(windows)]
pub(crate) fn defrag_exe_runner(drive_id: String, ops: &'static [&'static str]) -> DefragRunner {
    Box::new(move |progress: &dyn Fn(u8)| run(&drive_id, ops, progress))
}

#[cfg(not(windows))]
pub(crate) fn defrag_exe_runner(_drive_id: String, _ops: &'static [&'static str]) -> DefragRunner {
    Box::new(|_| Err("Not supported".to_owned()))
}

#[cfg(windows)]
fn run(drive_id: &str, ops: &[&str], progress: &dyn Fn(u8)) -> Result<(), String> {
    use std::io::Read;
    use std::os::windows::process::CommandExt;
    use std::process::{Command, Stdio};

    const CREATE_NO_WINDOW: u32 = 0x0800_0000;

    let root = std::env::var_os("SystemRoot").map_or_else(|| std::path::PathBuf::from(r"C:\Windows"), Into::into);
    let exe = root.join("System32").join("defrag.exe");
    let mut child = Command::new(exe)
        .arg(drive_id)
        .args(ops)
        .creation_flags(CREATE_NO_WINDOW)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("Couldn't start defrag.exe: {e}"))?;

    let mut stderr = child.stderr.take();
    let stderr_thread = std::thread::spawn(move || {
        let mut bytes = Vec::new();
        if let Some(s) = stderr.as_mut() {
            let _ = s.read_to_end(&mut bytes);
        }
        bytes
    });

    let mut first_error: Option<String> = None;
    let mut handle = |bytes: &[u8]| {
        if bytes.is_empty() {
            return;
        }
        match parse_line(&String::from_utf8_lossy(bytes)) {
            LineEvent::Percent(n) => progress(n),
            LineEvent::Error(m) => {
                first_error.get_or_insert(m);
            }
            LineEvent::Other => {}
        }
    };

    if let Some(mut stdout) = child.stdout.take() {
        let mut line: Vec<u8> = Vec::new();
        let mut buf = [0u8; 4096];
        loop {
            let n = match stdout.read(&mut buf) {
                Ok(0) | Err(_) => break,
                Ok(n) => n,
            };
            for &b in &buf[..n] {
                if b == b'\r' || b == b'\n' {
                    handle(&line);
                    line.clear();
                } else {
                    line.push(b);
                }
            }
        }
        handle(&line);
    }

    let status = child.wait().map_err(|e| format!("Couldn't wait for defrag.exe: {e}"))?;
    let err_bytes = stderr_thread.join().unwrap_or_default();
    for l in err_bytes.split(|&b| b == b'\r' || b == b'\n') {
        handle(l);
    }

    if let Some(m) = first_error {
        return Err(m);
    }
    if !status.success() {
        return Err(match status.code() {
            Some(code) => format!("defrag.exe exited with code {code}"),
            None => "defrag.exe exited unexpectedly".to_owned(),
        });
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_progress_lines() {
        assert_eq!(parse_line("\tAnalysis:  2% complete..."), LineEvent::Percent(2));
        assert_eq!(parse_line("\tAnalysis:  100% complete.  "), LineEvent::Percent(100));
        assert_eq!(parse_line("150%"), LineEvent::Other);
        assert_eq!(parse_line("12 %"), LineEvent::Percent(12));
        assert_eq!(parse_line("%"), LineEvent::Other);
    }

    #[test]
    fn parses_localized_progress_lines() {
        assert_eq!(parse_line("Analyse : 2 % effectué..."), LineEvent::Percent(2));
        assert_eq!(parse_line("Analyse : 2\u{a0}% effectué"), LineEvent::Percent(2));
        assert_eq!(parse_line("Analyse : 2\u{202f}% effectué"), LineEvent::Percent(2));
        assert_eq!(parse_line("Analyse : 2\u{fffd}% effectu\u{fffd}"), LineEvent::Percent(2));
        assert_eq!(parse_line("Analiz: %2 tamamlandı"), LineEvent::Percent(2));
        assert_eq!(parse_line("%100"), LineEvent::Percent(100));
        for other in ["%150", "% 5", "%", "150 %", "%1000", "1000 %", "Espace fragmenté total = 0 %"] {
            assert_eq!(parse_line(other), LineEvent::Other, "{other}");
        }
    }

    #[test]
    fn parses_errors_by_their_code() {
        let text = "The given volume path is invalid. (0x89000001)";
        assert_eq!(parse_line(text), LineEvent::Error(text.to_owned()));
        assert_eq!(
            parse_line("Ungültig (0x89000001)"),
            LineEvent::Error("Windows defrag reported an error (0x89000001)".to_owned())
        );
        assert_eq!(parse_line("odd (0x1234)"), LineEvent::Other);
    }

    #[test]
    fn report_lines_are_not_progress() {
        assert_eq!(parse_line("Total fragmented space      = 0%"), LineEvent::Other);
        assert_eq!(parse_line("Invoking analysis on WD Blue HDD (E:)..."), LineEvent::Other);
        assert_eq!(parse_line(""), LineEvent::Other);
    }

    // The two tests below only ever run `defrag.exe ... /A` (analysis, read-only).
    #[cfg(windows)]
    #[test]
    #[ignore = "launches defrag.exe (analysis only); needs an elevated session"]
    fn real_runner_reports_invalid_volume() {
        let used: Vec<String> = crate::drives::list_drives().into_iter().map(|d| d.id.to_ascii_uppercase()).collect();
        let letter = (b'A'..=b'Z').map(char::from).find(|c| !used.contains(&format!("{c}:"))).expect("a free letter");
        let runner = defrag_exe_runner(format!("{letter}:"), &["/A"]);
        let result = runner(&|_| {});
        let err = result.expect_err("an unused drive letter must fail");
        println!("invalid volume error: {err}");
        assert!(err.contains("0x89000001"), "{err}");
    }

    #[cfg(windows)]
    #[test]
    #[ignore = "launches defrag.exe (analysis only); needs an elevated session"]
    fn real_runner_analyzes_first_hdd() {
        use core_types::DriveMedia;
        let Some(drive) = crate::drives::list_drives()
            .into_iter()
            .find(|d| d.media == DriveMedia::Hdd && d.fs.eq_ignore_ascii_case("NTFS"))
        else {
            println!("no NTFS hard disk drive on this machine; nothing to analyze");
            return;
        };
        let seen = std::sync::Mutex::new(Vec::<u8>::new());
        let runner = defrag_exe_runner(drive.id.clone(), &["/A", "/U"]);
        let result = runner(&|n| seen.lock().unwrap().push(n));
        let seen = seen.into_inner().unwrap();
        println!("analyzed {}: {} percents, max {:?}", drive.id, seen.len(), seen.iter().max());
        assert!(result.is_ok(), "{result:?}");
        assert!(!seen.is_empty(), "no percent arrived");
    }
}
