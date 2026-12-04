//! The agent loop: send the conversation, stream the reply, run the tools it asks
//! for, send their results back, until the model stops calling tools.

use crate::providers::{
    ChatRequest, Effort, Endpoint, Message, Part, Role, StopReason, StreamEvent, Usage,
};
use crate::tools::{self, Agent, ToolContext, ToolMeta};
use serde_json::{Value, json};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Instant;
use tokio::sync::{mpsc, watch};

/// How long a subagent waits for an approval before the call is refused. Long enough
/// that a person at the keyboard can still answer; short enough that an unanswered
/// wait ends visibly instead of holding the subagent (and its concurrency slot)
/// forever with only a status line to show for it.
pub const APPROVAL_WAIT: std::time::Duration = std::time::Duration::from_secs(300);

/// What the loop reports, in order. The interface and headless mode both feed these
/// into a [`crate::session::Session`].
#[derive(Clone, Debug)]
pub enum AgentEvent {
    Text(String),
    Thinking(String),
    /// A tool call began streaming.
    ToolStart {
        id: String,
        name: String,
    },
    /// A tool call's input is complete and it is about to run.
    ToolCall {
        id: String,
        name: String,
        input: Value,
    },
    ToolResult {
        id: String,
        is_error: bool,
        meta: ToolMeta,
        content: String,
    },
    /// A message to append to the model history.
    Message(Message),
    Usage(Usage),
    Notice(String),
    /// A tool call is waiting for approval.
    Approval {
        id: String,
        reason: String,
    },
    /// The turn changed files: the snapshots on either side.
    Checkpoint {
        before: String,
        after: String,
        files: Vec<(char, String)>,
    },
    /// What a running subagent is doing, for its `task` call's status line.
    SubagentStatus {
        id: String,
        text: String,
    },
    /// Tokens a subagent used: counted in the session's cost, not its context.
    SubagentUsage(Usage),
    /// What a request cost, in dollars (0 when the price isn't known).
    Cost(f64),
    /// A UserPromptSubmit hook blocked the prompt; take it back out.
    PromptBlocked(String),
    /// Hooks added context to the user's message.
    UserContext(String),
    /// A model named the session (replaces an automatic title, never the user's).
    Title(String),
    /// Text added to the history between steps (news from background work, or a
    /// note the user sent mid-turn, which `aside` holds as they typed it).
    Injected {
        text: String,
        aside: Option<String>,
    },
    /// The model has been asked for a summary to make room (Compacted, or a notice
    /// that it failed, follows).
    Compacting,
    /// The history was replaced by a summary to make room.
    Compacted {
        messages: Vec<Message>,
        before: u64,
    },
    /// Old tool output was replaced with short notes to make room.
    Trimmed {
        messages: Vec<Message>,
        outputs: usize,
        freed: u64,
    },
    Error(String),
    Done {
        interrupted: bool,
        seconds: f32,
    },
}

#[derive(Clone)]
pub struct TurnConfig {
    /// `provider/model`, for the usage log.
    pub model_ref: String,
    /// Prices and limits for the model.
    pub caps: crate::providers::models::ModelCaps,
    pub endpoint: Endpoint,
    /// The user's hooks (`[[hooks.*]]`), with the session id set.
    pub hooks: crate::hooks::Hooks,
    pub model: String,
    pub system: String,
    pub effort: Effort,
    pub agent: Agent,
    pub max_tokens: u32,
    /// Stop after this many model requests (headless runs).
    pub max_steps: Option<u32>,
    /// What may run without asking.
    pub policy: crate::policy::Policy,
    /// "Allow for this session" answers, shared with the tab so they outlive the turn.
    pub session_rules: std::sync::Arc<std::sync::Mutex<Vec<String>>>,
    /// Notes the user sends while the turn runs (`/btw`); each reaches the model before
    /// its next request. What's left when the turn ends is the caller's to send.
    pub asides: std::sync::Arc<std::sync::Mutex<Vec<String>>>,
    /// The permission mode now. It starts as `policy.mode`; the window changes it when
    /// the user switches mode while the turn runs, so the switch applies at once.
    pub live_mode: std::sync::Arc<std::sync::Mutex<crate::policy::Mode>>,
    /// Where to ask for approval; `None` (headless) refuses what would need it.
    pub approvals: Option<mpsc::UnboundedSender<ApprovalRequest>>,
    /// How long to wait for an approval answer before the call is refused. `None`
    /// waits forever (the parent, which can be away); subagents must be finite so a
    /// wait is never invisible and never blocks their slot forever.
    pub approval_timeout: Option<std::time::Duration>,
    /// Lets the model start subagents (`task`); `None` inside a subagent.
    pub subagents: Option<std::sync::Arc<crate::delegate::SubagentEnv>>,
    /// Inside a subagent: its inbox and where `message_main` notes go.
    pub team_link: Option<std::sync::Arc<crate::delegate::Link>>,
    /// The model's context window, when known; compaction needs it.
    pub context_window: Option<u64>,
    /// Compact when the context passes this share of the window.
    pub compact_at: f64,
    /// Trim old tool output when the context passes this share of the window.
    pub trim_at: f64,
    /// How many recent tool results trimming leaves whole.
    pub trim_keep: usize,
    /// Use Claude's server-side compaction when the endpoint offers it.
    pub server_compaction: bool,
    /// Let Claude clear old tool results (context editing) when the endpoint offers it.
    pub clear_tool_results: bool,
    /// Use Anthropic's own web search tool instead of `websearch` (`web_search = "anthropic"`).
    pub server_web_search: bool,
    /// How full the context was at the end of the last turn.
    pub context_tokens: u64,
    /// Review the conversation afterwards for memories and skills (`None`: don't).
    pub learning: Option<crate::learn::Settings>,
    /// Have a model name the session after its first request.
    pub titles: bool,
    /// Models to go on with, in order, when a request to this one fails.
    pub fallbacks: Vec<Fallback>,
    /// The models the `mixture` tool asks, when two or more are configured.
    pub mixture: Option<crate::mixture::Mixture>,
}

impl TurnConfig {
    /// The permission mode now (it can change while the turn runs).
    pub fn mode(&self) -> crate::policy::Mode {
        *self.live_mode.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// The policy, in the permission mode now.
    pub fn policy_now(&self) -> crate::policy::Policy {
        let mut policy = self.policy.clone();
        policy.mode = self.mode();
        policy
    }
}

/// A model to fall back to.
#[derive(Clone)]
pub struct Fallback {
    pub model_ref: String,
    pub endpoint: Endpoint,
    pub model: String,
    pub caps: crate::providers::models::ModelCaps,
}

/// A tool call waiting for the user's yes or no.
pub struct ApprovalRequest {
    pub tool: String,
    pub input: Value,
    pub reason: String,
    /// The rule "allow for this session" would add, e.g. `Bash(cargo test *)`.
    pub suggestion: String,
    pub respond: tokio::sync::oneshot::Sender<crate::policy::Answer>,
}

pub type Events = mpsc::UnboundedSender<AgentEvent>;

/// Runs one user turn to completion. `history` already ends with the user's message.
pub async fn run_turn(
    config: TurnConfig,
    mut history: Vec<Message>,
    tools: ToolContext,
    events: Events,
    mut cancel: watch::Receiver<bool>,
) -> Vec<Message> {
    let started = Instant::now();
    // The bash tool follows the live mode: YOLO runs commands outside the sandbox
    // (subagents inherit this).
    let mut tools = tools;
    tools.live_mode = Some(config.live_mode.clone());
    tracing::info!(model = %config.model_ref, agent = config.agent.name(), session = %tools.session_id, "turn started");
    // The user's turn comes first: a review still going for this session stops.
    crate::learn::begin_turn(&tools.session_id);
    tools.checkpoint.begin_turn();
    // A new session gets a proper name while the first turn runs.
    crate::title::spawn_if_first(&config, &history, &events, &tools.session_id);
    let mut failed = false;
    let mut interrupted = tokio::select! {
        result = turn_loop(&config, &mut history, &tools, &events) => {
            if let Err(error) = result {
                failed = true;
                let message = format!("{error:#}");
                let _ = events.send(AgentEvent::Error(message.clone()));
                // The turn ended in a failure rather than a normal stop.
                let outcome = config.hooks.run("StopFailure", None, json!({"error": message})).await;
                notify(&events, &outcome.notices);
            }
            false
        }
        _ = async {
            // A dropped sender means nobody can cancel: wait forever.
            if cancel.wait_for(|c| *c).await.is_err() {
                std::future::pending::<()>().await;
            }
        } => true,
    };
    if interrupted {
        tools.checkpoint.interrupt();
        // Only a new interrupt should stop the closing snapshot.
        cancel.borrow_and_update();
        // A tool_use without a tool_result makes the next request invalid.
        if let Some(last) = history.last()
            && last.role == Role::Assistant
        {
            let results: Vec<Part> = last
                .parts
                .iter()
                .filter_map(|p| match p {
                    Part::ToolUse { id, .. } => Some(Part::ToolResult {
                        id: id.clone(),
                        content: "Interrupted by the user before this tool finished.".into(),
                        is_error: true,
                    }),
                    _ => None,
                })
                .collect();
            if !results.is_empty() {
                let _ = events.send(AgentEvent::Message(Message {
                    role: Role::User,
                    parts: results,
                }));
            }
        }
    }
    // Even an interrupted turn records what it changed, so it can be undone.
    let tracker = tools.checkpoint.clone();
    let stop = Arc::new(AtomicBool::new(false));
    let flag = stop.clone();
    let mut closing = tokio::task::spawn_blocking(move || tracker.finish_unless(&flag));
    let changes = tokio::select! {
        changes = &mut closing => changes,
        _ = async {
            if cancel.changed().await.is_err() {
                std::future::pending::<()>().await;
            }
        } => {
            interrupted = true;
            stop.store(true, Ordering::SeqCst);
            closing.await
        }
    };
    if let Ok(Some((before, after, files))) = changes {
        let _ = events.send(AgentEvent::Checkpoint {
            before,
            after,
            files,
        });
    }
    tracing::info!(
        interrupted,
        seconds = started.elapsed().as_secs_f32(),
        "turn finished"
    );
    let _ = events.send(AgentEvent::Done {
        interrupted,
        seconds: started.elapsed().as_secs_f32(),
    });
    // After the answer is in: look back over the session for what's worth keeping.
    if !interrupted && !failed {
        crate::learn::after_turn(&config, &history, &tools, &events);
    }
    history
}

/// The tools a turn offers. The learning review sends the same list, so the provider's
/// prompt cache still holds.
pub(crate) fn turn_specs(
    config: &TurnConfig,
    ctx: &ToolContext,
) -> Vec<crate::providers::ToolSpec> {
    let mut specs = tools::specs(config.agent, ctx);
    if let Some(env) = &config.subagents
        && ctx
            .allow
            .as_ref()
            .is_none_or(|a| a.iter().any(|t| t == "task"))
    {
        specs.extend(env.specs(config.agent));
    }
    // `apply_patch` only for the models trained on it.
    // GPT-5 and Codex edit with `apply_patch` alone (they misuse text replacement);
    // everyone else with `edit`.
    if tools::uses_patch(&config.model) {
        specs.retain(|s| s.name != "edit");
    } else {
        specs.retain(|s| s.name != "apply_patch");
    }
    // Claude searches with Anthropic's own tool instead of mage's.
    if config.server_web_search && config.endpoint.is_first_party_claude() {
        specs.retain(|s| s.name != "websearch");
    }
    if let Some(mixture) = &config.mixture
        && !crate::org::get().disables_tool("mixture")
    {
        specs.push(crate::mixture::spec(mixture));
    }
    // A subagent can talk back to the agent that started it.
    if config.team_link.is_some() {
        specs.push(crate::delegate::message_main_spec());
        specs.push(crate::delegate::message_agent_spec());
    }
    specs
}

pub(crate) async fn turn_loop(
    config: &TurnConfig,
    history: &mut Vec<Message>,
    ctx: &ToolContext,
    events: &Events,
) -> anyhow::Result<()> {
    let client = ctx.http.clone();
    // MCP tools this session used before are loaded again (when they come on demand).
    tools::load_mcp(
        &ctx.session_id,
        history
            .iter()
            .flat_map(|m| &m.parts)
            .filter_map(|p| match p {
                Part::ToolUse { name, .. } if name.starts_with("mcp__") => Some(name.clone()),
                _ => None,
            }),
    );
    let mut specs = turn_specs(config, ctx);
    let mut mcp_loaded = tools::mcp_loaded(&ctx.session_id).len();
    let mut steps = 0;
    let mut context = config.context_tokens;
    let mut compact_failed = false;
    // After a trim that freed too little, wait for the context to grow before retrying.
    let mut trim_retry_at = 0u64;
    let mut just_compacted = false;
    let mut stop_continuations = 0;
    let mut overflow_retried = false;
    // Which fallback model the turn moved to (`None`: the chosen one).
    let mut fallback: Option<usize> = None;
    // Replies cut off by the output limit, and turns ended on a promise, that the model
    // was sent back to finish.
    let mut length_continuations = 0;
    let mut stall_nudges = 0;
    // Replies with only thinking (no answer, no call) sent back to act.
    let mut silent_nudges = 0;
    // The sandbox stopped a command: one more reply, without tools, telling the user
    // what to run themselves; then the turn ends.
    let mut final_reply = false;
    // Answers sent back once to fix numbers copied wrong from the notes or Python.
    let mut misquote_nudges = 0;
    // The last tool call made and how many times in a row (repeats mean a loop).
    let mut last_call: Option<(String, usize)> = None;
    // With notes on, lookups (notes searches, recall) made this turn: the same one gives
    // the same answer, so a model alternating between two of them is looping too.
    let notes_on = ctx.config.notes.enabled();
    let mut lookups: std::collections::HashMap<String, usize> = Default::default();

    // Hooks for the start of a session and for the prompt.
    let prompt = history.last().map(|m| m.text()).unwrap_or_default();
    let mut added = Vec::new();
    if history.len() == 1 {
        let outcome = config
            .hooks
            .run(
                "SessionStart",
                Some("startup"),
                json!({"source": "startup"}),
            )
            .await;
        notify(events, &outcome.notices);
        added.extend(outcome.context);
    }
    let outcome = config
        .hooks
        .run("UserPromptSubmit", None, json!({"prompt": prompt}))
        .await;
    notify(events, &outcome.notices);
    if let Some(reason) = outcome.block.or(outcome.stop) {
        let _ = events.send(AgentEvent::PromptBlocked(reason));
        return Ok(());
    }
    added.extend(outcome.context);
    // `@server:uri` resources and a `/server:prompt` the user typed.
    if !ctx.mcp.is_empty() {
        added.extend(ctx.mcp.expand_prompt(&prompt).await);
    }
    // A custom or plugin `/command`.
    {
        // It may run `!` snippets: off the async thread.
        let (prompt, cwd, policy, sandbox) = (
            prompt.clone(),
            ctx.cwd.clone(),
            config.policy.clone(),
            ctx.sandbox.clone(),
        );
        if let Ok(Some(text)) = tokio::task::spawn_blocking(move || {
            crate::commands::expand(&prompt, &cwd, &policy, sandbox.as_ref())
        })
        .await
        {
            added.push(text);
        }
    }
    // `@path` mentions attach files.
    added.extend(tools::expand_file_mentions(&prompt, &ctx.cwd));
    // What earlier sessions saved that bears on this request.
    if ctx.memory {
        let project = crate::memory::project_key(&ctx.cwd);
        let asked = prompt.clone();
        let found = tokio::task::spawn_blocking(move || {
            crate::memory::get().relevant(&project, &asked, 2_000)
        })
        .await
        .ok()
        .and_then(Result::ok)
        .unwrap_or_default();
        added.extend(crate::memory::reminder(&found));
        // And what the outside memory service has (it gives up after a few seconds).
        if let Some(service) = ctx.config.memory_service.name() {
            match crate::memory_service::search(&ctx.config.memory_service, &prompt, 6).await {
                Ok(found) if !found.is_empty() => added.push(format!(
                    "<memory source=\"{service}\">\nWhat {service} remembers that may bear on this (verify before relying on it):\n{}\n</memory>",
                    found.iter().map(|f| format!("- {f}")).collect::<Vec<_>>().join("\n")
                )),
                Ok(_) => {}
                Err(error) => tracing::warn!(error = %format!("{error:#}"), "couldn't search the memory service"),
            }
        }
    }
    // Background shells: what's running and what finished since the last turn.
    added.extend(crate::background::reminder(&ctx.session_id));
    // Subagents: who's working, their notes, and reports not yet seen.
    if config.subagents.is_some() {
        added.extend(crate::delegate::reminder(&crate::delegate::team_key(
            config, ctx,
        )));
    }
    if !added.is_empty() {
        let text = added.join("\n\n");
        if let Some(last) = history.last_mut() {
            last.parts.push(Part::Text { text: text.clone() });
        }
        let _ = events.send(AgentEvent::UserContext(text));
    }

    loop {
        // Tools `mcp_search` loaded join from the next step.
        let loaded_now = tools::mcp_loaded(&ctx.session_id).len();
        if loaded_now != mcp_loaded {
            mcp_loaded = loaded_now;
            specs = turn_specs(config, ctx);
        }
        // A subagent: the main agent's messages arrive before its next request.
        if let Some(link) = &config.team_link
            && let Some(text) = link.take_messages()
        {
            match history.last_mut() {
                Some(last) if last.role == Role::User => {
                    last.parts.push(Part::Text { text: text.clone() })
                }
                _ => history.push(Message::user_text(text.clone())),
            }
            let _ = events.send(AgentEvent::Notice(format!(
                "Message from the main agent: {text}"
            )));
        }
        // The main agent: news from its subagents and background commands arrives between
        // its steps, merged into one message (the turn's first step already has it).
        if steps > 0 && config.subagents.is_some() {
            let news: Vec<String> = [
                crate::delegate::news(&crate::delegate::team_key(config, ctx)),
                crate::background::news(&ctx.session_id),
            ]
            .into_iter()
            .flatten()
            .collect();
            if !news.is_empty() {
                let text = news.join("\n\n");
                inject(history, &text);
                let _ = events.send(AgentEvent::Injected { text, aside: None });
                let _ = events.send(AgentEvent::Notice(
                    "Updates from background work reached the model.".into(),
                ));
            }
        }
        // Notes the user sent while the model worked, before its next request.
        let asides = std::mem::take(&mut *config.asides.lock().unwrap());
        for aside in asides {
            let text = format!(
                "<user_aside>\nThe user sent this while you were working. Take it into account and carry on:\n\n{aside}\n</user_aside>"
            );
            inject(history, &text);
            let _ = events.send(AgentEvent::Injected {
                text,
                aside: Some(aside),
            });
        }
        // Trim old tool output first: it keeps the conversation itself, and one trim
        // costs one prompt-cache rewrite, so it runs in batches well before compacting.
        // Skipped when Claude clears old tool results itself.
        if let Some(window) = config.context_window
            && config.trim_at < config.compact_at
            && context as f64 > window as f64 * config.trim_at
            && context >= trim_retry_at
            && !(config.clear_tool_results && config.endpoint.is_first_party_claude())
        {
            let claude = matches!(config.endpoint, crate::providers::Endpoint::Anthropic(_));
            match trim_tool_output(history, config.trim_keep, claude) {
                Some((trimmed, outputs, freed)) if freed >= window / 20 => {
                    let _ = events.send(AgentEvent::Trimmed {
                        messages: trimmed.clone(),
                        outputs,
                        freed,
                    });
                    *history = trimmed;
                    context = context.saturating_sub(freed);
                }
                _ => trim_retry_at = context + window / 20,
            }
        }
        // Make room before the conversation outgrows the context window.
        if let Some(window) = config.context_window
            && needs_compaction(window, context, config.compact_at, config.max_tokens)
            && history.len() > 1
            && !compact_failed
        {
            let outcome = config
                .hooks
                .run("PreCompact", Some("auto"), json!({"trigger": "auto"}))
                .await;
            notify(events, &outcome.notices);
            let _ = events.send(AgentEvent::Compacting);
            match compact(config, history, &specs, &client).await {
                Ok((summary, usage)) => {
                    record_usage(config, ctx, &usage, events);
                    let _ = events.send(AgentEvent::Compacted {
                        messages: summary.clone(),
                        before: context,
                    });
                    *history = summary;
                    just_compacted = true;
                    let after = config
                        .hooks
                        .run("PostCompact", Some("auto"), json!({"trigger": "auto"}))
                        .await;
                    notify(events, &after.notices);
                }
                Err(error) => {
                    // Don't try again every step; the request may still fit.
                    compact_failed = true;
                    let _ = events.send(AgentEvent::Notice(format!(
                        "Couldn't compact the conversation: {error:#}"
                    )));
                }
            }
        }
        steps += 1;
        if let Some(max) = config.max_steps
            && steps > max
        {
            let _ = events.send(AgentEvent::Notice(format!(
                "Stopped after {max} model requests (--max-steps)."
            )));
            return Ok(());
        }

        let mut sink = |event: StreamEvent| {
            let _ = events.send(match event {
                StreamEvent::Text(text) => AgentEvent::Text(text),
                StreamEvent::Thinking(text) => AgentEvent::Thinking(text),
                StreamEvent::ToolStart { id, name } => AgentEvent::ToolStart { id, name },
            });
        };
        let (endpoint, model, model_ref, caps) = match fallback {
            Some(i) => {
                let f = &config.fallbacks[i];
                (&f.endpoint, &f.model, &f.model_ref, &f.caps)
            }
            None => (
                &config.endpoint,
                &config.model,
                &config.model_ref,
                &config.caps,
            ),
        };
        let request = endpoint.complete(
            &client,
            ChatRequest {
                model,
                system: &config.system,
                messages: history,
                tools: if final_reply { &[] } else { &specs },
                effort: config.effort,
                max_tokens: fit_output(
                    config.max_tokens,
                    config.context_window,
                    context.max(estimate_tokens(history)),
                ),
                compaction: false,
                // Clear old tool results at half the window, well before compacting.
                clear_tool_results_at: config.clear_tool_results.then(|| {
                    config
                        .context_window
                        .map_or(100_000, |w| (w / 2).max(50_000))
                }),
                web_search: config.server_web_search && config.endpoint.is_first_party_claude(),
                sampling: config.caps.sampling(),
            },
            &mut sink,
        );
        // A note sent with ctrl-enter (or /btw) while the model writes stops this reply:
        // the loop goes round, passes the note on, and asks again. Otherwise the note would
        // wait for the reply and its tools, minutes on a slow model.
        let completion = tokio::select! {
            completion = request => completion,
            () = aside_waiting(&config.asides) => {
                let _ = events.send(AgentEvent::Notice(
                    "Stopped the reply to pass on your note; the model starts again with it."
                        .into(),
                ));
                steps -= 1;
                continue;
            }
        };
        let mut completion = match completion {
            Ok(completion) => completion,
            // The prompt no longer fits: compact and try again (once per turn).
            Err(error)
                if crate::providers::is_context_overflow(&error)
                    && !overflow_retried
                    && history.len() > 1 =>
            {
                overflow_retried = true;
                let _ = events.send(AgentEvent::Notice(
                    "The conversation outgrew the model's context; compacting and trying again."
                        .into(),
                ));
                let _ = events.send(AgentEvent::Compacting);
                let (summary, usage) = compact(config, history, &specs, &client).await?;
                record_usage(config, ctx, &usage, events);
                let _ = events.send(AgentEvent::Compacted {
                    messages: summary.clone(),
                    before: context,
                });
                *history = summary;
                just_compacted = true;
                steps -= 1;
                continue;
            }
            // The model failed for good (after its retries): the turn goes on with the next
            // fallback, unless the request itself was wrong.
            Err(error)
                if fallback.map_or(0, |i| i + 1) < config.fallbacks.len()
                    && !request_was_wrong(&error) =>
            {
                let next = fallback.map_or(0, |i| i + 1);
                let reason = format!("{error:#}");
                let reason: String = reason
                    .lines()
                    .next()
                    .unwrap_or("")
                    .chars()
                    .take(160)
                    .collect();
                let _ = events.send(AgentEvent::Notice(format!(
                    "{model_ref} failed ({reason}); carrying on with {}.",
                    config.fallbacks[next].model_ref
                )));
                fallback = Some(next);
                steps -= 1;
                continue;
            }
            Err(error) => return Err(error),
        };
        // Usage counts under the model that answered.
        let (usage_ref, usage_caps) = (model_ref.clone(), *caps);
        // Almost-right tool calls are fixed before the reply is kept, so the history
        // holds what actually ran.
        let mut repair_notes: std::collections::HashMap<String, String> = Default::default();
        for part in &mut completion.message.parts {
            if let Part::ToolUse { id, name, input } = part
                && let Some(fixed) = crate::repair::repair(name, input, &specs)
            {
                tracing::info!(tool = %name, fixed = %fixed.name, "repaired a tool call");
                *name = fixed.name;
                *input = fixed.input;
                if let Some(note) = fixed.note {
                    repair_notes.insert(id.clone(), note);
                }
            }
        }

        let _ = events.send(AgentEvent::Usage(completion.usage));
        if fallback.is_some() {
            let cost = usage_caps.cost(&completion.usage);
            let project = crate::memory::project_key(&ctx.cwd);
            crate::usage::get().record(
                &ctx.session_id,
                &project,
                &usage_ref,
                &completion.usage,
                cost,
            );
            let _ = events.send(AgentEvent::Cost(cost.unwrap_or(0.0)));
        } else {
            record_usage(config, ctx, &completion.usage, events);
        }
        context = completion.usage.context() + completion.usage.output_tokens;
        if just_compacted {
            just_compacted = false;
            if let Some(window) = config.context_window
                && needs_compaction(window, context, config.compact_at, config.max_tokens)
            {
                // The summary alone is too big; compacting again won't help.
                compact_failed = true;
                let _ = events.send(AgentEvent::Notice(
                    "The context is still nearly full after compacting; start a new session soon."
                        .into(),
                ));
            }
        }
        history.push(completion.message.clone());
        let _ = events.send(AgentEvent::Message(completion.message.clone()));
        if final_reply {
            return Ok(());
        }
        if config.team_link.is_none() {
            crate::learn::note_step(&ctx.session_id);
        }

        match &completion.stop {
            StopReason::Refusal(explanation) => {
                let _ = events.send(AgentEvent::Error(format!(
                    "The model declined this request{}",
                    explanation
                        .as_ref()
                        .map(|e| format!(": {e}"))
                        .unwrap_or_else(|| ".".into())
                )));
                return Ok(());
            }
            StopReason::MaxTokens => {
                let _ = events.send(AgentEvent::Notice(
                    "The response hit the output token limit.".into(),
                ));
            }
            // Claude paused a long server-side tool run (web search): send the conversation
            // back as it is and it carries on. No new user message.
            StopReason::Other(reason) if reason == "pause_turn" => continue,
            _ => {}
        }

        let calls: Vec<(String, String, Value)> = completion
            .message
            .parts
            .iter()
            .filter_map(|p| match p {
                Part::ToolUse { id, name, input } => {
                    Some((id.clone(), name.clone(), input.clone()))
                }
                _ => None,
            })
            .collect();
        if calls.is_empty() {
            // A subagent with a message still to read isn't done yet.
            if config.team_link.as_ref().is_some_and(|l| l.has_messages()) {
                continue;
            }
            // Likewise the main agent with a finished subagent or a question it hasn't seen.
            if config.subagents.is_some()
                && crate::delegate::needs_attention(&crate::delegate::team_key(config, ctx))
            {
                continue;
            }
            // Cut off by the output limit: carry on from where it stopped (twice at most).
            if completion.stop == StopReason::MaxTokens && length_continuations < 2 {
                length_continuations += 1;
                let message = Message::user_text(
                    "Your reply was cut off at the output limit. Don't apologize, recap or repeat \
                     yourself: continue exactly where you stopped, and break what's left into \
                     smaller pieces (smaller files, several edits).",
                );
                history.push(message.clone());
                let _ = events.send(AgentEvent::Message(message));
                continue;
            }
            // Ended on a promise ("I'll now run the tests.") without the tool call: ask for
            // the call (twice at most). Claude doesn't do this.
            if stall_nudges < 2
                && crate::providers::family::of(&config.model)
                    != crate::providers::family::Family::Claude
                && let Some(promise) = unkept_promise(&completion.message.text())
            {
                stall_nudges += 1;
                let message = Message::user_text(format!(
                    "You ended with \"{promise}\" but made no tool call. Make the call now; if \
                     you're actually finished, give the final answer instead."
                ));
                history.push(message.clone());
                let _ = events.send(AgentEvent::Message(message));
                continue;
            }
            if misquote_nudges < 1
                && let Some(note) = misquoted(history, &completion.message.text())
            {
                misquote_nudges += 1;
                let message = Message::user_text(note);
                history.push(message.clone());
                let _ = events.send(AgentEvent::Message(message));
                continue;
            }
            // Only thinking: "Let me add some debug prints." and then nothing. The turn
            // would end with no answer; ask once for the call or the answer.
            if silent_nudges < 1
                && completion.message.text().trim().is_empty()
                && let Some(thought) = last_thought(&completion.message)
            {
                silent_nudges += 1;
                let message = Message::user_text(format!(
                    "Your reply was only thinking, ending \"{thought}\", with no answer and no tool \
                     call. If you meant to do something, make that tool call now; otherwise give \
                     your answer."
                ));
                history.push(message.clone());
                let _ = events.send(AgentEvent::Message(message));
                continue;
            }
            // A Stop hook can send the model back to work (a few times at most).
            let outcome = config
                .hooks
                .run(
                    // Inside a subagent its stop is a SubagentStop: the user's Stop hooks are
                    // about their own turns.
                    if config.team_link.is_some() {
                        "SubagentStop"
                    } else {
                        "Stop"
                    },
                    None,
                    json!({"stop_hook_active": stop_continuations > 0}),
                )
                .await;
            notify(events, &outcome.notices);
            match outcome.block {
                Some(reason) if stop_continuations < 3 && outcome.stop.is_none() => {
                    stop_continuations += 1;
                    let message =
                        Message::user_text(format!("A Stop hook asked you to continue: {reason}"));
                    history.push(message.clone());
                    let _ = events.send(AgentEvent::Message(message));
                    continue;
                }
                _ => return Ok(()),
            }
        }
        // Truncated tool input can't be trusted; ask for the call again.
        if completion.stop == StopReason::MaxTokens {
            let results = calls
                .iter()
                .map(|(id, _, _)| Part::ToolResult {
                    id: id.clone(),
                    content: "The response was cut off by max_tokens before this tool call was complete; it was not run. Issue it again, smaller if needed.".into(),
                    is_error: true,
                })
                .collect();
            let message = Message {
                role: Role::User,
                parts: results,
            };
            history.push(message.clone());
            let _ = events.send(AgentEvent::Message(message));
            continue;
        }

        let mut stop_after_tools = false;
        // 1. In order: announce each call, run its PreToolUse hooks, get permission.
        struct Prepared {
            id: String,
            name: String,
            input: Value,
            blocked: bool,
            stop: Option<String>,
            outcome: Option<tools::ToolOutput>,
            hook_permission: Option<crate::hooks::Permission>,
            /// How many times in a row this exact call has now been made (with notes on,
            /// for a lookup, how many times this turn, when that's more).
            repeats: usize,
            /// `repeats` counts calls in a row (not calls this turn).
            in_a_row: bool,
        }
        let mut prepared = Vec::new();
        for (id, name, input) in calls {
            let _ = events.send(AgentEvent::ToolCall {
                id: id.clone(),
                name: name.clone(),
                input: input.clone(),
            });
            let mut input = input;
            let tool_input = crate::hooks::claude_input(&input);
            let pre = config
                .hooks
                .run(
                    "PreToolUse",
                    Some(&name),
                    json!({"tool_input": tool_input, "permission_mode": config.mode().label()}),
                )
                .await;
            notify(events, &pre.notices);
            if let Some(updated) = &pre.updated_input {
                input = crate::hooks::mage_input(updated);
            }
            let (blocked, outcome) = match pre.block {
                Some(reason) => {
                    let refused = tools::ToolOutput::refused(
                        format!("Blocked by a hook: {reason}"),
                        tools::title(&name, &input),
                    );
                    (true, Some(refused))
                }
                None => (false, None),
            };
            let signature = format!("{name}\u{0}{input}");
            let this_turn = if notes_on && crate::notes::is_lookup(&name) {
                let n = lookups.entry(signature.clone()).or_default();
                *n += 1;
                *n
            } else {
                0
            };
            // A model can also fan out (searching every colour name it knows) until the
            // context overflows: past a budget, lookups aren't run.
            let outcome = match outcome {
                None if notes_on
                    && crate::notes::is_lookup(&name)
                    && lookups.values().sum::<usize>() > crate::notes::LOOKUP_BUDGET =>
                {
                    Some(tools::ToolOutput::error(
                        format!(
                            "Not run: that's more than {} lookups this turn. Answer now from what \
                             you found; if the notes and memory don't have it, say it isn't recorded.",
                            crate::notes::LOOKUP_BUDGET
                        ),
                        tools::title(&name, &input),
                    ))
                }
                outcome => outcome,
            };
            let repeats = match &mut last_call {
                Some((last, n)) if *last == signature => {
                    *n += 1;
                    *n
                }
                _ => {
                    last_call = Some((signature, 1));
                    1
                }
            };
            let in_a_row = repeats >= this_turn;
            let repeats = repeats.max(this_turn);
            prepared.push(Prepared {
                id,
                name,
                input,
                blocked,
                stop: pre.stop,
                outcome,
                hook_permission: pre.permission,
                repeats,
                in_a_row,
            });
        }
        // Then permission. In review mode, file changes to different files are asked about
        // together, hunk by hunk across all of them.
        let batch = review_batch(
            config,
            &prepared
                .iter()
                .map(|p| (p.name.as_str(), &p.input, p.outcome.is_some()))
                .collect::<Vec<_>>(),
        );
        if batch.len() >= 2 {
            let items: Vec<(String, String, Value)> = batch
                .iter()
                .map(|&i| {
                    (
                        prepared[i].id.clone(),
                        prepared[i].name.clone(),
                        prepared[i].input.clone(),
                    )
                })
                .collect();
            let answers = permit_batch(config, &items, events).await;
            for (&i, answer) in batch.iter().zip(answers) {
                match answer {
                    Ok(Some((tool, changed))) => {
                        prepared[i].name = tool;
                        prepared[i].input = changed;
                    }
                    Ok(None) => {}
                    Err(refusal) => prepared[i].outcome = Some(refusal),
                }
            }
        }
        for (i, p) in prepared.iter_mut().enumerate() {
            if p.outcome.is_some() || batch.len() >= 2 && batch.contains(&i) {
                continue;
            }
            match permit(config, &p.id, &p.name, &p.input, events, p.hook_permission).await {
                Ok(Some((tool, changed))) => {
                    p.name = tool;
                    p.input = changed;
                }
                Ok(None) => {}
                Err(refusal) => p.outcome = Some(refusal),
            }
        }

        // A fork continues this conversation: everything before the reply that started it.
        let forking = prepared
            .iter()
            .any(|p| p.name == "task" && p.input["subagent_type"] == json!("fork"));
        let snapshot: Vec<Message> = if forking {
            history[..history.len().saturating_sub(1)].to_vec()
        } else {
            Vec::new()
        };
        let snapshot = &snapshot;
        // 2. Run them: subagents all at once (up to the limit), other tools in order.
        let tasks = futures::future::join_all(
            prepared
                .iter()
                .enumerate()
                .filter(|(_, p)| p.outcome.is_none() && is_team_tool(&p.name))
                .map(|(i, p)| async move {
                    let output = match &config.subagents {
                        Some(env) if p.name == "task" => {
                            crate::delegate::run(
                                config, env, ctx, &p.id, &p.input, events, snapshot,
                            )
                            .await
                        }
                        Some(_) => {
                            crate::delegate::team_tool(
                                &p.name,
                                &p.input,
                                &crate::delegate::team_key(config, ctx),
                                config
                                    .subagents
                                    .as_deref()
                                    .map(|env| crate::delegate::Turn {
                                        config,
                                        env,
                                        ctx,
                                        events,
                                    }),
                            )
                            .await
                        }
                        None => tools::ToolOutput::error(
                            "Subagents can't start subagents of their own.",
                            tools::title(&p.name, &p.input),
                        ),
                    };
                    (i, output)
                }),
        );
        let others = async {
            let mut done = Vec::new();
            for (i, p) in prepared
                .iter()
                .enumerate()
                .filter(|(_, p)| p.outcome.is_none() && !is_team_tool(&p.name))
            {
                let output = match (&config.team_link, p.name.as_str()) {
                    (Some(link), "message_main") => crate::delegate::message_main(link, &p.input),
                    (Some(link), "message_agent") => crate::delegate::message_agent(link, &p.input),
                    // What the organisation turned off is refused, whoever would run it.
                    (_, name) if crate::org::get().disables_tool(name) => tools::ToolOutput::error(
                        crate::org::get().refusal(&format!("The {name} tool")),
                        tools::title(name, &p.input),
                    ),
                    (_, "question") => ask_user(config, &p.id, &p.input, events).await,
                    (_, "mixture") if config.mixture.is_some() => {
                        run_mixture(config, ctx, &p.input, events).await
                    }
                    (_, "execute") => run_script(config, ctx, &p.id, &p.input, events).await,
                    _ if p.repeats >= LOOP_REFUSE => tools::ToolOutput::error(
                        format!(
                            "Not run: this is call {} {} with exactly the same input, and it \
                             won't turn out differently. Step back: read the error, check your \
                             assumptions, and try another approach.",
                            p.repeats,
                            if p.in_a_row { "in a row" } else { "this turn" }
                        ),
                        tools::title(&p.name, &p.input),
                    ),
                    _ => tools::run(&p.name, &p.input, ctx, config.agent).await,
                };
                done.push((i, output));
            }
            done
        };
        let (task_outputs, other_outputs) = tokio::join!(tasks, others);
        let mut outputs: Vec<Option<tools::ToolOutput>> =
            prepared.iter_mut().map(|p| p.outcome.take()).collect();
        for (i, output) in task_outputs.into_iter().chain(other_outputs) {
            outputs[i] = Some(output);
        }

        // 3. In order: PostToolUse hooks, then the results.
        let mut results = Vec::new();
        let mut images: Vec<(String, String)> = Vec::new();
        for (p, output) in prepared.into_iter().zip(outputs) {
            let Prepared {
                id,
                name,
                input,
                blocked,
                stop,
                repeats,
                in_a_row,
                ..
            } = p;
            let Some(mut output) = output else { continue };
            // Like Claude Code, PostToolUse runs only for tools that ran (and a failed
            // call is a PostToolUseFailure).
            let post_event = if output.is_error {
                "PostToolUseFailure"
            } else {
                "PostToolUse"
            };
            let post = if blocked {
                crate::hooks::Outcome::default()
            } else {
                config
                    .hooks
                    .run(
                        post_event,
                        Some(&name),
                        json!({
                            "tool_input": crate::hooks::claude_input(&input),
                            "tool_response": {"output": output.content, "is_error": output.is_error},
                        }),
                    )
                    .await
            };
            notify(events, &post.notices);
            // A hook may rewrite an MCP tool's output (third-party data); mage's own tools'
            // output stays as it is.
            if let Some(replacement) = post.updated_output.clone()
                && name.starts_with("mcp__")
            {
                output.content = replacement;
            }
            // What hooks say after a tool goes to the model with its result.
            for note in post.block.iter().chain(&post.context) {
                output.content.push_str(&format!("\n\n[hook] {note}"));
            }
            // A call mage had to fix, and a call going round in circles.
            if let Some(note) = repair_notes.get(&id) {
                output.content.push_str(&format!("\n\n[mage] {note}"));
            }
            if (LOOP_WARN..LOOP_REFUSE).contains(&repeats) {
                output.content.push_str(&format!(
                    "\n\n[mage] You've now made this exact call {repeats} times {}. If it \
                     isn't getting you anywhere, change approach instead of repeating it.",
                    if in_a_row { "in a row" } else { "this turn" }
                ));
            }
            if let Some(reason) = stop.or(post.stop) {
                let _ = events.send(AgentEvent::Notice(format!(
                    "A hook ended the turn: {reason}"
                )));
                stop_after_tools = true;
            }
            // The sandbox refused a write outside the project: only the user can do it.
            // The model gets one reply, without tools, to tell them what to run.
            if name == "bash" && output.content.contains(tools::SANDBOX_BLOCKED) {
                let _ = events.send(AgentEvent::Notice(
                    "The sandbox stopped a command that changes files outside the project; \
                     the model will say what you need to run."
                        .into(),
                ));
                final_reply = true;
            }
            let _ = events.send(AgentEvent::ToolResult {
                id: id.clone(),
                is_error: output.is_error,
                meta: output.meta,
                content: output.content.clone(),
            });
            results.push(Part::ToolResult {
                id,
                content: output.content,
                is_error: output.is_error,
            });
            images.extend(output.images);
        }
        // Images a tool returned (a screenshot, a picture it read) go after the results,
        // in the same message: every provider takes them there.
        for (media_type, data) in images {
            results.push(Part::Image { media_type, data });
        }
        // All results go back in one message.
        let message = Message {
            role: Role::User,
            parts: results,
        };
        history.push(message.clone());
        let _ = events.send(AgentEvent::Message(message));
        if stop_after_tools {
            return Ok(());
        }
    }
}

/// Checks a tool call against the policy and asks the user when it needs a yes.
/// `Err` carries the result the model gets instead of running the tool.
async fn permit(
    config: &TurnConfig,
    id: &str,
    name: &str,
    input: &Value,
    events: &Events,
    hook: Option<crate::hooks::Permission>,
) -> Result<Option<(String, Value)>, tools::ToolOutput> {
    use crate::policy::{Answer, Decision};
    let rules = config.session_rules.lock().unwrap().clone();
    let decision = config
        .policy_now()
        .with_session_rules(&rules)
        .check(name, input);
    // A PreToolUse hook can answer the question (allow) or insist on one (ask);
    // deny rules still win.
    let decision = match (decision, hook) {
        (Decision::Ask(_), Some(crate::hooks::Permission::Allow)) => Decision::Allow,
        (Decision::Allow, Some(crate::hooks::Permission::Ask)) => {
            Decision::Ask("a hook asked for confirmation".into())
        }
        (decision, _) => decision,
    };
    let title = tools::title(name, input);
    let refuse = |text: String| tools::ToolOutput::refused(text, title.clone());
    match decision {
        Decision::Allow => Ok(None),
        Decision::Deny(reason) => {
            denied(config, name, input, &reason, events).await;
            Err(refuse(format!(
                "Not allowed: {reason}. Don't retry this; if you need it, ask the user to change the permission rules."
            )))
        }
        Decision::Ask(reason) => {
            // A PermissionRequest hook can answer for the user (in headless runs too).
            let request = config
                .hooks
                .run(
                    "PermissionRequest",
                    Some(name),
                    json!({"tool_input": crate::hooks::claude_input(input), "reason": reason}),
                )
                .await;
            notify(events, &request.notices);
            match request.permission {
                Some(crate::hooks::Permission::Allow) => {
                    return Ok(request
                        .updated_input
                        .map(|changed| (name.to_owned(), crate::hooks::mage_input(&changed))));
                }
                Some(crate::hooks::Permission::Deny) => {
                    let why = request.block.unwrap_or_else(|| "a hook denied it".into());
                    denied(config, name, input, &why, events).await;
                    return Err(refuse(format!("Not allowed: {why}.")));
                }
                _ => {}
            }
            let Some(approvals) = &config.approvals else {
                if name == "git_commit" {
                    return Err(refuse(
                        "Commits need a person's approval, and this headless run can't ask. Leave the changes uncommitted and tell the user.".into(),
                    ));
                }
                return Err(refuse(format!(
                    "This needs a person's approval ({reason}), and this headless run can't ask. \
                     Work without it, or tell the user which permission rule to add \
                     (`[permissions] allow` in mage's config) or which --permission-mode to use."
                )));
            };
            // Review mode: a patch is shown file by file, hunk by hunk, like edits.
            if name == "apply_patch" && config.mode() == crate::policy::Mode::Review {
                return review_patch(config, id, input, &reason, events, approvals).await;
            }
            let suggestion =
                crate::policy::suggest_rule(name, input, &config.policy.root, &config.policy.cwd);
            // Notification hooks run alongside, without holding up the question.
            let hooks = config.hooks.clone();
            let message = format!("mage needs your permission: {}", tools::title(name, input));
            tokio::spawn(async move {
                hooks
                    .run("Notification", None, json!({"message": message}))
                    .await;
            });
            let (respond, answer) = tokio::sync::oneshot::channel();
            let _ = events.send(AgentEvent::Approval {
                id: id.to_owned(),
                reason: reason.clone(),
            });
            let request = ApprovalRequest {
                tool: name.to_owned(),
                input: input.clone(),
                reason,
                suggestion,
                respond,
            };
            if approvals.send(request).is_err() {
                return Err(refuse(
                    "Couldn't ask for approval; the window is gone.".into(),
                ));
            }
            match wait_for_answer(answer, config.approval_timeout).await {
                Ok(Answer::Once) => Ok(None),
                // Not an answer to a permission prompt: treat it as a no.
                Ok(Answer::Answered(_)) => Err(refuse("The user didn't approve this.".into())),
                Ok(Answer::Session(rule)) | Ok(Answer::Always(rule)) => {
                    config.session_rules.lock().unwrap().push(rule);
                    Ok(None)
                }
                // Only some hunks: write exactly those, and tell the model what was kept.
                Ok(Answer::Partial(selected)) => {
                    match crate::review::proposal(name, input, &config.policy.cwd) {
                        Some(proposal) => Ok(Some((
                            "write".to_owned(),
                            crate::review::partial_input(&proposal, &config.policy.cwd, &selected),
                        ))),
                        None => Ok(None),
                    }
                }
                Ok(Answer::Deny(note)) => {
                    denied(config, name, input, "the user said no", events).await;
                    Err(refuse(match note {
                        Some(note) => format!("The user denied this: {note}"),
                        None => {
                            "The user denied this. Don't retry it; ask what they'd like instead."
                                .into()
                        }
                    }))
                }
                Err(ApprovalWaitError::TimedOut) => {
                    let secs = APPROVAL_WAIT.as_secs();
                    // Tell its parent it is stuck; a reply or a stop still reaches it.
                    if let Some(link) = &config.team_link {
                        link.add_note(
                            "blocked".into(),
                            format!(
                                "Timed out waiting {secs}s for approval on {} — nobody answered; \
                                 work around it if you can, or stop with a note",
                                tools::title(name, input)
                            ),
                        );
                    }
                    Err(refuse(format!(
                        "No one answered the approval prompt within {secs}s. Don't retry it; \
                         work around it if you can, or stop and say what you needed it for."
                    )))
                }
                Err(ApprovalWaitError::Cancelled) => {
                    Err(refuse("The approval was cancelled.".into()))
                }
            }
        }
    }
}

const SUMMARY_PROMPT: &str = "\
Summarize this conversation so that a fresh assistant can continue the work without \
seeing it. Include, under short markdown headings:
- the user's goals and requests (quote exact wording where it matters);
- decisions made and why;
- files read and changed, with paths, and what changed;
- commands run and the results that matter (errors, test results);
- the todo list and anything still open or failing;
- the exact next step.
Be concise but leave out nothing needed to continue. Reply with the summary only.";

/// The end of a message's thinking (its last sentence or so), when it has any.
fn last_thought(message: &Message) -> Option<String> {
    let thinking: String = message
        .parts
        .iter()
        .filter_map(|p| match p {
            Part::Thinking { text, .. } => Some(text.as_str()),
            _ => None,
        })
        .collect();
    let thinking = thinking.trim();
    if thinking.is_empty() {
        return None;
    }
    let tail: Vec<char> = thinking.chars().rev().take(160).collect();
    let tail: String = tail.into_iter().rev().collect();
    let start = tail
        .trim_end_matches(['.', '!', ' '])
        .rfind(['.', '!', '?', '\n'])
        .map_or(0, |i| i + 1);
    Some(tail[start..].trim().to_owned())
}

/// Resolves once the user has sent a note for the running turn.
async fn aside_waiting(asides: &std::sync::Mutex<Vec<String>>) {
    loop {
        if !asides.lock().unwrap_or_else(|e| e.into_inner()).is_empty() {
            return;
        }
        tokio::time::sleep(std::time::Duration::from_millis(200)).await;
    }
}

/// Whether to compact before the next request: the conversation fills `compact_at` of
/// the window, or leaves too little room for a reply (see [`fit_output`]). Without the
/// second test a conversation just under `compact_at` has its replies squeezed to a
/// few thousand tokens and long tool calls (a whole file) get cut off. Too little is
/// under the configured limit, 8k, or an eighth of the window, whichever is least.
pub(crate) fn needs_compaction(
    window: u64,
    context: u64,
    compact_at: f64,
    max_tokens: u32,
) -> bool {
    let wanted = (max_tokens as u64).min(8_192).min(window / 8);
    context as f64 > window as f64 * compact_at
        || (fit_output(u32::MAX, Some(window), context) as u64) < wanted
}

/// The output limit to ask for: the configured one, unless the prompt leaves less room
/// than that in the context window (with a margin for the estimate), in which case what
/// fits, but never under 1,024. Servers refuse a request whose prompt and limit
/// together pass the window.
pub(crate) fn fit_output(max_tokens: u32, window: Option<u64>, prompt: u64) -> u32 {
    let Some(window) = window else {
        return max_tokens;
    };
    let room = (window as f64 * 0.99 - prompt as f64 * 1.15).max(0.0) as u64;
    if room >= max_tokens as u64 {
        max_tokens
    } else {
        room.max(1_024) as u32
    }
}

/// A rough token count (four characters a token), used until the model reports usage.
pub fn estimate_tokens(history: &[Message]) -> u64 {
    let chars: usize = history
        .iter()
        .flat_map(|m| &m.parts)
        .map(|p| match p {
            Part::Text { text } | Part::Thinking { text, .. } => text.len(),
            Part::ToolUse { input, .. } => input.to_string().len(),
            Part::ToolResult { content, .. } => content.len(),
            Part::Compaction { content, .. } => content.len(),
            Part::Server { block } => block.to_string().len(),
            // Providers charge roughly 1,600 tokens for a typical screenshot.
            Part::Image { .. } => 6_400,
        })
        .sum();
    (chars / 4) as u64
}

/// Asks the model for a summary of `history` and returns the history that replaces
/// it: one user message holding the summary and what to do next.
pub async fn compact(
    config: &TurnConfig,
    history: &[Message],
    tools: &[crate::providers::ToolSpec],
    client: &reqwest::Client,
) -> anyhow::Result<(Vec<Message>, Usage)> {
    // The newest plain user message, when the turn has only just begun.
    let latest_request = history
        .last()
        .filter(|m| m.role == Role::User)
        .and_then(|m| {
            let has_results = m.parts.iter().any(|p| matches!(p, Part::ToolResult { .. }));
            (!has_results).then(|| m.text())
        });
    let next = match &latest_request {
        Some(request) => format!("Now handle the user's latest request:\n\n{request}"),
        None => "Continue the task in progress from where the summary ends.".to_owned(),
    };
    // Tokens spent on a server attempt that fell back still count.
    let mut spent = Usage::default();
    if config.server_compaction && config.endpoint.is_first_party_claude() {
        match server_compact(config, history, tools, client).await {
            Ok((Some(block), usage)) => {
                // The block must come first, as an assistant message of its own.
                return Ok((
                    vec![
                        Message {
                            role: Role::Assistant,
                            parts: vec![block],
                        },
                        Message::user_text(next),
                    ],
                    usage,
                ));
            }
            Ok((None, usage)) => {
                tracing::warn!("server compaction returned no block, summarizing here");
                spent.add(usage);
            }
            Err(error) => tracing::warn!("server compaction failed, summarizing here: {error:#}"),
        }
    }
    let mut request_history = history.to_vec();
    // Ask in the last user message when there is one (after tool results), so roles
    // still alternate.
    match request_history.last_mut() {
        Some(last) if last.role == Role::User => last.parts.push(Part::Text {
            text: SUMMARY_PROMPT.to_owned(),
        }),
        _ => request_history.push(Message::user_text(SUMMARY_PROMPT)),
    }
    let mut sink = |_| {};
    let completion = config
        .endpoint
        .complete(
            client,
            ChatRequest {
                model: &config.model,
                system: "You write precise summaries of coding sessions.",
                messages: &request_history,
                tools: &[],
                effort: Effort::Low,
                max_tokens: 16_000,
                compaction: false,
                clear_tool_results_at: None,
                web_search: false,

                sampling: Default::default(),
            },
            &mut sink,
        )
        .await?;
    let mut summary = completion.message.text();
    if summary.trim().is_empty() {
        anyhow::bail!("the model returned an empty summary");
    }
    spent.add(completion.usage);
    // Small models write a few lines for an hour's work (31k tokens → 771), and the
    // session loses its thread. Ask once more for a full one.
    let before = estimate_tokens(history);
    let written = (summary.len() / 4) as u64;
    if too_short(written, before) {
        request_history.push(completion.message.clone());
        request_history.push(Message::user_text(format!(
            "That summary is far too short to continue from (about {written} tokens for a \
             {before}-token session). Write it again in full: every file created or changed and \
             how, the exact errors and commands with their results, decisions made, what works \
             and what doesn't, and the exact next step. Reply with the summary only."
        )));
        let mut sink = |_| {};
        let retry = config
            .endpoint
            .complete(
                client,
                ChatRequest {
                    model: &config.model,
                    system: "You write precise summaries of coding sessions.",
                    messages: &request_history,
                    tools: &[],
                    effort: Effort::Low,
                    max_tokens: 16_000,
                    compaction: false,
                    clear_tool_results_at: None,
                    web_search: false,
                    sampling: Default::default(),
                },
                &mut sink,
            )
            .await;
        if let Ok(retry) = retry {
            spent.add(retry.usage);
            let text = retry.message.text();
            if text.len() > summary.len() {
                summary = text;
            }
        }
    }
    let recent = recent_exchange(history, 6_000);
    Ok((
        vec![Message::user_text(format!(
            "This conversation was compacted to save context. Summary of everything so far:\n\n{summary}\n\n\
             The last messages before compacting, verbatim (tool output shortened):\n\n{recent}\n\n{next}"
        ))],
        spent,
    ))
}

/// A summary under 4% of a session of 8k tokens or more is too thin to work from.
fn too_short(summary_tokens: u64, session_tokens: u64) -> bool {
    session_tokens >= 8_000 && summary_tokens * 25 < session_tokens
}

/// The end of the conversation as plain text, newest last, at most about `limit`
/// characters: what the model was doing just before compacting.
fn recent_exchange(history: &[Message], limit: usize) -> String {
    let mut lines: Vec<String> = Vec::new();
    let mut used = 0;
    for message in history.iter().rev() {
        let who = if message.role == Role::User {
            "user"
        } else {
            "assistant"
        };
        for part in message.parts.iter().rev() {
            let line = match part {
                Part::Text { text } if !text.trim().is_empty() => {
                    format!("[{who}] {}", text.trim())
                }
                Part::ToolUse { name, input, .. } => format!("[assistant called {name}] {input}"),
                Part::ToolResult { content, .. } => {
                    let short: String = content.chars().take(800).collect();
                    let more = if content.chars().count() > 800 {
                        " …"
                    } else {
                        ""
                    };
                    format!("[result] {}{more}", short.trim())
                }
                _ => continue,
            };
            used += line.len();
            if used > limit && !lines.is_empty() {
                lines.reverse();
                return lines.join("\n");
            }
            lines.push(line);
        }
    }
    lines.reverse();
    lines.join("\n")
}

/// Asks Claude to compact the conversation itself (on-demand server compaction) and
/// returns its `compaction` block. Sends the conversation's own system prompt and
/// tools, as the API asks, so the cached prefix is reused.
async fn server_compact(
    config: &TurnConfig,
    history: &[Message],
    tools: &[crate::providers::ToolSpec],
    client: &reqwest::Client,
) -> anyhow::Result<(Option<Part>, Usage)> {
    let mut sink = |_| {};
    let completion = config
        .endpoint
        .complete(
            client,
            ChatRequest {
                model: &config.model,
                system: &config.system,
                messages: history,
                tools,
                effort: config.effort,
                max_tokens: config.max_tokens,
                compaction: true,
                clear_tool_results_at: None,
                web_search: false,

                sampling: config.caps.sampling(),
            },
            &mut sink,
        )
        .await?;
    tracing::info!(
        input = completion.usage.input_tokens,
        output = completion.usage.output_tokens,
        "server compaction"
    );
    let block = completion
        .message
        .parts
        .into_iter()
        .find(|p| matches!(p, Part::Compaction { .. }));
    Ok((block, completion.usage))
}

/// Review mode for `apply_patch`: asks about every file it changes at once, hunk by
/// hunk. All kept runs the patch; some kept writes just those hunks.
async fn review_patch(
    config: &TurnConfig,
    id: &str,
    input: &Value,
    reason: &str,
    events: &Events,
    approvals: &mpsc::UnboundedSender<ApprovalRequest>,
) -> Result<Option<(String, Value)>, tools::ToolOutput> {
    use crate::policy::Answer;
    let title = tools::title("apply_patch", input);
    let refuse = |text: String| tools::ToolOutput::refused(text, title.clone());
    let cwd = &config.policy.cwd;
    // A patch that doesn't apply needs no review: the tool reports why.
    let Ok((planned, _)) = crate::patch::plan(input["patch"].as_str().unwrap_or_default(), cwd)
    else {
        return Ok(None);
    };
    let changes: Vec<Value> = planned
        .iter()
        .map(|file| {
            json!({"tool": "write", "input": {
                "path": tools::display_path(cwd, &file.path),
                "content": file.after.clone().unwrap_or_default(),
            }})
        })
        .collect();
    let _ = events.send(AgentEvent::Approval {
        id: id.to_owned(),
        reason: reason.to_owned(),
    });
    let (respond, answer) = tokio::sync::oneshot::channel();
    let request = ApprovalRequest {
        tool: "review_batch".into(),
        input: json!({ "changes": changes }),
        reason: reason.to_owned(),
        suggestion: String::new(),
        respond,
    };
    if approvals.send(request).is_err() {
        return Err(refuse(
            "Couldn't ask for approval; the window is gone.".into(),
        ));
    }
    match answer.await {
        Ok(Answer::Once) | Ok(Answer::Session(_)) | Ok(Answer::Always(_)) => Ok(None),
        Ok(Answer::Answered(_)) => Err(refuse("The user didn't approve this patch.".into())),
        Ok(Answer::Deny(note)) => {
            denied(config, "apply_patch", input, "the user said no", events).await;
            Err(refuse(match note {
                Some(note) => format!("The user denied this patch: {note}"),
                None => "The user denied this patch. Don't retry it; ask what they'd like instead."
                    .into(),
            }))
        }
        Ok(Answer::Partial(ticks)) => match patch_partial(&planned, &ticks, cwd) {
            Some(input) => Ok(Some(("apply_patch".to_owned(), input))),
            None => Err(refuse(
                "The user rejected every change in this patch. Don't redo it unless they ask."
                    .into(),
            )),
        },
        Err(_) => Err(refuse("The approval was cancelled.".into())),
    }
}

/// A patch the user accepted hunk by hunk (`ticks`, file after file): the input that
/// writes just what they kept, or `None` when they kept nothing.
fn patch_partial(
    planned: &[crate::patch::Planned],
    ticks: &[bool],
    cwd: &std::path::Path,
) -> Option<Value> {
    let mut at = 0;
    let mut writes = Vec::new();
    let mut notes = Vec::new();
    for file in planned {
        let proposal = crate::review::Proposal {
            path: file.path.clone(),
            old: file.before.clone(),
            new: file.after.clone().unwrap_or_default(),
        };
        let n = crate::review::hunks(&proposal.old, &proposal.new).len();
        let mine: Vec<bool> = ticks.iter().skip(at).take(n).copied().collect();
        at += n;
        let shown = tools::display_path(cwd, &file.path);
        if !mine.iter().any(|t| *t) {
            notes.push(format!("{shown}: rejected"));
            continue;
        }
        if mine.iter().all(|t| *t) {
            writes.push(match &file.after {
                Some(text) => json!({"path": shown, "content": text}),
                None => json!({"path": shown, "delete": true}),
            });
            notes.push(format!("{shown}: kept"));
            continue;
        }
        let part = crate::review::partial_input(&proposal, cwd, &mine);
        writes.push(json!({"path": shown, "content": part["content"]}));
        notes.push(format!(
            "{shown}: {}",
            part["__review_note"].as_str().unwrap_or_default()
        ));
    }
    (!writes.is_empty()).then(|| {
        json!({
            "__writes": writes,
            "__review_note": format!(
                "The user reviewed this patch and kept only part of it.\n{}",
                notes.join("\n")
            ),
        })
    })
}

/// Review mode: the calls (by index) whose file changes are asked about together. Two
/// or more edits or writes to different files qualify; when one file is changed twice,
/// each is asked about on its own (the second applies on top of the first).
fn review_batch(config: &TurnConfig, calls: &[(&str, &Value, bool)]) -> Vec<usize> {
    use crate::policy::{Decision, Mode};
    if config.mode() != Mode::Review || config.approvals.is_none() {
        return Vec::new();
    }
    let rules = config.session_rules.lock().unwrap().clone();
    let policy = config.policy_now().with_session_rules(&rules);
    let mut paths = Vec::new();
    let mut batch = Vec::new();
    for (i, (name, input, settled)) in calls.iter().enumerate() {
        if *settled || !matches!(*name, "edit" | "write") {
            continue;
        }
        if !matches!(policy.check(name, input), Decision::Ask(_)) {
            continue;
        }
        let Some(proposal) = crate::review::proposal(name, input, &config.policy.cwd) else {
            continue;
        };
        if paths.contains(&proposal.path) {
            return Vec::new();
        }
        paths.push(proposal.path);
        batch.push(i);
    }
    batch
}

/// Asks once about several file changes (review mode) and splits the answer: each
/// change is applied whole, in part (only its ticked hunks) or not at all.
async fn permit_batch(
    config: &TurnConfig,
    items: &[(String, String, Value)],
    events: &Events,
) -> Vec<Result<Option<(String, Value)>, tools::ToolOutput>> {
    use crate::policy::Answer;
    let refuse = |name: &str, input: &Value, text: &str| {
        Err(tools::ToolOutput::refused(
            text.to_owned(),
            tools::title(name, input),
        ))
    };
    let all = |text: &str| -> Vec<Result<Option<(String, Value)>, tools::ToolOutput>> {
        items.iter().map(|(_, n, i)| refuse(n, i, text)).collect()
    };
    let Some(approvals) = &config.approvals else {
        return all("This needs a person's approval, and this run can't ask.");
    };
    let reason = format!("review mode: {} file changes", items.len());
    for (id, _, _) in items {
        let _ = events.send(AgentEvent::Approval {
            id: id.clone(),
            reason: reason.clone(),
        });
    }
    let changes: Vec<Value> = items
        .iter()
        .map(|(_, name, input)| json!({"tool": name, "input": input}))
        .collect();
    let (respond, answer) = tokio::sync::oneshot::channel();
    let request = ApprovalRequest {
        tool: "review_batch".into(),
        input: json!({ "changes": changes }),
        reason,
        suggestion: String::new(),
        respond,
    };
    if approvals.send(request).is_err() {
        return all("Couldn't ask for approval; the window is gone.");
    }
    match wait_for_answer(answer, config.approval_timeout).await {
        Ok(Answer::Once) | Ok(Answer::Session(_)) | Ok(Answer::Always(_)) => {
            items.iter().map(|_| Ok(None)).collect()
        }
        Ok(Answer::Answered(_)) => all("The user didn't approve these changes."),
        Ok(Answer::Deny(note)) => all(&match note {
            Some(note) => format!("The user denied these changes: {note}"),
            None => {
                "The user denied these changes. Don't retry them; ask what they'd like instead."
                    .into()
            }
        }),
        Ok(Answer::Partial(ticks)) => {
            let cwd = &config.policy.cwd;
            let mut at = 0;
            items
                .iter()
                .map(|(_, name, input)| {
                    let Some(proposal) = crate::review::proposal(name, input, cwd) else {
                        return Ok(None);
                    };
                    let n = crate::review::hunks(&proposal.old, &proposal.new).len();
                    let mine: Vec<bool> = ticks.iter().skip(at).take(n).copied().collect();
                    at += n;
                    if mine.iter().all(|t| *t) {
                        Ok(None)
                    } else if !mine.iter().any(|t| *t) {
                        refuse(
                            name,
                            input,
                            "The user rejected this change. Don't redo it unless they ask.",
                        )
                    } else {
                        Ok(Some((
                            "write".to_owned(),
                            crate::review::partial_input(&proposal, cwd, &mine),
                        )))
                    }
                })
                .collect()
        }
        Err(ApprovalWaitError::TimedOut) => all(
            "No one answered the approval prompt in time; don't retry it, work around it or stop.",
        ),
        Err(ApprovalWaitError::Cancelled) => all("The approval was cancelled."),
    }
}

/// The `execute` tool: runs the script, answering its tool calls like the model's own
/// (repaired, checked against the permission rules, then run).
async fn run_script(
    config: &TurnConfig,
    ctx: &ToolContext,
    id: &str,
    input: &Value,
    events: &Events,
) -> tools::ToolOutput {
    let title = tools::title("execute", input);
    let Some(code) = input["code"].as_str().filter(|c| !c.trim().is_empty()) else {
        return tools::ToolOutput::error("missing code", title);
    };
    let specs = turn_specs(config, ctx);
    let (handle, mut calls) = crate::execute::start(code.to_owned());
    let mut count = 0;
    let mut used: std::collections::BTreeMap<String, usize> = Default::default();
    while let Some(call) = calls.recv().await {
        count += 1;
        let (mut name, mut call_input) = (call.name.clone(), call.input.clone());
        if let Some(fixed) = crate::repair::repair(&name, &call_input, &specs) {
            name = fixed.name;
            call_input = fixed.input;
        }
        let reply = if count > crate::execute::MAX_CALLS {
            Err(format!(
                "a script may make at most {} tool calls",
                crate::execute::MAX_CALLS
            ))
        } else if matches!(
            name.as_str(),
            "execute" | "task" | "question" | "message_main" | "message_agent"
        ) || crate::delegate::TEAM_TOOLS.contains(&name.as_str())
        {
            Err(format!("`{name}` isn't available inside a script"))
        } else if !specs.iter().any(|s| s.name == name) {
            Err(format!("there's no tool `{name}`"))
        } else {
            let inner = format!("{id}-{count}");
            let _ = events.send(AgentEvent::SubagentStatus {
                id: id.to_owned(),
                text: format!("{count} \u{b7} {}", tools::title(&name, &call_input)),
            });
            match permit(config, &inner, &name, &call_input, events, None).await {
                Err(refusal) => Err(refusal.content),
                Ok(changed) => {
                    let (name, call_input) = changed.unwrap_or((name.clone(), call_input));
                    *used.entry(name.clone()).or_default() += 1;
                    let output = tools::run(&name, &call_input, ctx, config.agent).await;
                    if output.is_error {
                        Err(output.content)
                    } else {
                        Ok(output.content)
                    }
                }
            }
        };
        let _ = call.reply.send(reply);
    }
    let result = tokio::task::spawn_blocking(move || handle.join())
        .await
        .ok()
        .and_then(Result::ok)
        .unwrap_or_else(|| Err("the script's thread failed".into()));
    let calls = if used.is_empty() {
        "No tool calls.".to_owned()
    } else {
        format!(
            "Tool calls: {}.",
            used.iter()
                .map(|(n, k)| format!("{n} \u{d7}{k}"))
                .collect::<Vec<_>>()
                .join(", ")
        )
    };
    match result {
        Ok(output) => tools::ToolOutput::ok(
            format!(
                "{}\n\n{calls}",
                if output.trim().is_empty() {
                    "(no output)"
                } else {
                    output.trim_end()
                }
            ),
            tools::ToolMeta {
                kind: tools::DisplayKind::Shell,
                title,
                detail: Some(output),
                link: None,
            },
        ),
        Err(error) => {
            tools::ToolOutput::error(format!("The script failed: {error}\n\n{calls}"), title)
        }
    }
}

/// The `question` tool: shows the model's questions to the user and waits for the
/// answers. Without anyone to ask (a headless run), the model is told to decide.
async fn ask_user(
    config: &TurnConfig,
    id: &str,
    input: &Value,
    events: &Events,
) -> tools::ToolOutput {
    let title = tools::title("question", input);
    if tools::questions(input).is_empty() {
        return tools::ToolOutput::error("Ask at least one question, with options.", title);
    }
    let Some(approvals) = &config.approvals else {
        return tools::ToolOutput::ok(
            "No one can answer questions in this run. Decide yourself, carry on, and say in \
             your answer what you assumed.",
            tools::ToolMeta {
                title,
                ..Default::default()
            },
        );
    };
    let _ = events.send(AgentEvent::Approval {
        id: id.to_owned(),
        reason: "the model is asking you".into(),
    });
    let (respond, answer) = tokio::sync::oneshot::channel();
    let request = ApprovalRequest {
        tool: "question".into(),
        input: input.clone(),
        reason: "the model is asking you".into(),
        suggestion: String::new(),
        respond,
    };
    if approvals.send(request).is_err() {
        return tools::ToolOutput::error("Couldn't ask: the window is gone.", title);
    }
    let text = match answer.await {
        Ok(crate::policy::Answer::Answered(text)) => text,
        _ => "The user skipped these questions. Decide yourself, carry on, and say in your \
              answer what you assumed."
            .to_owned(),
    };
    tools::ToolOutput::ok(
        text,
        tools::ToolMeta {
            title,
            ..Default::default()
        },
    )
}

/// Whether a failed request was refused for what it said (a bad field, a schema), so
/// another model wouldn't fare better.
fn request_was_wrong(error: &anyhow::Error) -> bool {
    let text = format!("{error:#}").to_ascii_lowercase();
    text.contains("http 400") || text.contains("http 422")
}

/// With notes or Python used this turn: a note asking the model to fix the numbers in its
/// answer that are one digit off a number in the tool results.
fn misquoted(history: &[Message], answer: &str) -> Option<String> {
    let turn = history
        .iter()
        .rposition(|m| {
            m.role == crate::providers::Role::User
                && m.parts.iter().any(|p| matches!(p, Part::Text { .. }))
        })
        .unwrap_or(0);
    let mut evidence = String::new();
    let mut used = false;
    for message in &history[turn..] {
        for part in &message.parts {
            match part {
                // The model's own text isn't evidence (the answer may be in the history).
                Part::Text { text } if message.role == crate::providers::Role::User => {
                    evidence.push_str(text)
                }
                // Tool inputs aren't evidence either: `plan` is the model's own sums.
                Part::ToolUse { name, .. } => {
                    used |= name == "search_notes" || name == "run_python";
                }
                Part::ToolResult { content, .. } => evidence.push_str(content),
                _ => {}
            }
            evidence.push('\n');
        }
    }
    let found = crate::notes::misquoted_numbers(answer, &evidence);
    if !used || found.is_empty() {
        return None;
    }
    let list: Vec<String> = found
        .iter()
        .map(|(written, near)| format!("you wrote {written}, but the tool results have {near}"))
        .collect();
    Some(format!(
        "Check your numbers against the tool results: {}. Give your final answer again, with \
         every number exactly as the tools returned it.",
        list.join("; ")
    ))
}

/// The same call this many times in a row gets a warning with its result, and from
/// `LOOP_REFUSE` on it isn't run.
const LOOP_WARN: usize = 3;
const LOOP_REFUSE: usize = 5;

/// The promise a reply ends on when it says it's about to do something ("I'll run the
/// tests now.") rather than finishing; such a reply should have made a tool call.
fn unkept_promise(text: &str) -> Option<String> {
    let text = text.trim();
    if text.is_empty() || text.ends_with('?') {
        return None;
    }
    // The last sentence.
    let last = text
        .trim_end_matches(['.', ':', '…', '!'])
        .rsplit(['.', '!', '?', '\n'])
        .next()
        .unwrap_or(text)
        .trim();
    let lower = last.to_lowercase();
    if lower.contains("let me know") || lower.contains("if you") || lower.contains("would you") {
        return None;
    }
    let promise = regex::Regex::new(
        r"^(ok(ay)?,?\s+|now,?\s+|next,?\s+|first,?\s+|great,?\s+)?(i'll|i will|i'm going to|i am going to|let me|let's|now i'll|i need to)\s+\w+",
    )
    .expect("valid pattern");
    (promise.is_match(&lower) && last.len() <= 200).then(|| last.to_owned())
}

/// `task` and the team tools run concurrently (they may wait on subagents).
/// The `mixture` tool: the models' answers weighed into one, each request's usage
/// logged under its own model.
async fn run_mixture(
    config: &TurnConfig,
    ctx: &ToolContext,
    input: &serde_json::Value,
    events: &Events,
) -> tools::ToolOutput {
    let title = tools::title("mixture", input);
    let Some(mixture) = &config.mixture else {
        return tools::ToolOutput::error("No [mixture] models are set up.".to_owned(), title);
    };
    let question = match crate::mixture::question(input) {
        Ok(q) => q,
        Err(error) => return tools::ToolOutput::error(error.to_string(), title),
    };
    match crate::mixture::run(mixture, question, &ctx.http).await {
        Ok((text, usage)) => {
            let project = crate::memory::project_key(&ctx.cwd);
            let mut spent = 0.0;
            for (model_ref, usage, caps) in usage {
                let cost = caps.cost(&usage);
                spent += cost.unwrap_or(0.0);
                crate::usage::get().record(&ctx.session_id, &project, &model_ref, &usage, cost);
            }
            let _ = events.send(AgentEvent::Cost(spent));
            tools::ToolOutput::ok(
                text,
                tools::ToolMeta {
                    title,
                    ..Default::default()
                },
            )
        }
        Err(error) => tools::ToolOutput::error(format!("{error:#}"), title),
    }
}

fn is_team_tool(name: &str) -> bool {
    name == "task" || crate::delegate::TEAM_TOOLS.contains(&name)
}

/// Tells PermissionDenied hooks a call was refused (by a rule, a hook or the user).
async fn denied(config: &TurnConfig, name: &str, input: &Value, reason: &str, events: &Events) {
    let outcome = config
        .hooks
        .run(
            "PermissionDenied",
            Some(name),
            json!({"tool_input": crate::hooks::claude_input(input), "reason": reason}),
        )
        .await;
    notify(events, &outcome.notices);
}

/// Why an approval wait ended without an answer.
pub(crate) enum ApprovalWaitError {
    /// The answer channel was dropped (the window went away).
    Cancelled,
    /// The timeout elapsed with no answer (subagents only).
    TimedOut,
}

/// Returns once the user has sent the running turn something it hasn't read. Tools that
/// only wait (on subagents) use it to hand the turn back, so the message is read now.
pub async fn aside_arrives(asides: &std::sync::Mutex<Vec<String>>) {
    while asides.lock().unwrap().is_empty() {
        tokio::time::sleep(std::time::Duration::from_millis(200)).await;
    }
}

/// Waits for an approval answer, or until `timeout` elapses. Subagents must have a
/// finite timeout: their approval is visible only in their own status line, so an
/// unanswered wait would otherwise be invisible to the person and to the parent, and
/// would hold the subagent (and its concurrency slot) forever. The parent may leave
/// it `None`, since it is what answers.
async fn wait_for_answer(
    answer: tokio::sync::oneshot::Receiver<crate::policy::Answer>,
    timeout: Option<std::time::Duration>,
) -> Result<crate::policy::Answer, ApprovalWaitError> {
    let answer = match timeout {
        Some(d) => match tokio::time::timeout(d, answer).await {
            Ok(answer) => match answer {
                Ok(answer) => answer,
                Err(_) => return Err(ApprovalWaitError::Cancelled),
            },
            Err(_) => return Err(ApprovalWaitError::TimedOut),
        },
        None => match answer.await {
            Ok(answer) => answer,
            Err(_) => return Err(ApprovalWaitError::Cancelled),
        },
    };
    Ok(answer)
}

/// Shows hook output in the transcript.
fn notify(events: &Events, notices: &[String]) {
    for notice in notices {
        let _ = events.send(AgentEvent::Notice(notice.clone()));
    }
}

/// Logs a request's tokens and cost, and reports the cost to the session.
/// A tiny request with the session's own system prompt, tools and history, so the
/// provider's prompt cache stays warm while the user is away. Its usage is logged.
pub async fn warm_cache(
    config: TurnConfig,
    mut history: Vec<Message>,
    ctx: ToolContext,
) -> anyhow::Result<Usage> {
    let specs = turn_specs(&config, &ctx);
    history.push(Message::user_text(
        "(This is an automatic keep-alive request to keep the prompt cache warm, not a \
         message from the user. Reply with just: ok)",
    ));
    let mut sink = |_: crate::providers::StreamEvent| {};
    let completion = config
        .endpoint
        .complete(
            &ctx.http,
            ChatRequest {
                model: &config.model,
                system: &config.system,
                messages: &history,
                tools: &specs,
                // The same effort: a change to thinking settings would miss the cache.
                effort: config.effort,
                max_tokens: 256,
                compaction: false,
                clear_tool_results_at: None,
                web_search: config.server_web_search && config.endpoint.is_first_party_claude(),
                sampling: config.caps.sampling(),
            },
            &mut sink,
        )
        .await?;
    log_usage(&config, &ctx.session_id, &ctx.cwd, &completion.usage);
    Ok(completion.usage)
}

fn record_usage(config: &TurnConfig, ctx: &ToolContext, usage: &Usage, events: &Events) {
    let cost = log_usage(config, &ctx.session_id, &ctx.cwd, usage);
    let _ = events.send(AgentEvent::Cost(cost.unwrap_or(0.0)));
}

/// Writes a request's tokens and cost to the usage log; returns the cost when the
/// model's price is known.
pub fn log_usage(
    config: &TurnConfig,
    session: &str,
    cwd: &std::path::Path,
    usage: &Usage,
) -> Option<f64> {
    let cost = config.caps.cost(usage);
    let project = crate::memory::project_key(cwd);
    crate::usage::get().record(session, &project, &config.model_ref, usage, cost);
    cost
}

/// How a trimmed tool result starts, so it isn't trimmed twice.
const TRIM_MARK: &str = "[Output trimmed to save context:";
/// Output shorter than this stays: trimming it saves next to nothing.
const TRIM_MIN_CHARS: usize = 600;

/// Replaces the output of every tool result but the `keep` most recent with a short
/// note, keeping the calls themselves (observation masking). Returns the new history,
/// how many outputs were trimmed and roughly how many tokens that frees, or `None` when
/// nothing is worth trimming.
///
/// `drop_thinking` removes thinking from the assistant turns before the last trimmed
/// result: Claude's signed thinking is tied to the exact conversation before it, which
/// trimming changes.
pub fn trim_tool_output(
    history: &[Message],
    keep: usize,
    drop_thinking: bool,
) -> Option<(Vec<Message>, usize, u64)> {
    let results: Vec<(usize, usize)> = history
        .iter()
        .enumerate()
        .flat_map(|(m, message)| {
            message
                .parts
                .iter()
                .enumerate()
                .filter(|(_, p)| matches!(p, Part::ToolResult { .. }))
                .map(move |(p, _)| (m, p))
        })
        .collect();
    let old = results.len().checked_sub(keep).filter(|n| *n > 0)?;
    let mut out = history.to_vec();
    let mut trimmed = 0;
    let mut freed = 0u64;
    let mut last = None;
    for &(m, p) in &results[..old] {
        if let Part::ToolResult { content, .. } = &mut out[m].parts[p]
            && content.len() >= TRIM_MIN_CHARS
            && !content.starts_with(TRIM_MARK)
        {
            let note = format!(
                "{TRIM_MARK} {} lines, {} characters. Run the tool again if you need it.]",
                content.lines().count(),
                content.len()
            );
            freed += (content.len() - note.len()) as u64 / 4;
            *content = note;
            trimmed += 1;
            last = Some(m);
        }
    }
    let last = last?;
    if drop_thinking {
        for message in out[..last].iter_mut().filter(|m| m.role == Role::Assistant) {
            message
                .parts
                .retain(|p| !matches!(p, Part::Thinking { .. }));
        }
    }
    Some((out, trimmed, freed))
}

/// Adds text to the history's last user message, or starts one.
fn inject(history: &mut Vec<Message>, text: &str) {
    match history.last_mut() {
        Some(last) if last.role == Role::User => last.parts.push(Part::Text {
            text: text.to_owned(),
        }),
        _ => history.push(Message::user_text(text.to_owned())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_note_for_the_running_turn_is_noticed_at_once() {
        let asides = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let sender = asides.clone();
        tokio::spawn(async move {
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
            sender.lock().unwrap().push("use port 8080".to_owned());
        });
        tokio::time::timeout(std::time::Duration::from_secs(2), aside_waiting(&asides))
            .await
            .expect("the note was noticed");
    }

    #[test]
    fn notes_answers_misquoting_python_are_sent_back() {
        let turn = |tool: &str, answer: &str| {
            let history = vec![
                Message::user_text("Rent after the rise, with the other costs?"),
                Message {
                    role: Role::Assistant,
                    parts: vec![Part::ToolUse {
                        id: "1".into(),
                        name: tool.into(),
                        input: json!({"plan": "1920 + 296 = 2116", "code": "print(1920 + 296)"}),
                    }],
                },
                Message {
                    role: Role::User,
                    parts: vec![Part::ToolResult {
                        id: "1".into(),
                        content: "2216".into(),
                        is_error: false,
                    }],
                },
                Message {
                    role: Role::Assistant,
                    parts: vec![Part::Text {
                        text: answer.into(),
                    }],
                },
            ];
            misquoted(&history, answer)
        };
        let note = turn("run_python", "It comes to $2,116 a month.").expect("sent back");
        assert!(
            note.contains("you wrote 2,116, but the tool results have 2216"),
            "{note}"
        );
        assert_eq!(turn("run_python", "It comes to $2,216 a month."), None);
        // Only after notes or Python: a coding turn is left alone.
        assert_eq!(turn("bash", "It comes to $2,116 a month."), None);
    }

    /// A conversation of `n` tool calls, each with `size` characters of output.
    fn calls(n: usize, size: usize) -> Vec<Message> {
        let mut history = vec![Message::user_text("go")];
        for i in 0..n {
            history.push(Message {
                role: Role::Assistant,
                parts: vec![
                    Part::Thinking {
                        text: "hmm".into(),
                        signature: Some("sig".into()),
                        redacted: None,
                        model: None,
                    },
                    Part::ToolUse {
                        id: format!("t{i}"),
                        name: "bash".into(),
                        input: json!({"command": "cat log"}),
                    },
                ],
            });
            history.push(Message {
                role: Role::User,
                parts: vec![Part::ToolResult {
                    id: format!("t{i}"),
                    content: "line\n".repeat(size / 5),
                    is_error: false,
                }],
            });
        }
        history
    }

    fn content(message: &Message) -> &str {
        match &message.parts[0] {
            Part::ToolResult { content, .. } => content,
            _ => panic!("not a tool result"),
        }
    }

    #[tokio::test]
    async fn a_patch_accepted_in_part_writes_only_the_kept_hunks() {
        let dir = std::env::temp_dir().join(format!("mage-review-patch-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let old: String = (1..=20).map(|i| format!("line {i}\n")).collect();
        std::fs::write(dir.join("a.txt"), &old).unwrap();
        std::fs::write(dir.join("b.txt"), "keep me\n").unwrap();
        let patch = "*** Begin Patch\n*** Update File: a.txt\n@@\n-line 2\n+LINE 2\n@@\n-line 18\n+LINE 18\n*** Delete File: b.txt\n*** End Patch";
        let (planned, _) = crate::patch::plan(patch, &dir).unwrap();
        // Keep a.txt's first hunk, reject its second and the delete.
        let input = patch_partial(&planned, &[true, false, false], &dir).unwrap();
        let ctx = crate::tools::tests::ctx(&dir);
        let out = crate::patch::tool(&input, &ctx).await.unwrap();
        assert!(out.content.contains("kept only part"), "{}", out.content);
        let now = std::fs::read_to_string(dir.join("a.txt")).unwrap();
        assert!(now.contains("LINE 2\n") && now.contains("line 18\n"));
        assert!(dir.join("b.txt").exists());
        // Nothing kept: nothing to write.
        assert!(patch_partial(&planned, &[false, false, false], &dir).is_none());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn output_limits_fit_the_window() {
        assert_eq!(fit_output(64_000, None, 500_000), 64_000);
        // A 771-token summary of a 31k session is too short; 3k isn't.
        assert!(too_short(771, 31_670));
        assert!(!too_short(3_000, 31_670));
        assert!(!too_short(100, 5_000));
        let thought = Message {
            role: Role::Assistant,
            parts: vec![Part::Thinking {
                text: "The server exits. Let me add some debug prints.".into(),
                signature: None,
                redacted: None,
                model: None,
            }],
        };
        assert_eq!(
            last_thought(&thought).as_deref(),
            Some("Let me add some debug prints.")
        );
        let history = vec![
            Message::user_text("run it"),
            thought,
            Message::user_text("ok"),
        ];
        let recent = recent_exchange(&history, 6_000);
        assert!(
            recent.starts_with("[user] run it") && recent.ends_with("[user] ok"),
            "{recent}"
        );
        // 25,680 of 32,768 is under 80%, but leaves only ~2.9k for a reply: compact.
        assert!(needs_compaction(32_768, 25_680, 0.8, 16_384));
        assert!(!needs_compaction(32_768, 20_000, 0.8, 16_384));
        assert!(!needs_compaction(131_072, 25_680, 0.8, 16_384));
        assert!(needs_compaction(131_072, 106_000, 0.8, 16_384));
        // A small window isn't compacted on every turn.
        assert!(!needs_compaction(8_192, 3_000, 0.8, 16_384));
        assert_eq!(fit_output(64_000, Some(1_000_000), 100_000), 64_000);
        // 200k window, 150k prompt: about 25k left.
        let fitted = fit_output(64_000, Some(200_000), 150_000);
        assert!((20_000..30_000).contains(&fitted), "{fitted}");
        assert_eq!(fit_output(64_000, Some(200_000), 199_000), 1_024);
    }

    #[test]
    fn promises_without_a_call_are_spotted() {
        assert_eq!(
            unkept_promise("The config looks right. Now I'll run the tests to confirm.").as_deref(),
            Some("Now I'll run the tests to confirm")
        );
        assert!(unkept_promise("Let me check the build output:").is_some());
        assert!(unkept_promise("Done: the tests pass.").is_none());
        assert!(unkept_promise("Fixed. Let me know if you want more.").is_none());
        assert!(unkept_promise("Should I also update the docs?").is_none());
        assert!(
            unkept_promise(
                "I'll leave the docs alone, since you didn't ask.\n\nAll 12 tests pass."
            )
            .is_none()
        );
    }

    #[test]
    fn trims_all_but_the_newest_results_and_keeps_the_calls() {
        let history = calls(10, 5_000);
        let (trimmed, outputs, freed) = trim_tool_output(&history, 6, false).unwrap();
        assert_eq!(outputs, 4);
        assert!(freed > 4 * 1_000);
        assert_eq!(trimmed.len(), history.len());
        // Results 0-3 are notes; 4-9 are whole.
        assert!(content(&trimmed[2]).starts_with(TRIM_MARK));
        assert!(content(&trimmed[8]).starts_with(TRIM_MARK));
        assert_eq!(content(&trimmed[10]), content(&history[10]));
        // The calls stay.
        assert!(matches!(trimmed[1].parts[1], Part::ToolUse { .. }));
        // Trimming again finds nothing new.
        assert!(trim_tool_output(&trimmed, 6, false).is_none());
    }

    #[test]
    fn leaves_short_output_and_drops_claude_thinking_only_before_the_cut() {
        assert!(trim_tool_output(&calls(10, 100), 6, false).is_none());
        let (trimmed, _, _) = trim_tool_output(&calls(10, 5_000), 6, true).unwrap();
        let thinking = |m: &Message| m.parts.iter().any(|p| matches!(p, Part::Thinking { .. }));
        // The last trimmed result is message 8; thinking before it goes, after it stays.
        assert!(!thinking(&trimmed[7]));
        assert!(thinking(&trimmed[9]));
        assert!(thinking(&trimmed[19]));
    }

    #[test]
    fn asides_join_the_tool_results_and_the_tab_mirrors_them() {
        let mut history = calls(1, 10);
        inject(&mut history, "btw: use tabs");
        // Added to the pending tool results, not a new message: providers want
        // results right after their calls.
        assert_eq!(history.len(), 3);
        assert!(matches!(&history[2].parts[1], Part::Text { text } if text == "btw: use tabs"));

        // The tab's copy of the history gets the same text, and the transcript shows
        // what the user typed.
        let mut session = crate::session::Session::new(&std::env::temp_dir());
        session.messages = calls(1, 10);
        session.apply(
            &AgentEvent::Injected {
                text: "btw: use tabs".into(),
                aside: Some("use tabs".into()),
            },
            Agent::Build,
            "m",
        );
        assert_eq!(json!(session.messages), json!(history));
        assert!(matches!(
            session.entries.last(),
            Some(crate::session::Entry::Aside { text }) if text == "use tabs"
        ));

        // After an answer (no pending results) it starts a new user message.
        let mut answered = vec![
            Message::user_text("go"),
            Message {
                role: Role::Assistant,
                parts: vec![Part::Text { text: "ok".into() }],
            },
        ];
        inject(&mut answered, "and another thing");
        assert_eq!(answered.len(), 3);
        assert_eq!(answered[2].role, Role::User);
    }
}
