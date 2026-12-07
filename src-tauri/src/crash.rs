//! Panic log: every panic is appended to `<data folder>/crash.log` (capped at 1 MiB) before the
//! previous hook runs. Nothing is written until `set_dir` names the folder, so an elevated process
//! never writes into a location a standard user controls.

use std::fs::OpenOptions;
use std::io::Write;
use std::panic::PanicHookInfo;
use std::path::{Path, PathBuf};
use std::sync::RwLock;

const MAX_LOG_BYTES: u64 = 1024 * 1024;

static LOG_PATH: RwLock<Option<PathBuf>> = RwLock::new(None);

/// Installs the logging hook, chaining the previous one. Call first thing in `run()`.
pub fn install() {
    let prev = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        write_entry(info);
        prev(info);
    }));
}

/// From now on the log goes to `<dir>/crash.log`.
pub fn set_dir(dir: &Path) {
    let path = dir.join("crash.log");
    match LOG_PATH.write() {
        Ok(mut guard) => *guard = Some(path),
        Err(poisoned) => *poisoned.into_inner() = Some(path),
    }
}

/// Never panics or blocks: on any trouble the entry is simply skipped.
fn write_entry(info: &PanicHookInfo<'_>) {
    let Ok(guard) = LOG_PATH.try_read() else { return };
    let Some(path) = guard.as_ref() else { return };

    let payload = info.payload();
    let message = payload
        .downcast_ref::<&str>()
        .map(|s| (*s).to_owned())
        .or_else(|| payload.downcast_ref::<String>().cloned())
        .unwrap_or_else(|| "non-string payload".to_owned());
    let location = info.location().map_or_else(|| "unknown location".to_owned(), |l| format!("{}:{}:{}", l.file(), l.line(), l.column()));
    let thread = std::thread::current();
    let entry = format!(
        "--- {} thread '{}' panicked at {location}: {message}\n{}\n\n",
        core_types::unix_now(),
        thread.name().unwrap_or("unnamed"),
        std::backtrace::Backtrace::force_capture()
    );

    let too_big = std::fs::metadata(path).is_ok_and(|m| m.len() > MAX_LOG_BYTES);
    let mut options = OpenOptions::new();
    if too_big {
        options.create(true).write(true).truncate(true);
    } else {
        options.create(true).append(true);
    }
    if let Ok(mut file) = options.open(path) {
        let _ = file.write_all(entry.as_bytes());
    }
}
