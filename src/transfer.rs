//! Moving sessions in and out: a session as JSON (a full copy, for a backup or another
//! machine), sessions imported from that JSON or from Claude Code's and Codex's logs,
//! and a session moved to another project.

use crate::providers::{Message, Part, Role};
use crate::session::{Entry, Session, ToolState};
use crate::tools::{Agent, ToolMeta};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};

/// Marks mage's own session files.
const FORMAT: &str = "mage-session";

/// The whole session as JSON. Unlike the Markdown and HTML exports, nothing is
/// redacted: it's a copy to keep, not to share.
pub fn to_json(session: &Session) -> String {
    let mut value = serde_json::to_value(session).unwrap_or(json!({}));
    value["format"] = json!(FORMAT);
    value["version"] = json!(1);
    serde_json::to_string_pretty(&value).unwrap_or_default()
}

/// Reads a session from `text`: mage's JSON, a Claude Code log or a Codex log. It
/// becomes a new session in `project` (with a fresh id, so importing twice doesn't
/// overwrite anything).
pub fn import(text: &str, project: &Path) -> anyhow::Result<Session> {
    let trimmed = text.trim_start();
    if trimmed.starts_with('{')
        && let Ok(value) = serde_json::from_str::<Value>(trimmed)
        && value.get("entries").is_some()
    {
        let mut imported: Session = serde_json::from_value(value)?;
        let mut session = Session::new(project);
        session.title = imported.title.clone();
        session.created = imported.created;
        session.model = std::mem::take(&mut imported.model);
        session.messages = std::mem::take(&mut imported.messages);
        session.entries = std::mem::take(&mut imported.entries);
        session.usage = imported.usage;
        session.todos = std::mem::take(&mut imported.todos);
        return Ok(session);
    }
    let lines: Vec<Value> = text
        .lines()
        .filter_map(|l| serde_json::from_str(l.trim()).ok())
        .collect();
    if lines.is_empty() {
        anyhow::bail!("not a mage session, a Claude Code log or a Codex log");
    }
    let codex = lines.iter().any(|l| {
        l.get("payload").is_some()
            || matches!(
                l["type"].as_str(),
                Some("function_call" | "function_call_output" | "reasoning")
            )
    });
    let mut builder = Builder::default();
    if codex {
        from_codex(&lines, &mut builder);
    } else {
        from_claude_code(&lines, &mut builder);
    }
    builder.finish(project)
}

/// Claude Code: one JSON object a line; `user` and `assistant` lines carry an
/// Anthropic-style message.
fn from_claude_code(lines: &[Value], b: &mut Builder) {
    for line in lines {
        if line["isSidechain"] == true || line["isMeta"] == true {
            continue;
        }
        let role = match line["type"].as_str() {
            Some("user") => Role::User,
            Some("assistant") => Role::Assistant,
            _ => continue,
        };
        if b.cwd.is_none() {
            b.cwd = line["cwd"].as_str().map(PathBuf::from);
        }
        if let Some(model) = line["message"]["model"].as_str() {
            b.model = model.to_owned();
        }
        match &line["message"]["content"] {
            Value::String(text) => b.text(role, text),
            Value::Array(blocks) => {
                for block in blocks {
                    match block["type"].as_str() {
                        Some("text") => b.text(role, block["text"].as_str().unwrap_or("")),
                        Some("thinking") => b.thinking(block["thinking"].as_str().unwrap_or("")),
                        Some("tool_use") => b.tool_use(
                            block["id"].as_str().unwrap_or(""),
                            block["name"].as_str().unwrap_or("tool"),
                            block["input"].clone(),
                        ),
                        Some("tool_result") => {
                            let content = match &block["content"] {
                                Value::String(s) => s.clone(),
                                Value::Array(parts) => parts
                                    .iter()
                                    .filter_map(|p| p["text"].as_str())
                                    .collect::<Vec<_>>()
                                    .join("\n"),
                                _ => String::new(),
                            };
                            b.tool_result(
                                block["tool_use_id"].as_str().unwrap_or(""),
                                content,
                                block["is_error"] == true,
                            );
                        }
                        _ => {}
                    }
                }
            }
            _ => {}
        }
    }
}

/// Codex: rollout files of `{type, payload}` lines (older ones hold the items bare).
fn from_codex(lines: &[Value], b: &mut Builder) {
    for line in lines {
        let item = match (line["type"].as_str(), line.get("payload")) {
            (Some("session_meta"), Some(payload)) => {
                b.cwd = payload["cwd"].as_str().map(PathBuf::from);
                continue;
            }
            (Some("turn_context"), Some(payload)) => {
                if let Some(model) = payload["model"].as_str() {
                    b.model = model.to_owned();
                }
                continue;
            }
            (Some("response_item"), Some(payload)) => payload,
            (_, Some(_)) => continue,
            (_, None) => line,
        };
        match item["type"].as_str() {
            Some("message") => {
                let role = match item["role"].as_str() {
                    Some("user") => Role::User,
                    Some("assistant") => Role::Assistant,
                    _ => continue,
                };
                for part in item["content"].as_array().into_iter().flatten() {
                    let text = part["text"].as_str().unwrap_or("");
                    // What Codex adds to the user's turn on its own.
                    let injected = [
                        "<environment_context>",
                        "<user_instructions>",
                        "# AGENTS.md",
                    ]
                    .iter()
                    .any(|p| text.trim_start().starts_with(p));
                    if !injected {
                        b.text(role, text);
                    }
                }
            }
            Some("reasoning") => {
                let text: Vec<&str> = item["summary"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|s| s["text"].as_str())
                    .collect();
                b.thinking(&text.join("\n"));
            }
            Some("function_call") => {
                let input = item["arguments"]
                    .as_str()
                    .and_then(|a| serde_json::from_str(a).ok())
                    .unwrap_or_else(|| item["arguments"].clone());
                b.tool_use(
                    item["call_id"].as_str().unwrap_or(""),
                    item["name"].as_str().unwrap_or("tool"),
                    input,
                );
            }
            Some("custom_tool_call") => b.tool_use(
                item["call_id"].as_str().unwrap_or(""),
                item["name"].as_str().unwrap_or("tool"),
                json!({"input": item["input"]}),
            ),
            Some("local_shell_call") => b.tool_use(
                item["call_id"].as_str().unwrap_or(""),
                "shell",
                item["action"].clone(),
            ),
            Some("function_call_output" | "custom_tool_call_output") => {
                let output = match &item["output"] {
                    Value::String(s) => s.clone(),
                    other => other["content"]
                        .as_str()
                        .map(str::to_owned)
                        .unwrap_or_else(|| other.to_string()),
                };
                b.tool_result(item["call_id"].as_str().unwrap_or(""), output, false);
            }
            _ => {}
        }
    }
}

/// Builds the model history and the transcript side by side.
#[derive(Default)]
struct Builder {
    messages: Vec<Message>,
    entries: Vec<Entry>,
    cwd: Option<PathBuf>,
    model: String,
}

impl Builder {
    /// The message being added to, for `role` (a new one when the role changes).
    fn message(&mut self, role: Role) -> &mut Message {
        if self.messages.last().is_none_or(|m| m.role != role) {
            self.messages.push(Message {
                role,
                parts: Vec::new(),
            });
        }
        self.messages.last_mut().expect("just pushed")
    }

    fn text(&mut self, role: Role, text: &str) {
        if text.trim().is_empty() {
            return;
        }
        self.message(role).parts.push(Part::Text {
            text: text.to_owned(),
        });
        self.entries.push(match role {
            Role::User => Entry::User {
                text: text.to_owned(),
                agent: Agent::Build,
                skill: None,
                images: Vec::new(),
            },
            Role::Assistant => Entry::Text {
                text: text.to_owned(),
            },
        });
    }

    fn thinking(&mut self, text: &str) {
        if text.trim().is_empty() {
            return;
        }
        // Signatures don't carry over, so the reasoning shows but isn't sent back.
        self.entries.push(Entry::Thinking {
            text: text.to_owned(),
            done: true,
        });
    }

    fn tool_use(&mut self, id: &str, name: &str, input: Value) {
        let id = if id.is_empty() {
            format!("imported-{}", self.entries.len())
        } else {
            id.to_owned()
        };
        self.message(Role::Assistant).parts.push(Part::ToolUse {
            id: id.clone(),
            name: name.to_owned(),
            input: input.clone(),
        });
        self.entries.push(Entry::Tool {
            id,
            name: name.to_owned(),
            meta: ToolMeta {
                title: imported_title(name, &input),
                ..Default::default()
            },
            input,
            state: ToolState::Done,
        });
    }

    fn tool_result(&mut self, id: &str, content: String, is_error: bool) {
        for entry in self.entries.iter_mut().rev() {
            if let Entry::Tool {
                id: entry_id,
                state,
                meta,
                ..
            } = entry
                && entry_id == id
            {
                if is_error {
                    *state = ToolState::Error;
                }
                meta.detail = Some(crate::tools::truncate_middle(&content, 4_000));
                break;
            }
        }
        self.message(Role::User).parts.push(Part::ToolResult {
            id: id.to_owned(),
            content,
            is_error,
        });
    }

    fn finish(mut self, project: &Path) -> anyhow::Result<Session> {
        // Every tool call needs a result right after it, or providers refuse the history.
        let mut i = 0;
        while i < self.messages.len() {
            let calls: Vec<String> = self.messages[i]
                .parts
                .iter()
                .filter_map(|p| match p {
                    Part::ToolUse { id, .. } => Some(id.clone()),
                    _ => None,
                })
                .collect();
            if !calls.is_empty() {
                let answered: Vec<String> = self
                    .messages
                    .get(i + 1)
                    .filter(|m| m.role == Role::User)
                    .map(|m| {
                        m.parts
                            .iter()
                            .filter_map(|p| match p {
                                Part::ToolResult { id, .. } => Some(id.clone()),
                                _ => None,
                            })
                            .collect()
                    })
                    .unwrap_or_default();
                let missing: Vec<Part> = calls
                    .iter()
                    .filter(|id| !answered.contains(id))
                    .map(|id| Part::ToolResult {
                        id: id.clone(),
                        content: "No result was recorded.".into(),
                        is_error: true,
                    })
                    .collect();
                if !missing.is_empty() {
                    if answered.is_empty()
                        && self
                            .messages
                            .get(i + 1)
                            .is_none_or(|m| m.role != Role::User)
                    {
                        self.messages.insert(
                            i + 1,
                            Message {
                                role: Role::User,
                                parts: missing,
                            },
                        );
                    } else {
                        let next = &mut self.messages[i + 1].parts;
                        for (n, part) in missing.into_iter().enumerate() {
                            next.insert(n, part);
                        }
                    }
                }
            }
            i += 1;
        }
        if self.messages.is_empty() {
            anyhow::bail!("the log has no conversation in it");
        }
        let mut session = Session::new(project);
        let first = self.entries.iter().find_map(|e| match e {
            Entry::User { text, .. } => Some(text.clone()),
            _ => None,
        });
        session.title = first
            .map(|t| t.lines().next().unwrap_or("").chars().take(60).collect())
            .unwrap_or_else(|| "Imported session".into());
        session.model = self.model;
        session.messages = self.messages;
        session.entries = self.entries;
        session.entries.push(Entry::Notice {
            text: format!(
                "Imported{}.",
                self.cwd
                    .map(|c| format!(" (it ran in {})", c.display()))
                    .unwrap_or_default()
            ),
        });
        Ok(session)
    }
}

/// A tool row's title. Other agents' tools mage doesn't know get their first short
/// argument (a path, a command) after the name.
fn imported_title(name: &str, input: &Value) -> String {
    let title = crate::tools::title(name, input);
    if title != name {
        return title;
    }
    let first = input.as_object().and_then(|o| {
        o.values().find_map(|v| match v {
            Value::String(s) if !s.trim().is_empty() => Some(s.clone()),
            Value::Array(a) => {
                let words: Vec<&str> = a.iter().filter_map(Value::as_str).collect();
                (!words.is_empty()).then(|| words.join(" "))
            }
            _ => None,
        })
    });
    match first {
        Some(arg) => {
            let arg: String = arg.lines().next().unwrap_or("").chars().take(80).collect();
            format!("{name} {arg}")
        }
        None => title,
    }
}

/// The newest Claude Code log for `project`.
pub fn latest_claude_code(project: &Path) -> Option<PathBuf> {
    let home = dirs::home_dir()?;
    let encoded: String = project
        .display()
        .to_string()
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect();
    newest(
        std::fs::read_dir(home.join(".claude/projects").join(encoded))
            .ok()?
            .flatten()
            .map(|e| e.path()),
    )
}

/// The newest Codex rollout that ran in `project`.
pub fn latest_codex(project: &Path) -> Option<PathBuf> {
    let root = dirs::home_dir()?.join(".codex/sessions");
    let mut files = Vec::new();
    let mut stack = vec![root];
    while let Some(dir) = stack.pop() {
        for entry in std::fs::read_dir(&dir).into_iter().flatten().flatten() {
            let path = entry.path();
            if path.is_dir() {
                stack.push(path);
            } else if path.extension().is_some_and(|e| e == "jsonl") {
                files.push(path);
            }
        }
    }
    files.sort();
    let wanted = project.display().to_string();
    files.into_iter().rev().find(|path| {
        // The first line says where it ran.
        std::fs::read_to_string(path)
            .ok()
            .and_then(|t| t.lines().next().map(str::to_owned))
            .and_then(|l| serde_json::from_str::<Value>(&l).ok())
            .is_some_and(|l| {
                l["payload"]["cwd"].as_str().or(l["cwd"].as_str()) == Some(wanted.as_str())
            })
    })
}

fn newest(paths: impl Iterator<Item = PathBuf>) -> Option<PathBuf> {
    paths
        .filter(|p| p.extension().is_some_and(|e| e == "jsonl"))
        .max_by_key(|p| p.metadata().and_then(|m| m.modified()).ok())
}

/// Where `source` (a file, or `claude-code` / `codex` for the newest log of this
/// project) points.
pub fn resolve_source(source: &str, project: &Path) -> anyhow::Result<PathBuf> {
    match source {
        "claude-code" | "claude" => latest_claude_code(project)
            .ok_or_else(|| anyhow::anyhow!("no Claude Code log for {}", project.display())),
        "codex" => latest_codex(project)
            .ok_or_else(|| anyhow::anyhow!("no Codex log for {}", project.display())),
        path => Ok(PathBuf::from(path)),
    }
}

/// Moves session `id` to `project` (it lists and resumes there from then on).
pub fn move_session(id: &str, project: &Path) -> anyhow::Result<Session> {
    if !project.is_dir() {
        anyhow::bail!("{} isn't a directory", project.display());
    }
    let mut session = Session::load(id)?;
    session.cwd = project.to_owned();
    session.updated = chrono::Utc::now().timestamp();
    session.force_full_save();
    session.save()?;
    crate::store::get().flush();
    Ok(session)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn roles(session: &Session) -> Vec<(Role, usize)> {
        session
            .messages
            .iter()
            .map(|m| (m.role, m.parts.len()))
            .collect()
    }

    #[test]
    fn claude_code_logs_import_with_their_tool_calls() {
        let log = [
            json!({"type": "summary", "summary": "x"}),
            json!({"type": "user", "cwd": "/work/app", "message": {"role": "user", "content": "fix the build"}}),
            json!({"type": "assistant", "message": {"role": "assistant", "model": "claude-opus-5-5", "content": [
                {"type": "thinking", "thinking": "look first"},
                {"type": "text", "text": "Checking."}]}}),
            json!({"type": "assistant", "message": {"role": "assistant", "content": [
                {"type": "tool_use", "id": "t1", "name": "Bash", "input": {"command": "cargo build"}}]}}),
            json!({"type": "user", "isSidechain": true, "message": {"role": "user", "content": "ignored"}}),
            json!({"type": "user", "message": {"role": "user", "content": [
                {"type": "tool_result", "tool_use_id": "t1", "content": [{"type": "text", "text": "error[E0425]"}], "is_error": true}]}}),
            json!({"type": "assistant", "message": {"role": "assistant", "content": [{"type": "text", "text": "Fixed."}]}}),
        ]
        .iter()
        .map(Value::to_string)
        .collect::<Vec<_>>()
        .join("\n");
        let session = import(&log, Path::new("/p")).unwrap();
        assert_eq!(session.title, "fix the build");
        assert_eq!(session.model, "claude-opus-5-5");
        assert_eq!(
            roles(&session),
            [
                (Role::User, 1),
                (Role::Assistant, 2),
                (Role::User, 1),
                (Role::Assistant, 1)
            ]
        );
        assert!(session.entries.iter().any(
            |e| matches!(e, Entry::Tool { state: ToolState::Error, name, meta, .. } if name == "Bash" && meta.title == "Bash cargo build")
        ));
        assert!(
            matches!(session.entries.last(), Some(Entry::Notice { text }) if text.contains("/work/app"))
        );
    }

    #[test]
    fn codex_logs_import_and_unanswered_calls_get_results() {
        let log = [
            json!({"type": "session_meta", "payload": {"cwd": "/work/app"}}),
            json!({"type": "response_item", "payload": {"type": "message", "role": "user", "content": [
                {"type": "input_text", "text": "<environment_context>cwd</environment_context>"},
                {"type": "input_text", "text": "list the files"}]}}),
            json!({"type": "response_item", "payload": {"type": "reasoning", "summary": [{"type": "summary_text", "text": "ls it"}]}}),
            json!({"type": "response_item", "payload": {"type": "function_call", "name": "shell", "arguments": "{\"command\":[\"ls\"]}", "call_id": "c1"}}),
            json!({"type": "response_item", "payload": {"type": "function_call_output", "call_id": "c1", "output": "a.rs"}}),
            json!({"type": "response_item", "payload": {"type": "function_call", "name": "shell", "arguments": "{}", "call_id": "c2"}}),
            json!({"type": "event_msg", "payload": {"type": "token_count"}}),
        ]
        .iter()
        .map(Value::to_string)
        .collect::<Vec<_>>()
        .join("\n");
        let session = import(&log, Path::new("/p")).unwrap();
        assert_eq!(session.title, "list the files");
        // The second call never got an output: it gets one, so the history is valid.
        assert_eq!(
            roles(&session),
            [
                (Role::User, 1),
                (Role::Assistant, 1),
                (Role::User, 1),
                (Role::Assistant, 1),
                (Role::User, 1)
            ]
        );
        assert!(
            matches!(&session.messages[1].parts[0], Part::ToolUse { input, .. } if input["command"][0] == "ls")
        );
    }

    #[test]
    fn mage_json_round_trips_into_a_new_session() {
        let mut original = Session::new(Path::new("/a"));
        original.title = "the original".into();
        original.messages.push(Message::user_text("hi"));
        original.entries.push(Entry::Text {
            text: "hello".into(),
        });
        let copy = import(&to_json(&original), Path::new("/b")).unwrap();
        assert_ne!(copy.id, original.id);
        assert_eq!(
            (copy.title.as_str(), copy.cwd.as_path()),
            ("the original", Path::new("/b"))
        );
        assert_eq!(copy.messages.len(), 1);
        assert!(import("hello", Path::new("/b")).is_err());
    }
}
