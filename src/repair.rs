//! Fixing tool calls that are almost right before they fail: a wrongly cased or
//! borrowed tool name (`Bash`, `str_replace`), arguments sent as a JSON string or with
//! a code fence around them, numbers and yes/no values sent as text, `null` for an
//! optional value. Each fix only applies when the schema leaves no doubt about it.

use crate::providers::ToolSpec;
use serde_json::{Map, Value};

/// A tool call after repair, and what the model should be told about it.
pub struct Fixed {
    pub name: String,
    pub input: Value,
    /// For the model: e.g. that the tool it named is called something else.
    pub note: Option<String>,
}

/// Names other agents use for mage's tools.
const ALIASES: &[(&str, &str)] = &[
    ("shell", "bash"),
    ("run_shell", "bash"),
    ("execute", "bash"),
    ("run_command", "bash"),
    ("terminal", "bash"),
    ("read_file", "read"),
    ("view", "read"),
    ("cat", "read"),
    ("write_file", "write"),
    ("create_file", "write"),
    ("str_replace", "edit"),
    ("str_replace_editor", "edit"),
    ("edit_file", "edit"),
    ("replace", "edit"),
    ("search", "grep"),
    ("search_files", "grep"),
    ("find_files", "glob"),
    ("ls", "list"),
    ("list_dir", "list"),
    ("list_files", "list"),
    ("patch", "apply_patch"),
    ("todo_write", "todowrite"),
    ("web_fetch", "webfetch"),
    ("web_search", "websearch"),
];

/// The call, repaired where it needed it; `None` when it was fine as it was.
pub fn repair(name: &str, input: &Value, specs: &[ToolSpec]) -> Option<Fixed> {
    // A tool the organisation turned off is refused under its own name, never
    // translated into one that's on.
    if crate::org::get().disables_tool(name) {
        return None;
    }
    let mut fixed_name = name.to_owned();
    let mut note = None;
    if !specs.iter().any(|s| s.name == name) {
        let lower = name.to_ascii_lowercase();
        let target = specs
            .iter()
            .find(|s| s.name.eq_ignore_ascii_case(name))
            .map(|s| s.name.clone())
            .or_else(|| {
                ALIASES
                    .iter()
                    .find(|(alias, _)| *alias == lower)
                    .map(|(_, real)| real.to_string())
                    .filter(|real| specs.iter().any(|s| s.name == *real))
            });
        if let Some(target) = target {
            note = Some(format!(
                "You called `{name}`; the tool is `{target}`, and the call ran as `{target}`. Use that name."
            ));
            fixed_name = target;
        }
    }
    let mut fixed_input = input.clone();
    // Arguments that didn't parse: a code fence, a trailing comma, text around them.
    if let Some(raw) = input.get("__invalid_json").and_then(Value::as_str)
        && let Some(parsed) = salvage_json(raw)
    {
        fixed_input = parsed;
    }
    // Arguments sent as a JSON string.
    if let Value::String(text) = &fixed_input
        && let Ok(parsed @ Value::Object(_)) = serde_json::from_str::<Value>(text)
    {
        fixed_input = parsed;
    }
    if let Some(spec) = specs.iter().find(|s| s.name == fixed_name) {
        coerce(&mut fixed_input, &spec.schema);
    }
    (fixed_name != name || fixed_input != *input).then_some(Fixed {
        name: fixed_name,
        input: fixed_input,
        note,
    })
}

/// JSON the model wrapped or slightly broke.
fn salvage_json(raw: &str) -> Option<Value> {
    let start = raw.find('{')?;
    let end = raw.rfind('}')?;
    if end <= start {
        return None;
    }
    let body = &raw[start..=end];
    if let Ok(value) = serde_json::from_str::<Value>(body) {
        return Some(value);
    }
    // Trailing commas before a closing bracket.
    let re = regex::Regex::new(r",\s*([}\]])").ok()?;
    serde_json::from_str(&re.replace_all(body, "$1")).ok()
}

/// What a schema says a value is (the first non-null type).
fn kind(schema: &Value) -> Option<&str> {
    match schema.get("type") {
        Some(Value::String(t)) => Some(t.as_str()),
        Some(Value::Array(types)) => types
            .iter()
            .filter_map(Value::as_str)
            .find(|t| *t != "null"),
        _ => None,
    }
}

/// Brings an object's values in line with its schema where the intent is plain.
fn coerce(value: &mut Value, schema: &Value) {
    let (Some(object), Some(properties)) = (
        value.as_object_mut(),
        schema.get("properties").and_then(Value::as_object),
    ) else {
        return;
    };
    let required: Vec<&str> = schema
        .get("required")
        .and_then(Value::as_array)
        .map(|r| r.iter().filter_map(Value::as_str).collect())
        .unwrap_or_default();
    // Optional values left as null (or `{}` where a scalar goes) mean "not given".
    object.retain(|key, v| {
        let optional = !required.contains(&key.as_str());
        let placeholder = v.is_null()
            || (v.as_object().is_some_and(Map::is_empty)
                && properties
                    .get(key)
                    .and_then(kind)
                    .is_some_and(|k| k != "object"));
        !(optional && placeholder)
    });
    if schema.get("additionalProperties") == Some(&Value::Bool(false)) {
        object.retain(|key, _| properties.contains_key(key));
    }
    for (key, child) in properties {
        let Some(v) = object.get_mut(key) else {
            continue;
        };
        match (kind(child), &*v) {
            (Some("integer"), Value::String(s)) => {
                if let Ok(n) = s.trim().parse::<i64>() {
                    *v = Value::from(n);
                }
            }
            (Some("number"), Value::String(s)) => {
                if let Some(n) = s
                    .trim()
                    .parse::<f64>()
                    .ok()
                    .and_then(serde_json::Number::from_f64)
                {
                    *v = Value::Number(n);
                }
            }
            (Some("boolean"), Value::String(s)) => match s.trim().to_ascii_lowercase().as_str() {
                "true" => *v = Value::Bool(true),
                "false" => *v = Value::Bool(false),
                _ => {}
            },
            (Some("object"), Value::String(s)) => {
                if let Ok(parsed @ Value::Object(_)) = serde_json::from_str::<Value>(s) {
                    *v = parsed;
                }
            }
            (Some("array"), Value::String(s)) => {
                match serde_json::from_str::<Value>(s) {
                    Ok(parsed @ Value::Array(_)) => *v = parsed,
                    // One item where a list goes.
                    _ if child
                        .get("items")
                        .and_then(kind)
                        .is_some_and(|k| k == "string") =>
                    {
                        *v = Value::Array(vec![v.clone()])
                    }
                    _ => {}
                }
            }
            (Some("array"), Value::Number(_) | Value::Bool(_) | Value::Object(_)) => {
                *v = Value::Array(vec![v.clone()]);
            }
            (Some("string"), Value::Number(_) | Value::Bool(_)) => {
                *v = Value::String(v.to_string());
            }
            _ => {}
        }
        // Into nested objects and lists of them.
        coerce(v, child);
        if let (Some(items), Some(list)) = (child.get("items"), v.as_array_mut()) {
            for item in list {
                coerce(item, items);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn specs() -> Vec<ToolSpec> {
        vec![
            ToolSpec {
                name: "bash".into(),
                description: String::new(),
                schema: json!({"type": "object", "properties": {
                    "command": {"type": "string"},
                    "timeout": {"type": "integer"},
                    "run_in_background": {"type": "boolean"}
                }, "required": ["command"]}),
            },
            ToolSpec {
                name: "todowrite".into(),
                description: String::new(),
                schema: json!({"type": "object", "properties": {
                    "todos": {"type": "array", "items": {"type": "object", "properties": {
                        "content": {"type": "string"}, "status": {"type": "string"}
                    }}}
                }, "required": ["todos"], "additionalProperties": false}),
            },
        ]
    }

    #[test]
    fn names_and_values_are_fixed_where_plain() {
        let fixed = repair(
            "Bash",
            &json!({"command": "ls", "timeout": "30", "run_in_background": "false", "description": null}),
            &specs(),
        )
        .unwrap();
        assert_eq!(fixed.name, "bash");
        assert!(fixed.note.unwrap().contains("`bash`"));
        assert_eq!(
            fixed.input,
            json!({"command": "ls", "timeout": 30, "run_in_background": false})
        );
        assert_eq!(
            repair("shell", &json!({"command": "ls"}), &specs())
                .unwrap()
                .name,
            "bash"
        );
        // A list sent as a string, and a key the tool doesn't take.
        let fixed = repair(
            "todowrite",
            &json!({"todos": "[{\"content\": \"x\", \"status\": \"pending\"}]", "extra": 1}),
            &specs(),
        )
        .unwrap();
        assert_eq!(
            fixed.input,
            json!({"todos": [{"content": "x", "status": "pending"}]})
        );
        // Fine as it was: nothing to do.
        assert!(repair("bash", &json!({"command": "ls"}), &specs()).is_none());
        // Unknown tools stay unknown.
        assert!(repair("frobnicate", &json!({}), &specs()).is_none());
    }

    #[test]
    fn broken_json_is_salvaged() {
        let raw = "```json\n{\"command\": \"ls\", \"timeout\": 5,}\n```";
        let fixed = repair("bash", &json!({"__invalid_json": raw}), &specs()).unwrap();
        assert_eq!(fixed.input, json!({"command": "ls", "timeout": 5}));
        let fixed = repair("bash", &json!("{\"command\": \"pwd\"}"), &specs()).unwrap();
        assert_eq!(fixed.input, json!({"command": "pwd"}));
    }
}
