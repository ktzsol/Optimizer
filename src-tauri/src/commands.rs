//! Tauri command layer. Keep these thin: they map feature-crate functions to IPC.
//! Any new command must also be added to `COMMANDS` in build.rs, the capability file,
//! and `collect_commands!` in lib.rs. Commands are `async` so they never block the main thread.

use std::sync::Arc;

use core_types::{
    AnswerFileOptions, AnswerFileWritten, AppError, BulkToggleResult, AppSettings, CpuTopology, InstallDrive, LocaleChoice, OwnInstaller, InterruptChange, InterruptInventory, InterruptPlan, InterruptRunResult, NetworkStatus, EthernetSettings, CleanupCategoryInfo, CleanupPlan, CleanupProgress, DefragStatus, DriveInfo, HardwareInventory,
    JournalEntry, NodeChildren, PingResponse, ProcessInfo, SystemLoad, RecycleOutcome, RevealTarget,
    ScanProgress, ScanSummary, ServiceAction, ServiceInfo, ServicesList, StartTypeChoice, StartupEntry, StartupScan, TweakChange, TweakList, TweakPlan, TweakRunResult,
    CpuDetails, CpuLive, DiskDetail, DiskInfo, DiskLive, DramTimings, GpuLive, GpuSensors, LegalDoc, McpActivityEntry, McpStatus, MemoryDetails, MemoryLive, PresetPlan, SetupOverview, SystemSpecs, UpdateCheckProgress, UsbDeviceDetails, UsbTopology, VendorHints,
};
use interrupts::{InterruptsContext, InterruptsService};
use startup::StartupService;
use storage::{CleanupContext, CleanupService, RecycleContext, StorageService};
use sysinfo_proc::ProcessMonitor;
use tauri::State;
use tweaks::{TweaksContext, TweaksService};
use updates::UpdatesService;

use crate::elevation;

/// Runs `f` on the blocking thread pool so a command never stalls the async runtime.
async fn blocking<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> Result<T, AppError> {
    tauri::async_runtime::spawn_blocking(f).await.map_err(|e| AppError::Internal(e.to_string()))
}

/// State of the history database, decided once at startup.
#[derive(Debug, Clone, serde::Serialize, specta::Type)]
#[serde(tag = "kind", rename_all = "camelCase", rename_all_fields = "camelCase")]
pub enum StoreHealth {
    Ok,
    /// The damaged database was renamed aside and a fresh one created.
    Recovered { moved_to: String },
    /// Nothing will be saved this session.
    MemoryOnly { reason: String },
}

#[tauri::command]
#[specta::specta]
pub async fn store_health(state: State<'_, StoreHealth>) -> Result<StoreHealth, AppError> {
    Ok(state.inner().clone())
}

#[tauri::command]
#[specta::specta]
pub async fn ping() -> PingResponse {
    PingResponse {
        message: "pong".to_owned(),
        app_version: env!("CARGO_PKG_VERSION").to_owned(),
        is_elevated: elevation::is_elevated(),
    }
}

/// Latest process snapshot, highest suspicion score first. Reads a published snapshot;
/// sampling happens on the monitor's own thread.
#[tauri::command]
#[specta::specta]
pub async fn list_processes(
    monitor: State<'_, Arc<ProcessMonitor>>,
) -> Result<Vec<ProcessInfo>, AppError> {
    let monitor = Arc::clone(&monitor);
    blocking(move || monitor.snapshot()).await
}

/// Latest whole-system CPU %, memory and uptime, published by the monitor's sampler thread.
#[tauri::command]
#[specta::specta]
pub async fn system_load(monitor: State<'_, Arc<ProcessMonitor>>) -> Result<SystemLoad, AppError> {
    Ok(monitor.load())
}

/// Enables or disables one startup entry from the last scan. Only the id crosses IPC: the
/// backend resolves everything else itself, re-checks the entry, and journals the change. Returns every
/// entry whose state may have changed (the entry plus any that share its switch).
#[tauri::command]
#[specta::specta]
pub async fn set_startup_enabled(
    service: State<'_, Arc<StartupService>>,
    id: String,
    enabled: bool,
) -> Result<Vec<StartupEntry>, AppError> {
    let service = Arc::clone(&service);
    let elevated = elevation::is_elevated();
    blocking(move || service.set_enabled(&id, enabled, elevated)).await?
}

/// Enables or disables several startup entries from the last scan, one journaled change each.
/// One entry failing doesn't stop the rest; every id gets its own result.
#[tauri::command]
#[specta::specta]
pub async fn set_startup_enabled_many(
    service: State<'_, Arc<StartupService>>,
    ids: Vec<String>,
    enabled: bool,
) -> Result<Vec<BulkToggleResult>, AppError> {
    let service = Arc::clone(&service);
    let elevated = elevation::is_elevated();
    blocking(move || service.set_enabled_many(&ids, enabled, elevated)).await
}

/// Reverses one startup change from the journal (only the newest change of its entry).
#[tauri::command]
#[specta::specta]
pub async fn undo_startup_change(
    service: State<'_, Arc<StartupService>>,
    journal_id: u64,
) -> Result<Vec<StartupEntry>, AppError> {
    let service = Arc::clone(&service);
    let elevated = elevation::is_elevated();
    blocking(move || service.undo(journal_id, elevated)).await?
}

/// Shows the file behind a startup entry in Explorer. The path comes from the last scan; only
/// the entry id crosses IPC.
#[tauri::command]
#[specta::specta]
pub async fn reveal_startup_entry(service: State<'_, Arc<StartupService>>, id: String) -> Result<(), AppError> {
    let service = Arc::clone(&service);
    blocking(move || storage::reveal_path(&service.reveal_path_of(&id)?)).await?
}

/// Relaunches the app with a UAC prompt and closes this window once the new one has started.
/// A dismissed prompt returns an `Os("Cancelled")` error and leaves this window open.
#[tauri::command]
#[specta::specta]
pub async fn restart_as_admin(app: tauri::AppHandle) -> Result<(), AppError> {
    blocking(elevation::relaunch_elevated).await?.map_err(AppError::Os)?;
    app.exit(0);
    Ok(())
}

/// The most recent changes the app has made (or attempted), newest first.
#[tauri::command]
#[specta::specta]
pub async fn recent_startup_changes(service: State<'_, Arc<StartupService>>) -> Result<Vec<JournalEntry>, AppError> {
    let service = Arc::clone(&service);
    blocking(move || service.recent_changes(25)).await?
}

/// Enumerates every auto-start location, verifies and scores each entry, and flags what's
/// new or changed since the app last looked. Read-only.
#[tauri::command]
#[specta::specta]
pub async fn scan_startup(service: State<'_, Arc<StartupService>>) -> Result<StartupScan, AppError> {
    let service = Arc::clone(&service);
    let elevated = elevation::is_elevated();
    blocking(move || service.scan(elevated)).await?
}

/// Every Win32 service Windows reports, with its status and startup type. Read-only; no administrator rights needed.
#[tauri::command]
#[specta::specta]
pub async fn list_services(service: State<'_, Arc<StartupService>>) -> Result<ServicesList, AppError> {
    let service = Arc::clone(&service);
    let elevated = elevation::is_elevated();
    blocking(move || service.list_services(elevated)).await?
}

/// Starts, stops or restarts one service and returns its new row. Never stops dependent services.
#[tauri::command]
#[specta::specta]
pub async fn control_service(
    service: State<'_, Arc<StartupService>>,
    name: String,
    action: ServiceAction,
) -> Result<ServiceInfo, AppError> {
    let service = Arc::clone(&service);
    let elevated = elevation::is_elevated();
    blocking(move || service.service_action(&name, action, elevated)).await?
}

/// Changes a service's startup type. Refused while a tweak that owns the service is applied.
#[tauri::command]
#[specta::specta]
pub async fn set_service_start_type(
    service: State<'_, Arc<StartupService>>,
    name: String,
    start_type: StartTypeChoice,
) -> Result<ServiceInfo, AppError> {
    let service = Arc::clone(&service);
    let elevated = elevation::is_elevated();
    blocking(move || service.set_service_start_type(&name, start_type, elevated)).await?
}

/// Every lettered volume with its size and free space.
#[tauri::command]
#[specta::specta]
pub async fn list_drives(service: State<'_, Arc<StorageService>>) -> Result<Vec<DriveInfo>, AppError> {
    let service = Arc::clone(&service);
    blocking(move || service.drives()).await
}

/// Starts Windows' own optimization (`defrag /O`) of one hard disk drive in the background.
/// Poll `defrag_status`.
#[tauri::command]
#[specta::specta]
pub async fn start_defrag(service: State<'_, Arc<StorageService>>, drive_id: String) -> Result<(), AppError> {
    let service = Arc::clone(&service);
    let elevated = elevation::is_elevated();
    blocking(move || service.start_defrag(&drive_id, elevated)).await?
}

/// The latest defragmentation job, if any.
#[tauri::command]
#[specta::specta]
pub async fn defrag_status(service: State<'_, Arc<StorageService>>) -> Result<Option<DefragStatus>, AppError> {
    let service = Arc::clone(&service);
    blocking(move || service.defrag_status()).await
}

/// Starts a background scan of one drive (by id from `list_drives`) and returns its scan id.
/// The scan runs on its own thread; poll `scan_status`.
#[tauri::command]
#[specta::specta]
pub async fn start_scan(service: State<'_, Arc<StorageService>>, drive_id: String) -> Result<u32, AppError> {
    let service = Arc::clone(&service);
    blocking(move || service.start(&drive_id)).await?
}

#[tauri::command]
#[specta::specta]
pub async fn scan_status(service: State<'_, Arc<StorageService>>, scan_id: u32) -> Result<ScanProgress, AppError> {
    service.status(scan_id)
}

#[tauri::command]
#[specta::specta]
pub async fn cancel_scan(service: State<'_, Arc<StorageService>>, scan_id: u32) -> Result<(), AppError> {
    service.cancel(scan_id)
}

/// The largest children of one folder of a finished scan, for the treemap and list.
#[tauri::command]
#[specta::specta]
pub async fn scan_children(
    service: State<'_, Arc<StorageService>>,
    scan_id: u32,
    node_id: u32,
) -> Result<NodeChildren, AppError> {
    service.children(scan_id, node_id)
}

#[tauri::command]
#[specta::specta]
pub async fn scan_summary(service: State<'_, Arc<StorageService>>, scan_id: u32) -> Result<ScanSummary, AppError> {
    service.summary(scan_id)
}

/// Shows an item of a finished scan in Explorer. The path is resolved from the scan tree.
#[tauri::command]
#[specta::specta]
pub async fn reveal_in_explorer(
    service: State<'_, Arc<StorageService>>,
    scan_id: u32,
    target: RevealTarget,
) -> Result<(), AppError> {
    let service = Arc::clone(&service);
    blocking(move || service.reveal(scan_id, &target)).await?
}

/// Moves an item of a finished scan to the Recycle Bin (never a permanent delete). The path is
/// resolved from the scan tree; the backend refuses system, user-root and cloud locations.
#[tauri::command]
#[specta::specta]
pub async fn recycle_scan_item(
    service: State<'_, Arc<StorageService>>,
    scan_id: u32,
    target: RevealTarget,
) -> Result<RecycleOutcome, AppError> {
    let service = Arc::clone(&service);
    let elevated = elevation::is_elevated();
    let ctx = RecycleContext { other_account: elevated && startup::account::elevated_as_different_account() };
    blocking(move || service.recycle(scan_id, &target, ctx)).await?
}

/// What this process may do, as far as cleanup is concerned. Evaluated per call, never cached.
fn cleanup_context() -> CleanupContext {
    let elevated = elevation::is_elevated();
    CleanupContext { elevated, other_account: elevated && startup::account::elevated_as_different_account() }
}

/// The fixed cleanup catalog, with what each entry needs and whether it is available now.
#[tauri::command]
#[specta::specta]
pub async fn list_cleanup_categories(
    service: State<'_, Arc<CleanupService>>,
) -> Result<Vec<CleanupCategoryInfo>, AppError> {
    let service = Arc::clone(&service);
    blocking(move || service.categories(cleanup_context())).await
}

/// Dry run: measures what the chosen categories (by id) would remove, deletes nothing, and
/// returns a plan whose id `run_cleanup` accepts once.
#[tauri::command]
#[specta::specta]
pub async fn analyze_cleanup(
    service: State<'_, Arc<CleanupService>>,
    category_ids: Vec<String>,
) -> Result<CleanupPlan, AppError> {
    let service = Arc::clone(&service);
    blocking(move || service.analyze(&category_ids, cleanup_context())).await?
}

/// Permanently deletes what a plan covered. Only the plan id crosses IPC; the backend
/// re-resolves and re-checks everything. Returns once the run has started; poll `cleanup_status`.
#[tauri::command]
#[specta::specta]
pub async fn run_cleanup(service: State<'_, Arc<CleanupService>>, plan_id: String) -> Result<(), AppError> {
    let service = Arc::clone(&service);
    blocking(move || service.run(&plan_id, cleanup_context())).await?
}

#[tauri::command]
#[specta::specta]
pub async fn cleanup_status(service: State<'_, Arc<CleanupService>>) -> Result<CleanupProgress, AppError> {
    Ok(service.status())
}

#[tauri::command]
#[specta::specta]
pub async fn cancel_cleanup(service: State<'_, Arc<CleanupService>>) -> Result<(), AppError> {
    service.cancel();
    Ok(())
}

/// The most recent cleanups the app has made (or attempted), newest first.
#[tauri::command]
#[specta::specta]
pub async fn recent_cleanups(service: State<'_, Arc<CleanupService>>) -> Result<Vec<JournalEntry>, AppError> {
    let service = Arc::clone(&service);
    blocking(move || service.recent(25)).await?
}

/// Hardware and driver inventory (WMI). Cached after the first read; `refresh` re-reads. Read-only.
#[tauri::command]
#[specta::specta]
pub async fn hardware_inventory(
    service: State<'_, Arc<UpdatesService>>,
    refresh: bool,
) -> Result<HardwareInventory, AppError> {
    let service = Arc::clone(&service);
    blocking(move || service.inventory(refresh)).await?
}

/// CPU/memory/board/graphics/storage specs from user-mode sources only. Read-only.
#[tauri::command]
#[specta::specta]
pub async fn system_specs() -> Result<SystemSpecs, AppError> {
    blocking(updates::specs::collect).await
}

/// Per-disk DRAM (NVMe HMB) and health. Opens each physical drive read-only. Read-only.
#[tauri::command]
#[specta::specta]
pub async fn disk_health() -> Result<Vec<DiskDetail>, AppError> {
    blocking(updates::specs::disk_details).await?.map_err(AppError::Internal)
}

/// Extra per-disk readings for the Disk detail view (link, sectors, TRIM, volumes, thresholds, NVMe log,
/// SATA SMART table). Call when a disk view opens or refreshes, not on a timer. Read-only.
#[tauri::command]
#[specta::specta]
pub async fn disk_info() -> Result<Vec<DiskInfo>, AppError> {
    blocking(updates::specs::disk_info).await?.map_err(AppError::Internal)
}

/// Per-core temperature, power, voltage and clocks, AMD SMU limits and rails, per-CCD temperatures, Intel power
/// limits and the microcode revision for the CPU detail view. Unelevated fields are always filled; the PawnIO ones
/// need an elevated process (`sensorStatus`). Read-only.
#[tauri::command]
#[specta::specta]
pub async fn cpu_details(monitor: State<'_, Arc<ProcessMonitor>>) -> Result<CpuDetails, AppError> {
    // The newest per-logical-processor usage sample drives each core's activity; no extra sampling.
    let usage: Vec<f32> = monitor.load().cpu_thread_history.last().cloned().unwrap_or_default();
    blocking(move || updates::specs::cpu_details(&usage)).await
}

/// Every memory slot (empty ones included) and the DDR5 module temperatures for the Memory detail view. Read-only.
#[tauri::command]
#[specta::specta]
pub async fn memory_details() -> Result<MemoryDetails, AppError> {
    blocking(updates::specs::memory_details).await
}

/// Temperature, hot-spot, board power, fan speed and core voltage of every hardware GPU for the GPU detail view,
/// read through Windows and the vendor libraries of the installed display driver. Each reading is `None` when the
/// driver doesn't report it. Call when the GPU view opens or refreshes, not on a timer. Read-only.
#[tauri::command]
#[specta::specta]
pub async fn gpu_details() -> Result<Vec<GpuSensors>, AppError> {
    blocking(sysinfo_proc::gpu_details).await
}

/// Live: poll no faster than every 1000 ms while the view is visible. The runtime-varying CPU readings (per-core clock,
/// activity, temperature, power and voltage, per-CCD temperatures, AMD SMU current values and rails); the static ones
/// stay in `cpu_details`. Read-only.
#[tauri::command]
#[specta::specta]
pub async fn cpu_live(monitor: State<'_, Arc<ProcessMonitor>>) -> Result<CpuLive, AppError> {
    let usage: Vec<f32> = monitor.load().cpu_thread_history.last().cloned().unwrap_or_default();
    blocking(move || updates::specs::cpu_live(&usage)).await
}

/// Live: poll no faster than every 2000 ms while the view is visible. The DDR5 module temperatures; the slot list stays
/// in `memory_details`. Read-only.
#[tauri::command]
#[specta::specta]
pub async fn memory_live() -> Result<MemoryLive, AppError> {
    blocking(updates::specs::memory_live).await
}

/// Live: poll no faster than every 1000 ms while the view is visible. Temperature, hot-spot, board power, fan speed and
/// core voltage of every hardware GPU, same order and identity as `gpu_details`. Read-only.
#[tauri::command]
#[specta::specta]
pub async fn gpu_live() -> Result<Vec<GpuLive>, AppError> {
    blocking(sysinfo_proc::gpu_live).await
}

/// Live: poll no faster than every 5000 ms while the view is visible. The NVMe SMART / Health log of every NVMe drive
/// (temperatures and counters), joined to `disk_info` by `diskNumber`; SATA drives stay in `disk_info`. Read-only.
#[tauri::command]
#[specta::specta]
pub async fn disk_live() -> Result<Vec<DiskLive>, AppError> {
    blocking(updates::specs::disk_live).await
}

/// L3 (CCD) groups and per-core CPU masks of processor group 0. Read-only.
#[tauri::command]
#[specta::specta]
pub async fn cpu_topology() -> Result<CpuTopology, AppError> {
    blocking(updates::specs::cpu_topology).await?.map_err(AppError::Internal)
}

/// USB host controllers, hubs, ports (including empty ones) and attached devices. Read-only.
#[tauri::command]
#[specta::specta]
pub async fn usb_topology() -> Result<UsbTopology, AppError> {
    blocking(usb::collect).await
}

/// Network adapters, addresses, link speed, counters and Wi-Fi link. Read-only; sends no traffic.
#[tauri::command]
#[specta::specta]
pub async fn network_status() -> Result<NetworkStatus, AppError> {
    blocking(netinfo::collect).await
}

/// Current driver settings of wired adapters that the Ethernet tweaks change. Read-only.
#[tauri::command]
#[specta::specta]
pub async fn ethernet_settings() -> Result<EthernetSettings, AppError> {
    blocking(tweaks::ethernet_settings).await?.map_err(AppError::Internal)
}

/// Extra details for one attached USB device, read on demand when its popup opens.
#[tauri::command]
#[specta::specta]
pub async fn usb_device_details(hub_id: String, port: u32) -> Result<UsbDeviceDetails, AppError> {
    blocking(move || usb::device_details(&hub_id, port)).await?.map_err(AppError::Internal)
}

/// Holds the USB plug/unplug watcher alive; `None` when registration failed.
pub struct UsbWatch(pub Option<usb::Watcher>);

/// Whether plug/unplug events (`usb-changed`) are being delivered, so the UI may poll less often.
#[tauri::command]
#[specta::specta]
pub async fn usb_watch_active(state: State<'_, UsbWatch>) -> Result<bool, AppError> {
    Ok(state.0.is_some())
}

/// Live DRAM timings of AMD Zen memory controllers via the user-installed PawnIO driver. Read-only.
#[tauri::command]
#[specta::specta]
pub async fn dram_timings() -> Result<DramTimings, AppError> {
    blocking(updates::specs::dram_timings).await
}

/// Starts a read-only Windows Update search and returns its check id; poll `update_check_status`.
#[tauri::command]
#[specta::specta]
pub async fn start_update_check(service: State<'_, Arc<UpdatesService>>) -> Result<u32, AppError> {
    let service = Arc::clone(&service);
    blocking(move || service.start_check()).await?
}

#[tauri::command]
#[specta::specta]
pub async fn update_check_status(
    service: State<'_, Arc<UpdatesService>>,
    check_id: u32,
) -> Result<UpdateCheckProgress, AppError> {
    service.check_status(check_id)
}

#[tauri::command]
#[specta::specta]
pub async fn cancel_update_check(service: State<'_, Arc<UpdatesService>>, check_id: u32) -> Result<(), AppError> {
    service.cancel_check(check_id)
}

/// Opens the Windows Update page of Settings. Takes no input.
#[tauri::command]
#[specta::specta]
pub async fn open_windows_update() -> Result<(), AppError> {
    blocking(updates::open_windows_update_settings).await?
}

/// Vendor update hints. Contacts the vendor sites only when `online` is true; otherwise it
/// reports cached lookups.
#[tauri::command]
#[specta::specta]
pub async fn vendor_hints(service: State<'_, Arc<UpdatesService>>, online: bool) -> Result<VendorHints, AppError> {
    let service = Arc::clone(&service);
    blocking(move || service.vendor_hints(online)).await?
}

/// Opens the vendor page behind a hint id from the last `vendor_hints` result, in the user's
/// browser and without admin rights.
#[tauri::command]
#[specta::specta]
pub async fn open_vendor_link(service: State<'_, Arc<UpdatesService>>, hint_id: String) -> Result<(), AppError> {
    let service = Arc::clone(&service);
    let elevated = elevation::is_elevated();
    blocking(move || service.open_vendor_link(&hint_id, elevated)).await?
}

#[tauri::command]
#[specta::specta]
pub async fn get_settings() -> Result<AppSettings, AppError> {
    Ok(AppSettings { allowed_hosts: net::ALLOWED_HOSTS.iter().map(|h| (*h).to_owned()).collect() })
}

/// What this process may do, as far as tweaks are concerned. Evaluated per call, never cached.
pub(crate) fn tweaks_context() -> TweaksContext {
    let elevated = elevation::is_elevated();
    TweaksContext {
        elevated,
        other_account: elevated && startup::account::elevated_as_different_account(),
        build: tweaks::system::os_build(),
    }
}

/// The fixed tweak catalog with each tweak's current state on this PC. Read-only.
#[tauri::command]
#[specta::specta]
pub async fn list_tweaks(service: State<'_, Arc<TweaksService>>) -> Result<TweakList, AppError> {
    let service = Arc::clone(&service);
    blocking(move || {
        service.list(&tweaks_context(), tweaks::system::device_management())
    })
    .await?
}

/// Current on/off state of each Windows protection feature in the security guide. Read-only.
#[tauri::command]
#[specta::specta]
pub async fn security_status() -> Result<Vec<core_types::SecurityStatus>, AppError> {
    blocking(tweaks::security_status::security_status).await
}

/// Static explanations of the Windows protection features this app never changes.
#[tauri::command]
#[specta::specta]
pub async fn security_guide() -> Vec<core_types::SecurityGuideEntry> {
    tweaks::catalog::security_guide()
}

/// Reviews the chosen changes (by tweak id) and returns a plan whose id `apply_tweak_plan`
/// accepts once. Changes nothing.
#[tauri::command]
#[specta::specta]
pub async fn plan_tweaks(
    service: State<'_, Arc<TweaksService>>,
    changes: Vec<TweakChange>,
) -> Result<TweakPlan, AppError> {
    let service = Arc::clone(&service);
    blocking(move || service.plan(&tweaks_context(), changes, core_types::unix_now())).await?
}

/// Reviews undoing every tweak this app has changed. Changes nothing.
#[tauri::command]
#[specta::specta]
pub async fn plan_revert_all_tweaks(service: State<'_, Arc<TweaksService>>) -> Result<TweakPlan, AppError> {
    let service = Arc::clone(&service);
    blocking(move || service.plan_revert_all(&tweaks_context(), core_types::unix_now())).await?
}

/// Applies a reviewed plan. Only the plan id and the restore point choice cross IPC; the backend
/// re-detects and re-checks everything, and the plan can be used once.
#[tauri::command]
#[specta::specta]
pub async fn apply_tweak_plan(
    app: tauri::AppHandle,
    service: State<'_, Arc<TweaksService>>,
    plan_id: String,
    restore_point: bool,
) -> Result<TweakRunResult, AppError> {
    let service = Arc::clone(&service);
    blocking(move || run_tweak_plan(&app, &service, &plan_id, restore_point)).await?
}

/// Runs a reviewed plan to the end (blocking): progress goes to the window, a refresh rate change arms its
/// revert timer, and Explorer is restarted once when the run needs it. Shared by the app and by MCP, so no path
/// can skip the display timer.
pub(crate) fn run_tweak_plan(
    app: &tauri::AppHandle,
    service: &Arc<TweaksService>,
    plan_id: &str,
    restore_point: bool,
) -> Result<TweakRunResult, AppError> {
    use tauri::Emitter;
    let elevated = elevation::is_elevated();
    let mut result = service.run_with_progress(&tweaks_context(), plan_id, restore_point, core_types::unix_now(), &mut |p| {
        if let tweaks::TweakProgress::DisplayConfirm { confirm, .. } = &p {
            arm_display_timer(app.clone(), Arc::clone(service), confirm.clone());
        }
        let _ = app.emit("tweak-progress", p);
    })?;
    finish_explorer(&mut result, || tweaks::explorer::restart(elevated));
    Ok(result)
}

/// What applying a built-in preset would change right now, as a reviewed plan. Changes nothing. The preset rule
/// (which ids are skipped) lives in the setup crate so the app and MCP share it.
#[tauri::command]
#[specta::specta]
pub async fn plan_preset(service: State<'_, Arc<TweaksService>>, profile_id: String) -> Result<PresetPlan, AppError> {
    let service = Arc::clone(&service);
    blocking(move || {
        let profile = setup::overview()
            .profiles
            .into_iter()
            .find(|p| p.id == profile_id)
            .ok_or_else(|| AppError::NotFound(format!("No preset with id {profile_id}.")))?;
        let list = service.list(&tweaks_context(), tweaks::system::device_management())?;
        let selection = setup::preset_selection(&list.tweaks, &profile.tweak_ids);
        let plan = if selection.changes.is_empty() {
            None
        } else {
            Some(service.plan(&tweaks_context(), selection.changes, core_types::unix_now())?)
        };
        Ok(PresetPlan { profile_id: profile.id, plan, skipped: selection.skipped })
    })
    .await?
}

/// Puts the previous refresh rate back after `confirm.seconds` unless the user kept it. The timer lives
/// here, not in the UI, so a black screen still reverts. Any caller of `TweaksService::run*` must use it.
pub(crate) fn arm_display_timer(app: tauri::AppHandle, service: Arc<TweaksService>, confirm: core_types::DisplayConfirm) {
    use tauri::Emitter;
    std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_secs(u64::from(confirm.seconds)));
        for attempt in 0..3 {
            match service.display_revert(&tweaks_context(), confirm.token, core_types::unix_now(), std::time::Duration::from_secs(300)) {
                Ok(true) => {
                    let _ = app.emit("display-reverted", confirm.token);
                    return;
                }
                Ok(false) => return,
                Err(e) => {
                    eprintln!("could not put the previous refresh rate back (attempt {}): {e}", attempt + 1);
                    if attempt < 2 {
                        std::thread::sleep(std::time::Duration::from_secs(2));
                    }
                }
            }
        }
    });
}

/// The user kept the new refresh rate. true = it was still waiting for the answer.
#[tauri::command]
#[specta::specta]
pub async fn keep_display_mode(service: State<'_, Arc<TweaksService>>, token: u32) -> Result<bool, AppError> {
    let service = Arc::clone(&service);
    blocking(move || service.display_keep(token)).await?
}

/// Puts the previous refresh rate back now. true = it was put back by this call.
#[tauri::command]
#[specta::specta]
pub async fn revert_display_mode(
    app: tauri::AppHandle,
    service: State<'_, Arc<TweaksService>>,
    token: u32,
) -> Result<bool, AppError> {
    use tauri::Emitter;
    let service = Arc::clone(&service);
    let reverted = blocking(move || {
        service.display_revert(&tweaks_context(), token, core_types::unix_now(), std::time::Duration::from_secs(30))
    })
    .await??;
    if reverted {
        let _ = app.emit("display-reverted", token);
    }
    Ok(reverted)
}

/// Restarts Explorer once when the finished run changed something that needs it, and records the outcome.
fn finish_explorer(result: &mut TweakRunResult, restart: impl FnOnce() -> Result<(), String>) {
    if !result.restart.explorer {
        return;
    }
    match restart() {
        Ok(()) => result.explorer_restarted = true,
        Err(e) => result.explorer_restart_error = Some(e),
    }
}

/// Asks Windows to restart the PC (not forced).
#[tauri::command]
#[specta::specta]
pub async fn restart_pc() -> Result<(), AppError> {
    blocking(|| tweaks::reboot::restart_pc().map_err(AppError::Os)).await?
}

/// Restarts File Explorer as the signed-in user (never elevated) so shell tweaks show.
#[tauri::command]
#[specta::specta]
pub async fn restart_explorer() -> Result<(), AppError> {
    let elevated = elevation::is_elevated();
    blocking(move || tweaks::explorer::restart(elevated).map_err(AppError::Os)).await?
}

/// Shows the .reg backup written by the latest tweak run of this session in Explorer. The path
/// is the one the backend remembers; nothing crosses IPC.
#[tauri::command]
#[specta::specta]
pub async fn reveal_tweak_backup(service: State<'_, Arc<TweaksService>>) -> Result<(), AppError> {
    let service = Arc::clone(&service);
    blocking(move || {
        let path = service
            .last_backup()
            .ok_or_else(|| AppError::NotFound("No backup was written in this session.".to_owned()))?;
        storage::reveal_path(&path.to_string_lossy())
    })
    .await?
}

/// The most recent tweak changes the app has made (or attempted), newest first.
#[tauri::command]
#[specta::specta]
pub async fn tweak_history(
    service: State<'_, Arc<TweaksService>>,
    limit: u32,
) -> Result<Vec<JournalEntry>, AppError> {
    let service = Arc::clone(&service);
    let limit = limit.clamp(1, 100);
    blocking(move || service.history(limit)).await?
}

/// Lists present PCI devices with the interrupt mode each one uses and the current MSI /
/// affinity registry values. Read-only.
#[tauri::command]
#[specta::specta]
pub async fn list_interrupt_devices(service: State<'_, Arc<InterruptsService>>) -> Result<InterruptInventory, AppError> {
    let service = Arc::clone(&service);
    let elevated = elevation::is_elevated();
    blocking(move || service.scan(elevated)).await?
}

/// Reviews interrupt setting changes (device id, field, value only). Changes nothing.
#[tauri::command]
#[specta::specta]
pub async fn plan_interrupt_changes(
    service: State<'_, Arc<InterruptsService>>,
    changes: Vec<InterruptChange>,
) -> Result<InterruptPlan, AppError> {
    let service = Arc::clone(&service);
    let ctx = InterruptsContext { elevated: elevation::is_elevated() };
    blocking(move || service.plan(&ctx, changes, core_types::unix_now())).await?
}

/// Reviews putting every interrupt setting this app changed back to its original. Changes nothing.
#[tauri::command]
#[specta::specta]
pub async fn plan_undo_interrupts(service: State<'_, Arc<InterruptsService>>) -> Result<InterruptPlan, AppError> {
    let service = Arc::clone(&service);
    let ctx = InterruptsContext { elevated: elevation::is_elevated() };
    blocking(move || service.plan_undo_all(&ctx, core_types::unix_now())).await?
}

/// Reviews putting one interrupt setting of one device back to its original. Changes nothing.
#[tauri::command]
#[specta::specta]
pub async fn plan_undo_interrupt(
    service: State<'_, Arc<InterruptsService>>,
    id: String,
    field: core_types::InterruptField,
) -> Result<InterruptPlan, AppError> {
    let service = Arc::clone(&service);
    let ctx = InterruptsContext { elevated: elevation::is_elevated() };
    blocking(move || service.plan_undo_one(&ctx, &id, field, core_types::unix_now())).await?
}

/// Applies a reviewed interrupt plan once. Only the plan id and the restore point choice cross IPC.
#[tauri::command]
#[specta::specta]
pub async fn apply_interrupt_plan(
    service: State<'_, Arc<InterruptsService>>,
    plan_id: String,
    restore_point: bool,
) -> Result<InterruptRunResult, AppError> {
    let service = Arc::clone(&service);
    let ctx = InterruptsContext { elevated: elevation::is_elevated() };
    blocking(move || service.run(&ctx, &plan_id, restore_point, core_types::unix_now())).await?
}

/// Shows the .reg backup of the latest interrupt run of this session in Explorer.
#[tauri::command]
#[specta::specta]
pub async fn reveal_interrupt_backup(service: State<'_, Arc<InterruptsService>>) -> Result<(), AppError> {
    let service = Arc::clone(&service);
    blocking(move || {
        let path = service
            .last_backup()
            .ok_or_else(|| AppError::NotFound("No backup was written in this session.".to_owned()))?;
        storage::reveal_path(&path.to_string_lossy())
    })
    .await?
}

/// The most recent interrupt changes the app has made (or attempted), newest first.
#[tauri::command]
#[specta::specta]
pub async fn interrupt_history(
    service: State<'_, Arc<InterruptsService>>,
    limit: u32,
) -> Result<Vec<JournalEntry>, AppError> {
    let service = Arc::clone(&service);
    let limit = limit.clamp(1, 100);
    blocking(move || service.history(limit)).await?
}

/// Built-in tweak profiles and third-party tool links for the Setup page.
#[tauri::command]
#[specta::specta]
pub async fn get_setup_overview() -> Result<SetupOverview, AppError> {
    Ok(setup::overview())
}

/// Opens a known setup tool's web page in the browser. Only tool ids are accepted, never URLs.
#[tauri::command]
#[specta::specta]
pub async fn open_setup_tool(tool_id: String) -> Result<(), AppError> {
    let elevated = elevation::is_elevated();
    blocking(move || setup::open_tool(&tool_id, elevated)).await?
}

/// Launches the Microsoft Activation Scripts in a new PowerShell window. Takes no input.
#[tauri::command]
#[specta::specta]
pub async fn run_activation_script() -> Result<(), AppError> {
    let elevated = elevation::is_elevated();
    if !elevated {
        return Err(AppError::NotElevated(
            "This app isn't running as administrator, so the activation script can't be launched. Restart the app as administrator and try again.".to_owned(),
        ));
    }
    blocking(setup::run_activation_script).await?
}

/// Connected drives that hold Windows install files, for the Setup page's install USB step.
#[tauri::command]
#[specta::specta]
pub async fn list_install_drives() -> Result<Vec<InstallDrive>, AppError> {
    blocking(|| install_media::candidates(&storage::list_drives())).await
}

/// The languages, regions and keyboards the install USB answer file can be set to.
#[tauri::command]
#[specta::specta]
pub async fn list_answer_file_locales() -> Vec<LocaleChoice> {
    install_media::locales()
}

/// The answer file text for these options, or the reason they can't be used. Writes nothing.
#[tauri::command]
#[specta::specta]
pub async fn preview_answer_file(options: AnswerFileOptions) -> Result<String, AppError> {
    install_media::preview(&options)
}

/// Writes `autounattend.xml` to the root of an install drive (by id from `list_install_drives`).
/// An answer file made by another tool is only replaced when `replace_other` is true, after a backup copy.
/// With `options.install_optimizer`, the installer kept next to the app is copied to the drive and
/// run by the answer file at the first sign-in. The app never runs it.
#[tauri::command]
#[specta::specta]
pub async fn write_answer_file(drive_id: String, options: AnswerFileOptions, replace_other: bool) -> Result<AnswerFileWritten, AppError> {
    blocking(move || install_media::write(&storage::list_drives(), &drive_id, &options, replace_other)).await?
}

/// The installer this copy of the app was installed from, if it is stored next to the app.
#[tauri::command]
#[specta::specta]
pub async fn own_installer() -> Result<Option<OwnInstaller>, AppError> {
    blocking(|| install_media::own_installer(env!("CARGO_PKG_VERSION"))).await
}

/// Removes the answer file from an install drive, if this app wrote it.
#[tauri::command]
#[specta::specta]
pub async fn remove_answer_file(drive_id: String) -> Result<(), AppError> {
    blocking(move || install_media::remove(&storage::list_drives(), &drive_id)).await?
}

/// Largest bundled legal document we will read, in bytes.
const LEGAL_DOC_MAX_BYTES: u64 = 4 * 1024 * 1024;

/// Bundled file name for a legal document (see the `resources` map in tauri.conf.json).
fn legal_doc_file(doc: LegalDoc) -> &'static str {
    match doc {
        LegalDoc::License => "LICENSE.txt",
        LegalDoc::Privacy => "PRIVACY.md",
        LegalDoc::ThirdPartyLicenses => "THIRD_PARTY_LICENSES.md",
        LegalDoc::ThirdPartyNotices => "THIRD_PARTY_NOTICES.md",
    }
}

/// Returns the text of one of the four bundled legal documents. Takes an enum, never a path.
#[tauri::command]
#[specta::specta]
pub async fn legal_doc(app: tauri::AppHandle, doc: LegalDoc) -> Result<String, AppError> {
    use tauri::Manager;
    let missing = || AppError::NotFound("This document isn't included in this build.".to_owned());
    let path = app.path().resource_dir().map_err(|_| missing())?.join(legal_doc_file(doc));
    blocking(move || {
        let meta = std::fs::metadata(&path).map_err(|_| missing())?;
        if meta.len() > LEGAL_DOC_MAX_BYTES {
            return Err(AppError::Refused("This document is too large to show here.".to_owned()));
        }
        std::fs::read_to_string(&path).map_err(|_| missing())
    })
    .await?
}

// ---- MCP (local AI agent server) -------------------------------------------------------------------------------------

/// The MCP server's switches, token and endpoint.
#[tauri::command]
#[specta::specta]
pub async fn mcp_status(mcp: State<'_, Arc<mcp::McpController>>) -> Result<McpStatus, AppError> {
    Ok(mcp.status())
}

/// Turns the MCP server on or off. On binds 127.0.0.1 only; off closes the listener before returning.
#[tauri::command]
#[specta::specta]
pub async fn mcp_set_enabled(mcp: State<'_, Arc<mcp::McpController>>, enabled: bool) -> Result<McpStatus, AppError> {
    let mcp = Arc::clone(&mcp);
    blocking(move || mcp.set_enabled(enabled)).await
}

/// Allows or forbids changes made through MCP. Takes effect on the agent's next call.
#[tauri::command]
#[specta::specta]
pub async fn mcp_set_write_enabled(mcp: State<'_, Arc<mcp::McpController>>, enabled: bool) -> Result<McpStatus, AppError> {
    let mcp = Arc::clone(&mcp);
    blocking(move || mcp.set_write_enabled(enabled)).await
}

/// Makes a new token; agents holding the old one are locked out from their next request.
#[tauri::command]
#[specta::specta]
pub async fn mcp_regenerate_token(mcp: State<'_, Arc<mcp::McpController>>) -> Result<McpStatus, AppError> {
    let mcp = Arc::clone(&mcp);
    blocking(move || mcp.regenerate_token()).await
}

/// The newest changes agents made through MCP (at most 100), newest first.
#[tauri::command]
#[specta::specta]
pub async fn mcp_activity(mcp: State<'_, Arc<mcp::McpController>>, limit: u32) -> Result<Vec<McpActivityEntry>, AppError> {
    let mcp = Arc::clone(&mcp);
    blocking(move || mcp.activity(limit)).await
}

#[cfg(test)]
mod finish_explorer_tests {
    use super::*;
    use core_types::RestartNeeds;

    fn result(explorer: bool) -> TweakRunResult {
        TweakRunResult {
            items: Vec::new(),
            restart: RestartNeeds { explorer, ..Default::default() },
            restore_point: None,
            backup_file: None,
            explorer_restarted: false,
            explorer_restart_error: None,
            display_confirm: None,
        }
    }

    #[test]
    fn finish_explorer_skips_when_not_needed() {
        let mut r = result(false);
        let mut calls = 0;
        finish_explorer(&mut r, || {
            calls += 1;
            Ok(())
        });
        assert_eq!(calls, 0);
        assert!(!r.explorer_restarted);
        assert_eq!(r.explorer_restart_error, None);
    }

    #[test]
    fn finish_explorer_records_success_once() {
        let mut r = result(true);
        let mut calls = 0;
        finish_explorer(&mut r, || {
            calls += 1;
            Ok(())
        });
        assert_eq!(calls, 1);
        assert!(r.explorer_restarted);
        assert_eq!(r.explorer_restart_error, None);
        assert!(r.restart.explorer);
    }

    #[test]
    fn finish_explorer_records_failure() {
        let mut r = result(true);
        finish_explorer(&mut r, || Err("x".to_owned()));
        assert!(!r.explorer_restarted);
        assert_eq!(r.explorer_restart_error.as_deref(), Some("x"));
    }
}

#[cfg(test)]
mod legal_tests {
    use super::*;

    const ALL: [LegalDoc; 4] =
        [LegalDoc::License, LegalDoc::Privacy, LegalDoc::ThirdPartyLicenses, LegalDoc::ThirdPartyNotices];

    #[test]
    fn legal_doc_files_are_distinct_and_bundled() {
        let names: std::collections::HashSet<_> = ALL.iter().map(|d| legal_doc_file(*d)).collect();
        assert_eq!(names.len(), 4);
        let conf: serde_json::Value = serde_json::from_str(include_str!("../tauri.conf.json")).expect("valid json");
        let resources = conf["bundle"]["resources"].as_object().expect("resources map");
        let bundled: std::collections::HashSet<_> = resources.values().filter_map(|v| v.as_str()).collect();
        for d in ALL {
            assert!(bundled.contains(legal_doc_file(d)), "{d:?} not bundled");
        }
    }
}
