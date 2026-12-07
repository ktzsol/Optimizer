//! Elevated integration test for `datadir::secure_data_dir()`. The lib target cannot host tests
//! (see the comment in Cargo.toml), so datadir.rs is included by path; nothing here links Tauri.
//!
//! Run the test exe from an elevated process: `<exe> --ignored --nocapture`.

#![cfg(windows)]

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::process::Command;

#[path = "../src/datadir.rs"]
#[allow(dead_code)]
mod datadir;

const EXPECTED_SDDL_ACES: [&str; 2] = ["A;OICI;FA;;;SY", "A;OICI;FA;;;BA"];

fn whoami() -> (String, String) {
    let out = Command::new("whoami").args(["/user", "/fo", "csv", "/nh"]).output().expect("run whoami");
    let text = String::from_utf8_lossy(&out.stdout).trim().to_owned();
    let mut parts = text.split("\",\"");
    let user = parts.next().expect("whoami user").trim_matches('"').to_owned();
    let sid = parts.next().expect("whoami sid").trim_matches('"').to_owned();
    assert!(sid.starts_with("S-1-"), "unexpected whoami output: {text}");
    (user, sid)
}

fn entries(dir: &Path) -> BTreeSet<String> {
    match std::fs::read_dir(dir) {
        Ok(rd) => rd.filter_map(Result::ok).map(|e| e.file_name().to_string_lossy().into_owned()).collect(),
        Err(_) => BTreeSet::new(),
    }
}

fn sddl_of(p: &Path) -> String {
    let cmd = format!("(Get-Acl -LiteralPath '{}').Sddl", p.display());
    let out = Command::new("powershell").args(["-NoProfile", "-Command", &cmd]).output().expect("run powershell");
    assert!(out.status.success(), "Get-Acl failed: {}", String::from_utf8_lossy(&out.stderr));
    String::from_utf8_lossy(&out.stdout).trim().to_owned()
}

/// Checks owner, protection and the exact ACE set of an SDDL string.
fn check_sddl(sddl: &str) {
    let o = sddl.find("O:").unwrap_or_else(|| panic!("no owner in {sddl}")) + 2;
    let owner_end = sddl[o..].find(['G', 'D']).map_or(sddl.len(), |i| o + i);
    let owner = &sddl[o..owner_end];
    assert!(owner == "BA" || owner == "SY", "owner {owner} is not BA/SY in {sddl}");

    let d = sddl.find("D:").unwrap_or_else(|| panic!("no DACL in {sddl}")) + 2;
    let dacl = &sddl[d..];
    let paren = dacl.find('(').unwrap_or_else(|| panic!("no ACEs in {sddl}"));
    assert!(dacl[..paren].contains('P'), "DACL not protected: {sddl}");
    let aces: Vec<&str> = dacl[paren..].split(')').filter(|s| !s.is_empty()).map(|s| s.trim_start_matches('(')).collect();
    assert_eq!(aces.len(), 2, "expected exactly two ACEs: {sddl}");
    for ace in &aces {
        let flags = ace.split(';').nth(1).unwrap_or("");
        assert!(!flags.contains("ID"), "inherited ACE present: {ace}");
    }
    for want in EXPECTED_SDDL_ACES {
        assert!(aces.contains(&want), "missing ACE {want} in {sddl}");
    }
}

fn remove_tree(p: &Path) {
    if !p.exists() {
        return;
    }
    if std::fs::remove_dir_all(p).is_ok() {
        return;
    }
    println!("cleanup: remove_dir_all denied for {}; resetting ownership/ACLs", p.display());
    let _ = Command::new("takeown").args(["/F"]).arg(p).args(["/R", "/A", "/D", "Y"]).output();
    let _ = Command::new("icacls").arg(p).args(["/reset", "/T", "/C"]).output();
    if let Err(e) = std::fs::remove_dir_all(p) {
        println!("cleanup: FAILED to remove {}: {e}", p.display());
    }
}

struct Cleanup {
    base: PathBuf,
    sid: String,
    base_existed: bool,
    sid_existed: bool,
    pre_entries: BTreeSet<String>,
}

impl Drop for Cleanup {
    fn drop(&mut self) {
        if !self.sid_existed {
            remove_tree(&self.base.join(&self.sid));
            let prefix = format!("{}.untrusted-", self.sid);
            for name in entries(&self.base) {
                if name.starts_with(&prefix) && !self.pre_entries.contains(&name) {
                    remove_tree(&self.base.join(&name));
                }
            }
        }
        if !self.base_existed && self.base.exists() && entries(&self.base).is_empty() {
            let _ = std::fs::remove_dir(&self.base);
        }
        println!("cleanup done");
    }
}

#[test]
#[ignore = "needs an elevated process; run the test exe under sudo"]
fn secure_data_dir_elevated() {
    let (user, sid) = whoami();
    let program_data = PathBuf::from(std::env::var("ProgramData").expect("ProgramData env var"));
    let base = program_data.join("com.ktzsol.optimizer");
    let expected = base.join(&sid);

    // The third-party tool's folder must never be touched by us.
    let foreign = program_data.join("Optimizer");
    let foreign_sddl_before = if foreign.exists() { Some(sddl_of(&foreign)) } else { None };

    let pre_entries = entries(&base);
    let guard = Cleanup { base: base.clone(), sid: sid.clone(), base_existed: base.exists(), sid_existed: expected.exists(), pre_entries: pre_entries.clone() };
    println!("pre-state: base existed={}, sid folder existed={}, entries={pre_entries:?}", guard.base_existed, guard.sid_existed);

    // Step 3: location.
    let p = datadir::secure_data_dir().unwrap_or_else(|e| panic!("secure_data_dir failed: {e}"));
    assert_eq!(p.to_string_lossy().to_lowercase(), expected.to_string_lossy().to_lowercase(), "unexpected path");
    assert!(p.is_dir());
    println!("PASS location {}", p.display());

    // Step 4: owner / DACL.
    let sddl = sddl_of(&p);
    println!("SDDL: {sddl}");
    check_sddl(&sddl);
    println!("PASS owner + protected DACL");

    // Step 5: idempotence.
    let before = entries(&base);
    let p2 = datadir::secure_data_dir().expect("second call");
    assert_eq!(p2, p);
    let after = entries(&base);
    assert!(after.iter().all(|n| !n.contains(".untrusted-") || before.contains(n)), "idempotent call created an .untrusted entry: {after:?}");
    println!("PASS idempotence");

    // Step 6: untrusted replacement.
    if guard.sid_existed {
        println!("SKIP untrusted check: folder pre-existed");
    } else {
        std::fs::write(p.join("smoke-marker.txt"), "marker").expect("write marker");
        let out = Command::new("icacls").arg(&p).args(["/setowner", &user]).output().expect("run icacls");
        assert!(out.status.success(), "icacls /setowner failed: {} {}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));

        let before = entries(&base);
        let p3 = datadir::secure_data_dir().expect("call after owner change");
        assert_eq!(p3, p);
        assert!(!p.join("smoke-marker.txt").exists(), "marker survived in the new folder");
        let new_sddl = sddl_of(&p);
        assert_eq!(new_sddl, sddl, "new folder SDDL differs");
        let prefix = format!("{sid}.untrusted-");
        let created: Vec<String> = entries(&base).into_iter().filter(|n| !before.contains(n) && n.starts_with(&prefix)).collect();
        assert_eq!(created.len(), 1, "expected exactly one new {prefix}* entry, got {created:?}");
        assert!(base.join(&created[0]).join("smoke-marker.txt").exists(), "marker missing from {}", created[0]);
        println!("PASS untrusted replacement ({})", created[0]);
    }

    // Step 7: the third-party folder is untouched.
    if let Some(before) = foreign_sddl_before {
        assert_eq!(sddl_of(&foreign), before, "ACL of {} changed", foreign.display());
        println!("PASS third-party folder ACL unchanged");
    } else {
        println!("SKIP third-party folder check: it does not exist");
    }

    drop(guard);
    println!("PASS cleanup");
}
