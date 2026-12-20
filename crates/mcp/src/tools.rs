//! The 13 tools: their listing, argument validation and execution. Arguments are validated here, before the backend
//! is called; change tools additionally need the user's "Allow agents to make changes" switch.

use core_types::{McpOutcome, ServiceAction, StartTypeChoice, TweakAction};
use serde_json::{Map, Value, json};

use crate::controller::McpController;

/// What a change tool's description ends with.
const WRITE_NOTE: &str = " Needs the user's 'Allow agents to make changes' switch in Optimizer.";

/// The message of a change tool called while the changes switch is off.
pub(crate) const WRITE_OFF: &str =
    "Changes through MCP are turned off. The user can allow them in Optimizer: Settings, MCP, 'Allow agents to make changes'.";

/// Most ids one apply/undo call may carry.
const MAX_IDS: usize = 50;

const TOOLS: [(&str, &str, bool); 13] = [
    ("get_system_overview", "Shows the app version, whether Optimizer runs as administrator, Windows, CPU, GPU, memory, motherboard and drives.", false),
    ("list_tweaks", "Lists the tweak catalog (security tweaks are left out) with each tweak's status, risk, description and trade-off.", false),
    ("list_presets", "Lists the Normal and Advanced presets, their tweaks, and which would be applied or skipped now.", false),
    ("list_services", "Lists Windows services with status, startup type, owner and which actions are allowed now.", false),
    ("list_startup_items", "Lists programs and tasks that start with Windows, with their state and whether they can be changed.", false),
    ("get_drive_health", "Shows health, wear and temperature of each drive.", false),
    ("get_mcp_activity", "Lists the changes agents made through MCP, newest first.", false),
    ("apply_tweaks", "Applies tweaks by id, with the same checks as the Tweaks page. Security tweaks and the refresh rate tweak can only be applied in the app.", true),
    ("undo_tweaks", "Undoes tweaks by id, with the same checks as the Tweaks page. Security tweaks and the refresh rate tweak can only be undone in the app.", true),
    ("apply_preset", "Applies the Normal or Advanced preset: every tweak in it that is not applied yet, except those that can only be applied in the app.", true),
    ("control_service", "Starts, stops or restarts a Windows service, with the same rules as the Services page.", true),
    ("set_service_start_type", "Changes the startup type of a Windows service, with the same rules as the Services page.", true),
    ("set_startup_item_enabled", "Turns a startup item on or off, with the same rules as the Startup page. Use an id from list_startup_items.", true),
];

fn schema(properties: &Value, required: &[&str]) -> Value {
    json!({ "type": "object", "properties": properties, "required": required, "additionalProperties": false })
}

fn input_schema(name: &str) -> Value {
    let ids = json!({ "type": "array", "items": { "type": "string" }, "minItems": 1, "maxItems": MAX_IDS, "description": "Tweak ids from list_tweaks." });
    match name {
        "list_tweaks" => schema(
            &json!({
                "category": { "type": "string", "description": "Only this category, e.g. privacy, ui, performance, gaming, apps, updates, features or network." },
                "status": { "type": "string", "description": "Only this status: applied, notApplied, partial or notApplicable." },
            }),
            &[],
        ),
        "list_services" => schema(&json!({ "name_contains": { "type": "string", "description": "Only services whose name or display name contains this text." } }), &[]),
        "get_mcp_activity" => schema(
            &json!({ "limit": { "type": "integer", "minimum": 1, "maximum": 100, "default": 20, "description": "How many entries." } }),
            &[],
        ),
        "apply_tweaks" | "undo_tweaks" => schema(
            &json!({
                "ids": ids,
                "restore_point": { "type": "boolean", "default": false, "description": "Create a Windows restore point first." },
            }),
            &["ids"],
        ),
        "apply_preset" => schema(
            &json!({
                "preset": { "type": "string", "enum": ["normal", "advanced"] },
                "restore_point": { "type": "boolean", "default": true, "description": "Create a Windows restore point first." },
            }),
            &["preset"],
        ),
        "control_service" => schema(
            &json!({
                "name": { "type": "string", "description": "The service's key name from list_services." },
                "action": { "type": "string", "enum": ["start", "stop", "restart"] },
            }),
            &["name", "action"],
        ),
        "set_service_start_type" => schema(
            &json!({
                "name": { "type": "string", "description": "The service's key name from list_services." },
                "start_type": { "type": "string", "enum": ["automatic", "automaticDelayed", "manual", "disabled"] },
            }),
            &["name", "start_type"],
        ),
        "set_startup_item_enabled" => schema(
            &json!({
                "id": { "type": "string", "description": "The item's id from list_startup_items." },
                "enabled": { "type": "boolean" },
            }),
            &["id", "enabled"],
        ),
        _ => schema(&json!({}), &[]),
    }
}

/// The `tools` array of `tools/list`.
pub(crate) fn definitions() -> Vec<Value> {
    TOOLS
        .iter()
        .map(|&(name, description, write)| {
            let annotations = if write {
                json!({ "readOnlyHint": false, "destructiveHint": true, "idempotentHint": false, "openWorldHint": false })
            } else {
                json!({ "readOnlyHint": true, "openWorldHint": false })
            };
            json!({
                "name": name,
                "description": if write { format!("{description}{WRITE_NOTE}") } else { description.to_owned() },
                "inputSchema": input_schema(name),
                "annotations": annotations,
            })
        })
        .collect()
}

pub(crate) fn is_known(name: &str) -> bool {
    TOOLS.iter().any(|(n, _, _)| *n == name)
}

// ---- argument validation --------------------------------------------------------------------------------------------

/// A validated call.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Call {
    SystemOverview,
    ListTweaks { category: Option<String>, status: Option<String> },
    ListPresets,
    ListServices { name_contains: Option<String> },
    ListStartupItems,
    DriveHealth,
    McpActivity { limit: u32 },
    ChangeTweaks { ids: Vec<String>, action: TweakAction, restore_point: bool },
    ApplyPreset { preset: String, restore_point: bool },
    ControlService { name: String, action: ServiceAction },
    SetStartType { name: String, start_type: StartTypeChoice },
    SetStartupEnabled { id: String, enabled: bool },
}

impl Call {
    fn is_write(&self) -> bool {
        matches!(
            self,
            Self::ChangeTweaks { .. } | Self::ApplyPreset { .. } | Self::ControlService { .. } | Self::SetStartType { .. } | Self::SetStartupEnabled { .. }
        )
    }

    /// A short summary of the arguments for the activity list.
    fn target(&self) -> String {
        let text = match self {
            Self::ChangeTweaks { ids, .. } => format!("ids: {}", ids.join(", ")),
            Self::ApplyPreset { preset, .. } => preset.clone(),
            Self::ControlService { name, action } => format!("{name}: {}", action_word(*action)),
            Self::SetStartType { name, start_type } => format!("{name}: {}", start_type_word(*start_type)),
            Self::SetStartupEnabled { id, enabled } => format!("{id}: {}", if *enabled { "on" } else { "off" }),
            _ => String::new(),
        };
        clip(&text, 300)
    }
}

fn clip(text: &str, max_chars: usize) -> String {
    if text.chars().count() <= max_chars {
        return text.to_owned();
    }
    let mut out: String = text.chars().take(max_chars).collect();
    out.push('…');
    out
}

fn action_word(action: ServiceAction) -> &'static str {
    match action {
        ServiceAction::Start => "start",
        ServiceAction::Stop => "stop",
        ServiceAction::Restart => "restart",
    }
}

fn start_type_word(choice: StartTypeChoice) -> &'static str {
    match choice {
        StartTypeChoice::Automatic => "automatic",
        StartTypeChoice::AutomaticDelayed => "automaticDelayed",
        StartTypeChoice::Manual => "manual",
        StartTypeChoice::Disabled => "disabled",
    }
}

/// The arguments object, with its keys checked against the tool's own.
struct Args(Map<String, Value>);

impl Args {
    fn new(args: &Value, allowed: &[&str]) -> Result<Self, String> {
        let map = match args {
            Value::Null => Map::new(),
            Value::Object(map) => map.clone(),
            _ => return Err("The arguments must be an object.".to_owned()),
        };
        if let Some(extra) = map.keys().find(|k| !allowed.contains(&k.as_str())) {
            let list = if allowed.is_empty() { "none".to_owned() } else { allowed.join(", ") };
            return Err(format!("Unexpected argument '{extra}'. This tool takes: {list}."));
        }
        Ok(Self(map))
    }

    fn get(&self, name: &str) -> Option<&Value> {
        self.0.get(name).filter(|v| !v.is_null())
    }

    fn opt_str(&self, name: &str) -> Result<Option<String>, String> {
        match self.get(name) {
            None => Ok(None),
            Some(Value::String(s)) => Ok(Some(s.clone())),
            Some(_) => Err(format!("'{name}' must be a string.")),
        }
    }

    fn req_str(&self, name: &str) -> Result<String, String> {
        match self.opt_str(name)? {
            None => Err(format!("'{name}' is required.")),
            Some(s) if s.trim().is_empty() => Err(format!("'{name}' must not be empty.")),
            Some(s) => Ok(s),
        }
    }

    fn opt_bool(&self, name: &str, default: bool) -> Result<bool, String> {
        match self.get(name) {
            None => Ok(default),
            Some(Value::Bool(b)) => Ok(*b),
            Some(_) => Err(format!("'{name}' must be true or false.")),
        }
    }

    fn req_bool(&self, name: &str) -> Result<bool, String> {
        if self.get(name).is_none() {
            return Err(format!("'{name}' is required."));
        }
        self.opt_bool(name, false)
    }

    fn opt_int(&self, name: &str, min: u32, max: u32, default: u32) -> Result<u32, String> {
        match self.get(name) {
            None => Ok(default),
            Some(v) => v
                .as_u64()
                .and_then(|n| u32::try_from(n).ok())
                .filter(|n| (min..=max).contains(n))
                .ok_or_else(|| format!("'{name}' must be a whole number from {min} to {max}.")),
        }
    }

    fn req_enum<T: Copy>(&self, name: &str, options: &[(&str, T)]) -> Result<T, String> {
        let text = self.req_str(name)?;
        options.iter().find(|(word, _)| *word == text).map(|(_, v)| *v).ok_or_else(|| {
            let words: Vec<String> = options.iter().map(|(w, _)| format!("'{w}'")).collect();
            format!("'{name}' must be one of {}.", words.join(", "))
        })
    }

    fn ids(&self, name: &str) -> Result<Vec<String>, String> {
        let Some(value) = self.get(name) else { return Err(format!("'{name}' is required.")) };
        let Value::Array(items) = value else { return Err(format!("'{name}' must be an array of strings.")) };
        if items.is_empty() || items.len() > MAX_IDS {
            return Err(format!("'{name}' must hold 1 to {MAX_IDS} ids."));
        }
        items
            .iter()
            .map(|item| match item {
                Value::String(s) if !s.trim().is_empty() => Ok(s.clone()),
                _ => Err(format!("'{name}' must hold only non-empty strings.")),
            })
            .collect()
    }
}

fn parse(name: &str, args: &Value) -> Result<Call, String> {
    Ok(match name {
        "get_system_overview" | "list_presets" | "list_startup_items" | "get_drive_health" => {
            Args::new(args, &[])?;
            match name {
                "get_system_overview" => Call::SystemOverview,
                "list_presets" => Call::ListPresets,
                "list_startup_items" => Call::ListStartupItems,
                _ => Call::DriveHealth,
            }
        }
        "list_tweaks" => {
            let a = Args::new(args, &["category", "status"])?;
            Call::ListTweaks { category: a.opt_str("category")?, status: a.opt_str("status")? }
        }
        "list_services" => {
            let a = Args::new(args, &["name_contains"])?;
            Call::ListServices { name_contains: a.opt_str("name_contains")? }
        }
        "get_mcp_activity" => Call::McpActivity { limit: Args::new(args, &["limit"])?.opt_int("limit", 1, 100, 20)? },
        "apply_tweaks" | "undo_tweaks" => {
            let a = Args::new(args, &["ids", "restore_point"])?;
            Call::ChangeTweaks {
                ids: a.ids("ids")?,
                action: if name == "apply_tweaks" { TweakAction::Apply } else { TweakAction::Revert },
                restore_point: a.opt_bool("restore_point", false)?,
            }
        }
        "apply_preset" => {
            let a = Args::new(args, &["preset", "restore_point"])?;
            Call::ApplyPreset {
                preset: a.req_enum("preset", &[("normal", "normal"), ("advanced", "advanced")])?.to_owned(),
                restore_point: a.opt_bool("restore_point", true)?,
            }
        }
        "control_service" => {
            let a = Args::new(args, &["name", "action"])?;
            Call::ControlService {
                name: a.req_str("name")?,
                action: a.req_enum("action", &[("start", ServiceAction::Start), ("stop", ServiceAction::Stop), ("restart", ServiceAction::Restart)])?,
            }
        }
        "set_service_start_type" => {
            let a = Args::new(args, &["name", "start_type"])?;
            Call::SetStartType {
                name: a.req_str("name")?,
                start_type: a.req_enum(
                    "start_type",
                    &[
                        ("automatic", StartTypeChoice::Automatic),
                        ("automaticDelayed", StartTypeChoice::AutomaticDelayed),
                        ("manual", StartTypeChoice::Manual),
                        ("disabled", StartTypeChoice::Disabled),
                    ],
                )?,
            }
        }
        "set_startup_item_enabled" => {
            let a = Args::new(args, &["id", "enabled"])?;
            Call::SetStartupEnabled { id: a.req_str("id")?, enabled: a.req_bool("enabled")? }
        }
        _ => return Err(format!("Unknown tool: {name}")),
    })
}

// ---- execution ------------------------------------------------------------------------------------------------------

fn success(value: &Value) -> Value {
    let structured = if value.is_object() { value.clone() } else { json!({ "result": value }) };
    json!({ "content": [{ "type": "text", "text": value.to_string() }], "structuredContent": structured, "isError": false })
}

fn failure(message: &str) -> Value {
    json!({ "content": [{ "type": "text", "text": message }], "isError": true })
}

/// Runs the tool `name`. None = no such tool (a protocol error); otherwise the `CallToolResult`.
pub(crate) fn call(ctl: &McpController, name: &str, args: &Value) -> Option<Value> {
    if !is_known(name) {
        return None;
    }
    let call = match parse(name, args) {
        Ok(call) => call,
        Err(message) => return Some(failure(&message)),
    };
    if call.is_write() && !ctl.write_enabled() {
        ctl.record(name, &call.target(), McpOutcome::Refused, Some(WRITE_OFF));
        return Some(failure(WRITE_OFF));
    }
    let backend = ctl.backend();
    let result = match &call {
        Call::SystemOverview => backend.system_overview(),
        Call::ListTweaks { category, status } => backend.list_tweaks(category.as_deref(), status.as_deref()),
        Call::ListPresets => backend.list_presets(),
        Call::ListServices { name_contains } => backend.list_services(name_contains.as_deref()),
        Call::ListStartupItems => backend.list_startup_items(),
        Call::DriveHealth => backend.drive_health(),
        Call::McpActivity { limit } => Ok(json!({ "entries": ctl.activity(*limit) })),
        Call::ChangeTweaks { ids, action, restore_point } => backend.change_tweaks(ids, *action, *restore_point),
        Call::ApplyPreset { preset, restore_point } => backend.apply_preset(preset, *restore_point),
        Call::ControlService { name, action } => backend.control_service(name, *action),
        Call::SetStartType { name, start_type } => backend.set_service_start_type(name, *start_type),
        Call::SetStartupEnabled { id, enabled } => backend.set_startup_item_enabled(id, *enabled),
    };
    if call.is_write() {
        match &result {
            Ok(_) => ctl.record(name, &call.target(), McpOutcome::Ok, None),
            Err(message) => ctl.record(name, &call.target(), McpOutcome::Failed, Some(message)),
        }
    }
    Some(match result {
        Ok(value) => success(&value),
        Err(message) => failure(&message),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(name: &str, args: Value) -> Result<Call, String> {
        parse(name, &args)
    }

    #[test]
    fn exactly_the_thirteen_tools_are_listed() {
        let names: Vec<String> = definitions().iter().map(|d| d["name"].as_str().unwrap().to_owned()).collect();
        assert_eq!(
            names,
            [
                "get_system_overview", "list_tweaks", "list_presets", "list_services", "list_startup_items", "get_drive_health", "get_mcp_activity",
                "apply_tweaks", "undo_tweaks", "apply_preset", "control_service", "set_service_start_type", "set_startup_item_enabled"
            ]
        );
    }

    #[test]
    fn annotations_split_read_and_write_tools() {
        for def in definitions() {
            let name = def["name"].as_str().unwrap();
            let write = ["apply_tweaks", "undo_tweaks", "apply_preset", "control_service", "set_service_start_type", "set_startup_item_enabled"].contains(&name);
            let a = &def["annotations"];
            if write {
                assert_eq!(*a, json!({ "readOnlyHint": false, "destructiveHint": true, "idempotentHint": false, "openWorldHint": false }), "{name}");
                assert!(def["description"].as_str().unwrap().ends_with(" Needs the user's 'Allow agents to make changes' switch in Optimizer."), "{name}");
            } else {
                assert_eq!(*a, json!({ "readOnlyHint": true, "openWorldHint": false }), "{name}");
                assert!(!def["description"].as_str().unwrap().contains("switch"), "{name}");
            }
        }
    }

    #[test]
    fn every_schema_is_a_closed_object() {
        for def in definitions() {
            let s = &def["inputSchema"];
            let name = def["name"].as_str().unwrap();
            assert_eq!(s["type"], "object", "{name}");
            assert_eq!(s["additionalProperties"], json!(false), "{name}");
            assert!(s["properties"].is_object(), "{name}");
            let props = s["properties"].as_object().unwrap();
            for req in s["required"].as_array().unwrap() {
                assert!(props.contains_key(req.as_str().unwrap()), "{name}");
            }
        }
    }

    #[test]
    fn read_tools_take_no_unexpected_arguments() {
        assert_eq!(p("get_system_overview", json!({})), Ok(Call::SystemOverview));
        assert_eq!(p("get_drive_health", Value::Null), Ok(Call::DriveHealth));
        assert!(p("list_presets", json!({ "x": 1 })).unwrap_err().contains("Unexpected argument 'x'"));
        assert!(p("list_presets", json!([1])).unwrap_err().contains("must be an object"));
        assert_eq!(
            p("list_tweaks", json!({ "category": "privacy" })),
            Ok(Call::ListTweaks { category: Some("privacy".to_owned()), status: None })
        );
        assert!(p("list_tweaks", json!({ "status": 3 })).unwrap_err().contains("'status' must be a string"));
        assert_eq!(p("list_services", json!({ "name_contains": null })), Ok(Call::ListServices { name_contains: None }));
    }

    #[test]
    fn activity_limit_is_a_whole_number_from_1_to_100() {
        assert_eq!(p("get_mcp_activity", json!({})), Ok(Call::McpActivity { limit: 20 }));
        assert_eq!(p("get_mcp_activity", json!({ "limit": 1 })), Ok(Call::McpActivity { limit: 1 }));
        assert_eq!(p("get_mcp_activity", json!({ "limit": 100 })), Ok(Call::McpActivity { limit: 100 }));
        for bad in [json!(0), json!(101), json!(-1), json!(1.5), json!("5"), json!(true)] {
            assert!(p("get_mcp_activity", json!({ "limit": bad })).unwrap_err().contains("whole number from 1 to 100"), "{bad}");
        }
    }

    #[test]
    fn tweak_ids_are_one_to_fifty_non_empty_strings() {
        let ok = p("apply_tweaks", json!({ "ids": ["a", "b"] })).unwrap();
        assert_eq!(ok, Call::ChangeTweaks { ids: vec!["a".into(), "b".into()], action: TweakAction::Apply, restore_point: false });
        assert!(matches!(p("undo_tweaks", json!({ "ids": ["a"], "restore_point": true })), Ok(Call::ChangeTweaks { action: TweakAction::Revert, restore_point: true, .. })));
        assert!(p("apply_tweaks", json!({})).unwrap_err().contains("'ids' is required"));
        assert!(p("apply_tweaks", json!({ "ids": [] })).unwrap_err().contains("1 to 50"));
        let many: Vec<String> = (0..51).map(|i| format!("t{i}")).collect();
        assert!(p("apply_tweaks", json!({ "ids": many })).unwrap_err().contains("1 to 50"));
        let fifty: Vec<String> = (0..50).map(|i| format!("t{i}")).collect();
        assert!(p("apply_tweaks", json!({ "ids": fifty })).is_ok());
        assert!(p("apply_tweaks", json!({ "ids": "a" })).unwrap_err().contains("array"));
        assert!(p("apply_tweaks", json!({ "ids": ["a", 1] })).unwrap_err().contains("non-empty strings"));
        assert!(p("apply_tweaks", json!({ "ids": [" "] })).unwrap_err().contains("non-empty strings"));
        assert!(p("apply_tweaks", json!({ "ids": ["a"], "restore_point": "yes" })).unwrap_err().contains("true or false"));
        assert!(p("apply_tweaks", json!({ "ids": ["a"], "extra": 1 })).unwrap_err().contains("Unexpected argument"));
    }

    #[test]
    fn presets_services_and_startup_arguments_are_checked() {
        assert_eq!(p("apply_preset", json!({ "preset": "normal" })), Ok(Call::ApplyPreset { preset: "normal".into(), restore_point: true }));
        assert_eq!(
            p("apply_preset", json!({ "preset": "advanced", "restore_point": false })),
            Ok(Call::ApplyPreset { preset: "advanced".into(), restore_point: false })
        );
        assert!(p("apply_preset", json!({ "preset": "Normal" })).unwrap_err().contains("must be one of 'normal', 'advanced'"));
        assert!(p("apply_preset", json!({})).unwrap_err().contains("'preset' is required"));
        assert_eq!(
            p("control_service", json!({ "name": "lmhosts", "action": "restart" })),
            Ok(Call::ControlService { name: "lmhosts".into(), action: ServiceAction::Restart })
        );
        assert!(p("control_service", json!({ "name": "lmhosts", "action": "kill" })).unwrap_err().contains("must be one of"));
        assert!(p("control_service", json!({ "name": "", "action": "stop" })).unwrap_err().contains("must not be empty"));
        assert!(p("control_service", json!({ "action": "stop" })).unwrap_err().contains("'name' is required"));
        assert!(p("control_service", json!({ "name": 5, "action": "stop" })).unwrap_err().contains("must be a string"));
        assert_eq!(
            p("set_service_start_type", json!({ "name": "x", "start_type": "automaticDelayed" })),
            Ok(Call::SetStartType { name: "x".into(), start_type: StartTypeChoice::AutomaticDelayed })
        );
        assert!(p("set_service_start_type", json!({ "name": "x", "start_type": "boot" })).unwrap_err().contains("must be one of"));
        assert_eq!(p("set_startup_item_enabled", json!({ "id": "i", "enabled": false })), Ok(Call::SetStartupEnabled { id: "i".into(), enabled: false }));
        assert!(p("set_startup_item_enabled", json!({ "id": "i" })).unwrap_err().contains("'enabled' is required"));
        assert!(p("set_startup_item_enabled", json!({ "id": "i", "enabled": 1 })).unwrap_err().contains("true or false"));
    }

    #[test]
    fn targets_summarise_the_arguments() {
        let t = |name, args| p(name, args).unwrap().target();
        assert_eq!(t("apply_tweaks", json!({ "ids": ["a", "b"] })), "ids: a, b");
        assert_eq!(t("apply_preset", json!({ "preset": "normal" })), "normal");
        assert_eq!(t("control_service", json!({ "name": "lmhosts", "action": "restart" })), "lmhosts: restart");
        assert_eq!(t("set_service_start_type", json!({ "name": "lmhosts", "start_type": "manual" })), "lmhosts: manual");
        assert_eq!(t("set_startup_item_enabled", json!({ "id": "x", "enabled": true })), "x: on");
        assert_eq!(t("set_startup_item_enabled", json!({ "id": "x", "enabled": false })), "x: off");
        let long = "x".repeat(400);
        assert_eq!(t("set_startup_item_enabled", json!({ "id": long, "enabled": true })).chars().count(), 301);
    }
}
