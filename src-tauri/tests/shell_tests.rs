//! Shell-level checks. These live in an integration test because the lib target cannot host tests
//! (see the comment in Cargo.toml); nothing here links Tauri.

use std::collections::BTreeSet;

#[path = "../src/crash.rs"]
#[allow(dead_code)]
mod crash;

const BUILD_RS: &str = include_str!("../build.rs");
const LIB_RS: &str = include_str!("../src/lib.rs");
const CAPABILITY: &str = include_str!("../capabilities/default.json");

fn read(rel: &str) -> String {
    let path = format!("{}/{rel}", env!("CARGO_MANIFEST_DIR"));
    std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("cannot read {path}: {e}"))
}

fn json_version(rel: &str) -> String {
    let value: serde_json::Value = serde_json::from_str(&read(rel)).unwrap_or_else(|e| panic!("{rel} is not valid JSON: {e}"));
    value["version"].as_str().unwrap_or_else(|| panic!("{rel} has no version")).to_owned()
}

#[test]
fn versions_match_the_crate_version() {
    for rel in ["../package.json", "../ui/package.json", "tauri.conf.json"] {
        assert_eq!(json_version(rel), env!("CARGO_PKG_VERSION"), "version mismatch in {rel}");
    }
}

fn collect(label: &str, names: Vec<String>) -> BTreeSet<String> {
    let set: BTreeSet<String> = names.iter().cloned().collect();
    assert_eq!(set.len(), names.len(), "{label} lists a command twice");
    set
}

fn build_rs_commands() -> BTreeSet<String> {
    let start = BUILD_RS.find("const COMMANDS").expect("build.rs has no COMMANDS");
    let body = &BUILD_RS[start..];
    let body = &body[..body.find("];").expect("COMMANDS is not closed")];
    let names = body.split('"').skip(1).step_by(2).map(str::to_owned).collect();
    collect("build.rs COMMANDS", names)
}

fn capability_commands() -> BTreeSet<String> {
    let value: serde_json::Value = serde_json::from_str(CAPABILITY).expect("capability file is valid JSON");
    let names = value["permissions"]
        .as_array()
        .expect("permissions array")
        .iter()
        .filter_map(|p| p.as_str()?.strip_prefix("allow-").map(|n| n.replace('-', "_")))
        .collect();
    collect("capabilities/default.json", names)
}

fn lib_rs_commands() -> BTreeSet<String> {
    let start = LIB_RS.find("collect_commands![").expect("lib.rs has no collect_commands!") + "collect_commands![".len();
    let body = &LIB_RS[start..];
    let body = &body[..body.find(']').expect("collect_commands! is not closed")];
    let stripped: String = body.lines().map(|l| l.split("//").next().unwrap_or("")).collect::<Vec<_>>().join("\n");
    let names = stripped
        .split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| s.rsplit("::").next().unwrap_or(s).to_owned())
        .collect();
    collect("lib.rs collect_commands!", names)
}

#[test]
fn the_three_command_lists_agree() {
    let lists = [("build.rs", build_rs_commands()), ("capabilities", capability_commands()), ("lib.rs", lib_rs_commands())];
    let mut problems = Vec::new();
    for (name, set) in &lists {
        for (other_name, other) in &lists {
            for missing in other.difference(set) {
                problems.push(format!("`{missing}` is in {other_name} but missing from {name}"));
            }
        }
    }
    assert!(problems.is_empty(), "command lists differ:\n{}", problems.join("\n"));
}

#[test]
fn panics_are_appended_to_crash_log() {
    let dir = std::env::temp_dir().join(format!("optimizer-crash-test-{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("temp dir");
    crash::install();
    crash::set_dir(&dir);
    let _ = std::panic::catch_unwind(|| panic!("crash-test-marker"));
    let log = std::fs::read_to_string(dir.join("crash.log")).expect("crash.log written");
    let _ = std::fs::remove_dir_all(&dir);
    assert!(log.contains("crash-test-marker"), "marker missing from: {log}");
    assert!(log.contains("panicked at"), "location line missing from: {log}");
}

#[test]
fn the_nsis_hook_keeps_a_copy_of_the_installer_next_to_the_app() {
    let conf: serde_json::Value = serde_json::from_str(&read("tauri.conf.json")).expect("tauri.conf.json is valid JSON");
    let hooks = conf["bundle"]["windows"]["nsis"]["installerHooks"].as_str().expect("nsis.installerHooks is set");
    // The file name is the one install-media looks for (media::INSTALLER_FILE).
    let hook = read(hooks.trim_start_matches("./"));
    assert!(hook.contains(r"$INSTDIR\Optimizer-setup.exe"), "hook does not name the installer copy");
    assert!(hook.contains("NSIS_HOOK_POSTINSTALL") && hook.contains("NSIS_HOOK_PREUNINSTALL"));
}
