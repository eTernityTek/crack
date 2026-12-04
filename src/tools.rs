//! The tools the model can call: shell, files, search, web, todos and skills.

use crate::providers::ToolSpec;
use crate::skills::Skill;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

const MAX_OUTPUT: usize = 30_000;
const MAX_LINE: usize = 2_000;

/// Which primary agent is running. Plan can only look.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Agent {
    #[default]
    Build,
    Plan,
}

impl Agent {
    pub fn name(self) -> &'static str {
        match self {
            Agent::Build => "Build",
            Agent::Plan => "Plan",
        }
    }

    pub fn parse(value: &str) -> Option<Agent> {
        match value.trim().to_ascii_lowercase().as_str() {
            "build" => Some(Agent::Build),
            "plan" => Some(Agent::Plan),
            _ => None,
        }
    }

    pub fn next(self) -> Agent {
        match self {
            Agent::Build => Agent::Plan,
            Agent::Plan => Agent::Build,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Todo {
    pub content: String,
    pub status: String,
}

/// What tools share with the session.
#[derive(Clone)]
pub struct ToolContext {
    pub cwd: PathBuf,
    pub skills: Arc<Vec<Skill>>,
    pub todos: Arc<Mutex<Vec<Todo>>>,
    pub http: reqwest::Client,
    /// Tool names the session may use; empty means all for the agent.
    pub allow: Option<Vec<String>>,
    /// MCP servers whose tools are offered alongside the built-in ones.
    pub mcp: Arc<crate::mcp::McpHub>,
    /// Run shell commands in this sandbox (`None`: run them directly).
    pub sandbox: Option<crate::policy::Sandbox>,
    /// The running turn's permission mode, which can change mid-turn (`None` outside a
    /// turn: the sandbox as configured).
    pub live_mode: Option<Arc<Mutex<crate::policy::Mode>>>,
    /// Instruction files already in the system prompt or loaded by `read`.
    pub loaded: Arc<Mutex<std::collections::HashSet<PathBuf>>>,
    /// Snapshots files before the turn first changes them, for undo.
    pub checkpoint: Arc<crate::checkpoint::Tracker>,
    /// The session, for memories' source links.
    pub session_id: String,
    /// Offer `remember` and `recall`.
    pub memory: bool,
    /// The tools run for the background learning review, not the user's turn.
    pub review: bool,
    /// Formatting files after changes.
    pub format: Arc<crate::format::Settings>,
    /// The browser the `browser` tool uses (unused in builds without it).
    pub browser: Arc<BrowserSettings>,
    /// MCP tools through `mcp_search` (`None`: when there are many).
    pub mcp_on_demand: Option<bool>,
    /// Use language servers: diagnostics after edits, and the LSP tools.
    pub lsp: bool,
    /// How long to wait for a language server's diagnostics after an edit.
    pub lsp_wait: Duration,
    /// How `websearch` searches.
    pub web: Arc<crate::websearch::Settings>,
    /// The whole config, for tools that need more of it (image generation).
    #[cfg_attr(not(feature = "cloud"), allow(dead_code))]
    pub config: Arc<crate::config::Config>,
    /// Trim long, noisy shell output (the full output is saved to a file).
    pub trim_output: bool,
}

impl ToolContext {
    /// The sandbox shell commands run in now: YOLO mode (switched to at any point in
    /// the turn) runs them outside it.
    pub fn sandbox_now(&self) -> Option<crate::policy::Sandbox> {
        let sandbox = self.sandbox.clone()?;
        Some(match &self.live_mode {
            Some(mode) => sandbox.for_mode(*mode.lock().unwrap_or_else(|e| e.into_inner())),
            None => sandbox,
        })
    }
}

/// How the interface draws a finished call.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DisplayKind {
    #[default]
    Inline,
    Shell,
    Diff,
    Write,
    Todos,
    /// Generated images: `detail` lists their files, one a line.
    Media,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct ToolMeta {
    pub kind: DisplayKind,
    /// One-line summary, e.g. `Read src/main.rs:1-200`.
    pub title: String,
    /// Body of a block display: shell output, a diff, written content.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    /// A subagent's stored transcript (session id), opened by clicking the call.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub link: Option<String>,
}

pub struct ToolOutput {
    pub content: String,
    pub is_error: bool,
    pub meta: ToolMeta,
    /// Images for the model to see with the result: (media type, base64 data).
    pub images: Vec<(String, String)>,
}

impl ToolOutput {
    /// A call that wasn't run (denied or not approved).
    pub fn refused(content: String, title: String) -> Self {
        Self::error(content, title)
    }

    pub fn ok(content: impl Into<String>, meta: ToolMeta) -> Self {
        Self {
            content: content.into(),
            is_error: false,
            meta,
            images: Vec::new(),
        }
    }

    pub fn error(content: impl Into<String>, title: String) -> Self {
        Self {
            content: content.into(),
            is_error: true,
            meta: ToolMeta {
                title,
                ..Default::default()
            },
            images: Vec::new(),
        }
    }
}

fn spec(name: &str, description: &str, schema: Value) -> ToolSpec {
    ToolSpec {
        name: name.into(),
        description: description.into(),
        schema,
    }
}

const READ_ONLY: &[&str] = &[
    "read",
    "glob",
    "grep",
    "list",
    "webfetch",
    "websearch",
    "todowrite",
    "skill",
    "git_status",
    "git_diff",
    "git_log",
    "git_show",
    "hg_status",
    "hg_diff",
    "hg_log",
    "hg_show",
    "symbols",
    "find_symbol",
    "read_symbol",
    "definition",
    "references",
    "hover",
    "read_mcp_resource",
    "mcp_search",
    "remember",
    "recall",
    "search_notes",
    "forget",
    "skill_manage",
    "search_sessions",
    "question",
    "execute",
    "mixture",
];

pub fn specs(agent: Agent, ctx: &ToolContext) -> Vec<ToolSpec> {
    let mut all = vec![
        spec(
            "bash",
            "Run a shell command with bash in the working directory and return its combined stdout and stderr. \
             Use for builds, tests, git, package managers and anything without a dedicated tool. \
             Commands time out after `timeout` seconds (default 120, max 600). Output over 30000 characters is truncated.",
            json!({
                "type": "object",
                "properties": {
                    "command": {"type": "string", "description": "The command to run."},
                    "description": {"type": "string", "description": "What the command does, in 5-10 words."},
                    "workdir": {"type": "string", "description": "Directory to run in; defaults to the working directory."},
                    "timeout": {"type": "integer", "description": "Timeout in seconds."},
                    "run_in_background": {"type": "boolean", "description": "Start it and return at once with a shell id, for servers, watchers and long builds. Read its output with bash_output; stop it with kill_shell."}
                },
                "required": ["command"]
            }),
        ),
        spec(
            "bash_output",
            "Read what a background shell (started with bash run_in_background) printed since you last read it, and whether it's still running.",
            json!({
                "type": "object",
                "properties": {
                    "shell_id": {"type": "string", "description": "The id bash returned, e.g. bg1."},
                    "filter": {"type": "string", "description": "Only lines matching this regex."}
                },
                "required": ["shell_id"]
            }),
        ),
        spec(
            "kill_shell",
            "Stop a background shell and everything it started.",
            json!({
                "type": "object",
                "properties": {
                    "shell_id": {"type": "string", "description": "The id bash returned."}
                },
                "required": ["shell_id"]
            }),
        ),
        spec(
            "read",
            "Read a file. Returns numbered lines (cat -n format), starting at `offset` (1-based) for up to `limit` lines (default 2000). \
             Reading a directory lists it. Images (png, jpg, gif, webp) are shown to you; PDFs read as text by page \
             (`pages`, like \"3-5\"); notebooks (.ipynb) as cells with their outputs; Word, Excel and PowerPoint files \
             (.docx, .xlsx, .pptx) as their text.",
            json!({
                "type": "object",
                "properties": {
                    "path": {"type": "string", "description": "File path, absolute or relative to the working directory."},
                    "offset": {"type": "integer", "description": "First line to read, 1-based."},
                    "limit": {"type": "integer", "description": "Number of lines to read."},
                    "pages": {"type": "string", "description": "PDFs: the pages to read, like \"3-5\" or \"7\"."}
                },
                "required": ["path"]
            }),
        ),
        spec(
            "write",
            "Create or overwrite a file with the given content. Parent directories are created. Prefer `edit` for changes to existing files.",
            json!({
                "type": "object",
                "properties": {
                    "path": {"type": "string"},
                    "content": {"type": "string"}
                },
                "required": ["path", "content"]
            }),
        ),
        spec(
            "edit",
            "Replace exact text in a file. `old_string` must match the file exactly (including whitespace) and be unique unless \
             `replace_all` is true. Read the file first.",
            json!({
                "type": "object",
                "properties": {
                    "path": {"type": "string"},
                    "old_string": {"type": "string", "description": "Exact text to replace."},
                    "new_string": {"type": "string", "description": "Replacement text."},
                    "replace_all": {"type": "boolean", "description": "Replace every occurrence."}
                },
                "required": ["path", "old_string", "new_string"]
            }),
        ),
        spec(
            "glob",
            "Find files by glob pattern (e.g. `**/*.rs`), respecting .gitignore. Results are sorted by modification time, newest first.",
            json!({
                "type": "object",
                "properties": {
                    "pattern": {"type": "string"},
                    "path": {"type": "string", "description": "Directory to search; defaults to the working directory."}
                },
                "required": ["pattern"]
            }),
        ),
        spec(
            "grep",
            "Search file contents with a regular expression, respecting .gitignore. Returns `path:line: text` matches.",
            json!({
                "type": "object",
                "properties": {
                    "pattern": {"type": "string", "description": "Regular expression (Rust regex syntax)."},
                    "path": {"type": "string", "description": "File or directory to search."},
                    "include": {"type": "string", "description": "Only search files matching this glob, e.g. `*.ts`."},
                    "case_insensitive": {"type": "boolean"}
                },
                "required": ["pattern"]
            }),
        ),
        spec(
            "list",
            "List a directory's files and subdirectories (two levels deep), respecting .gitignore.",
            json!({
                "type": "object",
                "properties": {"path": {"type": "string"}}
            }),
        ),
        spec(
            "webfetch",
            "Fetch a URL and return its content as text (HTML is reduced to text).",
            json!({
                "type": "object",
                "properties": {"url": {"type": "string"}},
                "required": ["url"]
            }),
        ),
        spec(
            "websearch",
            "Search the web. Returns titles, URLs and snippets; read a result in full with webfetch. \
             Use for current information: recent releases, docs for new versions, error messages, news.",
            json!({
                "type": "object",
                "properties": {
                    "query": {"type": "string", "description": "What to search for."},
                    "max_results": {"type": "integer", "description": "How many results (default 8, max 20)."}
                },
                "required": ["query"]
            }),
        ),
        spec(
            "todowrite",
            "Replace the session's todo list. Use it to plan and track multi-step work; keep exactly one item in_progress while working.",
            json!({
                "type": "object",
                "properties": {
                    "todos": {
                        "type": "array",
                        "items": {
                            "type": "object",
                            "properties": {
                                "content": {"type": "string"},
                                "status": {"type": "string", "enum": ["pending", "in_progress", "completed", "cancelled"]}
                            },
                            "required": ["content", "status"]
                        }
                    }
                },
                "required": ["todos"]
            }),
        ),
    ];
    if crate::hg::is_hg_repo(&ctx.cwd) {
        all.extend(crate::hg::specs());
    } else if ctx.cwd.ancestors().any(|d| d.join(".git").exists()) {
        all.extend(crate::git::specs());
    }
    all.extend(crate::code_index::specs());
    if ctx.memory {
        all.extend(crate::memory::specs());
    }
    if ctx.lsp && crate::lsp::available(&ctx.cwd) {
        all.extend(crate::lsp::specs());
    }
    all.push(question_spec());
    all.push(crate::execute::spec());
    all.push(crate::schedule::spec());
    #[cfg(feature = "kanban")]
    all.push(crate::kanban::spec());
    if ctx.config.notes.enabled() {
        all.extend(crate::notes::specs());
    }
    #[cfg(feature = "cloud")]
    all.push(crate::media::spec());
    #[cfg(feature = "cloud")]
    all.push(crate::media::video_spec());
    all.push(crate::browser::spec());
    // Only when the user turned it on.
    if ctx.config.desktop.enabled {
        all.push(crate::desktop_control::spec());
    }
    // Offered to the models trained on it (see `agent::turn_specs`).
    all.push(crate::patch::spec());
    all.push(crate::skills::manage_spec());
    all.push(crate::recall::spec());
    {
        let mut listing = String::from(
            "Load a skill: specialized instructions and resources for a task. Call it when the task matches a skill's \
             description, before starting the work. Available skills:\n",
        );
        for skill in ctx.skills.iter() {
            listing.push_str(&format!("- {}: {}\n", skill.name, skill.description));
        }
        if ctx.skills.is_empty() {
            listing.push_str("(none yet; skill_manage creates them)\n");
        }
        all.push(spec(
            "skill",
            &listing,
            json!({
                "type": "object",
                "properties": {"name": {"type": "string", "description": "The skill's name."}},
                "required": ["name"]
            }),
        ));
    }
    // Air-gapped builds have no tool that reaches the internet.
    all.retain(|tool| {
        cfg!(feature = "cloud") || !matches!(tool.name.as_str(), "webfetch" | "websearch")
    });
    all.retain(|tool| tool.name != "websearch" || ctx.web.mode != "off");
    // Reading an MCP server's resources is read-only, so every agent gets it.
    let resources = ctx.mcp.resources();
    if !resources.is_empty() {
        let mut listing = String::from(
            "Read a resource from an MCP server (a document, file, record…) by its server and URI. Available:\n",
        );
        for resource in resources.iter().take(40) {
            listing.push_str(&format!(
                "- {} {}: {}\n",
                resource.server, resource.uri, resource.name
            ));
        }
        if resources.len() > 40 {
            listing.push_str(&format!("…and {} more.\n", resources.len() - 40));
        }
        all.push(spec(
            "read_mcp_resource",
            listing.trim_end(),
            json!({
                "type": "object",
                "properties": {
                    "server": {"type": "string", "description": "The MCP server's name."},
                    "uri": {"type": "string", "description": "The resource's URI."}
                },
                "required": ["server", "uri"]
            }),
        ));
    }
    // MCP tools can change things, so only Build gets them.
    if agent == Agent::Build {
        let tools = ctx.mcp.tools();
        let on_demand = mcp_on_demand(ctx, tools.len());
        let loaded = if on_demand {
            mcp_loaded(&ctx.session_id)
        } else {
            Default::default()
        };
        if on_demand {
            let mut servers: Vec<&str> = tools.iter().map(|t| t.server.as_str()).collect();
            servers.dedup();
            all.push(spec(
                "mcp_search",
                &format!(
                    "Find tools from the connected MCP servers ({}: {} tools in all) by what they do. \
                     The matches are loaded and you can call them from your next step. Search \
                     before saying a server can't do something.",
                    servers.join(", "),
                    tools.len()
                ),
                json!({
                    "type": "object",
                    "properties": {
                        "query": {"type": "string", "description": "Words describing the tool, or a server name, or exact tool names."}
                    },
                    "required": ["query"]
                }),
            ));
        }
        for tool in tools {
            if on_demand && !loaded.contains(&tool.exposed) {
                continue;
            }
            let description = if tool.description.is_empty() {
                format!("{} (from the {} MCP server)", tool.name, tool.server)
            } else {
                format!("{} (from the {} MCP server)", tool.description, tool.server)
            };
            all.push(spec(&tool.exposed, &description, tool.schema));
        }
    }
    // Tools the organisation's policy turns off aren't offered.
    all.retain(|tool| !crate::org::get().disables_tool(&tool.name));
    all.retain(|tool| {
        (agent == Agent::Build || READ_ONLY.contains(&tool.name.as_str()))
            && ctx
                .allow
                .as_ref()
                .is_none_or(|allow| allow.iter().any(|a| allows(a, &tool.name)))
    });
    all
}

/// Whether MCP tools come through `mcp_search`.
fn mcp_on_demand(ctx: &ToolContext, count: usize) -> bool {
    ctx.mcp_on_demand.unwrap_or(count > 30)
}

/// MCP tools each session has loaded through `mcp_search` (or used before).
static MCP_LOADED: std::sync::LazyLock<
    Mutex<std::collections::HashMap<String, std::collections::HashSet<String>>>,
> = std::sync::LazyLock::new(Default::default);

pub fn mcp_loaded(session: &str) -> std::collections::HashSet<String> {
    MCP_LOADED
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(session)
        .cloned()
        .unwrap_or_default()
}

pub fn load_mcp(session: &str, names: impl IntoIterator<Item = String>) {
    MCP_LOADED
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .entry(session.to_owned())
        .or_default()
        .extend(names);
}

/// The MCP tools that best match `query` (name and description words), best first.
fn search_mcp(tools: &[crate::mcp::McpTool], query: &str) -> Vec<crate::mcp::McpTool> {
    let query = query.to_lowercase();
    let words: Vec<&str> = query
        .split(|c: char| !c.is_alphanumeric() && c != '_')
        .filter(|w| w.len() > 1)
        .collect();
    let mut scored: Vec<(usize, &crate::mcp::McpTool)> = tools
        .iter()
        .filter_map(|tool| {
            let name = tool.exposed.to_lowercase();
            if query
                .split_whitespace()
                .any(|q| q == name || q == tool.name.to_lowercase())
            {
                return Some((1_000, tool));
            }
            let text = format!("{} {} {}", tool.server, tool.name, tool.description).to_lowercase();
            let score: usize = words
                .iter()
                .map(|w| {
                    let in_name = name.contains(w) as usize * 3;
                    in_name + text.contains(w) as usize
                })
                .sum();
            (score > 0).then_some((score, tool))
        })
        .collect();
    scored.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.exposed.cmp(&b.1.exposed)));
    scored.into_iter().take(8).map(|(_, t)| t.clone()).collect()
}

/// An allow-list entry matches a tool by name; `mcp` allows every MCP tool and
/// `mcp__<server>` every tool of one server.
fn allows(entry: &str, tool: &str) -> bool {
    entry == tool
        || (entry == "mcp" && (tool.starts_with("mcp__") || tool == "read_mcp_resource"))
        || (entry.starts_with("mcp__") && tool.starts_with(&format!("{entry}__")))
}

fn str_arg<'a>(input: &'a Value, key: &str) -> Option<&'a str> {
    input.get(key).and_then(Value::as_str)
}

fn question_spec() -> ToolSpec {
    spec(
        "question",
        "Ask the user one to five questions, each with options to pick from (they can also \
         answer in their own words). Use it when the choice is genuinely the user's to make \
         (which approach they want, a preference, missing information you can't find) and \
         guessing would waste work. Don't ask what you can find out with the tools, and don't \
         ask for permission to do what you were asked.",
        json!({
            "type": "object",
            "properties": {
                "questions": {"type": "array", "items": {"type": "object", "properties": {
                    "question": {"type": "string", "description": "The question, complete and specific."},
                    "options": {"type": "array", "items": {"type": "object", "properties": {
                        "label": {"type": "string", "description": "A short choice."},
                        "description": {"type": "string", "description": "What it means, briefly."}
                    }, "required": ["label"]}, "description": "Two to four choices."},
                    "multiple": {"type": "boolean", "description": "Several may be picked."}
                }, "required": ["question", "options"]}}
            },
            "required": ["questions"]
        }),
    )
}

/// One of the model's questions: its text, its options (label, description), and
/// whether several may be picked.
pub type Question = (String, Vec<(String, String)>, bool);

/// The questions in a `question` call.
pub fn questions(input: &Value) -> Vec<Question> {
    input["questions"]
        .as_array()
        .into_iter()
        .flatten()
        .take(5)
        .map(|q| {
            let options = q["options"]
                .as_array()
                .into_iter()
                .flatten()
                .take(6)
                .map(|o| {
                    (
                        o["label"].as_str().unwrap_or_default().to_owned(),
                        o["description"].as_str().unwrap_or_default().to_owned(),
                    )
                })
                .filter(|(label, _)| !label.is_empty())
                .collect();
            (
                q["question"].as_str().unwrap_or_default().to_owned(),
                options,
                q["multiple"].as_bool().unwrap_or(false),
            )
        })
        .collect()
}

/// The user's picks (option indices per question) and anything they typed, as the
/// tool result the model reads.
pub fn answers_text(input: &Value, picks: &[Vec<usize>], typed: &str) -> String {
    let mut out = String::new();
    for (i, (question, options, _)) in questions(input).iter().enumerate() {
        let chosen: Vec<&str> = picks
            .get(i)
            .into_iter()
            .flatten()
            .filter_map(|&k| options.get(k).map(|(label, _)| label.as_str()))
            .collect();
        out.push_str(&format!(
            "Q: {question}\nA: {}\n\n",
            if chosen.is_empty() {
                "(no option picked)".to_owned()
            } else {
                chosen.join(", ")
            }
        ));
    }
    let typed = typed.trim();
    if !typed.is_empty() {
        out.push_str(&format!("The user also wrote: {typed}\n"));
    }
    out.trim_end().to_owned()
}

/// The files an `edit`, `write` or `apply_patch` call changes (those left in place).
fn changed_files(name: &str, input: &Value, cwd: &Path) -> Vec<PathBuf> {
    match name {
        "apply_patch" => match input.get("__writes").and_then(Value::as_array) {
            Some(writes) => writes
                .iter()
                .filter(|w| w["delete"] != Value::Bool(true))
                .filter_map(|w| w["path"].as_str())
                .map(|p| resolve(cwd, p))
                .collect(),
            None => crate::patch::plan_paths(str_arg(input, "patch").unwrap_or_default(), cwd),
        },
        _ => str_arg(input, "path")
            .map(|p| resolve(cwd, p))
            .into_iter()
            .collect(),
    }
}

/// Where the `browser` tool's browser comes from (`browser_path`, `browser_attach`).
pub type BrowserSettings = crate::browser::Settings;

/// Whether the model edits with `apply_patch` (GPT-5, Codex) rather than `edit`.
pub fn uses_patch(model: &str) -> bool {
    crate::providers::family::of(model) == crate::providers::family::Family::OpenAiReasoning
}

/// A tool's path argument as a full path (relative ones from `cwd`, `~/` expanded).
pub(crate) fn resolve_path(cwd: &Path, path: &str) -> PathBuf {
    resolve(cwd, path)
}

fn resolve(cwd: &Path, path: &str) -> PathBuf {
    let path = crate::config::expand_home(path);
    if path.is_absolute() {
        path
    } else {
        cwd.join(path)
    }
}

/// A path as shown to the user: relative to the working directory when inside it.
pub fn display_path(cwd: &Path, path: &Path) -> String {
    path.strip_prefix(cwd)
        .map(|p| p.display().to_string())
        .unwrap_or_else(|_| path.display().to_string())
}

/// The one-line title shown while a call runs.
pub fn title(name: &str, input: &Value) -> String {
    let arg = |key: &str| str_arg(input, key).unwrap_or_default().to_owned();
    match name {
        "bash" => format!("$ {}", arg("command")),
        "read" => format!("Read {}", arg("path")),
        "write" => format!("Write {}", arg("path")),
        "edit" => format!("Edit {}", arg("path")),
        "apply_patch" => {
            let files = crate::patch::paths(&arg("patch"));
            match files.as_slice() {
                [one] => format!("Patch {one}"),
                many => format!("Patch {} files", many.len()),
            }
        }
        "task" => format!(
            "Task: {} ({})",
            arg("description"),
            input["subagent_type"]
                .as_str()
                .filter(|s| !s.is_empty())
                .unwrap_or("general")
        ),
        "remember" => format!("Remember: {}", arg("text")),
        "search_notes" => format!("Search notes \"{}\"", arg("query")),
        "run_python" => format!("Python: {}", arg("plan")),
        "recall" => format!("Recall \"{}\"", arg("query")),
        "forget" => format!("Forget #{}", input["id"]),
        "skill_manage" => format!("Skill {}: {}", arg("action"), arg("name")),
        "search_sessions" => match str_arg(input, "session") {
            Some(id) => format!("Read session {id}"),
            None => format!("Search sessions \"{}\"", arg("query")),
        },
        "symbols" => format!("Symbols in {}", arg("path")),
        "find_symbol" => format!("Find symbol \"{}\"", arg("name")),
        "read_symbol" => format!("Read symbol {}", arg("name")),
        "git_status" => "git status".into(),
        "git_diff" => format!("git diff {}", arg("path")).trim_end().to_owned(),
        "git_log" => format!("git log {}", arg("path")).trim_end().to_owned(),
        "git_show" => format!("git show {}", arg("ref")).trim_end().to_owned(),
        "git_commit" | "hg_commit" => format!("Commit: {}", arg("message")),
        "hg_status" => "hg status".into(),
        "hg_diff" => format!("hg diff {}", arg("path")).trim_end().to_owned(),
        "hg_log" => format!("hg log {}", arg("path")).trim_end().to_owned(),
        "hg_show" => format!("hg show {}", arg("ref")).trim_end().to_owned(),
        "glob" => format!("Glob \"{}\"", arg("pattern")),
        "grep" => format!("Grep \"{}\"", arg("pattern")),
        "list" => format!(
            "List {}",
            input.get("path").and_then(Value::as_str).unwrap_or(".")
        ),
        "webfetch" => format!("WebFetch {}", arg("url")),
        "websearch" => format!("Search \"{}\"", arg("query")),
        "read_mcp_resource" => format!("Read {}:{}", arg("server"), arg("uri")),
        "mcp_search" => format!("Search MCP tools: {}", arg("query")),
        "todowrite" => "Todos".into(),
        "browser" => {
            let action = arg("action");
            match action.as_str() {
                "navigate" => format!("Browser: open {}", arg("url")),
                "click" | "type" | "select" => format!("Browser: {action} {}", arg("ref")),
                "evaluate" => "Browser: run JavaScript".into(),
                other => format!("Browser: {other}"),
            }
        }
        "schedule" => format!("Schedule ({}): {}", arg("when"), arg("prompt")),
        "desktop" => match arg("action").as_str() {
            "click" | "move" => format!(
                "Desktop: {} at {}, {}",
                arg("action"),
                input["x"],
                input["y"]
            ),
            "type" => format!("Desktop: type \"{}\"", arg("text")),
            "key" => format!("Desktop: press {}", arg("keys")),
            other => format!("Desktop: {other}"),
        },
        "kanban" => match arg("action").as_str() {
            "add" => format!("Kanban: add \"{}\"", arg("title")),
            "move" => format!("Kanban: move #{} to {}", input["card"], arg("column")),
            "comment" => format!("Kanban: comment on #{}", input["card"]),
            "update" => format!("Kanban: update #{}", input["card"]),
            "read" => format!("Kanban: read #{}", input["card"]),
            "list" => format!("Kanban: board {}", input["board"]),
            _ => "Kanban".into(),
        },
        "generate_image" => format!("Generate an image: {}", arg("prompt")),
        "generate_video" => format!("Generate a video: {}", arg("prompt")),
        "mixture" => format!(
            "Ask several models: {}",
            arg("question")
                .lines()
                .next()
                .unwrap_or("")
                .chars()
                .take(80)
                .collect::<String>()
        ),
        "execute" => {
            let lines = input["code"].as_str().map_or(0, |c| c.lines().count());
            format!(
                "Run a script ({lines} line{})",
                if lines == 1 { "" } else { "s" }
            )
        }
        "question" => {
            let n = input["questions"].as_array().map_or(0, Vec::len);
            if n == 1 {
                format!(
                    "Question: {}",
                    input["questions"][0]["question"]
                        .as_str()
                        .unwrap_or_default()
                )
            } else {
                format!("{n} questions")
            }
        }
        "skill" => format!("Skill \"{}\"", arg("name")),
        other => match other
            .strip_prefix("mcp__")
            .and_then(|rest| rest.split_once("__"))
        {
            // mcp__server__tool -> "server · tool {first argument}"
            Some((server, tool)) => {
                let first = input
                    .as_object()
                    .and_then(|o| o.values().find_map(Value::as_str))
                    .map(|v| format!(" {}", v.chars().take(60).collect::<String>()))
                    .unwrap_or_default();
                format!("{server} · {tool}{first}")
            }
            None => other.to_owned(),
        },
    }
}

pub async fn run(name: &str, input: &Value, ctx: &ToolContext, agent: Agent) -> ToolOutput {
    let title = title(name, input);
    if let Some(raw) = input.get("__invalid_json") {
        return ToolOutput::error(
            format!("INVALID_JSON: the tool input was not valid JSON: {raw}"),
            title,
        );
    }
    if crate::org::get().disables_tool(name) {
        return ToolOutput::error(
            crate::org::get().refusal(&format!("The {name} tool")),
            title,
        );
    }
    let allowed = specs(agent, ctx).iter().any(|s| s.name == name);
    if !allowed {
        return ToolOutput::error(
            format!(
                "Tool '{name}' is not available to the {} agent.",
                agent.name()
            ),
            title,
        );
    }
    let result = match name {
        "bash" | "write" | "edit" | "apply_patch" => {
            let tracker = ctx.checkpoint.clone();
            let _ = tokio::task::spawn_blocking(move || tracker.before_change()).await;
            // The files the call will change, as they are now (`None`: new), so the
            // formatter knows whether the project keeps them formatted.
            let before: Vec<(PathBuf, Option<String>)> = if name == "bash" {
                Vec::new()
            } else {
                changed_files(name, input, &ctx.cwd)
                    .into_iter()
                    .map(|p| {
                        let text = std::fs::read_to_string(&p).ok();
                        (p, text)
                    })
                    .collect()
            };
            let result = match name {
                "bash" => bash(input, ctx).await,
                "write" => write(input, ctx).await,
                "apply_patch" => crate::patch::tool(input, ctx).await,
                _ => edit(input, ctx).await,
            };
            // After an edit, the language server's errors for that file go to the model.
            match result {
                Ok(mut output) if name != "bash" && !output.is_error => {
                    let root = crate::context::project_root(&ctx.cwd);
                    for (path, text) in &before {
                        if path.is_file()
                            && let Some(note) = crate::format::after_change(
                                path,
                                text.as_deref(),
                                &root,
                                &ctx.format,
                                ctx.sandbox.as_ref(),
                            )
                            .await
                        {
                            output.content.push_str(&format!("\n\n{note}"));
                        }
                    }
                    if !ctx.lsp {
                        return output;
                    }
                    let hub = crate::lsp::Hub::for_project(&ctx.cwd, ctx.sandbox.clone());
                    for path in before.iter().map(|(p, _)| p).filter(|p| p.is_file()) {
                        if let Some(report) = hub.diagnostics_after_edit(path, ctx.lsp_wait).await {
                            output.content.push_str(&format!("\n\n{report}"));
                        }
                    }
                    Ok(output)
                }
                other => other,
            }
        }
        "bash_output" => {
            let id = str_arg(input, "shell_id").unwrap_or_default();
            crate::background::output(id, &ctx.session_id, str_arg(input, "filter")).map(|text| {
                ToolOutput {
                    is_error: false,
                    meta: ToolMeta {
                        kind: DisplayKind::Shell,
                        title: format!("Output of {id}"),
                        detail: Some(text.clone()),
                        link: None,
                    },
                    content: text,
                    images: Vec::new(),
                }
            })
        }
        "kill_shell" => {
            let id = str_arg(input, "shell_id").unwrap_or_default();
            crate::background::kill(id, &ctx.session_id).map(|text| {
                ToolOutput::ok(
                    text,
                    ToolMeta {
                        title: format!("Stop {id}"),
                        ..Default::default()
                    },
                )
            })
        }
        "read" => read(input, ctx).await,
        "glob" => glob(input, ctx).await,
        "grep" => grep(input, ctx).await,
        "list" => list(input, ctx).await,
        "read_mcp_resource" => read_mcp_resource(input, ctx, &title).await,
        "mcp_search" => {
            let found = search_mcp(
                &ctx.mcp.tools(),
                str_arg(input, "query").unwrap_or_default(),
            );
            let text = if found.is_empty() {
                "No MCP tools match; try other words, or a server name.".to_owned()
            } else {
                load_mcp(&ctx.session_id, found.iter().map(|t| t.exposed.clone()));
                let mut text = format!(
                    "Loaded {} tool(s); call them from your next step:\n",
                    found.len()
                );
                for tool in &found {
                    let description: String = tool
                        .description
                        .lines()
                        .next()
                        .unwrap_or("")
                        .chars()
                        .take(200)
                        .collect();
                    text.push_str(&format!("- {}: {description}\n", tool.exposed));
                }
                text
            };
            Ok(ToolOutput::ok(
                text,
                ToolMeta {
                    title: title.clone(),
                    ..Default::default()
                },
            ))
        }
        #[cfg(feature = "cloud")]
        "webfetch" => webfetch(input, ctx).await,
        #[cfg(feature = "cloud")]
        "websearch" => websearch(input, ctx).await,
        git if git.starts_with("git_") => crate::git::tool(git, input, ctx).await,
        hg if hg.starts_with("hg_") => crate::hg::tool(hg, input, ctx).await,
        "definition" | "references" | "hover" | "rename_symbol" => {
            if name == "rename_symbol" {
                let tracker = ctx.checkpoint.clone();
                let _ = tokio::task::spawn_blocking(move || tracker.before_change()).await;
            }
            crate::lsp::tool(name, input, &ctx.cwd, ctx.sandbox.clone())
                .await
                .map(|(content, title)| {
                    ToolOutput::ok(
                        content,
                        ToolMeta {
                            title,
                            ..Default::default()
                        },
                    )
                })
        }
        "recall" => {
            let mut output = memory_tool(name, input, ctx);
            // What the outside memory service has on it, after mage's own.
            if let (Ok(out), Some(service)) = (&mut output, ctx.config.memory_service.name()) {
                let query = str_arg(input, "query").unwrap_or_default();
                match crate::memory_service::search(&ctx.config.memory_service, query, 10).await {
                    Ok(found) if !found.is_empty() => {
                        out.content
                            .push_str(&format!("\n\nFrom {service}:\n{}", bullets(&found)));
                    }
                    Ok(_) => {}
                    Err(error) => out
                        .content
                        .push_str(&format!("\n\n({service} couldn't be searched: {error:#})")),
                }
            }
            output
        }
        "remember" | "forget" => memory_tool(name, input, ctx),
        "skill_manage" => {
            let (input, ctx2) = (input.clone(), ctx.clone());
            tokio::task::spawn_blocking(move || crate::skills::manage(&input, &ctx2))
                .await
                .map_err(anyhow::Error::from)
                .and_then(|r| r)
        }
        "search_sessions" => {
            let (input, ctx2) = (input.clone(), ctx.clone());
            tokio::task::spawn_blocking(move || crate::recall::tool(&input, &ctx2))
                .await
                .map_err(anyhow::Error::from)
                .and_then(|r| r)
        }
        "symbols" | "find_symbol" | "read_symbol" => {
            let (name, input, cwd) = (name.to_owned(), input.clone(), ctx.cwd.clone());
            tokio::task::spawn_blocking(move || crate::code_index::tool(&name, &input, &cwd))
                .await
                .map_err(anyhow::Error::from)
                .and_then(|r| r)
                .map(|(content, title)| {
                    ToolOutput::ok(
                        content,
                        ToolMeta {
                            title,
                            ..Default::default()
                        },
                    )
                })
        }
        "todowrite" => todowrite(input, ctx),
        "search_notes" => crate::notes::search(input, &ctx.config.notes, &ctx.cwd, &ctx.http)
            .await
            .map(|text| {
                ToolOutput::ok(
                    text,
                    ToolMeta {
                        title: title.clone(),
                        ..Default::default()
                    },
                )
            }),
        "run_python" => match (str_arg(input, "plan"), str_arg(input, "code")) {
            (Some(plan), Some(code)) if !plan.trim().is_empty() && !code.trim().is_empty() => {
                bash(
                    &json!({"command": crate::notes::python_command(code), "timeout": 30}),
                    ctx,
                )
                .await
            }
            _ => Err(anyhow::anyhow!(
                "run_python needs `plan` (the exact numbers and the formula in words) and `code`"
            )),
        },
        #[cfg(feature = "kanban")]
        // Boxed: autokan's futures are deep, and inline they push the turn's past the
        // compiler's limit.
        "kanban" => Box::pin(crate::kanban::tool(
            input,
            ctx.config.kanban_server.as_deref(),
        ))
        .await
        .map(|text| {
            ToolOutput::ok(
                text,
                ToolMeta {
                    title: title.clone(),
                    ..Default::default()
                },
            )
        }),
        #[cfg(feature = "cloud")]
        "generate_video" => {
            async {
                let prompt = str_arg(input, "prompt").unwrap_or_default();
                if prompt.trim().is_empty() {
                    anyhow::bail!("missing prompt");
                }
                let seconds = input["seconds"].as_u64().unwrap_or(5).clamp(2, 20) as u32;
                let size = str_arg(input, "size").unwrap_or("1280x720");
                let out = crate::config::data_dir()
                    .join("generated")
                    .join(&ctx.session_id);
                let (file, by) = crate::media::generate_video(
                    &ctx.config,
                    &ctx.http,
                    prompt,
                    seconds,
                    size,
                    &out,
                )
                .await?;
                // The model sees its first frame, when ffmpeg can take one.
                let frame_file = file.clone();
                let frame =
                    tokio::task::spawn_blocking(move || crate::media::first_frame(&frame_file))
                        .await
                        .ok()
                        .flatten()
                        .and_then(|png| crate::docs::image(&png).ok());
                let mut output = ToolOutput::ok(
                    format!(
                        "Made a video with {by}: {}\n{}",
                        file.display(),
                        if frame.is_some() {
                            "Its first frame is shown below."
                        } else {
                            "(No frame to show: ffmpeg isn't installed.)"
                        }
                    ),
                    ToolMeta {
                        kind: DisplayKind::Media,
                        title: title.clone(),
                        detail: Some(file.display().to_string()),
                        ..Default::default()
                    },
                );
                output.images = frame.map(|f| f.images).unwrap_or_default();
                Ok(output)
            }
            .await
        }
        #[cfg(feature = "cloud")]
        "generate_image" => {
            async {
                let prompt = str_arg(input, "prompt").unwrap_or_default();
                if prompt.trim().is_empty() {
                    anyhow::bail!("missing prompt");
                }
                let size = str_arg(input, "size").unwrap_or("1024x1024");
                let count = input["count"].as_u64().unwrap_or(1).clamp(1, 4) as u32;
                let out = crate::config::data_dir()
                    .join("generated")
                    .join(&ctx.session_id);
                let (files, by) =
                    crate::media::generate(&ctx.config, &ctx.http, prompt, size, count, &out)
                        .await?;
                let mut images = Vec::new();
                for file in &files {
                    if let Ok(doc) = std::fs::read(file)
                        .map_err(anyhow::Error::from)
                        .and_then(|b| crate::docs::image(&b))
                    {
                        images.extend(doc.images);
                    }
                }
                let listed: Vec<String> = files.iter().map(|f| f.display().to_string()).collect();
                let mut output = ToolOutput::ok(
                    format!(
                        "Made {} image(s) with {by} (shown below):\n{}",
                        files.len(),
                        listed.join("\n")
                    ),
                    ToolMeta {
                        kind: DisplayKind::Media,
                        title: title.clone(),
                        detail: Some(listed.join("\n")),
                        ..Default::default()
                    },
                );
                output.images = images;
                Ok(output)
            }
            .await
        }
        "schedule" => {
            let when = str_arg(input, "when").unwrap_or_default().to_owned();
            let prompt = str_arg(input, "prompt").unwrap_or_default().to_owned();
            let skip = input["skip_missed"].as_bool().unwrap_or(false);
            let root = crate::context::project_root(&ctx.cwd);
            tokio::task::spawn_blocking(move || {
                if prompt.trim().is_empty() {
                    anyhow::bail!("missing prompt");
                }
                crate::schedule::add(&when, &prompt, root, None, skip)
            })
            .await
            .map_err(anyhow::Error::from)
            .and_then(|r| r)
            .map(|job| {
                ToolOutput::ok(
                    format!(
                        "Scheduled {}. It runs while mage is open; the user is notified each time.",
                        crate::schedule::describe(&job)
                    ),
                    ToolMeta {
                        title: title.clone(),
                        ..Default::default()
                    },
                )
            })
        }
        "desktop" => {
            let (settings, input) = (ctx.config.desktop.clone(), input.clone());
            tokio::task::spawn_blocking(move || crate::desktop_control::tool(&settings, &input))
                .await
                .map_err(anyhow::Error::from)
                .and_then(|r| r)
                .map(|(text, images)| {
                    let mut output = ToolOutput::ok(
                        text,
                        ToolMeta {
                            title: title.clone(),
                            ..Default::default()
                        },
                    );
                    output.images = images;
                    output
                })
        }
        "browser" => crate::browser::run(input, &ctx.browser)
            .await
            .map(|(text, images)| {
                let mut output = ToolOutput::ok(
                    text,
                    ToolMeta {
                        title: title.clone(),
                        ..Default::default()
                    },
                );
                output.images = images;
                output
            }),
        "skill" => skill(input, ctx).await,
        mcp if mcp.starts_with("mcp__") => {
            // MCP servers can change files too.
            let tracker = ctx.checkpoint.clone();
            let _ = tokio::task::spawn_blocking(move || tracker.before_change()).await;
            run_mcp(mcp, input, ctx, &title).await
        }
        other => Err(anyhow::anyhow!("unknown tool '{other}'")),
    };
    result.unwrap_or_else(|error| ToolOutput::error(format!("Error: {error:#}"), title))
}

pub(crate) fn truncate_middle(text: &str, max: usize) -> String {
    if text.len() <= max {
        return text.to_owned();
    }
    let head_end = floor_char(text, max / 2);
    let tail_start = floor_char(text, text.len() - max / 2);
    format!(
        "{}\n\n... [{} characters truncated] ...\n\n{}",
        &text[..head_end],
        tail_start - head_end,
        &text[tail_start..]
    )
}

pub(crate) fn floor_char(text: &str, mut index: usize) -> usize {
    while index > 0 && !text.is_char_boundary(index) {
        index -= 1;
    }
    index
}

/// Kills a shell command's whole process group when dropped (interrupted or timed out).
/// A shell command's process group: killed if the command is interrupted or times out
/// (field 0, cleared when it finishes), and recorded while it runs (field 1) so a mage
/// that is killed outright leaves nothing behind after its next start.
struct KillGroup(Option<u32>, Option<u32>);

impl KillGroup {
    fn new(pid: Option<u32>) -> KillGroup {
        if let Some(pid) = pid {
            crate::recovery::track_group(pid);
        }
        KillGroup(pid, pid)
    }
}

impl Drop for KillGroup {
    fn drop(&mut self) {
        if let Some(pid) = self.0 {
            crate::procs::stop_tree(pid, false);
        }
        if let Some(pid) = self.1 {
            crate::recovery::untrack_group(pid);
        }
    }
}

/// Marks a bash result whose command the sandbox stopped (the agent ends the turn).
pub const SANDBOX_BLOCKED: &str = "Blocked by the sandbox:";

/// The path a failed sandboxed command was refused, when it's one the sandbox guards:
/// in the home folder, outside the project. Read-only places (`/nix/store`, `/usr`) and
/// other users' files fail without a sandbox too, so they don't count.
fn sandbox_blocked(output: &str, root: &Path, home: Option<&Path>) -> Option<String> {
    static PATH: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(r#"'(/[^']+)'|"(/[^"]+)"|`(/[^`]+)`|(/[\w.@+~-]+(?:/[\w.@+~-]+)*)"#)
            .unwrap()
    });
    let home = home?;
    for line in output.lines() {
        let lower = line.to_lowercase();
        if !(lower.contains("permission denied")
            || lower.contains("read-only file system")
            || lower.contains("operation not permitted"))
        {
            continue;
        }
        for caps in PATH.captures_iter(line) {
            let Some(found) = (1..=4).find_map(|i| caps.get(i)) else {
                continue;
            };
            let path = Path::new(found.as_str());
            if path.starts_with(home) && !path.starts_with(root) {
                return Some(found.as_str().to_owned());
            }
        }
    }
    None
}

/// `command` without a final `&` (one that backgrounds, not `&&`), when it has one.
fn strip_trailing_ampersand(command: &str) -> Option<&str> {
    let trimmed = command.trim_end();
    let stripped = trimmed.strip_suffix('&')?;
    if stripped.ends_with('&') || stripped.ends_with('>') || stripped.ends_with('|') {
        return None;
    }
    let stripped = stripped.trim_end();
    (!stripped.is_empty()).then_some(stripped)
}

/// Why a command with `pkill -f <pattern>` ended by a signal: `-f` matches whole command
/// lines, the shell running the command has the pattern in its own, so pkill kills it.
fn self_kill_note(command: &str) -> Option<String> {
    let after = command.split("pkill").nth(1)?;
    let args = after.split(['|', ';', '&', '\n']).next()?;
    let mut full = false;
    let mut pattern = None;
    for word in args.split_whitespace() {
        if let Some(flags) = word.strip_prefix('-') {
            full |= !flags.starts_with('-') && flags.contains('f') || flags == "-full";
        } else if pattern.is_none() {
            pattern = Some(word.trim_matches(['"', '\'']));
        }
    }
    let pattern = pattern.filter(|p| !p.is_empty())?;
    full.then(|| {
        format!(
            "`pkill -f {pattern}` matched this command's own shell (its text contains \
             \"{pattern}\") and killed it: that's the signal, not a failure to kill. Use \
             `pkill -x <name>` for an exact process name, or `kill <pid>` with the pid from \
             `ps`; a background shell stops with kill_shell."
        )
    })
}

/// The short line shown in the window for a command moved to the background.
fn shown_detail(id: &str, timeout: u64) -> String {
    format!("Still running after {timeout}s; moved to the background as {id}.")
}

/// PATH for shell commands: the user's, plus the built-in `rg` when ripgrep isn't installed.
fn shell_path() -> std::ffi::OsString {
    let path = std::env::var_os("PATH").unwrap_or_default();
    match crate::rg::shim_dir() {
        Some(dir) => {
            let mut dirs = vec![dir];
            dirs.extend(std::env::split_paths(&path));
            std::env::join_paths(dirs).unwrap_or(path)
        }
        None => path,
    }
}

async fn bash(input: &Value, ctx: &ToolContext) -> anyhow::Result<ToolOutput> {
    let command = str_arg(input, "command").ok_or_else(|| anyhow::anyhow!("missing command"))?;
    // `./server &` in a plain call: the shell exits at once but the server holds its
    // output open, so the call would wait out its timeout. Run it as a background shell.
    let (command, ampersand) = match strip_trailing_ampersand(command) {
        Some(stripped) => (stripped, true),
        None => (command, false),
    };
    let workdir = str_arg(input, "workdir")
        .map(|d| resolve(&ctx.cwd, d))
        .unwrap_or_else(|| ctx.cwd.clone());
    let timeout = input
        .get("timeout")
        .and_then(Value::as_u64)
        .unwrap_or(120)
        .clamp(1, 600);

    // In the sandbox, bash runs under bwrap: the project writable, the rest read-only.
    let root = crate::context::project_root(&ctx.cwd);
    // `[shell]` can send commands to a container or another machine instead.
    let remote = ctx.config.shell.argv(command, &workdir, &root)?;
    let remote_none = remote.is_none();
    let sandbox = ctx.sandbox_now();
    let argv: Vec<String> = match &sandbox {
        _ if remote.is_some() => remote.unwrap_or_default(),
        Some(sandbox) if sandbox.active() => crate::policy::sandboxed(command, sandbox, &root)
            .ok_or_else(|| anyhow::anyhow!("the sandbox (bwrap) could not be started"))?,
        Some(sandbox) if sandbox.forced => {
            anyhow::bail!("this build requires the sandbox, and bubblewrap (bwrap) isn't installed")
        }
        _ => crate::procs::shell_argv(command),
    };
    if ampersand {
        let id = crate::background::start(&argv, command, &workdir, &ctx.session_id, shell_path())?;
        // A moment for it to start, so the model sees "listening on…" or the error.
        tokio::time::sleep(Duration::from_millis(1500)).await;
        let early = crate::background::output(&id, &ctx.session_id, None).unwrap_or_default();
        return Ok(ToolOutput::ok(
            format!(
                "The command ended with `&`, so it was started as background shell {id} \
                 (the same as `run_in_background: true`). It is running: don't start it again.\n\n\
                 Its first output:\n{}\n\nRead more with bash_output (shell_id \"{id}\"); stop it \
                 with kill_shell.",
                if early.trim().is_empty() {
                    "(nothing yet)"
                } else {
                    early.trim()
                }
            ),
            ToolMeta {
                kind: DisplayKind::Shell,
                title: format!("$ {command} (background {id})"),
                ..Default::default()
            },
        ));
    }
    if input.get("run_in_background").and_then(Value::as_bool) == Some(true) {
        let id = crate::background::start(&argv, command, &workdir, &ctx.session_id, shell_path())?;
        return Ok(ToolOutput::ok(
            format!(
                "Started {id} in the background. Read its output with bash_output (shell_id \"{id}\"); stop it with kill_shell."
            ),
            ToolMeta {
                title: format!("$ {command} (background {id})"),
                ..Default::default()
            },
        ));
    }
    let mut cmd = tokio::process::Command::new(&argv[0]);
    cmd.args(&argv[1..])
        .current_dir(&workdir)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .env("MAGE", "1")
        .env("PATH", shell_path())
        .env("GIT_PAGER", "cat")
        .env("PAGER", "cat")
        .kill_on_drop(true);
    // Its own process group, so an interrupted command's children stop too.
    crate::procs::own_group(&mut cmd);
    let mut child = cmd.spawn()?;
    let mut group = KillGroup::new(child.id());
    // Output is pumped into memory by tasks of its own, so a command still running at
    // the timeout can be handed, output and all, to the background shells.
    use crate::background::{SharedSink, Sink, drain, pump};
    let out_sink: SharedSink = Arc::new(Mutex::new(Sink::Memory(Vec::new())));
    let err_sink: SharedSink = Arc::new(Mutex::new(Sink::Memory(Vec::new())));
    let out_task = tokio::spawn(pump(child.stdout.take().expect("piped"), out_sink.clone()));
    let err_task = tokio::spawn(pump(child.stderr.take().expect("piped"), err_sink.clone()));
    let finished = async {
        let status = child.wait().await?;
        // The pipes close when the command (and anything holding them) exits.
        let _ = out_task.await;
        let _ = err_task.await;
        anyhow::Ok(status)
    };
    let waited = tokio::time::timeout(Duration::from_secs(timeout), finished).await;
    let (text, code) = match waited {
        Ok(result) => {
            let status = result?;
            let (out, err) = (drain(&out_sink), drain(&err_sink));
            // Finished: leave anything it started in the background alone.
            group.0 = None;
            let mut text = String::from_utf8_lossy(&out).into_owned();
            let err = String::from_utf8_lossy(&err);
            if !err.trim().is_empty() {
                if !text.is_empty() && !text.ends_with('\n') {
                    text.push('\n');
                }
                text.push_str(&err);
            }
            (text, status.code())
        }
        Err(_) => {
            // Still running: a server, a watcher or a long build. Keep it going in
            // the background instead of killing it.
            group.0 = None;
            group.1 = None;
            let (id, so_far) =
                crate::background::adopt(child, &[&out_sink, &err_sink], command, &ctx.session_id)?;
            let so_far = truncate_middle(so_far.trim_end(), MAX_OUTPUT);
            let shown = if so_far.trim().is_empty() {
                "(no output yet)".to_owned()
            } else {
                so_far
            };
            return Ok(ToolOutput::ok(
                format!(
                    "Still running after {timeout}s, so it was moved to the background as \
                         {id} instead of being stopped. It is running now: do not start it \
                         again, and don't kill it unless the user asks. A server keeps running \
                         like this; that is normal.\n\nOutput so far:\n{shown}\n\n\
                         Read new output with bash_output (shell_id \"{id}\"); stop it with \
                         kill_shell. Next time, start servers and watchers with \
                         `run_in_background: true`."
                ),
                ToolMeta {
                    kind: DisplayKind::Shell,
                    title: format!("$ {command} (still running: background {id})"),
                    detail: Some(shown_detail(&id, timeout)),
                    ..Default::default()
                },
            ));
        }
    };
    // Long build and test logs: errors, warnings and the summary, with the rest saved.
    let text = match ctx.trim_output.then(|| crate::noise::trim(&text)).flatten() {
        Some(trimmed) => trimmed,
        None => text,
    };
    let text = truncate_middle(text.trim_end(), MAX_OUTPUT);
    let mut content = text.clone();
    if code != Some(0) {
        content.push_str(&format!(
            "\n\n(exit code {})",
            code.map_or("signal".to_owned(), |c| c.to_string())
        ));
    }
    if code.is_none()
        && let Some(note) = self_kill_note(command)
    {
        content.push_str(&format!("\n\n[mage] {note}"));
    }
    // A write the sandbox refused: the model can't fix it from here, and left alone it
    // tries workaround after workaround. The turn stops and the user is asked to run it.
    let sandboxed = remote_none && sandbox.as_ref().is_some_and(|s| s.active());
    // Not only failed commands: `rustup default stable || echo failed` exits 0.
    if sandboxed && let Some(path) = sandbox_blocked(&text, &root, dirs::home_dir().as_deref()) {
        content.push_str(&format!(
            "\n\n[mage] {SANDBOX_BLOCKED} this command tried to change {path}, outside the \
             project, and the sandbox only lets commands write inside it. It is not a real \
             permission problem, and there is no workaround from inside: don't try again. Your \
             tools are off for your next reply, which ends the turn. In it, tell the user \
             briefly: what you were trying to achieve and why it needs {path}; then the exact \
             command or commands they should run themselves, in a ```bash code block. Give the \
             proper way to do it (the tool's own command, e.g. `rustup default stable`), not a \
             hand-edited file or the command that just failed. Say they can run it in a \
             terminal or in this prompt with `!` in front (those commands aren't sandboxed), \
             and to say \"continue\" afterwards."
        ));
    }
    Ok(ToolOutput {
        is_error: false,
        meta: ToolMeta {
            kind: DisplayKind::Shell,
            title: format!("$ {command}"),
            detail: Some(content.clone()),
            link: None,
        },
        content,
        images: Vec::new(),
    })
}

async fn read(input: &Value, ctx: &ToolContext) -> anyhow::Result<ToolOutput> {
    let raw = str_arg(input, "path").ok_or_else(|| anyhow::anyhow!("missing path"))?;
    let path = resolve(&ctx.cwd, raw);
    let shown = display_path(&ctx.cwd, &path);
    if path.is_dir() {
        return list(&json!({"path": raw}), ctx).await;
    }
    let bytes = tokio::fs::read(&path).await?;
    // Images, PDFs, notebooks and Office files.
    if crate::docs::handles(&path) {
        let (path2, pages) = (path.clone(), str_arg(input, "pages").map(str::to_owned));
        let document = tokio::task::spawn_blocking(move || {
            crate::docs::read(&path2, &bytes, pages.as_deref())
        })
        .await??;
        let mut output = ToolOutput::ok(
            format!("{shown}: {}", document.text),
            ToolMeta {
                title: format!("Read {shown}"),
                ..Default::default()
            },
        );
        output.images = document.images;
        return Ok(output);
    }
    if bytes.iter().take(8_192).any(|b| *b == 0) {
        return Ok(ToolOutput::ok(
            format!("{shown} is a binary file ({} bytes).", bytes.len()),
            ToolMeta {
                title: format!("Read {shown}"),
                ..Default::default()
            },
        ));
    }
    let text = String::from_utf8_lossy(&bytes);
    let offset = input
        .get("offset")
        .and_then(Value::as_u64)
        .unwrap_or(1)
        .max(1) as usize;
    let limit = input
        .get("limit")
        .and_then(Value::as_u64)
        .unwrap_or(2_000)
        .max(1) as usize;
    let total = text.lines().count();
    let mut out = String::new();
    let mut last = offset;
    for (number, line) in text.lines().enumerate().skip(offset - 1).take(limit) {
        let line = if line.len() > MAX_LINE {
            format!("{}… [line truncated]", &line[..floor_char(line, MAX_LINE)])
        } else {
            line.to_owned()
        };
        out.push_str(&format!("{:>6}\t{line}\n", number + 1));
        last = number + 1;
    }
    if total == 0 {
        out.push_str("(empty file)\n");
    } else if last < total {
        out.push_str(&format!(
            "\n(File has {total} lines; showing {offset}-{last}. Use offset to read more.)\n"
        ));
    }
    let mut content = truncate_middle(&out, 120_000);
    content.push_str(&nested_instructions(&path, ctx));
    Ok(ToolOutput::ok(
        content,
        ToolMeta {
            title: format!("Read {shown}:{offset}-{last}"),
            ..Default::default()
        },
    ))
}

pub(crate) fn unified_diff(path: &str, old: &str, new: &str) -> String {
    similar::TextDiff::from_lines(old, new)
        .unified_diff()
        .context_radius(3)
        .header(&format!("a/{path}"), &format!("b/{path}"))
        .to_string()
}

async fn write(input: &Value, ctx: &ToolContext) -> anyhow::Result<ToolOutput> {
    let raw = str_arg(input, "path").ok_or_else(|| anyhow::anyhow!("missing path"))?;
    let content = str_arg(input, "content").ok_or_else(|| anyhow::anyhow!("missing content"))?;
    let path = resolve(&ctx.cwd, raw);
    let shown = display_path(&ctx.cwd, &path);
    let existed = path.exists();
    if let Some(parent) = path.parent() {
        tokio::fs::create_dir_all(parent).await?;
    }
    tokio::fs::write(&path, content).await?;
    let lines = content.lines().count();
    let mut message = format!(
        "{} {shown} ({lines} lines).",
        if existed { "Overwrote" } else { "Created" }
    );
    // A change the user only partly accepted (review mode).
    if let Some(note) = str_arg(input, "__review_note") {
        message = format!("{note}\n\n{message}");
    }
    Ok(ToolOutput::ok(
        message,
        ToolMeta {
            kind: DisplayKind::Write,
            title: format!("Wrote {shown}"),
            detail: Some(truncate_middle(content, 8_000)),
            link: None,
        },
    ))
}

async fn edit(input: &Value, ctx: &ToolContext) -> anyhow::Result<ToolOutput> {
    let raw = str_arg(input, "path").ok_or_else(|| anyhow::anyhow!("missing path"))?;
    let old = str_arg(input, "old_string").ok_or_else(|| anyhow::anyhow!("missing old_string"))?;
    let new = str_arg(input, "new_string").ok_or_else(|| anyhow::anyhow!("missing new_string"))?;
    let replace_all = input
        .get("replace_all")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let path = resolve(&ctx.cwd, raw);
    let shown = display_path(&ctx.cwd, &path);
    let title = format!("Edit {shown}");

    if old.is_empty() {
        // An empty old_string creates the file.
        if path.exists() {
            return Ok(ToolOutput::error(
                "old_string is empty but the file exists; give the text to replace.",
                title,
            ));
        }
        return write(&json!({"path": raw, "content": new}), ctx).await;
    }
    if old == new {
        return Ok(ToolOutput::error(
            "old_string and new_string are identical.",
            title,
        ));
    }
    let before = tokio::fs::read_to_string(&path).await?;
    // Exactly, else allowing for changed quotes, dashes, indentation or spacing.
    let (after, count, how) = match crate::fuzzy::replace(&before, old, new, replace_all) {
        Ok(found) => found,
        Err(error) if error.to_string().contains("occurs") => {
            return Ok(ToolOutput::error(format!("In {shown}: {error}."), title));
        }
        Err(_) => {
            let hint = crate::fuzzy::closest_line(&before, old)
                .map(|(line, text)| format!(" The closest line is {shown}:{line}: {text}"))
                .unwrap_or_default();
            return Ok(ToolOutput::error(
                format!(
                    "old_string was not found in {shown}.{hint} Read the file and copy the text exactly."
                ),
                title,
            ));
        }
    };
    tokio::fs::write(&path, &after).await?;
    let diff = unified_diff(&shown, &before, &after);
    let loosely = match how {
        crate::fuzzy::Matched::Exactly => "",
        crate::fuzzy::Matched::IgnoringPunctuation => " (matched with plain quotes and dashes)",
        crate::fuzzy::Matched::IgnoringIndentation => " (matched ignoring indentation)",
        crate::fuzzy::Matched::IgnoringSpacing => " (matched ignoring spacing)",
    };
    Ok(ToolOutput::ok(
        format!(
            "Edited {shown} ({count} replacement{}){loosely}.",
            if count != 1 { "s" } else { "" }
        ),
        ToolMeta {
            kind: DisplayKind::Diff,
            title,
            detail: Some(truncate_middle(&diff, 12_000)),
            link: None,
        },
    ))
}

fn walker(root: &Path) -> ignore::Walk {
    ignore::WalkBuilder::new(root)
        .hidden(false)
        .filter_entry(|e| e.file_name() != ".git")
        .build()
}

async fn glob(input: &Value, ctx: &ToolContext) -> anyhow::Result<ToolOutput> {
    let pattern = str_arg(input, "pattern")
        .ok_or_else(|| anyhow::anyhow!("missing pattern"))?
        .to_owned();
    let root = str_arg(input, "path")
        .map(|p| resolve(&ctx.cwd, p))
        .unwrap_or_else(|| ctx.cwd.clone());
    let cwd = ctx.cwd.clone();
    let shown_root = display_path(&cwd, &root);
    let title_pattern = pattern.clone();
    let matches = tokio::task::spawn_blocking(move || -> anyhow::Result<Vec<String>> {
        let matcher = globset::GlobBuilder::new(&pattern)
            .literal_separator(false)
            .build()?
            .compile_matcher();
        let mut found: Vec<(std::time::SystemTime, PathBuf)> = Vec::new();
        for entry in walker(&root).flatten() {
            if !entry.file_type().is_some_and(|t| t.is_file()) {
                continue;
            }
            let relative = entry.path().strip_prefix(&root).unwrap_or(entry.path());
            if matcher.is_match(relative) || matcher.is_match(entry.file_name()) {
                let modified = entry
                    .metadata()
                    .ok()
                    .and_then(|m| m.modified().ok())
                    .unwrap_or(std::time::UNIX_EPOCH);
                found.push((modified, entry.path().to_owned()));
            }
        }
        found.sort_by_key(|f| std::cmp::Reverse(f.0));
        Ok(found
            .into_iter()
            .map(|(_, p)| display_path(&cwd, &p))
            .collect())
    })
    .await??;
    let count = matches.len();
    let mut content = matches
        .iter()
        .take(200)
        .cloned()
        .collect::<Vec<_>>()
        .join("\n");
    if count == 0 {
        content = "No files found.".into();
    } else if count > 200 {
        content.push_str(&format!("\n\n({count} matches; showing the 200 newest)"));
    }
    Ok(ToolOutput::ok(
        content,
        ToolMeta {
            title: format!(
                "Glob \"{title_pattern}\" in {} ({count} matches)",
                if shown_root.is_empty() {
                    "."
                } else {
                    &shown_root
                }
            ),
            ..Default::default()
        },
    ))
}

async fn grep(input: &Value, ctx: &ToolContext) -> anyhow::Result<ToolOutput> {
    let pattern = str_arg(input, "pattern")
        .ok_or_else(|| anyhow::anyhow!("missing pattern"))?
        .to_owned();
    let root = str_arg(input, "path")
        .map(|p| resolve(&ctx.cwd, p))
        .unwrap_or_else(|| ctx.cwd.clone());
    let include = str_arg(input, "include").map(str::to_owned);
    let insensitive = input
        .get("case_insensitive")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let cwd = ctx.cwd.clone();
    let shown_root = display_path(&cwd, &root);
    let title_pattern = pattern.clone();
    let (lines, count) =
        tokio::task::spawn_blocking(move || -> anyhow::Result<(Vec<String>, usize)> {
            use grep::searcher::{BinaryDetection, SearcherBuilder, sinks::Lossy};
            let matcher = grep::regex::RegexMatcherBuilder::new()
                .case_insensitive(insensitive)
                .line_terminator(Some(b'\n'))
                .build(&pattern)?;
            let mut searcher = SearcherBuilder::new()
                .line_number(true)
                .binary_detection(BinaryDetection::quit(0))
                .build();
            let include = include
                .map(|g| globset::Glob::new(&g).map(|g| g.compile_matcher()))
                .transpose()?;
            let mut lines = Vec::new();
            let mut count = 0;
            for entry in walker(&root).flatten() {
                if !entry.file_type().is_some_and(|t| t.is_file()) {
                    continue;
                }
                if let Some(include) = &include
                    && !include.is_match(entry.file_name())
                    && !include.is_match(entry.path())
                {
                    continue;
                }
                let shown = display_path(&cwd, entry.path());
                // Unreadable files are skipped, like ripgrep does with a warning.
                let _ = searcher.search_path(
                    &matcher,
                    entry.path(),
                    Lossy(|number, line| {
                        count += 1;
                        if lines.len() < 250 {
                            let line = line.trim();
                            let line = &line[..floor_char(line, 300)];
                            lines.push(format!("{shown}:{number}: {line}"));
                        }
                        Ok(true)
                    }),
                );
            }
            Ok((lines, count))
        })
        .await??;
    let mut content = lines.join("\n");
    if count == 0 {
        content = "No matches found.".into();
    } else if count > lines.len() {
        content.push_str(&format!("\n\n({count} matches; showing {})", lines.len()));
    }
    Ok(ToolOutput::ok(
        content,
        ToolMeta {
            title: format!(
                "Grep \"{title_pattern}\" in {} ({count} matches)",
                if shown_root.is_empty() {
                    "."
                } else {
                    &shown_root
                }
            ),
            ..Default::default()
        },
    ))
}

async fn list(input: &Value, ctx: &ToolContext) -> anyhow::Result<ToolOutput> {
    let root = str_arg(input, "path")
        .map(|p| resolve(&ctx.cwd, p))
        .unwrap_or_else(|| ctx.cwd.clone());
    let shown = display_path(&ctx.cwd, &root);
    let shown = if shown.is_empty() {
        ".".to_owned()
    } else {
        shown
    };
    let walk_root = root.clone();
    let entries = tokio::task::spawn_blocking(move || {
        let mut entries: Vec<String> = ignore::WalkBuilder::new(&walk_root)
            .hidden(false)
            .max_depth(Some(2))
            .filter_entry(|e| e.file_name() != ".git")
            .build()
            .flatten()
            .filter(|e| e.depth() > 0)
            .map(|e| {
                let relative = e.path().strip_prefix(&walk_root).unwrap_or(e.path());
                let mut s = relative.display().to_string();
                if e.file_type().is_some_and(|t| t.is_dir()) {
                    s.push('/');
                }
                s
            })
            .collect();
        entries.sort();
        entries
    })
    .await?;
    let count = entries.len();
    let mut content = entries.into_iter().take(500).collect::<Vec<_>>().join("\n");
    if count > 500 {
        content.push_str(&format!("\n\n({count} entries; showing 500)"));
    }
    if count == 0 {
        content = "(empty directory)".into();
    }
    Ok(ToolOutput::ok(
        format!("{}/\n{content}", root.display()),
        ToolMeta {
            title: format!("List {shown} ({count} entries)"),
            ..Default::default()
        },
    ))
}

#[cfg(feature = "cloud")]
async fn websearch(input: &Value, ctx: &ToolContext) -> anyhow::Result<ToolOutput> {
    let query = str_arg(input, "query").ok_or_else(|| anyhow::anyhow!("missing query"))?;
    let max = input
        .get("max_results")
        .and_then(Value::as_u64)
        .unwrap_or(8)
        .clamp(1, 20) as usize;
    let (hits, backend) = crate::websearch::search(&ctx.web, query, max, &ctx.http).await?;
    Ok(ToolOutput::ok(
        crate::websearch::format(query, &hits, backend),
        ToolMeta {
            title: format!("Search \"{query}\" ({} results, {backend})", hits.len()),
            ..Default::default()
        },
    ))
}

#[cfg(feature = "cloud")]
async fn webfetch(input: &Value, ctx: &ToolContext) -> anyhow::Result<ToolOutput> {
    let url = str_arg(input, "url").ok_or_else(|| anyhow::anyhow!("missing url"))?;
    let response = ctx
        .http
        .get(url)
        .header("user-agent", "mage/0.1 (+https://github.com)")
        .timeout(Duration::from_secs(30))
        .send()
        .await?;
    let status = response.status();
    let is_html = response
        .headers()
        .get("content-type")
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.contains("html"));
    let body = response.text().await?;
    let text = if is_html { html_to_text(&body) } else { body };
    let content = truncate_middle(&text, 60_000);
    Ok(ToolOutput {
        is_error: !status.is_success(),
        content: if status.is_success() {
            content
        } else {
            format!("HTTP {status}\n{content}")
        },
        meta: ToolMeta {
            title: format!("WebFetch {url}"),
            ..Default::default()
        },
        images: Vec::new(),
    })
}

#[cfg(feature = "cloud")]
/// Rough HTML to text: drops scripts, styles and tags, keeps line structure.
fn html_to_text(html: &str) -> String {
    let strip_blocks =
        regex::Regex::new(r"(?is)<script\b.*?</script>|<style\b.*?</style>|<noscript\b.*?</noscript>|<svg\b.*?</svg>|<head\b.*?</head>")
            .unwrap();
    let breaks = regex::Regex::new(r"(?i)<(br|/p|/div|/li|/h[1-6]|/tr|/pre)[^>]*>").unwrap();
    let tags = regex::Regex::new(r"(?s)<[^>]+>").unwrap();
    let blank = regex::Regex::new(r"\n\s*\n\s*\n+").unwrap();
    let text = strip_blocks.replace_all(html, "");
    let text = breaks.replace_all(&text, "\n");
    let text = tags.replace_all(&text, "");
    let text = text
        .replace("&nbsp;", " ")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&amp;", "&");
    let text: String = text.lines().map(str::trim).collect::<Vec<_>>().join("\n");
    blank.replace_all(&text, "\n\n").trim().to_owned()
}

fn todowrite(input: &Value, ctx: &ToolContext) -> anyhow::Result<ToolOutput> {
    let todos: Vec<Todo> = serde_json::from_value(
        input
            .get("todos")
            .cloned()
            .ok_or_else(|| anyhow::anyhow!("missing todos"))?,
    )?;
    let rendered = render_todos(&todos);
    let remaining = todos
        .iter()
        .filter(|t| t.status == "pending" || t.status == "in_progress")
        .count();
    *ctx.todos.lock().unwrap() = todos;
    Ok(ToolOutput::ok(
        format!("Todo list updated ({remaining} remaining).\n{rendered}"),
        ToolMeta {
            kind: DisplayKind::Todos,
            title: "Todos".into(),
            detail: Some(rendered),
            link: None,
        },
    ))
}

pub fn render_todos(todos: &[Todo]) -> String {
    todos
        .iter()
        .map(|t| {
            let mark = match t.status.as_str() {
                "completed" => "[✓]",
                "in_progress" => "[•]",
                "cancelled" => "[✗]",
                _ => "[ ]",
            };
            format!("{mark} {}", t.content)
        })
        .collect::<Vec<_>>()
        .join("\n")
}

async fn skill(input: &Value, ctx: &ToolContext) -> anyhow::Result<ToolOutput> {
    let name = str_arg(input, "name").ok_or_else(|| anyhow::anyhow!("missing name"))?;
    // One written during this session isn't in the list yet.
    let fresh;
    let skill = match crate::skills::find(&ctx.skills, name) {
        Some(skill) => skill,
        None => {
            fresh = crate::skills::find_writable(&ctx.cwd, name).ok_or_else(|| {
                let names: Vec<&str> = ctx.skills.iter().map(|s| s.name.as_str()).collect();
                anyhow::anyhow!("no skill named '{name}'. Available: {}", names.join(", "))
            })?;
            &fresh
        }
    };
    crate::learn::skill_used(&skill.path, &skill.name);
    Ok(ToolOutput::ok(
        skill.load()?,
        ToolMeta {
            title: format!("Skill \"{name}\""),
            ..Default::default()
        },
    ))
}

/// AGENTS.md files between a read file and the working directory that the model
/// hasn't seen yet (deeper directories have their own rules), appended once each.
fn nested_instructions(file: &Path, ctx: &ToolContext) -> String {
    let mut out = String::new();
    let Some(dir) = file.parent() else {
        return out;
    };
    if !dir.starts_with(&ctx.cwd) {
        return out;
    }
    let mut loaded = ctx.loaded.lock().unwrap();
    let mut found = Vec::new();
    for ancestor in dir.ancestors() {
        if ancestor == ctx.cwd {
            break;
        }
        let agents = ancestor.join("AGENTS.md");
        let candidate = if agents.is_file() {
            agents
        } else {
            ancestor.join("CLAUDE.md")
        };
        if candidate.is_file() && candidate != file && !loaded.contains(&candidate) {
            found.push(candidate);
        }
    }
    for path in found.into_iter().rev() {
        if let Ok(text) = std::fs::read_to_string(&path) {
            out.push_str(&format!(
                "\n<system-reminder>\nInstructions from: {}\n{}\n</system-reminder>\n",
                path.display(),
                text.trim()
            ));
        }
        loaded.insert(path);
    }
    out
}

async fn read_mcp_resource(
    input: &Value,
    ctx: &ToolContext,
    title: &str,
) -> anyhow::Result<ToolOutput> {
    let server = str_arg(input, "server").ok_or_else(|| anyhow::anyhow!("missing server"))?;
    let uri = str_arg(input, "uri").ok_or_else(|| anyhow::anyhow!("missing uri"))?;
    let text = ctx.mcp.read_resource(server, uri).await?;
    Ok(ToolOutput::ok(
        if text.is_empty() {
            "(empty resource)".to_owned()
        } else {
            truncate_middle(&text, MAX_OUTPUT)
        },
        ToolMeta {
            title: title.to_owned(),
            ..Default::default()
        },
    ))
}

async fn run_mcp(
    name: &str,
    input: &Value,
    ctx: &ToolContext,
    title: &str,
) -> anyhow::Result<ToolOutput> {
    let (text, is_error) = ctx.mcp.call(name, input.clone()).await?;
    let text = truncate_middle(&text, MAX_OUTPUT);
    Ok(ToolOutput {
        is_error,
        content: if text.is_empty() {
            "(no output)".into()
        } else {
            text.clone()
        },
        meta: ToolMeta {
            title: title.to_owned(),
            detail: is_error.then_some(text),
            ..Default::default()
        },
        images: Vec::new(),
    })
}

/// `- ` before each line.
fn bullets(lines: &[String]) -> String {
    lines
        .iter()
        .map(|l| format!("- {l}"))
        .collect::<Vec<_>>()
        .join("\n")
}

fn memory_tool(name: &str, input: &Value, ctx: &ToolContext) -> anyhow::Result<ToolOutput> {
    let memories = crate::memory::get();
    let project = crate::memory::project_key(&ctx.cwd);
    match name {
        "remember" => {
            let text = str_arg(input, "text").ok_or_else(|| anyhow::anyhow!("missing text"))?;
            if crate::policy::looks_secret(text) {
                anyhow::bail!(
                    "that looks like a secret; memories aren't the place for credentials"
                );
            }
            // Memories reach every later session: no text that steers or deceives it.
            if let Some(why) = crate::guard::threat(text) {
                anyhow::bail!("refused: {why}");
            }
            let kind = str_arg(input, "kind").unwrap_or("project");
            let global = input
                .get("global")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            if let Some(id) = input.get("id").and_then(Value::as_i64) {
                memories.revise(&project, id, text, true)?;
                crate::learn::wrote_memory(&ctx.session_id);
                crate::memory_service::remember(&ctx.config.memory_service, &project, text);
                return Ok(ToolOutput::ok(
                    format!("Updated memory #{id}. The user can review it in the Memory panel."),
                    ToolMeta {
                        title: format!("Remember: {text}"),
                        ..Default::default()
                    },
                ));
            }
            let scope = if global { String::new() } else { project };
            let id = memories.add(
                &scope,
                kind,
                text,
                str_arg(input, "reason").unwrap_or(""),
                &ctx.session_id,
                true,
            )?;
            crate::learn::wrote_memory(&ctx.session_id);
            crate::memory_service::remember(&ctx.config.memory_service, &scope, text);
            Ok(ToolOutput::ok(
                format!(
                    "Saved as #{id} ({kind}{}). The user can review it in the Memory panel.",
                    if global { ", global" } else { "" }
                ),
                ToolMeta {
                    title: format!("Remember: {text}"),
                    ..Default::default()
                },
            ))
        }
        "forget" => {
            let id = input
                .get("id")
                .and_then(Value::as_i64)
                .ok_or_else(|| anyhow::anyhow!("missing id"))?;
            let text = memories.get(id)?.map(|m| m.text).unwrap_or_default();
            if !memories.forget(&project, id)? {
                anyhow::bail!("no memory #{id} in this project");
            }
            crate::learn::wrote_memory(&ctx.session_id);
            Ok(ToolOutput::ok(
                format!("Forgot #{id}."),
                ToolMeta {
                    title: format!("Forget: {text}"),
                    ..Default::default()
                },
            ))
        }
        _ => {
            let query = str_arg(input, "query").ok_or_else(|| anyhow::anyhow!("missing query"))?;
            let found = memories.search(&project, query, 20)?;
            let text = if found.is_empty() {
                "Nothing saved about that.".to_owned()
            } else {
                found
                    .iter()
                    .map(|m| format!("- #{} [{}] {}", m.id, m.kind, m.text))
                    .collect::<Vec<_>>()
                    .join("\n")
            };
            Ok(ToolOutput::ok(
                text,
                ToolMeta {
                    title: format!("Recall \"{query}\" ({})", found.len()),
                    ..Default::default()
                },
            ))
        }
    }
}

/// `@path` mentions in a prompt: each existing file in the project is attached (up to
/// 2,000 lines), a folder as its listing. `@server:uri` (MCP) is left alone.
pub fn expand_file_mentions(prompt: &str, cwd: &Path) -> Vec<String> {
    let root = crate::context::project_root(cwd);
    let mut out = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for word in prompt.split_whitespace() {
        let Some(mention) = word.strip_prefix('@') else {
            continue;
        };
        let mention = mention.trim_end_matches(['.', ',', ';', ':', ')', '?', '!']);
        if mention.is_empty() || mention.contains("://") || !seen.insert(mention.to_owned()) {
            continue;
        }
        let path = [root.join(mention), cwd.join(mention)]
            .into_iter()
            .find(|p| p.exists());
        let Some(path) = path else { continue };
        if !path.starts_with(&root) || crate::policy::is_secret_path(&path) {
            continue;
        }
        let shown = path
            .strip_prefix(&root)
            .unwrap_or(&path)
            .display()
            .to_string();
        if path.is_dir() {
            let mut names: Vec<String> = std::fs::read_dir(&path)
                .map(|entries| {
                    entries
                        .flatten()
                        .map(|e| {
                            let name = e.file_name().to_string_lossy().into_owned();
                            if e.path().is_dir() {
                                format!("{name}/")
                            } else {
                                name
                            }
                        })
                        .collect()
                })
                .unwrap_or_default();
            names.sort();
            out.push(format!(
                "<folder path=\"{shown}\">\n{}\n</folder>",
                names.join("\n")
            ));
            continue;
        }
        let Ok(bytes) = std::fs::read(&path) else {
            continue;
        };
        if bytes.iter().take(8_192).any(|b| *b == 0) {
            out.push(format!(
                "<file path=\"{shown}\">(binary file, {} bytes)</file>",
                bytes.len()
            ));
            continue;
        }
        let text = String::from_utf8_lossy(&bytes);
        let lines: Vec<&str> = text.lines().collect();
        let mut body = lines
            .iter()
            .take(2_000)
            .copied()
            .collect::<Vec<_>>()
            .join("\n");
        if lines.len() > 2_000 {
            body.push_str(&format!(
                "\n… ({} more lines; read the rest with the read tool)",
                lines.len() - 2_000
            ));
        }
        out.push(format!("<file path=\"{shown}\">\n{body}\n</file>"));
    }
    out
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    #[test]
    fn trailing_ampersands_and_pkill_self_matches_are_recognised() {
        assert_eq!(strip_trailing_ampersand("./server &"), Some("./server"));
        assert_eq!(
            strip_trailing_ampersand("cd b && ./server 2>&1 & "),
            Some("cd b && ./server 2>&1")
        );
        assert_eq!(strip_trailing_ampersand("make && make test"), None);
        assert_eq!(strip_trailing_ampersand("echo hi >&"), None);
        assert_eq!(strip_trailing_ampersand("&"), None);
        let note = self_kill_note("pkill -9 -f image_host 2>/dev/null; sleep 0.5").unwrap();
        assert!(note.contains("`pkill -f image_host` matched"), "{note}");
        assert!(self_kill_note("pkill -9 -f \"./target/debug/image_host\"").is_some());
        assert_eq!(self_kill_note("pkill -x image_host"), None);
        assert_eq!(self_kill_note("cargo test"), None);
    }

    #[cfg(feature = "yolo")]
    #[test]
    fn the_sandbox_follows_a_mode_switch_during_the_turn() {
        use crate::policy::{Mode, Sandbox};
        let mut ctx = ctx(Path::new("/tmp"));
        ctx.sandbox = Some(Sandbox {
            wanted: true,
            available: true,
            forced: false,
            network: true,
            writable: Vec::new(),
        });
        // Outside a turn: as configured.
        assert!(ctx.sandbox_now().unwrap().active());
        let mode = Arc::new(Mutex::new(Mode::Normal));
        ctx.live_mode = Some(mode.clone());
        assert!(ctx.sandbox_now().unwrap().active());
        *mode.lock().unwrap() = Mode::Yolo;
        assert!(!ctx.sandbox_now().unwrap().active());
        *mode.lock().unwrap() = Mode::Normal;
        assert!(ctx.sandbox_now().unwrap().active());
    }

    #[test]
    fn writes_the_sandbox_refused_are_told_apart_from_real_permission_errors() {
        let (root, home) = (
            Path::new("/home/zac/work/site"),
            Some(Path::new("/home/zac")),
        );
        let rustup = "info: using existing install for stable\nerror: could not write settings file: '/home/zac/.rustup/settings.toml': Permission denied (os error 13)";
        assert_eq!(
            sandbox_blocked(rustup, root, home).as_deref(),
            Some("/home/zac/.rustup/settings.toml")
        );
        let touch = "touch: cannot touch '/home/zac/.cargo/config.toml': Read-only file system";
        assert!(sandbox_blocked(touch, root, home).is_some());
        // Inside the project, read-only system places, or no error: not the sandbox.
        let inside = "cp: cannot create '/home/zac/work/site/out': Permission denied";
        assert_eq!(sandbox_blocked(inside, root, home), None);
        assert_eq!(
            sandbox_blocked(
                "rm: cannot remove '/nix/store/x': Read-only file system",
                root,
                home
            ),
            None
        );
        assert_eq!(
            sandbox_blocked("wrote /home/zac/.rustup/settings.toml", root, home),
            None
        );
    }

    #[test]
    fn mcp_search_finds_tools_by_what_they_do() {
        let tool = |server: &str, name: &str, description: &str| crate::mcp::McpTool {
            server: server.into(),
            name: name.into(),
            description: description.into(),
            schema: json!({}),
            exposed: format!("mcp__{server}__{name}"),
        };
        let tools = vec![
            tool(
                "github",
                "create_issue",
                "Create a new issue in a repository.",
            ),
            tool("github", "list_pull_requests", "List pull requests."),
            tool("math", "add", "Add two numbers."),
            tool("files", "read_file", "Read a file."),
        ];
        let names = |q: &str| {
            search_mcp(&tools, q)
                .into_iter()
                .map(|t| t.exposed)
                .collect::<Vec<_>>()
        };
        assert_eq!(names("add numbers")[0], "mcp__math__add");
        assert_eq!(names("open an issue")[0], "mcp__github__create_issue");
        assert_eq!(names("pull requests"), ["mcp__github__list_pull_requests"]);
        assert_eq!(names("mcp__files__read_file"), ["mcp__files__read_file"]);
        assert!(names("weather").is_empty());
        load_mcp("s-test", ["mcp__math__add".to_owned()]);
        assert!(mcp_loaded("s-test").contains("mcp__math__add") && mcp_loaded("other").is_empty());
    }

    #[test]
    fn answers_read_back_as_questions_and_picks() {
        let input = json!({"questions": [
            {"question": "Which?", "options": [{"label": "A"}, {"label": "B"}]},
            {"question": "Also?", "options": [{"label": "X"}, {"label": "Y"}], "multiple": true}
        ]});
        assert_eq!(questions(&input).len(), 2);
        let text = answers_text(&input, &[vec![1], vec![0, 1]], "  go fast ");
        assert_eq!(
            text,
            "Q: Which?\nA: B\n\nQ: Also?\nA: X, Y\n\nThe user also wrote: go fast"
        );
        assert!(answers_text(&input, &[vec![], vec![]], "").contains("(no option picked)"));
    }

    pub(crate) fn ctx(dir: &Path) -> ToolContext {
        ToolContext {
            cwd: dir.to_owned(),
            skills: Arc::new(vec![]),
            todos: Arc::new(Mutex::new(vec![])),
            http: reqwest::Client::new(),
            allow: None,
            loaded: Default::default(),
            checkpoint: Default::default(),
            lsp: false,
            session_id: String::new(),
            memory: false,
            review: false,
            format: Default::default(),
            browser: Default::default(),
            mcp_on_demand: None,
            lsp_wait: Duration::from_secs(3),
            web: Default::default(),
            config: Default::default(),
            trim_output: true,
            mcp: crate::mcp::McpHub::new(Default::default(), reqwest::Client::new()),
            sandbox: None,
            live_mode: None,
        }
    }

    #[cfg(feature = "cloud")]
    #[test]
    fn html_to_text_drops_scripts_and_tags() {
        let html = "<html><head><title>x</title></head><body><script>var a = 1;</script>\n<p>Hello &amp; <b>welcome</b></p><style>p{}</style><div>Bye</div></body></html>";
        let text = html_to_text(html);
        assert!(text.contains("Hello & welcome"), "{text}");
        assert!(text.contains("Bye"));
        assert!(!text.contains("var a") && !text.contains("p{}") && !text.contains('<'));
    }

    #[tokio::test]
    async fn edit_requires_unique_match_and_reports_diff() {
        let dir = std::env::temp_dir().join(format!("mage-test-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("f.txt"), "a\nb\na\n").unwrap();
        let ctx = ctx(&dir);
        let out = run(
            "edit",
            &json!({"path": "f.txt", "old_string": "a", "new_string": "c"}),
            &ctx,
            Agent::Build,
        )
        .await;
        assert!(out.is_error && out.content.contains("2 times"));
        let out = run(
            "edit",
            &json!({"path": "f.txt", "old_string": "b\n", "new_string": "B\n"}),
            &ctx,
            Agent::Build,
        )
        .await;
        assert!(!out.is_error, "{}", out.content);
        assert!(out.meta.detail.unwrap().contains("+B"));
        assert_eq!(
            std::fs::read_to_string(dir.join("f.txt")).unwrap(),
            "a\nB\na\n"
        );
        // Plan can't write.
        let out = run(
            "write",
            &json!({"path": "g.txt", "content": "x"}),
            &ctx,
            Agent::Plan,
        )
        .await;
        assert!(out.is_error);
        let out = run(
            "bash",
            &json!({"command": "echo hi; exit 3"}),
            &ctx,
            Agent::Build,
        )
        .await;
        assert!(out.content.contains("hi") && out.content.contains("exit code 3"));
        let out = run("grep", &json!({"pattern": "^B$"}), &ctx, Agent::Build).await;
        assert!(out.content.contains("f.txt:2"), "{}", out.content);
        std::fs::remove_dir_all(dir).unwrap();
    }
}
