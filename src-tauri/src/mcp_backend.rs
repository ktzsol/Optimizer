//! The real services behind the MCP tools. Each method applies the same rules as the matching page, because it calls
//! the same service method: the Services rules live in the startup crate, the preset rule in the setup crate, the
//! tweak plan and run in `commands::run_tweak_plan`. On top of that, agents may not touch what only the app may.

use std::sync::Arc;

use core_types::{AppError, ServiceAction, ServiceInfo, StartTypeChoice, TweakAction, TweakCategory, TweakChange, TweakInfo, TweakStatus};
use mcp::{Backend, ToolResult};
use serde_json::{Value, json};
use startup::StartupService;
use storage::StorageService;
use tweaks::TweaksService;

use crate::commands::{run_tweak_plan, tweaks_context};
use crate::elevation;

pub struct AppBackend {
    pub app: tauri::AppHandle,
    pub tweaks: Arc<TweaksService>,
    pub startup: Arc<StartupService>,
    pub storage: Arc<StorageService>,
}

/// The message of an error, without its kind.
fn message(e: AppError) -> String {
    match e {
        AppError::NotElevated(m) | AppError::Refused(m) | AppError::NotFound(m) | AppError::Os(m) | AppError::Internal(m) => m,
    }
}

fn to_json<T: serde::Serialize>(value: &T) -> ToolResult {
    serde_json::to_value(value).map_err(|e| format!("Couldn't encode the result: {e}"))
}

/// The camelCase word a unit enum variant serializes to.
fn word<T: serde::Serialize>(value: &T) -> String {
    serde_json::to_value(value).ok().and_then(|v| v.as_str().map(str::to_owned)).unwrap_or_default()
}

const CATEGORIES: [TweakCategory; 8] = [
    TweakCategory::Privacy,
    TweakCategory::Ui,
    TweakCategory::Performance,
    TweakCategory::Gaming,
    TweakCategory::Apps,
    TweakCategory::Updates,
    TweakCategory::Features,
    TweakCategory::Network,
];

const STATUSES: [TweakStatus; 4] = [TweakStatus::Applied, TweakStatus::NotApplied, TweakStatus::Partial, TweakStatus::NotApplicable];

/// Checks a filter value against the valid words; the error lists them.
fn check_filter<T: serde::Serialize>(what: &str, given: Option<&str>, valid: &[T]) -> Result<Option<String>, String> {
    let Some(given) = given else { return Ok(None) };
    let words: Vec<String> = valid.iter().map(word).collect();
    match words.iter().find(|w| w.eq_ignore_ascii_case(given)) {
        Some(found) => Ok(Some(found.clone())),
        None => Err(format!("Unknown {what} '{given}'. Valid values: {}.", words.join(", "))),
    }
}

/// One tweak as an agent sees it: the listing without its low-level ops, plus why an agent can't change it.
fn tweak_json(info: &TweakInfo) -> Value {
    let mut value = serde_json::to_value(info).unwrap_or(Value::Null);
    if let Some(map) = value.as_object_mut() {
        map.remove("ops");
        if let Some(reason) = tweaks::catalog::agent_refusal(&info.id) {
            map.insert("agentBlockedReason".to_owned(), json!(reason));
        }
    }
    value
}

impl AppBackend {
    fn tweak_list(&self) -> Result<core_types::TweakList, String> {
        self.tweaks.list(&tweaks_context(), tweaks::system::device_management()).map_err(message)
    }

    /// A reviewed plan for `changes`, then the run, with a restore point when asked for and possible.
    fn plan_and_run(&self, changes: Vec<TweakChange>, restore_point: bool) -> Result<(core_types::TweakPlan, core_types::TweakRunResult), String> {
        let plan = self.tweaks.plan(&tweaks_context(), changes, core_types::unix_now()).map_err(message)?;
        let result = run_tweak_plan(&self.app, &self.tweaks, &plan.plan_id, restore_point && plan.restore_point_available).map_err(message)?;
        Ok((plan, result))
    }
}

fn plan_summary(plan: &core_types::TweakPlan) -> Value {
    let items: Vec<Value> = plan
        .items
        .iter()
        .map(|i| json!({ "id": i.id, "title": i.title, "action": word(&i.action), "skipReason": i.skip_reason }))
        .collect();
    json!({ "items": items, "restartNeeded": plan.restart })
}

fn appended(mut parts: Vec<String>, app_only: &[String]) -> Option<String> {
    if !app_only.is_empty() {
        parts.push(format!("These must be applied in the app: {}.", app_only.join(", ")));
    }
    (!parts.is_empty()).then(|| parts.join(" "))
}

impl Backend for AppBackend {
    fn system_overview(&self) -> ToolResult {
        Ok(json!({
            "appVersion": env!("CARGO_PKG_VERSION"),
            "elevated": elevation::is_elevated(),
            "specs": to_json(&updates::specs::collect())?,
            "drives": to_json(&self.storage.drives())?,
        }))
    }

    fn list_tweaks(&self, category: Option<&str>, status: Option<&str>) -> ToolResult {
        let category = check_filter("category", category, &CATEGORIES)?;
        let status = check_filter("status", status, &STATUSES)?;
        let list = self.tweak_list()?;
        let tweaks: Vec<Value> = list
            .tweaks
            .iter()
            .filter(|t| t.category != TweakCategory::Security)
            .filter(|t| category.as_ref().is_none_or(|c| word(&t.category) == *c))
            .filter(|t| status.as_ref().is_none_or(|s| word(&t.status) == *s))
            .map(tweak_json)
            .collect();
        Ok(json!({ "elevated": list.elevated, "tweaks": tweaks }))
    }

    fn list_presets(&self) -> ToolResult {
        let list = self.tweak_list()?;
        let presets: Vec<Value> = setup::overview()
            .profiles
            .iter()
            .map(|profile| {
                let selection = setup::preset_selection(&list.tweaks, &profile.tweak_ids);
                let (app_only, would_apply): (Vec<String>, Vec<String>) =
                    selection.changes.iter().map(|c| c.id.clone()).partition(|id| tweaks::catalog::agent_refusal(id).is_some());
                let tweaks: Vec<Value> = profile
                    .tweak_ids
                    .iter()
                    .map(|id| {
                        let info = list.tweaks.iter().find(|t| &t.id == id);
                        json!({ "id": id, "title": info.map(|t| t.title.clone()), "status": info.map(|t| word(&t.status)) })
                    })
                    .collect();
                json!({
                    "id": profile.id,
                    "name": profile.name,
                    "description": profile.description,
                    "notes": profile.notes,
                    "tweaks": tweaks,
                    "wouldApply": would_apply,
                    "skipped": selection.skipped,
                    "appOnly": app_only,
                })
            })
            .collect();
        Ok(json!({ "presets": presets }))
    }

    fn list_services(&self, name_contains: Option<&str>) -> ToolResult {
        let elevated = elevation::is_elevated();
        let list = self.startup.list_services(elevated).map_err(message)?;
        let needle = name_contains.map(str::to_lowercase);
        let services: Vec<Value> = list
            .services
            .iter()
            .filter(|s| needle.as_ref().is_none_or(|n| s.name.to_lowercase().contains(n) || s.display_name.to_lowercase().contains(n)))
            .map(|s| service_json(s, elevated))
            .collect();
        Ok(json!({ "elevated": list.elevated, "services": services }))
    }

    fn list_startup_items(&self) -> ToolResult {
        // Read-only for the agent: the scan must not move the stored startup history.
        to_json(&self.startup.scan_without_recording(elevation::is_elevated()).map_err(message)?)
    }

    fn drive_health(&self) -> ToolResult {
        to_json(&updates::specs::disk_details()?)
    }

    fn change_tweaks(&self, ids: &[String], action: TweakAction, restore_point: bool) -> ToolResult {
        if let Some((id, reason)) = ids.iter().find_map(|id| tweaks::catalog::agent_refusal(id).map(|r| (id, r))) {
            return Err(format!("{id}: {reason}"));
        }
        let changes = ids.iter().map(|id| TweakChange { id: id.clone(), action }).collect();
        let (plan, result) = self.plan_and_run(changes, restore_point)?;
        Ok(json!({ "plan": plan_summary(&plan), "result": to_json(&result)? }))
    }

    fn apply_preset(&self, preset: &str, restore_point: bool) -> ToolResult {
        let profile = setup::overview()
            .profiles
            .into_iter()
            .find(|p| p.id == preset)
            .ok_or_else(|| format!("No preset with id {preset}. Use 'normal' or 'advanced'."))?;
        let list = self.tweak_list()?;
        let selection = setup::preset_selection(&list.tweaks, &profile.tweak_ids);
        let (app_only, changes): (Vec<TweakChange>, Vec<TweakChange>) =
            selection.changes.into_iter().partition(|c| tweaks::catalog::agent_refusal(&c.id).is_some());
        let app_only: Vec<String> = app_only.into_iter().map(|c| c.id).collect();
        if changes.is_empty() {
            return Ok(json!({
                "applied": [],
                "skipped": selection.skipped,
                "appOnly": app_only,
                "message": appended(vec!["Nothing to change.".to_owned()], &app_only),
            }));
        }
        let (plan, result) = self.plan_and_run(changes, restore_point)?;
        Ok(json!({
            "skipped": selection.skipped,
            "appOnly": app_only,
            "message": appended(Vec::new(), &app_only),
            "plan": plan_summary(&plan),
            "result": to_json(&result)?,
        }))
    }

    fn control_service(&self, name: &str, action: ServiceAction) -> ToolResult {
        to_json(&self.startup.service_action(name, action, elevation::is_elevated()).map_err(message)?)
    }

    fn set_service_start_type(&self, name: &str, start_type: StartTypeChoice) -> ToolResult {
        to_json(&self.startup.set_service_start_type(name, start_type, elevation::is_elevated()).map_err(message)?)
    }

    fn set_startup_item_enabled(&self, id: &str, enabled: bool) -> ToolResult {
        let elevated = elevation::is_elevated();
        // Ids resolve only from the last scan, so scan first (without recording: the toggle itself is the only write).
        self.startup.scan_without_recording(elevated).map_err(message)?;
        let entries = self.startup.set_enabled(id, enabled, elevated).map_err(message)?;
        match entries.iter().find(|e| e.id == id) {
            Some(entry) => to_json(entry),
            None => to_json(&entries),
        }
    }
}

/// One service plus the actions that are allowed on it right now.
fn service_json(info: &ServiceInfo, elevated: bool) -> Value {
    let mut allowed: Vec<&str> = [(ServiceAction::Start, "start"), (ServiceAction::Stop, "stop"), (ServiceAction::Restart, "restart")]
        .into_iter()
        .filter(|(action, _)| startup::services::action_refusal(info, *action, elevated).is_none())
        .map(|(_, word)| word)
        .collect();
    if startup::services::start_type_refusal(info, elevated).is_none() {
        allowed.push("startType");
    }
    let mut value = serde_json::to_value(info).unwrap_or(Value::Null);
    if let Some(map) = value.as_object_mut() {
        map.insert("allowedActions".to_owned(), json!(allowed));
    }
    value
}
