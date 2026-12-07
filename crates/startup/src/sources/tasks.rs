//! Scheduled tasks that run at logon or boot, read through the Task Scheduler COM API.

use core_types::{StartupScope, StartupSource, StartupState};
use windows::Win32::System::TaskScheduler::{
    IComHandlerAction, IExecAction, IRegisteredTask, ITaskFolder, ITaskService, TASK_ACTION_COM_HANDLER,
    TASK_ACTION_EXEC, TASK_RUNLEVEL_LUA, TASK_TRIGGER_BOOT, TASK_TRIGGER_LOGON, TaskScheduler,
};
use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance};
use windows::Win32::System::Variant::VARIANT;
use windows::core::{BSTR, Interface};
use winreg::RegKey;
use winreg::enums::{HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, KEY_READ};

use crate::account;
use crate::allowlist::{builtin_task_note, updater_task_note};
use crate::com::ComGuard;
use crate::raw::{RawEntry, ToggleTarget};

/// Tasks Microsoft ships; disabling them can break Windows, so only allowlisted ones are toggleable.
const BUILTIN_PREFIX: &str = "\\microsoft\\windows\\";
/// `TASK_ENUM_HIDDEN`: include hidden tasks.
const ENUM_HIDDEN: i32 = 1;
const MAX_DEPTH: usize = 12;
/// Tasks under here are Microsoft's, whoever the principal is.
const MICROSOFT_PREFIX: &str = "\\microsoft\\";

/// Whether a task is listed and toggleable. `None` = not listed. Otherwise
/// `(toggleable, note)`. Listed when it fires at logon/boot, or is an allowlisted built-in task,
/// or is a known updater. Built-in (`\microsoft\windows\`) tasks are toggleable only when allowlisted.
fn task_policy(
    path_lower: &str,
    leaf_lower: &str,
    has_startup_trigger: bool,
) -> Option<(bool, Option<&'static str>)> {
    let builtin = path_lower.starts_with(BUILTIN_PREFIX);
    if let Some(note) = builtin_task_note(path_lower) {
        return Some((true, Some(note)));
    }
    if let Some(note) = updater_task_note(leaf_lower) {
        return Some((!builtin, Some(note)));
    }
    has_startup_trigger.then_some((!builtin, None))
}

/// A user-owned task runs as the current user without elevation, so it needs no admin rights.
fn is_user_owned(task: &IRegisteredTask, path_lower: &str, me: Option<&[u8]>) -> bool {
    let Some(me) = me else { return false };
    if path_lower.starts_with(MICROSOFT_PREFIX) {
        return false;
    }
    // SAFETY: COM is initialised by the caller; out-pointers are to locals.
    let (user, limited) = unsafe {
        let Some(principal) = task.Definition().ok().and_then(|d| d.Principal().ok()) else { return false };
        let mut user = BSTR::new();
        let mut level = Default::default();
        if principal.UserId(&mut user).is_err() || principal.RunLevel(&mut level).is_err() {
            return false;
        }
        (user.to_string(), level == TASK_RUNLEVEL_LUA)
    };
    limited && account::sid_of_account(&user).is_some_and(|sid| account::sids_equal(&sid, me))
}

fn quoted(path: &str) -> String {
    if path.contains(' ') && !path.starts_with('"') { format!("\"{path}\"") } else { path.to_owned() }
}

/// A task action with a bare file name runs relative to its working directory, so anchor it
/// there; otherwise a program like `FanControl.exe` could never be located or verified.
fn anchor_to_working_dir(path: &str, work_dir: &str) -> String {
    let unquoted = path.trim_matches('"');
    if work_dir.is_empty() || unquoted.contains(['\\', '/', '%']) {
        return path.to_owned();
    }
    format!("{}\\{unquoted}", work_dir.trim_matches('"').trim_end_matches('\\'))
}

/// In-process server DLL registered for a COM class id, if any.
///
/// The per-user registration is consulted first because Windows prefers it over the machine
/// one, which makes `HKCU\Software\Classes\CLSID` a well-known task-hijacking spot.
fn com_server_path(class_id: &str) -> Option<String> {
    let subkey = format!(r"Software\Classes\CLSID\{class_id}\InprocServer32");
    [HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE].into_iter().find_map(|hive| {
        let key = RegKey::predef(hive).open_subkey_with_flags(&subkey, KEY_READ).ok()?;
        key.get_value::<String, _>("").ok().filter(|s| !s.is_empty())
    })
}

/// True when any trigger of the task fires at logon or boot and is itself enabled.
///
/// # Safety
/// COM must be initialised on the calling thread.
unsafe fn has_startup_trigger(task: &IRegisteredTask) -> Option<bool> {
    // SAFETY: COM is initialised per the function contract; out-pointers are to locals.
    unsafe {
        let triggers = task.Definition().ok()?.Triggers().ok()?;
        let mut count = 0;
        triggers.Count(&mut count).ok()?;
        for i in 1..=count {
            let Ok(trigger) = triggers.get_Item(i) else { continue };
            let mut kind = Default::default();
            if trigger.Type(&mut kind).is_err() {
                continue;
            }
            let mut enabled = Default::default();
            let _ = trigger.Enabled(&mut enabled);
            if (kind == TASK_TRIGGER_LOGON || kind == TASK_TRIGGER_BOOT) && enabled.as_bool() {
                return Some(true);
            }
        }
        Some(false)
    }
}

/// Command lines of every executable or COM-handler action of the task, in order.
///
/// All actions are returned (not just the first) so a benign first action can't mask a
/// malicious later one.
///
/// # Safety
/// COM must be initialised on the calling thread.
unsafe fn task_commands(task: &IRegisteredTask) -> Vec<String> {
    let mut commands = Vec::new();
    // SAFETY: COM is initialised per the function contract; out-pointers are to locals.
    unsafe {
        let Some(actions) = task.Definition().ok().and_then(|d| d.Actions().ok()) else { return commands };
        let mut count = 0;
        if actions.Count(&mut count).is_err() {
            return commands;
        }
        for i in 1..=count {
            let Ok(action) = actions.get_Item(i) else { continue };
            let mut kind = Default::default();
            if action.Type(&mut kind).is_err() {
                continue;
            }
            if kind == TASK_ACTION_EXEC {
                let Ok(exec) = action.cast::<IExecAction>() else { continue };
                let (mut path, mut args, mut work_dir) = (BSTR::new(), BSTR::new(), BSTR::new());
                if exec.Path(&mut path).is_err() {
                    continue;
                }
                let _ = exec.Arguments(&mut args);
                let _ = exec.WorkingDirectory(&mut work_dir);
                let path = anchor_to_working_dir(path.to_string().trim(), work_dir.to_string().trim());
                let args = args.to_string();
                commands.push(if args.trim().is_empty() {
                    quoted(&path)
                } else {
                    format!("{} {}", quoted(&path), args.trim())
                });
            } else if kind == TASK_ACTION_COM_HANDLER {
                let Ok(handler) = action.cast::<IComHandlerAction>() else { continue };
                let mut class_id = BSTR::new();
                if handler.ClassId(&mut class_id).is_err() {
                    continue;
                }
                let class_id = class_id.to_string();
                commands.push(quoted(&com_server_path(&class_id).unwrap_or(class_id)));
            }
        }
    }
    commands
}

/// Collects startup tasks from `folder` and every subfolder.
///
/// # Safety
/// COM must be initialised on the calling thread.
unsafe fn walk(folder: &ITaskFolder, depth: usize, me: Option<&[u8]>, out: &mut Vec<RawEntry>, skipped: &mut u32) {
    // SAFETY: COM is initialised per the function contract.
    unsafe {
        match folder.GetTasks(ENUM_HIDDEN) {
            Ok(tasks) => {
                for i in 1..=tasks.Count().unwrap_or(0) {
                    let Ok(task) = tasks.get_Item(&VARIANT::from(i)) else { continue };
                    let trigger = has_startup_trigger(&task);
                    let (Ok(name), Ok(path)) = (task.Name(), task.Path()) else { continue };
                    let (name, path) = (name.to_string(), path.to_string());
                    let path_lower = path.to_lowercase();
                    let leaf_lower = name.to_lowercase();
                    let Some((toggleable, note)) = task_policy(&path_lower, &leaf_lower, trigger == Some(true)) else {
                        // Definition unreadable: we can't tell, so count it as a gap in the scan.
                        if trigger.is_none() {
                            *skipped += 1;
                        }
                        continue;
                    };

                    let enabled = task.Enabled().is_ok_and(|e| e.as_bool());
                    let location =
                        path.rsplit_once('\\').map_or("\\", |(dir, _)| if dir.is_empty() { "\\" } else { dir });
                    let user_owned = toggleable && is_user_owned(&task, &path_lower, me);
                    for (n, command) in task_commands(&task).into_iter().enumerate() {
                        out.push(RawEntry {
                            // Extra actions get their own name (and id) so each is judged separately.
                            name: if n == 0 { name.clone() } else { format!("{name} (action {})", n + 1) },
                            source: StartupSource::ScheduledTask,
                            scope: StartupScope::Machine,
                            location: format!("Task Scheduler {location}"),
                            command,
                            state: if enabled { StartupState::Enabled } else { StartupState::Disabled },
                            toggle: if !toggleable {
                                ToggleTarget::ReadOnly("Built-in Windows tasks can't be toggled".to_owned())
                            } else if n > 0 {
                                // The task is enabled or disabled as a whole; only the first entry toggles it.
                                ToggleTarget::ReadOnly(
                                    "Another action of the same task; toggle the task from its first entry".to_owned(),
                                )
                            } else {
                                ToggleTarget::Task { path: path.clone(), user_owned }
                            },
                            target_override: None,
                            winlogon_deviation: None,
                            // Every action of a task is switched together, so they form one group.
                            group: Some(path.clone()),
                            note: note.map(str::to_owned),
                            dependents: Vec::new(),
                        });
                    }
                }
            }
            // A folder whose tasks can't be listed (e.g. access denied) is reported, not hidden.
            Err(_) => *skipped += 1,
        }

        if depth >= MAX_DEPTH {
            return;
        }
        if let Ok(folders) = folder.GetFolders(0)
            && let Ok(count) = folders.Count()
        {
            for i in 1..=count {
                match folders.get_Item(&VARIANT::from(i)) {
                    Ok(sub) => walk(&sub, depth + 1, me, out, skipped),
                    // Folders we may not read (access denied) are skipped, not fatal.
                    Err(_) => *skipped += 1,
                }
            }
        }
    }
}

pub fn task_entries(warnings: &mut Vec<String>) -> Vec<RawEntry> {
    let _guard = match ComGuard::new() {
        Ok(g) => g,
        Err(e) => {
            warnings.push(format!("Scheduled tasks: {e}"));
            return Vec::new();
        }
    };
    let mut out = Vec::new();
    let mut skipped = 0;
    let me = account::current_user_sid();
    // SAFETY: the guard above keeps COM initialised for the whole closure; every COM object
    // created inside is dropped before the guard.
    let connected = unsafe {
        (|| -> windows::core::Result<()> {
            let service: ITaskService = CoCreateInstance(&TaskScheduler, None, CLSCTX_INPROC_SERVER)?;
            let none = VARIANT::default();
            service.Connect(&none, &none, &none, &none)?;
            let root = service.GetFolder(&BSTR::from("\\"))?;
            walk(&root, 0, me.as_deref(), &mut out, &mut skipped);
            Ok(())
        })()
    };
    if let Err(e) = connected {
        warnings.push(format!("Could not read scheduled tasks: {e}"));
    }
    if skipped > 0 {
        warnings.push(format!("{skipped} scheduled task(s) or folder(s) could not be fully read"));
    }
    out
}

/// Looks a task up by its full path and returns whether it is enabled.
pub fn task_enabled(path: &str) -> Result<bool, String> {
    with_task(path, |task| {
        // SAFETY: COM is initialised by `with_task`.
        unsafe { task.Enabled() }.map(|e| e.as_bool()).map_err(|e| e.to_string())
    })
}

/// Enables or disables a task by its full path.
pub fn set_task_enabled(path: &str, enabled: bool) -> Result<(), String> {
    with_task(path, |task| {
        // SAFETY: COM is initialised by `with_task`.
        unsafe { task.SetEnabled(enabled.into()) }.map_err(|e| e.to_string())
    })
}

fn with_task<T>(path: &str, f: impl FnOnce(&IRegisteredTask) -> Result<T, String>) -> Result<T, String> {
    let _guard = ComGuard::new()?;
    // SAFETY: the guard keeps COM initialised; every COM object is dropped before it.
    let task = unsafe {
        let service: ITaskService = CoCreateInstance(&TaskScheduler, None, CLSCTX_INPROC_SERVER)
            .map_err(|e| format!("Task Scheduler unavailable: {e}"))?;
        let none = VARIANT::default();
        service.Connect(&none, &none, &none, &none).map_err(|e| format!("Task Scheduler connect failed: {e}"))?;
        let (folder_path, name) = path.rsplit_once('\\').ok_or_else(|| format!("invalid task path: {path}"))?;
        let folder_path = if folder_path.is_empty() { "\\" } else { folder_path };
        let folder = service
            .GetFolder(&BSTR::from(folder_path))
            .map_err(|e| format!("task folder not found or not accessible: {e}"))?;
        folder.GetTask(&BSTR::from(name)).map_err(|e| format!("task not found or not accessible: {e}"))?
    };
    f(&task)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bare_task_paths_are_anchored_to_the_working_directory() {
        assert_eq!(anchor_to_working_dir("FanControl.exe", "C:\\Tools\\FanControl"), "C:\\Tools\\FanControl\\FanControl.exe");
        assert_eq!(anchor_to_working_dir("FanControl.exe", "\"C:\\Tools\\Fan Control\\\""), "C:\\Tools\\Fan Control\\FanControl.exe");
        assert_eq!(anchor_to_working_dir("C:\\x\\a.exe", "C:\\w"), "C:\\x\\a.exe");
        assert_eq!(anchor_to_working_dir("%windir%\\a.exe", "C:\\w"), "%windir%\\a.exe");
        assert_eq!(anchor_to_working_dir("cmd.exe", ""), "cmd.exe");
    }

    #[test]
    fn task_policy_lists_startup_tasks_allowlisted_builtins_and_updaters() {
        // A plain third-party logon task is listed and toggleable; without a startup trigger it isn't listed.
        assert_eq!(task_policy(r"\mytool", "mytool", true), Some((true, None)));
        assert_eq!(task_policy(r"\mytool", "mytool", false), None);
        // Allowlisted built-in: listed whatever the trigger, toggleable, with its note.
        let allowed = r"\microsoft\windows\application experience\programdataupdater";
        assert_eq!(task_policy(allowed, "programdataupdater", false), Some((true, Some("Telemetry"))));
        // Other built-in tasks are listed when they start at logon but stay read-only.
        let other = r"\microsoft\windows\updateorchestrator\schedule scan";
        assert_eq!(task_policy(other, "schedule scan", true), Some((false, None)));
        assert_eq!(task_policy(other, "schedule scan", false), None);
        // Updaters are listed whatever their trigger.
        assert_eq!(
            task_policy(r"\microsoftedgeupdatetaskmachinecore", "microsoftedgeupdatetaskmachinecore", false),
            Some((true, Some("Microsoft Edge automatic updates")))
        );
        // A built-in task never becomes toggleable through the updater prefixes.
        assert_eq!(
            task_policy(r"\microsoft\windows\x\googleupdatetaskfoo", "googleupdatetaskfoo", false),
            Some((false, Some("Google software updates")))
        );
    }

    #[test]
    fn this_machines_tasks_load() {
        let mut warnings = Vec::new();
        let entries = task_entries(&mut warnings);
        assert!(!entries.is_empty(), "this machine has logon/boot tasks; warnings: {warnings:?}");
        for e in &entries {
            assert!(!e.name.is_empty() && !e.command.is_empty(), "{e:?}");
            if let ToggleTarget::Task { path, .. } = &e.toggle {
                let lower = path.to_lowercase();
                assert!(
                    !lower.starts_with(BUILTIN_PREFIX) || builtin_task_note(&lower).is_some(),
                    "built-in task must be read-only unless allowlisted: {path}"
                );
            }
        }
        // Built-in tasks exist and are read-only.
        assert!(entries.iter().any(|e| matches!(e.toggle, ToggleTarget::ReadOnly(_))));
    }
}
