// Prevents additional console window on Windows in release, DO NOT REMOVE!!
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

fn main() {
    // The restore point helper is this same executable started with one flag. It must run before
    // anything else (no Tauri, no webview) and exits with its own code.
    if std::env::args().nth(1).as_deref() == Some(tweaks::restore::HELPER_FLAG) {
        std::process::exit(tweaks::restore::run_helper());
    }
    // Used by the installer: downloads and installs the PawnIO driver, then exits with a code.
    // Runs before Tauri and the single-instance check.
    if std::env::args().nth(1).as_deref() == Some(updates::pawnio_setup::INSTALL_FLAG) {
        std::process::exit(updates::pawnio_setup::run_install());
    }
    #[cfg(debug_assertions)]
    if std::env::args().any(|arg| arg == "--export-bindings") {
        optimizer_lib::export_bindings();
        return;
    }
    // Debug builds only: sets the MCP switches for a live test, then exits (see `mcp_dev_settings`).
    #[cfg(debug_assertions)]
    {
        let args: Vec<String> = std::env::args().collect();
        if let Some(at) = args.iter().position(|arg| arg == "--mcp-dev-settings") {
            std::process::exit(optimizer_lib::mcp_dev_settings(&args[at + 1..]));
        }
    }
    // Started by "Restart as administrator": let the old window finish closing first, so the
    // single-instance check in `run()` doesn't hand control back to it.
    optimizer_lib::elevation::wait_for_previous_instance();
    optimizer_lib::run()
}
