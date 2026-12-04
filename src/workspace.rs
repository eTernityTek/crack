//! Everything a session needs from the place mage was launched: the working
//! directory, configuration, providers, skills and instruction files.

use crate::agent::TurnConfig;
use crate::config::Config;
use crate::context::{self, Instruction, SystemPrompt};
use crate::mcp::McpHub;
use crate::providers::{Effort, Registry};
use crate::skills::{self, Skill};
use crate::tools::{Agent, Todo, ToolContext};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

#[derive(Clone)]
pub struct Workspace {
    pub cwd: PathBuf,
    /// The project root above `cwd` (see `context::project_root`), found once: the
    /// window asks for it on every frame.
    pub root: PathBuf,
    pub config: Config,
    pub registry: Registry,
    pub skills: Arc<Vec<Skill>>,
    /// Custom and plugin slash commands, for suggestions.
    pub commands: Arc<Vec<crate::commands::Command>>,
    pub instructions: Vec<Instruction>,
    pub http: reqwest::Client,
    /// MCP servers; connect them with `mcp.connect_all()`.
    pub mcp: Arc<McpHub>,
    /// [`crate::learn::skills_generation`] when the skills were last found.
    pub skills_seen: u64,
}

/// Session settings chosen on the command line or in the interface.
#[derive(Clone, Debug)]
pub struct Selection {
    /// `provider/model`.
    pub model: Option<String>,
    pub effort: Effort,
    pub agent: Agent,
    /// How much runs without asking (normal, accept edits, YOLO).
    pub mode: crate::policy::Mode,
}

impl Workspace {
    pub fn load(cwd: &Path) -> anyhow::Result<Workspace> {
        let cwd = cwd.canonicalize()?;
        let config = Config::load(&cwd)?;
        let registry = Registry::load(&config);
        let skills_seen = crate::learn::skills_generation();
        let skills = Arc::new(skills::discover(&cwd, &config));
        let commands = Arc::new(crate::commands::discover(&cwd));
        let instructions = context::instructions(&cwd, &config);
        let http = http_client()?;
        let mcp = McpHub::new(crate::mcp::configured(&cwd, &config), http.clone());
        Ok(Workspace {
            root: context::project_root(&cwd),
            cwd,
            config,
            registry,
            skills,
            commands,
            instructions,
            http,
            mcp,
            skills_seen,
        })
    }

    /// Finds skills again when mage created, changed or archived one since.
    pub fn refresh_skills(&mut self) {
        let now = crate::learn::skills_generation();
        if now != self.skills_seen {
            self.skills_seen = now;
            self.skills = Arc::new(skills::discover(&self.cwd, &self.config));
        }
    }

    /// Re-reads instruction files and skills (after the user edits them).
    pub fn reload_context(&mut self) {
        // A fresh hub: the old servers are stopped when it is dropped.
        self.mcp = McpHub::new(
            crate::mcp::configured(&self.cwd, &self.config),
            self.http.clone(),
        );
        self.skills = Arc::new(skills::discover(&self.cwd, &self.config));
        self.commands = Arc::new(crate::commands::discover(&self.cwd));
        self.instructions = context::instructions(&self.cwd, &self.config);
    }

    /// Defaults from the environment and config, overridden by explicit choices.
    pub fn default_selection(&self) -> Selection {
        Selection {
            model: std::env::var("MAGE_MODEL")
                .ok()
                // The last model picked, while its provider is still configured.
                .or_else(|| {
                    crate::state::State::load()
                        .model
                        .filter(|m| self.registry.resolve(m).is_ok())
                })
                .or_else(|| self.config.model.clone())
                .or_else(|| self.registry.default_model()),
            effort: self
                .config
                .effort
                .as_deref()
                .and_then(Effort::parse)
                .unwrap_or_default(),
            agent: self
                .config
                .agent
                .as_deref()
                .and_then(Agent::parse)
                .unwrap_or_default(),
            mode: crate::policy::Mode::Normal,
        }
    }

    pub fn turn_config(&self, selection: &Selection) -> anyhow::Result<TurnConfig> {
        let model_ref = selection.model.as_deref().ok_or_else(|| {
            anyhow::anyhow!(
                "no model available: set a provider API key (e.g. ANTHROPIC_API_KEY, OPENAI_API_KEY) \
                 or configure one in ~/.config/mage/config.toml"
            )
        })?;
        let (provider, model) = self.registry.resolve(model_ref)?;
        let system = SystemPrompt {
            cwd: &self.cwd,
            agent: selection.agent,
            model: model_ref,
            instructions: &self.instructions,
            skills: &self.skills,
            memory: self.config.memory.unwrap_or(true),
        }
        .render();
        let system = if self.config.notes.assistant {
            crate::notes::assistant_prompt(&self.instructions)
        } else {
            system
        };
        let system = match self.config.shell.describe() {
            Some(note) => system + &note,
            None => system,
        };
        let model_ref = model_ref.to_owned();
        let mixture = self.mixture(&model_ref, provider, &model);
        let policy = crate::policy::Policy::new(
            &self.config.permissions,
            &self.cwd,
            selection.mode,
            crate::policy::Sandbox::resolve(&self.config.permissions).active(),
        );
        Ok(TurnConfig {
            caps: self.registry.caps(&model_ref),
            model_ref: model_ref.clone(),
            endpoint: provider.endpoint.clone(),
            hooks: crate::hooks::Hooks::new(&self.config.hooks, &self.cwd, "")
                .with_sandbox(crate::policy::Sandbox::resolve(&self.config.permissions))
                .with_services(crate::hooks::Services {
                    judge: Some(judge(
                        provider.endpoint.clone(),
                        model.clone(),
                        self.http.clone(),
                    )),
                    mcp: Some(self.mcp.clone()),
                }),
            subagents: Some(std::sync::Arc::new(
                crate::delegate::SubagentEnv::new(
                    self.registry.clone(),
                    &self.cwd,
                    model_ref.to_owned(),
                    self.config.explorer_model.clone(),
                    self.instructions.clone(),
                    self.config.max_parallel_agents.unwrap_or(15),
                    self.config.subagent_max_steps.unwrap_or(60),
                )
                .with_max_depth(self.config.max_agent_depth.unwrap_or(2)),
            )),
            model,
            system,
            effort: selection.effort,
            agent: selection.agent,
            max_tokens: self.config.max_tokens.unwrap_or(64_000),
            max_steps: None,
            live_mode: std::sync::Arc::new(std::sync::Mutex::new(policy.mode)),
            policy,
            session_rules: Default::default(),
            asides: Default::default(),
            approvals: None,
            // The main agent's waits are answered by the window; nothing to time out.
            approval_timeout: None,
            context_window: self.registry.caps(&model_ref).context,
            compact_at: self.config.compact_at.unwrap_or(0.8).clamp(0.3, 0.95),
            trim_at: self.config.trim_at.unwrap_or(0.6).clamp(0.2, 1.0),
            trim_keep: self.config.trim_keep.unwrap_or(6),
            server_compaction: self.config.server_compaction.unwrap_or(false),
            clear_tool_results: self.config.clear_tool_results.unwrap_or(false),
            server_web_search: self.config.web_search.as_deref() == Some("anthropic"),
            context_tokens: 0,
            team_link: None,
            learning: crate::learn::Settings::from_config(&self.config),
            titles: self.config.auto_title.unwrap_or(true),
            fallbacks: self
                .config
                .fallback
                .iter()
                .filter(|r| **r != model_ref)
                .filter_map(|r| {
                    let (provider, model) = self.registry.resolve(r).ok()?;
                    Some(crate::agent::Fallback {
                        model_ref: r.clone(),
                        endpoint: provider.endpoint.clone(),
                        model,
                        caps: self.registry.caps(r),
                    })
                })
                .collect(),
            mixture,
        })
    }

    /// The `[mixture]` models resolved (two or more that resolve), with the aggregator:
    /// the configured one, or the session's own model.
    fn mixture(
        &self,
        model_ref: &str,
        provider: &crate::providers::registry::ProviderInfo,
        model: &str,
    ) -> Option<crate::mixture::Mixture> {
        let resolve = |r: &str| {
            let (provider, model) = self.registry.resolve(r).ok()?;
            Some(crate::agent::Fallback {
                model_ref: r.to_owned(),
                endpoint: provider.endpoint.clone(),
                model,
                caps: self.registry.caps(r),
            })
        };
        let models: Vec<_> = self
            .config
            .mixture
            .models
            .iter()
            .filter_map(|r| resolve(r))
            .collect();
        if models.len() < 2 {
            return None;
        }
        let aggregator = self
            .config
            .mixture
            .aggregator
            .as_deref()
            .and_then(resolve)
            .unwrap_or_else(|| crate::agent::Fallback {
                model_ref: model_ref.to_owned(),
                endpoint: provider.endpoint.clone(),
                model: model.to_owned(),
                caps: self.registry.caps(model_ref),
            });
        Some(crate::mixture::Mixture { models, aggregator })
    }

    pub fn tool_context(
        &self,
        session: &str,
        todos: Arc<Mutex<Vec<Todo>>>,
        allow: Option<Vec<String>>,
    ) -> ToolContext {
        let snapshots = if self.config.checkpoints.unwrap_or(true) {
            crate::checkpoint::Snapshots::open(&crate::context::project_root(&self.cwd), session)
        } else {
            None
        };
        ToolContext {
            cwd: self.cwd.clone(),
            mcp: self.mcp.clone(),
            sandbox: Some(crate::policy::Sandbox::resolve(&self.config.permissions)),
            live_mode: None,
            skills: self.skills.clone(),
            todos,
            http: self.http.clone(),
            allow,
            loaded: Arc::new(Mutex::new(
                self.instructions.iter().map(|i| i.path.clone()).collect(),
            )),
            checkpoint: Arc::new(crate::checkpoint::Tracker::new(snapshots).for_session(session)),
            lsp: self.config.lsp.unwrap_or(true),
            session_id: session.to_owned(),
            memory: self.config.memory.unwrap_or(true),
            review: false,
            format: Arc::new(crate::format::Settings::from_config(
                self.config.formatter.as_ref(),
            )),
            browser: Arc::new(crate::browser::Settings {
                path: self.config.browser_path.clone(),
                attach: self.config.browser_attach.clone(),
            }),
            lsp_wait: std::time::Duration::from_millis(self.config.lsp_wait_ms.unwrap_or(3000)),
            web: Arc::new(crate::websearch::Settings::from_config(&self.config)),
            config: Arc::new(self.config.clone()),
            trim_output: self.config.trim_output.unwrap_or(true),
            mcp_on_demand: self.config.mcp_on_demand,
        }
    }

    pub fn skill(&self, name: &str) -> Option<&Skill> {
        skills::find(&self.skills, name)
    }

    /// Expands `/skill-name rest of request` into the skill's instructions plus the
    /// request. Returns the text for the model and the skill's name.
    pub fn expand_skill(&self, input: &str) -> Option<(String, String)> {
        let rest = input.strip_prefix('/')?;
        let (name, args) = rest.split_once(char::is_whitespace).unwrap_or((rest, ""));
        // Built-in: `/commit [hint]` drafts a commit for the user to approve.
        if name == "commit" && self.skill("commit").is_none() {
            let hint = match args.trim() {
                "" => String::new(),
                hint => format!("\n\nThe user added: {hint}"),
            };
            return Some((format!("{COMMIT_PROMPT}{hint}"), "commit".to_owned()));
        }
        // Built-in: `/review [target]` reviews changes (read-only; see `reads_only`).
        if name == "review" && self.skill("review").is_none() {
            return Some((review_prompt(args), "review".to_owned()));
        }
        // Built-in: `/learn [focus]` writes or improves a skill from this session.
        if name == "learn" && self.skill("learn").is_none() {
            let focus = match args.trim() {
                "" => String::new(),
                focus => format!("\n\nWhat the user wants kept: {focus}"),
            };
            return Some((format!("{LEARN_PROMPT}{focus}"), "learn".to_owned()));
        }
        let skill = self.skill(name)?;
        let body = skill.load().ok()?;
        // Run by hand counts as used, so it isn't archived as forgotten.
        crate::learn::skill_used(&skill.path, &skill.name);
        let request = if args.trim().is_empty() {
            "Follow the skill's instructions.".to_owned()
        } else {
            args.trim().to_owned()
        };
        Some((
            format!("The user invoked the \"{name}\" skill.\n\n{body}\n\n{request}"),
            skill.name.clone(),
        ))
    }

    /// `~/path` for display.
    pub fn short_cwd(&self) -> String {
        let shown = match dirs::home_dir() {
            Some(home) if self.cwd.starts_with(&home) => {
                format!("~/{}", self.cwd.strip_prefix(&home).unwrap().display())
            }
            _ => self.cwd.display().to_string(),
        };
        shown.trim_end_matches('/').to_owned()
    }
}

/// Refuses `what` when it would fetch `source` from the network and this build has no
/// network access (built without `cloud`). Local paths and `file://` URLs are fine.
pub fn ensure_network(source: &str, what: &str) -> anyhow::Result<()> {
    let remote =
        source.contains("://") && !source.starts_with("file://") || source.starts_with("git@");
    if remote && !cfg!(feature = "cloud") {
        anyhow::bail!(
            "{what} needs the network, and this build has none (it's built without `cloud`); \
             use a local copy instead"
        );
    }
    Ok(())
}

#[cfg(test)]
mod network_tests {
    #[test]
    fn local_sources_never_need_the_network() {
        assert!(super::ensure_network("/srv/plugins/x", "x").is_ok());
        assert!(super::ensure_network("file:///srv/plugins/x.git", "x").is_ok());
        let remote = super::ensure_network("https://github.com/a/b.git", "downloading plugins");
        assert_eq!(remote.is_ok(), cfg!(feature = "cloud"));
    }
}

impl Workspace {
    /// `@<agent> task` when `<agent>` names a subagent: the request to hand it the task.
    pub fn agent_mention(&self, input: &str) -> Option<String> {
        let agents = crate::subagents::discover(&self.cwd);
        mention(input, &|name| agents.iter().any(|d| d.name == name))
    }
}

/// `@<agent> task` as a request to hand `task` to `<agent>`, when `known` says it's one.
fn mention(input: &str, known: &dyn Fn(&str) -> bool) -> Option<String> {
    let rest = input.strip_prefix('@')?;
    let (name, task) = rest.split_once(char::is_whitespace)?;
    if task.trim().is_empty() || !known(name) {
        return None;
    }
    Some(format!(
        "Hand this to the `{name}` agent (the task tool, subagent_type \"{name}\") and \
         tell me what it finds:\n\n{}",
        task.trim()
    ))
}

#[cfg(test)]
mod mention_tests {
    #[test]
    fn mentions_name_known_agents_only() {
        let known = |n: &str| n == "explore";
        let text = super::mention("@explore where is auth handled?", &known).unwrap();
        assert!(
            text.contains("subagent_type \"explore\"") && text.ends_with("where is auth handled?")
        );
        assert_eq!(super::mention("@someone hi", &known), None);
        assert_eq!(super::mention("@explore", &known), None);
        assert_eq!(super::mention("email me@explore later", &known), None);
    }
}

/// Whether `input` is a built-in command that only reads (`/review`), so its turn runs
/// as the Plan agent.
impl Workspace {
    pub fn reads_only(&self, input: &str) -> bool {
        let Some(rest) = input.strip_prefix('/') else {
            return false;
        };
        let name = rest.split_whitespace().next().unwrap_or("");
        name == "review" && self.skill("review").is_none()
    }
}

/// The request behind `/review [uncommitted | branch [base] | commit <ref> | pr <n>]`.
fn review_prompt(args: &str) -> String {
    let words: Vec<&str> = args.split_whitespace().collect();
    let (what, how) = match words.as_slice() {
        [] | ["uncommitted"] => (
            "the uncommitted changes".to_owned(),
            "Get them with git_status and git_diff (both staged and unstaged); read new \
             untracked files that belong to the change."
                .to_owned(),
        ),
        ["branch"] | ["branch", ..] => {
            let base = words.get(1).copied().unwrap_or("the default branch");
            (
                format!("this branch's changes against {base}"),
                format!(
                    "Find the merge base with {base} (`git merge-base HEAD {base}`; for the \
                     default branch, try main, then master, then the remote's HEAD) and diff \
                     from it to HEAD. Read the commit messages with git_log for intent."
                ),
            )
        }
        ["commit", reference, ..] => (
            format!("commit {reference}"),
            format!("Read it with git_show {reference}."),
        ),
        ["pr", number, ..] => (
            format!("pull request {number}"),
            format!(
                "Get it with `gh pr view {number}` (title, description) and `gh pr diff \
                 {number}`. If `gh` isn't available or signed in, say so and stop."
            ),
        ),
        other => (
            other.join(" "),
            "Work out from git which changes those are, and review them.".to_owned(),
        ),
    };
    format!(
        "Review {what}. {how}

Read the surrounding code where a change depends on it: a diff alone hides most bugs. \
Then report what you found, most serious first:
- bugs: wrong results, crashes, data loss, races, security holes, broken error handling;
- behaviour that changed in a way callers or users won't expect;
- missing or wrong tests for what changed.
For each finding give `path:line`, what goes wrong and in what situation, and how to fix \
it. Leave out style and naming unless they hide a bug. If you find nothing worth fixing, \
say so plainly; don't invent findings. Don't change any files."
    )
}

const LEARN_PROMPT: &str = "\
The user wants what this session worked out saved as a skill, so a future session can do it again \
without working it out. Use skill_manage:
- If an existing skill covers this kind of task (check the skill list), load it with the skill tool and \
patch it: add the missing steps, fix what was wrong. Otherwise create one, named for the class of task \
(not this instance), with a description that says when to use it.
- Write the procedure that worked, step by step, with the exact commands and paths, then the pitfalls \
(each a general rule plus why). Leave out the story of this session, dead ends that taught nothing, \
and anything that only held on this machine today.
- Keep SKILL.md focused; put long reference material in a support file (write_file, e.g. references/).
- Scope `project` unless it applies in any project.
Then tell the user, in a line or two, what you saved and where.";

const COMMIT_PROMPT: &str = "\
Commit the current changes to git.
1. Look at them with git_status, then git_diff (staged: true if anything is staged; otherwise the unstaged diff).
2. Check git_log for this repository's message style, and match it.
3. Call git_commit once with a clear message: a short subject (under 72 characters, imperative mood), \
then a blank line and a body explaining what changed and why, if that isn't obvious. \
If nothing is staged, set `all: true` to commit the modified tracked files. If there are new untracked files \
that clearly belong in the commit, say so instead of committing, since git_commit doesn't add new files.
Don't change any files. The user approves the commit before it happens; if they deny it, ask what they'd like changed.";

/// The HTTP client every request goes through. Building it fails when the system has
/// no CA certificates (a bare container, say); say so instead of a bare "builder error".
pub fn http_client() -> anyhow::Result<reqwest::Client> {
    crate::network::configure(reqwest::Client::builder())
        .connect_timeout(std::time::Duration::from_secs(20))
        .build()
        .map_err(|error| {
            anyhow::anyhow!(
                "couldn't set up HTTPS ({error:#}). If the system has no CA certificates, \
                 install them (e.g. the ca-certificates package)"
            )
        })
}

/// Answers `prompt` hooks with the session's own model, briefly and without tools.
fn judge(
    endpoint: crate::providers::Endpoint,
    model: String,
    http: reqwest::Client,
) -> crate::hooks::Judge {
    std::sync::Arc::new(move |question: String| {
        let (endpoint, model, http) = (endpoint.clone(), model.clone(), http.clone());
        Box::pin(async move {
            let messages = [crate::providers::Message::user_text(question)];
            let mut sink = |_| {};
            let completion = endpoint
                .complete(
                    &http,
                    crate::providers::ChatRequest {
                        model: &model,
                        system: "You check one event in a coding agent against a rule. Answer only with the JSON asked for.",
                        messages: &messages,
                        tools: &[],
                        effort: crate::providers::Effort::Low,
                        max_tokens: 1_000,
                        compaction: false,
                        clear_tool_results_at: None,
                        web_search: false,

                        sampling: Default::default(),
                    },
                    &mut sink,
                )
                .await?;
            Ok(completion.message.text())
        })
    })
}

#[cfg(test)]
mod review_tests {
    use super::review_prompt;

    #[test]
    fn each_target_says_how_to_get_its_diff() {
        assert!(review_prompt("").starts_with("Review the uncommitted changes."));
        assert!(review_prompt("branch develop").contains("git merge-base HEAD develop"));
        assert!(review_prompt("branch").contains("try main, then master"));
        assert!(review_prompt("commit abc123").contains("git_show abc123"));
        assert!(review_prompt("pr 42").contains("gh pr diff 42"));
        assert!(review_prompt("").contains("Don't change any files."));
    }
}
