//! Configuration: `~/.config/mage/config.toml`, then the profile's
//! `~/.config/mage/profiles/<name>.toml` when one is chosen (`--profile`), overridden
//! by the nearest `.mage/config.toml` or `mage.toml` found walking up from the
//! working directory.

use serde::Deserialize;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
pub struct Config {
    /// Default model as `provider/model`.
    pub model: Option<String>,
    /// Default reasoning effort.
    pub effort: Option<String>,
    /// Default agent: `build` or `plan`.
    pub agent: Option<String>,
    /// Interface theme: `dark` (default) or `light`.
    pub theme: Option<String>,
    /// Output token limit per response.
    pub max_tokens: Option<u32>,
    /// Extra instruction files (paths, `~/` allowed) added to the system prompt.
    pub instructions: Vec<String>,
    /// Extra skill directories.
    pub skills: Vec<String>,
    /// Built-in providers to hide.
    pub disabled_providers: Vec<String>,
    /// What runs without asking (rules, edits, sandbox).
    pub permissions: crate::policy::PermissionsConfig,
    /// Per-model overrides: `[models."provider/model"] context = 131072, input_price = 0.5`.
    pub models: BTreeMap<String, crate::providers::models::ModelCaps>,
    /// Compact the conversation when it fills this share of the context window (0.8).
    pub compact_at: Option<f64>,
    /// How `websearch` searches: `auto` (default), `zai`, `searxng`, `duckduckgo` or `off`.
    pub web_search: Option<String>,
    /// Trim long, noisy shell output before the model sees it (default true).
    pub trim_output: Option<bool>,
    /// Check GitHub once a day for a newer mage and say so (default false).
    pub update_check: Option<bool>,
    /// Headless runs wait this long for subagents still working when a turn ends
    /// (default 600 seconds).
    pub background_wait_secs: Option<u64>,
    /// An idle window starts a turn when a subagent finishes or asks something (default true).
    pub wake_on_background: Option<bool>,
    /// On Linux, install mage's icon and desktop entry under ~/.local/share so the
    /// window shows its icon (default true).
    pub desktop_integration: Option<bool>,
    /// A plain launch reopens the tabs open at last quit, instead of the start
    /// screen with recent sessions (default false).
    pub reopen_tabs: Option<bool>,
    /// A SearXNG server for `websearch` (needs `format=json` enabled).
    pub searxng_url: Option<String>,
    /// Trim old tool output when the conversation fills this share of the context window
    /// (0.6). Set it at or above `compact_at` to turn trimming off.
    pub trim_at: Option<f64>,
    /// How many recent tool results trimming leaves whole (6).
    pub trim_keep: Option<usize>,
    /// On Claude (Anthropic's own API), let the server write the compaction summary
    /// (beta). Off by default.
    pub server_compaction: Option<bool>,
    /// On Claude (Anthropic's own API), let the server clear old tool results as the
    /// context fills (context editing, beta). Off by default.
    pub clear_tool_results: Option<bool>,
    /// How many subagents may work at once (default 15); more queue.
    pub max_parallel_agents: Option<usize>,
    /// How deep subagents may nest: 1 means only the main agent starts them (default 2).
    pub max_agent_depth: Option<u32>,
    /// The model for `explore` and other agents whose model is "small" (default: a
    /// smaller model from the same provider). Other subagents use the main model unless
    /// their own file names one. `subagent_model` is the old name.
    #[serde(alias = "subagent_model")]
    pub explorer_model: Option<String>,
    /// Model requests a subagent may make (default 60).
    pub subagent_max_steps: Option<u32>,
    /// Project memory: `remember`/`recall` and reminders before each turn (default true).
    pub memory: Option<bool>,
    /// After a turn, a background review of the conversation saves memories and
    /// creates or improves skills (default true).
    pub learning: Option<bool>,
    /// Review for memories after this many user turns without one saved (default 10).
    pub learning_memory_turns: Option<u32>,
    /// Review for skills after this many model requests without a skill written (default 10).
    pub learning_skill_steps: Option<u32>,
    /// Turns a goal (`/goal`, `--goal`) may take before it stops (default 10).
    pub goal_max_turns: Option<u32>,
    /// Archive skills mage created when unused for this many days; 0 keeps them (default 30).
    pub skill_archive_days: Option<u64>,
    /// Have a model name each new session after its first request (default true).
    pub auto_title: Option<bool>,
    /// Keep the prompt cache warm while a session sits idle, for this many minutes
    /// after each turn (a small request every 4½ minutes; off by default).
    pub cache_warm_minutes: Option<u64>,
    /// Offer MCP tools through a search instead of all at once: `true`, `false`, or
    /// unset for when there are more than 30 of them.
    pub mcp_on_demand: Option<bool>,
    /// Serve the web UI while the window is open (Settings can turn it on too), on
    /// `web_ui_port` (default 7420), on this machine only.
    pub web_ui: Option<bool>,
    pub web_ui_port: Option<u16>,
    /// The image service for `generate_image` (`<backend>/<model>`); unset, the first
    /// with a key.
    pub image_model: Option<String>,
    /// The video service for `generate_video`, the same way.
    pub video_model: Option<String>,
    /// Where shell commands run (`[shell]`, from the user's own config only).
    pub shell: crate::remote::ShellConfig,
    /// A shared kanban server (`mage kanban serve` elsewhere) the window's kanban uses
    /// instead of this computer's own boards.
    pub kanban_server: Option<String>,
    /// The notes folder that `search_notes` searches (`[notes]`; without a `dir` the notes tools are off).
    pub notes: crate::notes::Settings,
    /// An outside memory service (`[memory_service]`, from the user's own config only).
    pub memory_service: crate::memory_service::Settings,
    /// Talking to mage (`[voice]`, from the user's own config only).
    pub voice: crate::voice::Settings,
    /// The `desktop` tool (`[desktop]`, from the user's own config only).
    pub desktop: crate::desktop_control::Settings,
    /// Models the `mixture` tool asks (`[mixture] models`, `aggregator`).
    pub mixture: crate::mixture::Settings,
    /// In a profile: share the main sessions, memory and usage (read when choosing the
    /// data directory).
    #[allow(dead_code)]
    pub shared_data: Option<bool>,
    /// Models to carry a turn on with when the chosen one fails (`provider/model`).
    pub fallback: Vec<String>,
    /// The browser for the `browser` tool (default: the first Chrome, Chromium, Brave or
    /// Edge found).
    pub browser_path: Option<String>,
    /// Use a browser already running with remote debugging (`http://127.0.0.1:9222`)
    /// instead of starting one.
    pub browser_attach: Option<String>,
    /// Format files after the model changes them, with the project's formatter:
    /// `true` (default), `false`, or commands by extension (`{ rs = "cargo fmt -- {file}" }`).
    pub formatter: Option<toml::Value>,
    /// Use language servers when installed (default true).
    pub lsp: Option<bool>,
    /// How long to wait for diagnostics after an edit, in milliseconds (default 3000).
    pub lsp_wait_ms: Option<u64>,
    /// Snapshot files around each turn for undo (default true).
    pub checkpoints: Option<bool>,
    /// Commands run at points in a turn, in Claude Code's format (`[[hooks.PreToolUse]]`).
    pub hooks: crate::hooks::HooksConfig,
    /// MCP servers, keyed by name: `command` + `args` (stdio) or `url` (HTTP).
    pub mcp: BTreeMap<String, crate::mcp::McpServerConfig>,
    /// Provider settings, keyed by provider id. Ids that match a built-in provider
    /// override its fields; new ids add providers.
    pub provider: BTreeMap<String, ProviderConfig>,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
pub struct ProviderConfig {
    /// `anthropic`, `openai`, `bedrock`, `vertex` or `azure`.
    pub kind: Option<String>,
    /// Display name.
    pub name: Option<String>,
    pub base_url: Option<String>,
    /// The key itself. Prefer `api_key_env`.
    pub api_key: Option<String>,
    /// Environment variables to read the key from, first set wins (every one that's set
    /// is used in turn when a key hits its rate limit).
    pub api_key_env: Vec<String>,
    /// More keys, used in turn with `api_key` when one hits its rate limit or quota.
    pub api_keys: Vec<String>,
    /// `bearer` (default), `x-api-key`, `api-key`, `google` or `none`.
    pub auth: Option<String>,
    pub headers: BTreeMap<String, String>,
    pub query: BTreeMap<String, String>,
    /// Models offered in the picker. OpenAI-compatible servers also list their own.
    pub models: Vec<String>,
    /// Ask the server for its model list (`GET /models`).
    pub discover: Option<bool>,
    /// `effort` (reasoning_effort), `nested` (reasoning.effort) or `none`.
    pub reasoning: Option<String>,
    /// Bedrock / Vertex region.
    pub region: Option<String>,
    /// Vertex project.
    pub project: Option<String>,
    /// SigV4 service name for Bedrock.
    pub sigv4_service: Option<String>,
    /// AWS profile for Bedrock (~/.aws; static keys or SSO).
    pub profile: Option<String>,
    /// Send earlier reasoning back as `reasoning_content` (DeepSeek, Kimi thinking mode).
    pub replay_reasoning: Option<bool>,
    /// Extra top-level request fields, e.g. `extra_body = { reasoning_split = true }`.
    pub extra_body: BTreeMap<String, serde_json::Value>,
    /// Send `max_tokens`, capped at this many output tokens (default for local servers
    /// and `MAGE_BASE_URL`: 64000; for hosted APIs, none is sent unless this is set).
    pub max_output_tokens: Option<u32>,
    /// A local server: shown only when it answers.
    pub local: Option<bool>,
    /// Talk to the server's Responses API (`/responses`) instead of chat completions.
    /// Default: for GPT-5 and Codex on api.openai.com.
    pub responses: Option<bool>,
}

impl ProviderConfig {
    /// Fills unset fields from `base`.
    pub fn merged_over(mut self, base: &ProviderConfig) -> ProviderConfig {
        macro_rules! inherit {
            ($($field:ident),*) => { $( if self.$field.is_none() { self.$field = base.$field.clone(); } )* };
        }
        inherit!(
            kind,
            name,
            base_url,
            api_key,
            auth,
            discover,
            reasoning,
            region,
            project,
            sigv4_service,
            profile,
            replay_reasoning,
            max_output_tokens,
            local,
            responses
        );
        if self.api_key_env.is_empty() {
            self.api_key_env = base.api_key_env.clone();
        }
        if self.api_keys.is_empty() {
            self.api_keys = base.api_keys.clone();
        }
        if self.models.is_empty() {
            self.models = base.models.clone();
        }
        for (k, v) in &base.headers {
            self.headers.entry(k.clone()).or_insert_with(|| v.clone());
        }
        for (k, v) in &base.query {
            self.query.entry(k.clone()).or_insert_with(|| v.clone());
        }
        for (k, v) in &base.extra_body {
            self.extra_body
                .entry(k.clone())
                .or_insert_with(|| v.clone());
        }
        self
    }
}

impl Config {
    pub fn load(cwd: &Path) -> anyhow::Result<Config> {
        let mut config = Config::default();
        let mut files = Vec::new();
        if let Some(global) = global_dir() {
            files.push(global.join("config.toml"));
            if let Some(path) = profile_path() {
                if !path.is_file() {
                    let there = profiles();
                    anyhow::bail!(
                        "no profile {:?}: create {} (any config.toml settings){}",
                        profile().unwrap_or_default(),
                        path.display(),
                        if there.is_empty() {
                            String::new()
                        } else {
                            format!("; there are: {}", there.join(", "))
                        }
                    );
                }
                files.push(path);
            }
        }
        let project_file = project_config(cwd);
        if let Some(project) = &project_file {
            files.push(project.clone());
        }
        for file in files {
            if !file.is_file() {
                continue;
            }
            let text = std::fs::read_to_string(&file)?;
            let mut layer: Config =
                toml::from_str(&text).map_err(|e| anyhow::anyhow!("{}: {e}", file.display()))?;
            if project_file.as_ref() == Some(&file) {
                for hook in layer.hooks.values_mut().flatten() {
                    hook.from_project = true;
                }
                // A project doesn't choose where commands run, or where memories go.
                layer.shell = Default::default();
                layer.memory_service = Default::default();
                layer.voice = Default::default();
                layer.desktop = Default::default();
            }
            config.overlay(layer);
        }
        // Keys saved from the Providers dialog.
        for (id, key) in load_credentials() {
            let provider = config.provider.entry(id).or_default();
            if provider.api_key.is_none() {
                provider.api_key = Some(key);
            }
        }
        // Enabled plugins add skills, and (once approved) hooks and MCP servers.
        crate::plugins::apply(&mut config, cwd);
        // The organisation's policy goes over everything else.
        let policy = policy_path();
        if policy.is_file() {
            let text = std::fs::read_to_string(&policy)?;
            let mut table: toml::Table = text
                .parse()
                .map_err(|e| anyhow::anyhow!("{}: {e}", policy.display()))?;
            // `[policy]` is read on its own (crate::org); the rest is settings.
            table.remove("policy");
            let layer: Config = toml::Value::Table(table)
                .try_into()
                .map_err(|e| anyhow::anyhow!("{}: {e}", policy.display()))?;
            config.overlay(layer);
        }
        if crate::org::get().disables("mcp") {
            config.mcp.clear();
        }
        Ok(config)
    }

    fn overlay(&mut self, layer: Config) {
        if layer.model.is_some() {
            self.model = layer.model;
        }
        if layer.effort.is_some() {
            self.effort = layer.effort;
        }
        if layer.agent.is_some() {
            self.agent = layer.agent;
        }
        if layer.theme.is_some() {
            self.theme = layer.theme;
        }
        if layer.max_tokens.is_some() {
            self.max_tokens = layer.max_tokens;
        }
        self.instructions.extend(layer.instructions);
        self.skills.extend(layer.skills);
        self.disabled_providers.extend(layer.disabled_providers);
        self.mcp.extend(layer.mcp);
        self.models.extend(layer.models);
        if layer.compact_at.is_some() {
            self.compact_at = layer.compact_at;
        }
        if layer.web_search.is_some() {
            self.web_search = layer.web_search;
        }
        if layer.trim_output.is_some() {
            self.trim_output = layer.trim_output;
        }
        if layer.update_check.is_some() {
            self.update_check = layer.update_check;
        }
        if layer.background_wait_secs.is_some() {
            self.background_wait_secs = layer.background_wait_secs;
        }
        if layer.wake_on_background.is_some() {
            self.wake_on_background = layer.wake_on_background;
        }
        if layer.desktop_integration.is_some() {
            self.desktop_integration = layer.desktop_integration;
        }
        if layer.reopen_tabs.is_some() {
            self.reopen_tabs = layer.reopen_tabs;
        }
        if layer.searxng_url.is_some() {
            self.searxng_url = layer.searxng_url;
        }
        if layer.trim_at.is_some() {
            self.trim_at = layer.trim_at;
        }
        if layer.trim_keep.is_some() {
            self.trim_keep = layer.trim_keep;
        }
        if layer.server_compaction.is_some() {
            self.server_compaction = layer.server_compaction;
        }
        if layer.clear_tool_results.is_some() {
            self.clear_tool_results = layer.clear_tool_results;
        }
        if layer.max_parallel_agents.is_some() {
            self.max_parallel_agents = layer.max_parallel_agents;
        }
        if layer.max_agent_depth.is_some() {
            self.max_agent_depth = layer.max_agent_depth;
        }
        if layer.explorer_model.is_some() {
            self.explorer_model = layer.explorer_model;
        }
        if layer.subagent_max_steps.is_some() {
            self.subagent_max_steps = layer.subagent_max_steps;
        }
        if layer.memory.is_some() {
            self.memory = layer.memory;
        }
        if layer.learning.is_some() {
            self.learning = layer.learning;
        }
        if layer.learning_memory_turns.is_some() {
            self.learning_memory_turns = layer.learning_memory_turns;
        }
        if layer.learning_skill_steps.is_some() {
            self.learning_skill_steps = layer.learning_skill_steps;
        }
        if layer.goal_max_turns.is_some() {
            self.goal_max_turns = layer.goal_max_turns;
        }
        if layer.skill_archive_days.is_some() {
            self.skill_archive_days = layer.skill_archive_days;
        }
        if layer.auto_title.is_some() {
            self.auto_title = layer.auto_title;
        }
        if !layer.mixture.models.is_empty() {
            self.mixture = layer.mixture;
        }
        if layer.kanban_server.is_some() {
            self.kanban_server = layer.kanban_server;
        }
        if layer.notes != Default::default() {
            self.notes = layer.notes;
        }
        if layer.shell.backend.is_some() {
            self.shell = layer.shell;
        }
        if layer.memory_service.name().is_some() {
            self.memory_service = layer.memory_service;
        }
        if layer.voice != Default::default() {
            self.voice = layer.voice;
        }
        if layer.desktop.enabled || layer.desktop.backend.is_some() {
            self.desktop = layer.desktop;
        }
        if layer.video_model.is_some() {
            self.video_model = layer.video_model;
        }
        if layer.image_model.is_some() {
            self.image_model = layer.image_model;
        }
        if layer.web_ui.is_some() {
            self.web_ui = layer.web_ui;
        }
        if layer.web_ui_port.is_some() {
            self.web_ui_port = layer.web_ui_port;
        }
        if layer.mcp_on_demand.is_some() {
            self.mcp_on_demand = layer.mcp_on_demand;
        }
        if layer.cache_warm_minutes.is_some() {
            self.cache_warm_minutes = layer.cache_warm_minutes;
        }
        if !layer.fallback.is_empty() {
            self.fallback = layer.fallback;
        }
        if layer.browser_path.is_some() {
            self.browser_path = layer.browser_path;
        }
        if layer.browser_attach.is_some() {
            self.browser_attach = layer.browser_attach;
        }
        if layer.formatter.is_some() {
            self.formatter = layer.formatter;
        }
        if layer.lsp.is_some() {
            self.lsp = layer.lsp;
        }
        if layer.lsp_wait_ms.is_some() {
            self.lsp_wait_ms = layer.lsp_wait_ms;
        }
        if layer.checkpoints.is_some() {
            self.checkpoints = layer.checkpoints;
        }
        for (event, hooks) in layer.hooks {
            self.hooks.entry(event).or_default().extend(hooks);
        }
        // Project rules add to global ones; settings override.
        let p = layer.permissions;
        self.permissions.allow.extend(p.allow);
        self.permissions.ask.extend(p.ask);
        self.permissions.deny.extend(p.deny);
        self.permissions.sandbox_writable.extend(p.sandbox_writable);
        macro_rules! take { ($($f:ident),*) => { $( if p.$f.is_some() { self.permissions.$f = p.$f; } )* } }
        take!(edits, bash, webfetch, sandbox, sandbox_network);
        for (id, provider) in layer.provider {
            let merged = match self.provider.remove(&id) {
                Some(existing) => provider.merged_over(&existing),
                None => provider,
            };
            self.provider.insert(id, merged);
        }
    }
}

/// `~/.config/mage` (or `$MAGE_CONFIG_DIR`).
pub fn global_dir() -> Option<PathBuf> {
    if let Ok(dir) = std::env::var("MAGE_CONFIG_DIR") {
        return Some(PathBuf::from(dir));
    }
    dirs::config_dir().map(|d| d.join("mage"))
}

/// `~/.local/share/mage` (the database, logs), or `$MAGE_DATA_DIR`.
pub fn data_dir() -> PathBuf {
    let base = match std::env::var("MAGE_DATA_DIR") {
        Ok(dir) => PathBuf::from(dir),
        Err(_) => dirs::data_dir()
            .unwrap_or_else(std::env::temp_dir)
            .join("mage"),
    };
    // A profile keeps its own sessions, memory and usage, unless it shares them.
    match profile() {
        Some(name) if !profile_shares_data() => base.join("profiles").join(name),
        _ => base,
    }
}

/// The organisation's policy, which no other setting overrides: `$MAGE_POLICY`, or
/// `/etc/mage/policy.toml` (`/Library/Application Support/mage/policy.toml` on macOS,
/// `%ProgramData%\mage\policy.toml` on Windows).
pub fn policy_path() -> PathBuf {
    if let Ok(path) = std::env::var("MAGE_POLICY") {
        return PathBuf::from(path);
    }
    if cfg!(target_os = "macos") {
        PathBuf::from("/Library/Application Support/mage/policy.toml")
    } else if cfg!(windows) {
        PathBuf::from(std::env::var("ProgramData").unwrap_or_else(|_| r"C:\ProgramData".into()))
            .join("mage")
            .join("policy.toml")
    } else {
        PathBuf::from("/etc/mage/policy.toml")
    }
}

/// The chosen profile (`--profile`, which sets `MAGE_PROFILE` for everything mage
/// starts too).
pub fn profile() -> Option<String> {
    std::env::var("MAGE_PROFILE")
        .ok()
        .map(|p| p.trim().to_owned())
        .filter(|p| {
            !p.is_empty()
                && p.chars()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_'))
        })
}

fn profile_path() -> Option<PathBuf> {
    Some(
        global_dir()?
            .join("profiles")
            .join(format!("{}.toml", profile()?)),
    )
}

/// `shared_data = true` in the profile: it uses the main sessions and memory.
fn profile_shares_data() -> bool {
    static SHARES: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *SHARES.get_or_init(|| {
        profile_path()
            .and_then(|p| std::fs::read_to_string(p).ok())
            .and_then(|t| t.parse::<toml::Table>().ok())
            .and_then(|t| t.get("shared_data").and_then(|v| v.as_bool()))
            .unwrap_or(false)
    })
}

/// The profiles there are (`~/.config/mage/profiles/*.toml`).
pub fn profiles() -> Vec<String> {
    let Some(dir) = global_dir().map(|d| d.join("profiles")) else {
        return Vec::new();
    };
    let mut names: Vec<String> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| {
            let path = e.path();
            if path.extension()? != "toml" {
                return None;
            }
            Some(path.file_stem()?.to_string_lossy().into_owned())
        })
        .collect();
    names.sort();
    names
}

fn project_config(cwd: &Path) -> Option<PathBuf> {
    let home = dirs::home_dir();
    for dir in cwd.ancestors() {
        for candidate in [dir.join(".mage/config.toml"), dir.join("mage.toml")] {
            if candidate.is_file() {
                return Some(candidate);
            }
        }
        if Some(dir) == home.as_deref() {
            break;
        }
    }
    None
}

/// Expands a leading `~/`.
pub fn expand_home(path: &str) -> PathBuf {
    match path.strip_prefix("~/") {
        Some(rest) => dirs::home_dir().unwrap_or_default().join(rest),
        None => PathBuf::from(path),
    }
}

/// `~/.config/mage/credentials.toml`: API keys saved from the interface, readable
/// only by the user.
pub fn credentials_path() -> Option<PathBuf> {
    global_dir().map(|d| d.join("credentials.toml"))
}

pub fn global_config_path() -> Option<PathBuf> {
    global_dir().map(|d| d.join("config.toml"))
}

/// Provider id -> saved API key.
pub fn load_credentials() -> Vec<(String, String)> {
    let Some(text) = credentials_path().and_then(|p| std::fs::read_to_string(p).ok()) else {
        return Vec::new();
    };
    let Ok(doc) = text.parse::<toml_edit::DocumentMut>() else {
        return Vec::new();
    };
    doc.iter()
        .filter_map(|(id, item)| {
            let key = item.get("api_key")?.as_str()?.to_owned();
            (!key.is_empty()).then(|| (id.to_owned(), key))
        })
        .collect()
}

/// Whether a key for `id` is saved in the credentials file.
pub fn has_saved_key(id: &str) -> bool {
    load_credentials().iter().any(|(p, _)| p == id)
}

fn read_doc(path: &Path) -> anyhow::Result<toml_edit::DocumentMut> {
    match std::fs::read_to_string(path) {
        Ok(text) => Ok(text
            .parse::<toml_edit::DocumentMut>()
            .map_err(|e| anyhow::anyhow!("{}: {e}", path.display()))?),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(toml_edit::DocumentMut::new()),
        Err(e) => Err(e.into()),
    }
}

fn write_private(path: &Path, text: &str) -> anyhow::Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let tmp = path.with_extension("toml.tmp");
    std::fs::write(&tmp, text)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o600))?;
    }
    std::fs::rename(tmp, path)?;
    Ok(())
}

/// A provider setting to save: `None` removes it.
pub enum Setting {
    Text(Option<String>),
    List(Vec<String>),
}

/// Saves provider settings to the global config (comments and other settings are
/// kept) and the key, when given, to the credentials file. An empty key removes it.
pub fn save_provider(
    id: &str,
    settings: &[(&str, Setting)],
    api_key: Option<&str>,
) -> anyhow::Result<()> {
    if !settings.is_empty() {
        let path = global_config_path().ok_or_else(|| anyhow::anyhow!("no config directory"))?;
        let mut doc = read_doc(&path)?;
        if !doc.contains_key("provider") {
            let mut table = toml_edit::Table::new();
            table.set_implicit(true);
            doc["provider"] = toml_edit::Item::Table(table);
        }
        let providers = doc["provider"]
            .as_table_mut()
            .ok_or_else(|| anyhow::anyhow!("`provider` in {} is not a table", path.display()))?;
        if !providers.contains_key(id) {
            providers.insert(id, toml_edit::Item::Table(toml_edit::Table::new()));
        }
        let table = providers[id]
            .as_table_mut()
            .ok_or_else(|| anyhow::anyhow!("provider.{id} is not a table"))?;
        for (key, setting) in settings {
            match setting {
                Setting::Text(Some(value)) if !value.trim().is_empty() => {
                    table[*key] = toml_edit::value(value.trim());
                }
                Setting::List(values) if !values.is_empty() => {
                    let mut array = toml_edit::Array::new();
                    for v in values {
                        array.push(v.as_str());
                    }
                    table[*key] = toml_edit::value(array);
                }
                _ => {
                    table.remove(key);
                }
            }
        }
        if table.is_empty() {
            providers.remove(id);
        }
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::write(&path, doc.to_string())?;
    }

    if let Some(key) = api_key {
        let path = credentials_path().ok_or_else(|| anyhow::anyhow!("no config directory"))?;
        let mut doc = read_doc(&path)?;
        if key.trim().is_empty() {
            doc.remove(id);
        } else {
            let mut table = toml_edit::Table::new();
            table["api_key"] = toml_edit::value(key.trim());
            doc[id] = toml_edit::Item::Table(table);
        }
        write_private(&path, &doc.to_string())?;
    }
    Ok(())
}

/// Removes a provider's saved key and settings.
pub fn forget_provider(id: &str) -> anyhow::Result<()> {
    if let Some(path) = global_config_path().filter(|p| p.is_file()) {
        let mut doc = read_doc(&path)?;
        if let Some(providers) = doc.get_mut("provider").and_then(|p| p.as_table_mut()) {
            providers.remove(id);
        }
        std::fs::write(&path, doc.to_string())?;
    }
    if let Some(path) = credentials_path().filter(|p| p.is_file()) {
        let mut doc = read_doc(&path)?;
        doc.remove(id);
        write_private(&path, &doc.to_string())?;
    }
    Ok(())
}

/// OAuth credentials for an MCP server (by URL), as rmcp's JSON, from the
/// credentials file's `[mcp_oauth]` table.
pub fn load_mcp_oauth(path: &Path, url: &str) -> Option<String> {
    let text = std::fs::read_to_string(path).ok()?;
    let doc = text.parse::<toml_edit::DocumentMut>().ok()?;
    doc.get("mcp_oauth")?.get(url)?.as_str().map(str::to_owned)
}

/// Saves (or with `None`, forgets) an MCP server's OAuth credentials.
pub fn save_mcp_oauth(path: &Path, url: &str, json: Option<&str>) -> anyhow::Result<()> {
    let mut doc = read_doc(path)?;
    if !doc.contains_key("mcp_oauth") {
        doc["mcp_oauth"] = toml_edit::Item::Table(toml_edit::Table::new());
    }
    let table = doc["mcp_oauth"]
        .as_table_mut()
        .ok_or_else(|| anyhow::anyhow!("`mcp_oauth` in {} is not a table", path.display()))?;
    match json {
        Some(json) => {
            table.insert(url, toml_edit::value(json));
        }
        None => {
            table.remove(url);
        }
    }
    write_private(path, &doc.to_string())
}

/// Adds a permission rule to the project's config (`.mage/config.toml`, or an
/// existing `mage.toml`), for "always allow".
/// Sets `table.key = value` in the user's own config (`~/.config/mage/config.toml`).
pub fn set_user_value(table: &str, key: &str, value: toml_edit::Value) -> anyhow::Result<PathBuf> {
    let path = global_dir()
        .ok_or_else(|| anyhow::anyhow!("no config folder"))?
        .join("config.toml");
    let mut doc = read_doc(&path)?;
    if !doc.contains_key(table) {
        doc[table] = toml_edit::Item::Table(toml_edit::Table::new());
    }
    doc[table][key] = toml_edit::Item::Value(value);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::write(&path, doc.to_string())?;
    Ok(path)
}

/// Adds `[mcp.<name>]` to the user's own config file: a hosted server (`url`) or a
/// local command.
pub fn set_user_mcp(name: &str, url: Option<&str>, command: &[&str]) -> anyhow::Result<PathBuf> {
    let path = global_dir()
        .ok_or_else(|| anyhow::anyhow!("no config folder"))?
        .join("config.toml");
    let mut doc = read_doc(&path)?;
    if !doc.contains_key("mcp") {
        let mut table = toml_edit::Table::new();
        table.set_implicit(true);
        doc["mcp"] = toml_edit::Item::Table(table);
    }
    let mut server = toml_edit::Table::new();
    if let Some(url) = url {
        server["url"] = toml_edit::value(url);
    } else if let Some((program, args)) = command.split_first() {
        server["command"] = toml_edit::value(*program);
        let mut list = toml_edit::Array::new();
        for arg in args {
            list.push(*arg);
        }
        server["args"] = toml_edit::value(list);
    }
    doc["mcp"][name] = toml_edit::Item::Table(server);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::write(&path, doc.to_string())?;
    Ok(path)
}

/// Removes `[mcp.<name>]` from the user's own config file.
pub fn remove_user_mcp(name: &str) -> anyhow::Result<PathBuf> {
    let path = global_dir()
        .ok_or_else(|| anyhow::anyhow!("no config folder"))?
        .join("config.toml");
    let mut doc = read_doc(&path)?;
    if let Some(table) = doc.get_mut("mcp").and_then(|t| t.as_table_like_mut()) {
        table.remove(name);
    }
    std::fs::write(&path, doc.to_string())?;
    Ok(path)
}

/// Removes a top-level key (and its old name) from the user's own config file.
pub fn remove_user_top_value(keys: &[&str]) -> anyhow::Result<PathBuf> {
    let path = global_dir()
        .ok_or_else(|| anyhow::anyhow!("no config folder"))?
        .join("config.toml");
    let mut doc = read_doc(&path)?;
    for key in keys {
        doc.remove(key);
    }
    if path.exists() {
        std::fs::write(&path, doc.to_string())?;
    }
    Ok(path)
}

/// Sets a top-level key in the user's own config file.
pub fn set_user_top_value(key: &str, value: toml_edit::Value) -> anyhow::Result<PathBuf> {
    let path = global_dir()
        .ok_or_else(|| anyhow::anyhow!("no config folder"))?
        .join("config.toml");
    let mut doc = read_doc(&path)?;
    doc[key] = toml_edit::Item::Value(value);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::write(&path, doc.to_string())?;
    Ok(path)
}

pub fn add_permission_rule(cwd: &Path, list: &str, rule: &str) -> anyhow::Result<PathBuf> {
    let root = crate::context::project_root(cwd);
    let path = [root.join("mage.toml"), root.join(".mage/config.toml")]
        .into_iter()
        .find(|p| p.is_file())
        .unwrap_or_else(|| root.join(".mage/config.toml"));
    let mut doc = read_doc(&path)?;
    if !doc.contains_key("permissions") {
        doc["permissions"] = toml_edit::Item::Table(toml_edit::Table::new());
    }
    let table = doc["permissions"]
        .as_table_mut()
        .ok_or_else(|| anyhow::anyhow!("`permissions` in {} is not a table", path.display()))?;
    if !table.contains_key(list) {
        table[list] = toml_edit::value(toml_edit::Array::new());
    }
    let array = table[list]
        .as_array_mut()
        .ok_or_else(|| anyhow::anyhow!("permissions.{list} in {} is not a list", path.display()))?;
    if !array.iter().any(|v| v.as_str() == Some(rule)) {
        array.push(rule);
    }
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::write(&path, doc.to_string())?;
    Ok(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn save_load_and_forget_provider() {
        let dir = std::env::temp_dir().join(format!("mage-cfg-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        // SAFETY: the only test that touches this variable.
        unsafe { std::env::set_var("MAGE_CONFIG_DIR", &dir) };
        std::fs::write(dir.join("config.toml"), "# my settings\nmodel = \"x/y\"\n").unwrap();

        save_provider(
            "gpu",
            &[
                ("kind", Setting::Text(Some("openai".into()))),
                ("base_url", Setting::Text(Some("http://box:8000/v1".into()))),
                ("models", Setting::List(vec!["a".into(), "b".into()])),
                ("region", Setting::Text(None)),
            ],
            Some("sk-secret"),
        )
        .unwrap();

        let text = std::fs::read_to_string(dir.join("config.toml")).unwrap();
        assert!(text.contains("# my settings"), "comments are kept: {text}");
        assert!(!text.contains("sk-secret"), "keys stay out of config.toml");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(dir.join("credentials.toml"))
                .unwrap()
                .permissions()
                .mode();
            assert_eq!(mode & 0o777, 0o600);
        }

        let config = Config::load(&dir).unwrap();
        let gpu = &config.provider["gpu"];
        assert_eq!(gpu.api_key.as_deref(), Some("sk-secret"));
        assert_eq!(gpu.base_url.as_deref(), Some("http://box:8000/v1"));
        assert_eq!(gpu.models, vec!["a", "b"]);
        assert_eq!(config.model.as_deref(), Some("x/y"));

        let registry = crate::providers::Registry::load(&config);
        let info = registry.find("gpu").unwrap();
        assert!(info.available);
        assert_eq!(info.source.as_deref(), Some("key saved in mage"));

        forget_provider("gpu").unwrap();
        let config = Config::load(&dir).unwrap();
        assert!(!config.provider.contains_key("gpu"));
        unsafe { std::env::remove_var("MAGE_CONFIG_DIR") };
        std::fs::remove_dir_all(dir).unwrap();
    }
}
