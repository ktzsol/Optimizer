mod commands;
mod crash;
mod datadir;
pub mod elevation;
mod mcp_backend;

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use startup::StartupService;
use storage::{CleanupService, StorageService};
use commands::StoreHealth;
use store::{OpenError, SharedStore, Store};
use sysinfo_proc::ProcessMonitor;
use tauri::{Emitter, Manager};
use tauri_specta::{Builder, ErrorHandlingMode, collect_commands};
use tweaks::TweaksService;
use interrupts::InterruptsService;
use updates::UpdatesService;

fn ipc_builder() -> Builder<tauri::Wry> {
    Builder::<tauri::Wry>::new()
        .commands(collect_commands![
            commands::ping,
            commands::list_processes,
            commands::system_load,
            commands::scan_startup,
            commands::list_services,
            commands::control_service,
            commands::set_service_start_type,
            commands::set_startup_enabled,
            commands::set_startup_enabled_many,
            commands::undo_startup_change,
            commands::reveal_startup_entry,
            commands::restart_as_admin,
            commands::recent_startup_changes,
            commands::list_drives,
            commands::start_defrag,
            commands::defrag_status,
            commands::start_scan,
            commands::scan_status,
            commands::cancel_scan,
            commands::scan_children,
            commands::scan_summary,
            commands::reveal_in_explorer,
            commands::recycle_scan_item,
            commands::list_cleanup_categories,
            commands::analyze_cleanup,
            commands::run_cleanup,
            commands::cleanup_status,
            commands::cancel_cleanup,
            commands::recent_cleanups,
            commands::hardware_inventory,
            commands::system_specs,
            commands::disk_health,
            commands::disk_info,
            commands::cpu_topology,
            commands::cpu_details,
            commands::memory_details,
            commands::gpu_details,
            commands::cpu_live,
            commands::memory_live,
            commands::gpu_live,
            commands::disk_live,
            commands::usb_topology,
            commands::network_status,
            commands::ethernet_settings,
            commands::usb_watch_active,
            commands::usb_device_details,
            commands::dram_timings,
            commands::start_update_check,
            commands::update_check_status,
            commands::cancel_update_check,
            commands::open_windows_update,
            commands::vendor_hints,
            commands::open_vendor_link,
            commands::get_settings,
            commands::list_tweaks,
            commands::security_status,
            commands::security_guide,
            commands::plan_tweaks,
            commands::plan_revert_all_tweaks,
            commands::apply_tweak_plan,
            commands::plan_preset,
            commands::keep_display_mode,
            commands::revert_display_mode,
            commands::tweak_history,
            commands::restart_explorer,
            commands::restart_pc,
            commands::reveal_tweak_backup,
            commands::list_interrupt_devices,
            commands::plan_interrupt_changes,
            commands::plan_undo_interrupts,
            commands::plan_undo_interrupt,
            commands::apply_interrupt_plan,
            commands::reveal_interrupt_backup,
            commands::interrupt_history,
            commands::get_setup_overview,
            commands::open_setup_tool,
            commands::run_activation_script,
            commands::list_install_drives,
            commands::list_answer_file_locales,
            commands::preview_answer_file,
            commands::write_answer_file,
            commands::remove_answer_file,
            commands::own_installer,
            commands::store_health,
            commands::legal_doc,
            commands::mcp_status,
            commands::mcp_set_enabled,
            commands::mcp_set_write_enabled,
            commands::mcp_regenerate_token,
            commands::mcp_activity
        ])
        // Failed commands reject the promise instead of returning a `{status, error}` union.
        .error_handling(ErrorHandlingMode::Throw)
        // u64 byte counts/timestamps become TS `number`. serde_json sends plain numbers, so
        // values are exact below 2^53 (~9 PB / year 285 million) - far beyond anything we report.
        .dangerously_cast_bigints_to_number()
        // One TS type per DTO instead of `_Serialize`/`_Deserialize` variants.
        .disable_serde_phases()
}

const NEWER_VERSION_REASON: &str =
    "The history database was created by a newer version of Optimizer. Changes made now won't be saved; install the newer version.";

fn memory_only(reason: String) -> (Store, StoreHealth) {
    eprintln!("history database unavailable, using memory only: {reason}");
    // An in-memory SQLite database cannot fail to open in practice.
    (Store::open_in_memory().expect("in-memory SQLite"), StoreHealth::MemoryOnly { reason })
}

/// Moves a database file and its -wal/-shm companions aside as `<name>.corrupt-<secs>`.
/// Returns where the main file went. Nothing is ever deleted.
fn move_aside(db: &Path) -> std::io::Result<PathBuf> {
    let stamp = core_types::unix_now();
    let target = |suffix: &str| {
        let mut name = db.as_os_str().to_owned();
        name.push(suffix);
        let mut moved = name.clone();
        moved.push(format!(".corrupt-{stamp}"));
        (PathBuf::from(name), PathBuf::from(moved))
    };
    let (main_from, main_to) = target("");
    std::fs::rename(&main_from, &main_to)?;
    for suffix in ["-wal", "-shm"] {
        let (from, to) = target(suffix);
        if from.exists()
            && let Err(e) = std::fs::rename(&from, &to)
        {
            eprintln!("could not move {} aside: {e}", from.display());
        }
    }
    Ok(main_to)
}

/// Opens the history database in `dir`. A damaged file is kept aside and replaced; if no usable
/// database can be had the app still works, but without history (an in-memory database).
fn open_store(dir: &Path) -> (Store, StoreHealth) {
    let db = dir.join("optimizer.db");
    match Store::open(&db) {
        Ok(store) => (store, StoreHealth::Ok),
        Err(OpenError::NewerVersion { found, supported }) => {
            eprintln!("database schema {found} is newer than supported {supported}; leaving it untouched");
            memory_only(NEWER_VERSION_REASON.to_owned())
        }
        Err(OpenError::Corrupt(why)) => {
            eprintln!("history database is damaged ({why}); setting it aside");
            match move_aside(&db) {
                Ok(moved) => match Store::open(&db) {
                    Ok(store) => (store, StoreHealth::Recovered { moved_to: moved.to_string_lossy().into_owned() }),
                    Err(e) => memory_only(format!("A new history database could not be created: {e}.")),
                },
                Err(e) => memory_only(format!("The damaged history database could not be moved aside: {e}.")),
            }
        }
        Err(OpenError::Other(e)) => memory_only(format!("The history database could not be opened: {e}.")),
    }
}

#[cfg(debug_assertions)]
const BINDINGS_PATH: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../ui/src/bindings.ts");

/// Writes the TypeScript bindings. Run via `cargo run -p optimizer -- --export-bindings`.
/// Debug builds only: the path is resolved at compile time and must not end up in the release exe.
#[cfg(debug_assertions)]
pub fn export_bindings() {
    ipc_builder()
        .export(specta_typescript::Typescript::default(), BINDINGS_PATH)
        .expect("failed to export TypeScript bindings");
}

/// Debug builds only: `--mcp-dev-settings enabled=<0|1> write=<0|1> [reset=1]` sets the MCP switches in the history
/// database the elevated app uses, so a live test can drive the server without clicking. Prints `port=... token=...`
/// (no token with `reset=1`, which also clears the activity list and the token so a new one is made on next use).
/// Returns the process exit code. Not compiled into release builds.
#[cfg(debug_assertions)]
pub fn mcp_dev_settings(args: &[String]) -> i32 {
    fn flag(args: &[String], key: &str) -> Option<bool> {
        let prefix = format!("{key}=");
        match args.iter().find_map(|a| a.strip_prefix(&prefix))? {
            "1" => Some(true),
            "0" => Some(false),
            _ => None,
        }
    }
    let (Some(enabled), Some(write)) = (flag(args, "enabled"), flag(args, "write")) else {
        eprintln!("usage: --mcp-dev-settings enabled=<0|1> write=<0|1> [reset=1]");
        return 1;
    };
    let reset = flag(args, "reset") == Some(true);
    if !elevation::is_elevated() {
        eprintln!("--mcp-dev-settings must run elevated: it edits the database the elevated app uses.");
        return 1;
    }
    let dir = match datadir::secure_data_dir() {
        Ok(dir) => dir,
        Err(e) => {
            eprintln!("the secure data folder is unavailable: {e}");
            return 1;
        }
    };
    let (store, health) = open_store(&dir);
    if !matches!(health, StoreHealth::Ok) {
        eprintln!("the history database could not be opened normally ({health:?}); nothing was changed.");
        return 1;
    }
    let shared: SharedStore = Arc::new(Mutex::new(store));
    let set = |key: &str, value: &str| core_types::lock(&shared).setting_set(key, value);
    let mut done = set("mcp.enabled", if enabled { "1" } else { "0" }).and_then(|()| set("mcp.write_enabled", if write { "1" } else { "0" }));
    if reset {
        done = done.and_then(|()| set("mcp.activity", "[]")).and_then(|()| set("mcp.token", ""));
    }
    if let Err(e) = done {
        eprintln!("could not save the MCP settings: {e}");
        return 1;
    }
    if reset {
        println!("port={}", mcp::DEFAULT_PORT);
    } else {
        println!("port={} token={}", mcp::DEFAULT_PORT, mcp::ensure_token(&shared));
    }
    0
}

/// Next wait between CPU-temperature reader open attempts: doubles, capped at 5 minutes.
fn next_cpu_temp_backoff(cur_secs: u64) -> u64 {
    (cur_secs * 2).min(300)
}

/// Publishes the CPU temperature and package power to the monitor from a dedicated thread. The PawnIO reader is created
/// inside the thread (it is not Send). The thread ends at once on a CPU that is neither AMD Zen nor Intel; otherwise it keeps
/// retrying the PawnIO reader (10 s doubling to 5 min) until it opens or the monitor is dropped.
fn spawn_cpu_temp(weak: std::sync::Weak<ProcessMonitor>) {
    let _ = std::thread::Builder::new().name("cpu-temp".into()).spawn(move || {
        if !updates::specs::CpuTempReader::supported() {
            return;
        }
        // PawnIO may not be installed or running yet, so keep retrying with a growing delay (10 s up to 5 min).
        let mut delay = 10;
        let reader = loop {
            if let Some(r) = updates::specs::CpuTempReader::open() {
                break r;
            }
            if weak.upgrade().is_none() {
                return;
            }
            std::thread::sleep(std::time::Duration::from_secs(delay));
            delay = next_cpu_temp_backoff(delay);
        };
        let mut last: Option<f32> = None;
        let mut misses = 0u32;
        let mut last_power: Option<f32> = None;
        let mut power_misses = 0u32;
        loop {
            let Some(m) = weak.upgrade() else { break };
            match reader.read_c() {
                Some(t) => {
                    last = Some(t);
                    misses = 0;
                }
                None => {
                    misses += 1;
                    if misses >= 3 {
                        last = None;
                    }
                }
            }
            m.set_cpu_temp(last);
            // The first tick has no energy delta, so it is a miss; hold the last value across 2 misses.
            match reader.read_pkg_watts() {
                Some(w) => {
                    last_power = Some(w);
                    power_misses = 0;
                }
                None => {
                    power_misses += 1;
                    if power_misses >= 3 {
                        last_power = None;
                    }
                }
            }
            m.set_cpu_power(last_power);
            drop(m);
            std::thread::sleep(std::time::Duration::from_secs(2));
        }
    });
}

pub fn run() {
    crash::install();

    // Regenerate the TS bindings on every debug launch; the file is committed.
    #[cfg(debug_assertions)]
    export_bindings();

    let builder = ipc_builder();
    let monitor = Arc::new(ProcessMonitor::start());
    spawn_cpu_temp(Arc::downgrade(&monitor));
    tauri::Builder::default()
        // A second launch focuses the window that is already open instead of starting another app.
        .plugin(tauri_plugin_single_instance::init(|app, _argv, _cwd| {
            if let Some(window) = app.get_webview_window("main") {
                let _ = window.unminimize();
                let _ = window.show();
                let _ = window.set_focus();
            }
        }))
        .manage(monitor.clone())
        .setup(|app| {
            // Admin-only folder when elevated; the per-user local data dir otherwise (dev, or if the
            // secure folder cannot be set up). WebView2 keeps its cache in the local data dir regardless.
            let local = app.path().app_local_data_dir().ok();
            let (data_dir, secure) = match datadir::secure_data_dir() {
                Ok(dir) => (Some(dir), true),
                Err(e) => {
                    if e != "not elevated" {
                        eprintln!("secure data folder unavailable, using the local data folder: {e}");
                    }
                    (local.clone(), false)
                }
            };
            if secure && let (Some(old), Some(new)) = (&local, &data_dir) {
                store::migrate_legacy(old, new);
            }

            // One connection for every service that writes history or the journal. Rows a dead run
            // left `pending` are flagged once, here, before any service can start a new action.
            let (store, health) = match &data_dir {
                Some(dir) => open_store(dir),
                None => memory_only("No folder for the history database could be found.".to_owned()),
            };
            // open_store has made sure the folder exists by now.
            if let Some(dir) = &data_dir {
                crash::set_dir(dir);
            }
            if let Err(e) = store.journal_interrupt_pending(core_types::unix_now()) {
                eprintln!("could not review earlier journal rows: {e}");
            }
            // Memory-only means the MCP switches won't survive a restart.
            let persisted = !matches!(health, StoreHealth::MemoryOnly { .. });
            app.manage(health);
            // Plug/unplug events for the USB page. A failed registration is not fatal: the page
            // falls back to polling (usb_watch_active reports false).
            let handle = app.handle().clone();
            let watcher = usb::watch(move || {
                let _ = handle.emit("usb-changed", ());
            });
            if let Err(e) = &watcher {
                eprintln!("USB change notifications unavailable, the USB page will poll: {e}");
            }
            app.manage(commands::UsbWatch(watcher.ok()));
            let shared: SharedStore = Arc::new(Mutex::new(store));
            let backups = data_dir.as_ref().map_or_else(|| std::env::temp_dir().join("Optimizer-backups"), |d| d.join("backups"));
            // Moves to the Recycle Bin are journaled, and the app's own folders are never moved.
            let protected: Vec<PathBuf> = data_dir.iter().chain(local.iter()).cloned().collect();
            let storage = if protected.is_empty() {
                StorageService::new()
            } else {
                StorageService::new().with_recycle(Arc::clone(&shared), protected)
            };
            let storage = Arc::new(storage);
            app.manage(Arc::clone(&storage));
            // The same instance the Startup page uses, so its toggle lock serialises both.
            let startup_service = Arc::new(StartupService::with_store(Arc::clone(&shared)));
            tweaks::register_startup_service(Arc::clone(&startup_service), elevation::is_elevated());
            app.manage(Arc::clone(&startup_service));
            app.manage(Arc::new(UpdatesService::new(Arc::clone(&shared))));
            let tweaks_service = Arc::new(TweaksService::new(Arc::clone(&shared), backups.clone()));
            app.manage(Arc::clone(&tweaks_service));
            let tweaks_service_for_mcp = Arc::clone(&tweaks_service);
            // A refresh-rate change that was waiting for "keep" when the app last stopped goes back now.
            // The timer runs on its own thread, so setup isn't blocked.
            if let Some(confirm) = tweaks_service.recover_display_pending() {
                commands::arm_display_timer(app.handle().clone(), tweaks_service, confirm);
            }
            app.manage(Arc::new(InterruptsService::new(
                Arc::clone(&shared),
                backups.clone(),
                Box::new(|| tweaks::restore::create().map(|o| (o.sequence, o.created))),
            )));
            // The local MCP server: off until the user turns it on. It uses the same services as the pages.
            let backend = mcp_backend::AppBackend { app: app.handle().clone(), tweaks: Arc::clone(&tweaks_service_for_mcp), startup: startup_service, storage };
            let mcp = mcp::McpController::new(Arc::clone(&shared), Arc::new(backend), mcp::DEFAULT_PORT, persisted);
            mcp.start_if_enabled();
            app.manage(mcp);
            app.manage(Arc::new(CleanupService::new(shared)));
            Ok(())
        })
        .invoke_handler(builder.invoke_handler())
        .build(tauri::generate_context!())
        .expect("error while running tauri application")
        .run(|app, event| {
            // Closes the MCP listener (and frees its port) before the process ends.
            if let tauri::RunEvent::Exit = event
                && let Some(mcp) = app.try_state::<Arc<mcp::McpController>>()
            {
                mcp.stop();
            }
            // A refresh rate still waiting for "keep" goes back before the app closes.
            if let tauri::RunEvent::Exit = event
                && let Some(service) = app.try_state::<Arc<TweaksService>>()
                && let Some(token) = service.display_pending_token()
            {
                let ctx = commands::tweaks_context();
                let _ = service.display_revert(&ctx, token, core_types::unix_now(), std::time::Duration::from_secs(3));
            }
        });
}

#[cfg(test)]
mod cpu_temp_backoff_tests {
    use super::next_cpu_temp_backoff;

    #[test]
    fn doubles_then_caps() {
        let mut d = 10;
        let mut seen = Vec::new();
        for _ in 0..6 {
            d = next_cpu_temp_backoff(d);
            seen.push(d);
        }
        assert_eq!(seen, [20, 40, 80, 160, 300, 300]);
    }
}
