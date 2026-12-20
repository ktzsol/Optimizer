use tauri_build::{AppManifest, Attributes, WindowsAttributes};

/// Every command exposed to the webview must be listed here; Tauri 2 only enforces
/// per-command permissions for commands declared in the app manifest.
const COMMANDS: &[&str] = &[
    "ping",
    "list_processes",
    "system_load",
    "scan_startup",
    "list_services",
    "control_service",
    "set_service_start_type",
    "set_startup_enabled",
    "set_startup_enabled_many",
    "undo_startup_change",
    "reveal_startup_entry",
    "restart_as_admin",
    "recent_startup_changes",
    "list_drives",
    "start_defrag",
    "defrag_status",
    "start_scan",
    "scan_status",
    "cancel_scan",
    "scan_children",
    "scan_summary",
    "reveal_in_explorer",
    "recycle_scan_item",
    "list_cleanup_categories",
    "analyze_cleanup",
    "run_cleanup",
    "cleanup_status",
    "cancel_cleanup",
    "recent_cleanups",
    "hardware_inventory",
    "system_specs",
    "disk_health",
    "disk_info",
    "cpu_topology",
    "cpu_details",
    "memory_details",
    "gpu_details",
    "usb_topology",
    "network_status",
    "ethernet_settings",
    "usb_watch_active",
    "usb_device_details",
    "dram_timings",
    "start_update_check",
    "update_check_status",
    "cancel_update_check",
    "open_windows_update",
    "vendor_hints",
    "open_vendor_link",
    "get_settings",
    "list_tweaks",
    "security_status",
    "security_guide",
    "plan_tweaks",
    "plan_revert_all_tweaks",
    "apply_tweak_plan",
    "plan_preset",
    "keep_display_mode",
    "revert_display_mode",
    "tweak_history",
    "restart_explorer",
    "restart_pc",
    "reveal_tweak_backup",
    "list_interrupt_devices",
    "plan_interrupt_changes",
    "plan_undo_interrupts",
    "plan_undo_interrupt",
    "apply_interrupt_plan",
    "reveal_interrupt_backup",
    "interrupt_history",
    "get_setup_overview",
    "open_setup_tool",
    "run_activation_script",
    "list_install_drives",
    "list_answer_file_locales",
    "preview_answer_file",
    "write_answer_file",
    "remove_answer_file",
    "own_installer",
    "store_health",
    "legal_doc",
    "mcp_status",
    "mcp_set_enabled",
    "mcp_set_write_enabled",
    "mcp_regenerate_token",
    "mcp_activity",
];

fn main() {
    println!("cargo:rerun-if-changed=windows-app.manifest");

    let mut attributes = Attributes::new().app_manifest(AppManifest::new().commands(COMMANDS));

    // Admin-at-launch applies to release builds only so `tauri dev` and `cargo test`
    // keep working from a non-elevated shell.
    if std::env::var("PROFILE").as_deref() == Ok("release") {
        attributes = attributes.windows_attributes(
            WindowsAttributes::new().app_manifest(include_str!("windows-app.manifest")),
        );
    }

    tauri_build::try_build(attributes).expect("failed to run tauri-build");
}
