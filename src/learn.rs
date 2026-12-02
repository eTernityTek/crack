//! Learning: after a turn, mage looks back over the conversation in the background
//! and keeps what will help later: memories (facts) and skills (procedures).
//!
//! Two counters decide when a review is due: user turns since a memory was last
//! written, and model requests since a skill was last written. Either reaching its
//! threshold starts a review once the answer is in. The review replays the
//! conversation with the same system prompt and tools (so the provider's prompt cache
//! covers it), adds a review request, and may only call memory, skill and read-only
//! tools. The user's next turn stops it. What it changed shows as one notice, and new
//! or changed skills wait for the user's review in the Memory panel, like memories.
//!
//! Skills mage created and nobody has used for a while are archived (moved into
//! `.archive` beside them, which skill discovery skips).

use crate::agent::{AgentEvent, Events, TurnConfig};
use crate::providers::{ChatRequest, Message, Part, Role};
use crate::tools::{ToolContext, ToolMeta};
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use tokio::sync::watch;

/// How often reviews run.
#[derive(Clone, Debug)]
pub struct Settings {
    /// User turns without a memory written before a memory review.
    pub memory_turns: u32,
    /// Model requests without a skill written before a skill review.
    pub skill_steps: u32,
    /// Archive skills mage created after this many days unused (0: never).
    pub archive_days: u64,
}

impl Settings {
    pub fn from_config(config: &crate::config::Config) -> Option<Settings> {
        config.learning.unwrap_or(true).then(|| Settings {
            memory_turns: config.learning_memory_turns.unwrap_or(10).max(1),
            skill_steps: config.learning_skill_steps.unwrap_or(10).max(1),
            archive_days: config.skill_archive_days.unwrap_or(30),
        })
    }
}

/// Which reviews are due.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Due {
    pub memory: bool,
    pub skills: bool,
}

#[derive(Default, serde::Serialize, serde::Deserialize)]
struct Counters {
    turns_since_memory: u32,
    steps_since_skill: u32,
}

/// This session's counters, read from the database the first time (so they carry on
/// after a restart).
fn counters<'a>(state: &'a mut State, session: &str) -> &'a mut Counters {
    state.counters.entry(session.to_owned()).or_insert_with(|| {
        if cfg!(test) {
            return Counters::default();
        }
        crate::store::get()
            .kv(&format!("learn:counters:{session}"))
            .and_then(|v| serde_json::from_str(&v).ok())
            .unwrap_or_default()
    })
}

/// Saves this session's counters (the write happens off this thread).
fn save_counters(state: &State, session: &str) {
    if cfg!(test) {
        return;
    }
    if let Some(c) = state.counters.get(session)
        && let Ok(json) = serde_json::to_string(c)
    {
        crate::store::get().set_kv(&format!("learn:counters:{session}"), json);
    }
}

struct State {
    counters: HashMap<String, Counters>,
    /// Running reviews, by session (with a number to tell them apart): send `true` to
    /// stop one.
    reviews: HashMap<String, (u64, watch::Sender<bool>)>,
    next_review: u64,
}

fn state() -> std::sync::MutexGuard<'static, State> {
    static STATE: OnceLock<Mutex<State>> = OnceLock::new();
    STATE
        .get_or_init(|| {
            Mutex::new(State {
                counters: HashMap::new(),
                reviews: HashMap::new(),
                next_review: 0,
            })
        })
        .lock()
        .unwrap_or_else(|e| e.into_inner())
}

/// A user turn starts: stop this session's review, if one is running, and count it.
pub fn begin_turn(session: &str) {
    stop(session);
    let mut state = state();
    counters(&mut state, session).turns_since_memory += 1;
    save_counters(&state, session);
}

/// Stops this session's review, if one is running.
pub fn stop(session: &str) {
    if let Some((_, stop)) = state().reviews.remove(session) {
        let _ = stop.send(true);
    }
}

/// The model made a request in the main agent's turn.
pub fn note_step(session: &str) {
    let mut state = state();
    counters(&mut state, session).steps_since_skill += 1;
    save_counters(&state, session);
}

/// The model saved, changed or forgot a memory itself.
pub fn wrote_memory(session: &str) {
    let mut state = state();
    counters(&mut state, session).turns_since_memory = 0;
    save_counters(&state, session);
}

fn wrote_skill(session: &str) {
    let mut state = state();
    counters(&mut state, session).steps_since_skill = 0;
    save_counters(&state, session);
}

/// Which reviews are due now; the counters of those that are start again.
fn take_due(session: &str, settings: &Settings, memory: bool) -> Due {
    let mut state = state();
    let c = counters(&mut state, session);
    let due = Due {
        memory: memory && c.turns_since_memory >= settings.memory_turns,
        skills: c.steps_since_skill >= settings.skill_steps,
    };
    if due.memory {
        c.turns_since_memory = 0;
    }
    if due.skills {
        c.steps_since_skill = 0;
    }
    save_counters(&state, session);
    due
}

/// At the end of a turn that finished normally: start a review when one is due, and
/// archive long-unused learned skills (at most once a day per project).
pub fn after_turn(config: &TurnConfig, history: &[Message], ctx: &ToolContext, events: &Events) {
    let Some(settings) = &config.learning else {
        return;
    };
    curate_soon(&ctx.cwd, settings.archive_days);
    // Only after a real answer: the last message is the model's, with no tool calls left.
    let answered = history.last().is_some_and(|m| {
        m.role == Role::Assistant && !m.parts.iter().any(|p| matches!(p, Part::ToolUse { .. }))
    });
    if !answered {
        return;
    }
    // The replay has to fit: near the compaction point, skip it.
    if let Some(window) = config.context_window
        && crate::agent::estimate_tokens(history) as f64 > window as f64 * config.compact_at
    {
        return;
    }
    let due = take_due(&ctx.session_id, settings, ctx.memory);
    if due == Due::default() {
        return;
    }
    spawn_review(
        config.clone(),
        history.to_vec(),
        ctx.clone(),
        events.clone(),
        due,
    );
}

/// Requests a review may make.
const MAX_REVIEW_STEPS: u32 = 16;

fn spawn_review(
    config: TurnConfig,
    history: Vec<Message>,
    ctx: ToolContext,
    events: Events,
    due: Due,
) {
    let (stop_tx, mut stop) = watch::channel(false);
    let session = ctx.session_id.clone();
    let number = {
        let mut state = state();
        state.next_review += 1;
        let number = state.next_review;
        state.reviews.insert(session.clone(), (number, stop_tx));
        number
    };
    tracing::info!(session = %session, memory = due.memory, skills = due.skills, "learning review started");
    crate::runtime::spawn(async move {
        let outcome = tokio::select! {
            outcome = review(&config, history, &ctx, &events, due) => Some(outcome),
            _ = stop.wait_for(|s| *s) => None,
        };
        // A newer review may have replaced this one's entry; take only our own.
        {
            let mut state = state();
            if state
                .reviews
                .get(&session)
                .is_some_and(|(n, _)| *n == number)
            {
                state.reviews.remove(&session);
            }
        }
        match outcome {
            None => tracing::info!(session = %session, "learning review stopped by a new turn"),
            Some(Err(error)) => {
                tracing::warn!(session = %session, "learning review failed: {error:#}")
            }
            Some(Ok(changes)) => {
                tracing::info!(session = %session, changes = changes.len(), "learning review finished");
                if !changes.is_empty() {
                    let _ = events.send(AgentEvent::Notice(format!(
                        "Learned from this session: {}. Review it in the Memory panel.",
                        changes.join(" \u{b7} ")
                    )));
                }
            }
        }
    });
}

/// The review: the conversation, then the request, then a few rounds of tool calls.
/// Returns what it changed, for the notice.
async fn review(
    config: &TurnConfig,
    mut history: Vec<Message>,
    ctx: &ToolContext,
    events: &Events,
    due: Due,
) -> anyhow::Result<Vec<String>> {
    // The same tools as the turn, so the cached prefix is reused; what may run is
    // decided here.
    let specs = crate::agent::turn_specs(config, ctx);
    let offered: HashSet<&str> = specs.iter().map(|s| s.name.as_str()).collect();
    let mut allowed: Vec<&str> =
        ["skill", "search_sessions", "read", "glob", "grep", "list"].to_vec();
    if due.skills {
        allowed.push("skill_manage");
    }
    if due.memory {
        allowed.extend(["remember", "recall"]);
    }
    allowed.retain(|t| offered.contains(t));
    let ctx = ToolContext {
        review: true,
        // Nothing the review does belongs in the turn's undo.
        checkpoint: Default::default(),
        ..ctx.clone()
    };
    history.push(Message::user_text(prompt(due, &allowed)));

    let mut changes = Vec::new();
    // Skills the review has looked at (or made): it patches only those.
    let mut seen: HashSet<String> = HashSet::new();
    let mut spent = crate::providers::Usage::default();
    let mut trimmed = false;
    for _ in 0..MAX_REVIEW_STEPS {
        let mut sink = |_| {};
        let completion = config
            .endpoint
            .complete(
                &ctx.http,
                ChatRequest {
                    model: &config.model,
                    system: &config.system,
                    messages: &history,
                    tools: &specs,
                    effort: config.effort,
                    max_tokens: crate::agent::fit_output(
                        config.max_tokens,
                        config.context_window,
                        crate::agent::estimate_tokens(&history),
                    ),
                    compaction: false,
                    clear_tool_results_at: config.clear_tool_results.then(|| {
                        config
                            .context_window
                            .map_or(100_000, |w| (w / 2).max(50_000))
                    }),
                    web_search: false,
                    sampling: config.caps.sampling(),
                },
                &mut sink,
            )
            .await;
        let completion = match completion {
            Ok(completion) => completion,
            // Too big for the window: drop old tool output from the review's own copy
            // (the user's conversation stays as it is) and try once more.
            Err(error) if crate::providers::is_context_overflow(&error) && !trimmed => {
                trimmed = true;
                let claude = matches!(config.endpoint, crate::providers::Endpoint::Anthropic(_));
                match crate::agent::trim_tool_output(&history, 2, claude) {
                    Some((smaller, _, _)) => {
                        history = smaller;
                        continue;
                    }
                    None => return Err(error),
                }
            }
            Err(error) => return Err(error),
        };
        // Its tokens count in the session's cost, not its context.
        let cost = crate::agent::log_usage(config, &ctx.session_id, &ctx.cwd, &completion.usage);
        let _ = events.send(AgentEvent::SubagentUsage(completion.usage));
        let _ = events.send(AgentEvent::Cost(cost.unwrap_or(0.0)));
        spent.add(completion.usage);
        history.push(completion.message.clone());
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
            // Its last word, for the log: what it changed, or why nothing.
            let said = completion.message.text();
            tracing::info!(
                session = %ctx.session_id,
                input = spent.input_tokens,
                cached = spent.cache_read_tokens,
                output = spent.output_tokens,
                "learning review said: {}",
                said.trim().chars().take(300).collect::<String>()
            );
            break;
        }
        let mut results = Vec::new();
        for (id, name, input) in calls {
            let output = match refusal(&name, &input, &allowed, &seen) {
                Some(why) => {
                    crate::tools::ToolOutput::error(why, crate::tools::title(&name, &input))
                }
                None => crate::tools::run(&name, &input, &ctx, config.agent).await,
            };
            if !output.is_error {
                note_change(&name, &input, &output.meta, &mut seen, &mut changes);
            }
            results.push(Part::ToolResult {
                id,
                content: output.content,
                is_error: output.is_error,
            });
        }
        history.push(Message {
            role: Role::User,
            parts: results,
        });
    }
    Ok(changes)
}

/// Why the review may not make this call, if it may not.
fn refusal(name: &str, input: &Value, allowed: &[&str], seen: &HashSet<String>) -> Option<String> {
    if !allowed.contains(&name) {
        return Some(format!(
            "The review may only use {}. Other tools are refused.",
            allowed.join(", ")
        ));
    }
    if name == "skill_manage" {
        // Skills created earlier in the same batch count as seen.
        let mut seen = seen.clone();
        for op in operations(input) {
            let action = op["action"].as_str().unwrap_or_default();
            let skill = op["name"].as_str().unwrap_or_default();
            match action {
                "delete" => return Some("The review doesn't delete skills.".into()),
                "create" => {
                    seen.insert(skill.to_owned());
                }
                "patch" | "write_file" | "remove_file" if !seen.contains(skill) => {
                    return Some(format!(
                        "Load the skill first (skill {{\"name\": \"{skill}\"}}) and change what's there."
                    ));
                }
                _ => {}
            }
        }
    }
    None
}

/// A `skill_manage` call's operations: its `operations` list, or the call itself.
fn operations(input: &Value) -> Vec<&Value> {
    match input.get("operations").and_then(Value::as_array) {
        Some(list) if !list.is_empty() => list.iter().collect(),
        _ => vec![input],
    }
}

/// Notes what a successful call changed (and which skills the review has seen).
fn note_change(
    name: &str,
    input: &Value,
    _meta: &ToolMeta,
    seen: &mut HashSet<String>,
    changes: &mut Vec<String>,
) {
    let skill = input["name"].as_str().unwrap_or_default().to_owned();
    match name {
        "skill" => {
            seen.insert(skill);
        }
        "read" => {
            // Reading a SKILL.md counts as loading it.
            if let Some(path) = input["path"].as_str().map(Path::new)
                && path.file_name().is_some_and(|f| f == "SKILL.md")
                && let Some(found) = crate::skills::at(path)
            {
                seen.insert(found.name);
            }
        }
        "remember" => changes.push(if input.get("id").and_then(Value::as_i64).is_some() {
            "updated a memory".to_owned()
        } else {
            "saved a memory".to_owned()
        }),
        "skill_manage" => {
            for op in operations(input) {
                let skill = op["name"].as_str().unwrap_or_default().to_owned();
                let change = match op["action"].as_str().unwrap_or_default() {
                    "create" => format!("created the skill {skill}"),
                    _ => format!("improved the skill {skill}"),
                };
                // A skill created and then refined in one go is just created.
                let created = format!("created the skill {skill}");
                seen.insert(skill);
                if !changes.contains(&change) && !changes.contains(&created) {
                    changes.push(change);
                }
            }
        }
        _ => {}
    }
}

const INTRO: &str = "<learning_review>
The user's request is done and they have your answer. This message is a private review that runs in the \
background: the user doesn't see it or your reply. Look back over the conversation above and keep what will make \
future sessions in this project better.";

const MEMORY_GUIDE: &str = "## Memories
Save facts that will matter in later sessions with `remember`:
- what the user prefers or corrected (style, tone, format, workflow), how this project works, decisions and why, \
gotchas that cost time;
- only what this conversation actually showed. Don't turn a one-off request into a standing preference unless the \
user made it general (\"always\", \"from now on\", \"remember\");
- one or two sentences each, written as facts, not as notes to yourself;
- check the <memory> list and `recall` first: when a memory already covers it, update that one (remember with its \
id) rather than adding a near-duplicate;
- `global` only for personal preferences that hold in every project.
Facts go in memories and procedures in skills; one thing goes in one place, never both.";

const SKILL_GUIDE: &str = "## Skills
A skill is a reusable procedure for a class of task. Most sessions that took real work teach something; change \
nothing only when nothing reusable happened, not by default. Signals:
- the user corrected how you work, or your style or format: that's a rule for a skill;
- a non-trivial technique or workflow emerged (a build, test or release recipe, a debugging approach, how this \
codebase does something);
- a skill you loaded was wrong, out of date or missing steps.
In this order of preference:
1. patch a skill that was loaded in this session;
2. patch an existing skill that covers this class of task;
3. add a support file (references/, templates/, scripts/) to an existing skill with skill_manage write_file;
4. create a new skill named for the class of task (`release-crate`, not `fix-issue-123` or an error message), whose \
description says when to use it. Use scope `global` only when it applies outside this project.
Load a skill with the `skill` tool before patching it, and copy the text to replace exactly. Don't delete skills.
How to write it:
- a skill stands on its own: include the commands and paths it needs rather than pointing at memories, \
other skills or this conversation;
- the procedure first: the steps that work, in order;
- a pitfall is a general rule plus one clause of why;
- no dates, issue numbers, quotes or story of this session; the same lesson twice is one rule; fix a wrong sentence \
in place rather than adding one that contradicts it.
Don't capture:
- failures that depend on this machine or a passing state (a network blip, a flaky run, a missing tool);
- claims that a tool or library is broken;
- a fix that didn't work, written up as a best practice;
- one-off stories with nothing to reuse.";

fn prompt(due: Due, allowed: &[&str]) -> String {
    let mut out = String::from(INTRO);
    out.push_str("\n\n");
    if due.memory {
        out.push_str(MEMORY_GUIDE);
        out.push_str("\n\n");
    }
    if due.skills {
        out.push_str(SKILL_GUIDE);
        out.push_str("\n\n");
    }
    out.push_str(&format!(
        "You can use only these tools now: {}. Others are refused. Don't repeat a write that succeeded. When \
         you're done, reply with one line saying what you changed, or \"Nothing to save.\" if nothing was worth \
         keeping.\n</learning_review>",
        allowed.join(", ")
    ));
    out
}

// ---- Skill usage: what mage created, what's used, what needs the user's review ----

const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS skill_usage (
    path TEXT PRIMARY KEY, name TEXT NOT NULL,
    created_by TEXT NOT NULL DEFAULT '', session TEXT NOT NULL DEFAULT '',
    reason TEXT NOT NULL DEFAULT '',
    created INTEGER NOT NULL DEFAULT 0, changed INTEGER NOT NULL DEFAULT 0,
    last_used INTEGER NOT NULL DEFAULT 0, uses INTEGER NOT NULL DEFAULT 0,
    patches INTEGER NOT NULL DEFAULT 0, reviewed INTEGER NOT NULL DEFAULT 1,
    archived INTEGER NOT NULL DEFAULT 0);
";

/// A skill mage created or changed, as the Memory panel lists it.
#[derive(Clone, Debug)]
pub struct Learned {
    pub path: PathBuf,
    pub name: String,
    /// `review` (the background review), `agent` (the model in a turn) or empty
    /// (someone else's skill that mage changed).
    pub created_by: String,
    pub session: String,
    pub reason: String,
    pub changed: i64,
    pub uses: i64,
    pub patches: i64,
    pub reviewed: bool,
}

pub struct SkillLog {
    db: Mutex<Connection>,
}

fn now() -> i64 {
    chrono::Utc::now().timestamp()
}

impl SkillLog {
    pub fn open_at(path: &Path) -> anyhow::Result<SkillLog> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let db = Connection::open(path)?;
        db.busy_timeout(std::time::Duration::from_secs(10))?;
        db.pragma_update(None, "journal_mode", "WAL")?;
        db.execute_batch(SCHEMA)?;
        Ok(SkillLog { db: Mutex::new(db) })
    }

    fn db(&self) -> std::sync::MutexGuard<'_, Connection> {
        self.db.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn used(&self, path: &Path, name: &str) -> anyhow::Result<()> {
        self.db().execute(
            "INSERT INTO skill_usage (path, name, last_used, uses) VALUES (?1, ?2, ?3, 1)
             ON CONFLICT(path) DO UPDATE SET last_used = ?3, uses = uses + 1, archived = 0",
            params![path.display().to_string(), name, now()],
        )?;
        Ok(())
    }

    /// The model created or changed a skill: it waits for the user's review.
    pub fn written(
        &self,
        path: &Path,
        name: &str,
        created_by: Option<&str>,
        session: &str,
        reason: &str,
    ) -> anyhow::Result<()> {
        let t = now();
        self.db().execute(
            "INSERT INTO skill_usage (path, name, created_by, session, reason, created, changed, last_used, reviewed)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?6, ?6, 0)
             ON CONFLICT(path) DO UPDATE SET changed = ?6, patches = patches + 1, reviewed = 0,
                session = ?4, reason = CASE WHEN ?5 = '' THEN reason ELSE ?5 END, archived = 0",
            params![
                path.display().to_string(),
                name,
                created_by.unwrap_or(""),
                session,
                reason,
                t
            ],
        )?;
        Ok(())
    }

    pub fn created_by_mage(&self, path: &Path) -> bool {
        self.db()
            .query_row(
                "SELECT created_by FROM skill_usage WHERE path = ?1",
                [path.display().to_string()],
                |r| r.get::<_, String>(0),
            )
            .optional()
            .ok()
            .flatten()
            .is_some_and(|by| !by.is_empty())
    }

    pub fn archived(&self, path: &Path) -> anyhow::Result<()> {
        self.db().execute(
            "UPDATE skill_usage SET archived = 1 WHERE path = ?1",
            [path.display().to_string()],
        )?;
        Ok(())
    }

    pub fn mark_reviewed(&self, path: &Path) -> anyhow::Result<()> {
        self.db().execute(
            "UPDATE skill_usage SET reviewed = 1 WHERE path = ?1",
            [path.display().to_string()],
        )?;
        Ok(())
    }

    /// Skills mage created or changed under these folders that still exist, the ones
    /// to review first.
    pub fn learned(&self, under: &[PathBuf]) -> anyhow::Result<Vec<Learned>> {
        let db = self.db();
        let mut statement = db.prepare(
            "SELECT path, name, created_by, session, reason, changed, uses, patches, reviewed
             FROM skill_usage WHERE archived = 0 AND (created_by != '' OR patches > 0 OR reviewed = 0)
             ORDER BY reviewed, changed DESC",
        )?;
        let rows = statement.query_map([], |r| {
            Ok(Learned {
                path: PathBuf::from(r.get::<_, String>(0)?),
                name: r.get(1)?,
                created_by: r.get(2)?,
                session: r.get(3)?,
                reason: r.get(4)?,
                changed: r.get(5)?,
                uses: r.get(6)?,
                patches: r.get(7)?,
                reviewed: r.get::<_, i64>(8)? != 0,
            })
        })?;
        Ok(rows
            .flatten()
            .filter(|l| under.iter().any(|d| l.path.starts_with(d)) && l.path.is_file())
            .collect())
    }

    /// Skills mage created under these folders, unused for `days` days.
    fn stale(&self, under: &[PathBuf], days: u64) -> anyhow::Result<Vec<PathBuf>> {
        let cutoff = now() - (days as i64) * 86_400;
        let db = self.db();
        let mut statement = db.prepare(
            "SELECT path FROM skill_usage WHERE created_by != '' AND archived = 0
               AND MAX(created, changed, last_used) < ?1",
        )?;
        let rows = statement.query_map([cutoff], |r| r.get::<_, String>(0))?;
        Ok(rows
            .flatten()
            .map(PathBuf::from)
            .filter(|p| under.iter().any(|d| p.starts_with(d)) && p.is_file())
            .collect())
    }
}

/// The shared skill log (in mage's database).
pub fn log() -> &'static SkillLog {
    static LOG: OnceLock<SkillLog> = OnceLock::new();
    LOG.get_or_init(|| {
        let path = if cfg!(test) {
            std::env::temp_dir().join(format!("mage-test-skills-{}.db", std::process::id()))
        } else {
            crate::config::data_dir().join("mage.db")
        };
        SkillLog::open_at(&path).expect("couldn't open the skill log")
    })
}

static SKILLS_CHANGED: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// Goes up each time mage creates, changes or archives a skill, so a workspace knows
/// to look for skills again.
pub fn skills_generation() -> u64 {
    SKILLS_CHANGED.load(std::sync::atomic::Ordering::Relaxed)
}

fn skills_changed() {
    SKILLS_CHANGED.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
}

/// The `skill` tool loaded a skill.
pub fn skill_used(path: &Path, name: &str) {
    let (path, name) = (path.to_owned(), name.to_owned());
    // Off the async thread; a lost count doesn't matter.
    std::thread::spawn(move || {
        if let Err(error) = log().used(&path, &name) {
            tracing::warn!("couldn't record a skill's use: {error:#}");
        }
    });
}

/// `skill_manage` created (`created`) or changed a skill.
pub fn skill_written(path: &Path, name: &str, ctx: &ToolContext, created: bool, reason: &str) {
    skills_changed();
    let by = created.then_some(if ctx.review { "review" } else { "agent" });
    if let Err(error) = log().written(path, name, by, &ctx.session_id, reason) {
        tracing::warn!("couldn't record a skill change: {error:#}");
    }
    if !ctx.review {
        wrote_skill(&ctx.session_id);
    }
}

pub fn created_by_mage(path: &Path) -> bool {
    log().created_by_mage(path)
}

pub fn skill_archived(path: &Path) {
    skills_changed();
    let _ = log().archived(path);
}

/// The skill folders that belong to this project, and the user's own.
pub fn skill_roots(cwd: &Path) -> Vec<PathBuf> {
    let mut roots = vec![crate::context::project_root(cwd)];
    roots.extend(crate::skills::learned_dir(cwd, true));
    roots
}

/// Archives skills mage created that nobody used for `days` days; at most once a day
/// per project, off the async thread.
fn curate_soon(cwd: &Path, days: u64) {
    if days == 0 {
        return;
    }
    let key = format!("learn:curated:{}", crate::memory::project_key(cwd));
    let last: i64 = crate::store::get()
        .kv(&key)
        .and_then(|v| v.parse().ok())
        .unwrap_or(0);
    if now() - last < 86_400 {
        return;
    }
    crate::store::get().set_kv(&key, now().to_string());
    let cwd = cwd.to_owned();
    std::thread::spawn(move || {
        let stale = log().stale(&skill_roots(&cwd), days).unwrap_or_default();
        for path in stale {
            if let Some(skill) = crate::skills::at(&path) {
                match crate::skills::archive(&skill) {
                    Ok(to) => {
                        tracing::info!(skill = %skill.name, to = %to.display(), "archived an unused learned skill")
                    }
                    Err(error) => {
                        tracing::warn!(skill = %skill.name, "couldn't archive: {error:#}")
                    }
                }
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn counters_trigger_and_reset() {
        let settings = Settings {
            memory_turns: 2,
            skill_steps: 3,
            archive_days: 30,
        };
        let s = "learn-test-counters";
        begin_turn(s);
        note_step(s);
        note_step(s);
        assert_eq!(take_due(s, &settings, true), Due::default());
        begin_turn(s);
        note_step(s);
        assert_eq!(
            take_due(s, &settings, true),
            Due {
                memory: true,
                skills: true
            }
        );
        // Both started again.
        assert_eq!(take_due(s, &settings, true), Due::default());
        // Writing a memory resets its counter; memory off never reviews memories.
        begin_turn(s);
        begin_turn(s);
        wrote_memory(s);
        assert!(!take_due(s, &settings, true).memory);
        begin_turn(s);
        begin_turn(s);
        assert!(!take_due(s, &settings, false).memory);
    }

    #[test]
    fn review_refuses_other_tools_deletes_and_blind_patches() {
        let allowed = ["skill", "skill_manage", "remember"];
        let mut seen = HashSet::new();
        assert!(refusal("bash", &json!({"command": "ls"}), &allowed, &seen).is_some());
        let patch =
            json!({"action": "patch", "name": "deploy", "old_string": "a", "new_string": "b"});
        assert!(refusal("skill_manage", &patch, &allowed, &seen).is_some());
        assert!(
            refusal(
                "skill_manage",
                &json!({"action": "delete", "name": "deploy"}),
                &allowed,
                &seen
            )
            .is_some()
        );
        let mut changes = Vec::new();
        note_change(
            "skill",
            &json!({"name": "deploy"}),
            &ToolMeta::default(),
            &mut seen,
            &mut changes,
        );
        assert!(refusal("skill_manage", &patch, &allowed, &seen).is_none());
        note_change(
            "skill_manage",
            &patch,
            &ToolMeta::default(),
            &mut seen,
            &mut changes,
        );
        note_change(
            "remember",
            &json!({"text": "x"}),
            &ToolMeta::default(),
            &mut seen,
            &mut changes,
        );
        assert_eq!(changes, ["improved the skill deploy", "saved a memory"]);
        // In a batch: a skill created first may be patched, others must be loaded.
        let unseen = json!({"operations": [
            {"action": "create", "name": "fresh", "content": "x"},
            {"action": "patch", "name": "fresh", "old_string": "a", "new_string": "b"}
        ]});
        assert!(refusal("skill_manage", &unseen, &allowed, &HashSet::new()).is_none());
        let blind = json!({"operations": [
            {"action": "create", "name": "fresh", "content": "x"},
            {"action": "remove_file", "name": "other", "file_path": "a.md"}
        ]});
        assert!(refusal("skill_manage", &blind, &allowed, &HashSet::new()).is_some());
        let mut batch_changes = Vec::new();
        note_change(
            "skill_manage",
            &unseen,
            &ToolMeta::default(),
            &mut HashSet::new(),
            &mut batch_changes,
        );
        assert_eq!(batch_changes, ["created the skill fresh"]);
    }

    #[test]
    fn prompt_has_only_the_due_parts() {
        let memory_only = prompt(
            Due {
                memory: true,
                skills: false,
            },
            &["remember"],
        );
        assert!(memory_only.contains("## Memories") && !memory_only.contains("## Skills"));
        let skills_only = prompt(
            Due {
                memory: false,
                skills: true,
            },
            &["skill_manage"],
        );
        assert!(
            skills_only.contains("## Skills")
                && skills_only.contains("only these tools now: skill_manage")
        );
    }

    #[test]
    fn skill_log_tracks_learned_and_stale() {
        let dir = std::env::temp_dir().join(format!("mage-learn-{}", uuid::Uuid::new_v4()));
        let log = SkillLog::open_at(&dir.join("db")).unwrap();
        let skill = dir.join("skills/deploy/SKILL.md");
        std::fs::create_dir_all(skill.parent().unwrap()).unwrap();
        std::fs::write(&skill, "---\nname: deploy\ndescription: d\n---\nsteps").unwrap();
        log.written(&skill, "deploy", Some("review"), "s1", "how deploys work")
            .unwrap();
        assert!(log.created_by_mage(&skill));
        let learned = log.learned(std::slice::from_ref(&dir)).unwrap();
        assert_eq!(learned.len(), 1);
        assert!(!learned[0].reviewed);
        log.mark_reviewed(&skill).unwrap();
        assert!(log.learned(std::slice::from_ref(&dir)).unwrap()[0].reviewed);
        // Not stale yet; a negative age makes everything stale.
        assert!(
            log.stale(std::slice::from_ref(&dir), 30)
                .unwrap()
                .is_empty()
        );
        log.db()
            .execute(
                "UPDATE skill_usage SET created = 0, changed = 0, last_used = 0",
                [],
            )
            .unwrap();
        assert_eq!(
            log.stale(std::slice::from_ref(&dir), 30).unwrap(),
            std::slice::from_ref(&skill)
        );
        // Someone else's skill, only used: not mage's, never stale.
        let theirs = dir.join("skills/theirs/SKILL.md");
        log.used(&theirs, "theirs").unwrap();
        assert!(!log.created_by_mage(&theirs));
        let _ = std::fs::remove_dir_all(dir);
    }
}
