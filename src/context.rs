//! What the model knows about where it runs: the system prompt, environment, and
//! instruction files (AGENTS.md).
//!
//! Instruction files, in order:
//! 1. global: `~/.config/mage/AGENTS.md`, or `~/.claude/CLAUDE.md` when it is absent;
//! 2. project: from the project root (the nearest `.git` above the working directory,
//!    or the working directory itself) down to the working directory, `AGENTS.md` in
//!    each directory, or `CLAUDE.md` where a directory has no AGENTS.md;
//! 3. files listed under `instructions` in the config.

use crate::config::{self, Config};
use crate::skills::Skill;
use crate::tools::Agent;
use std::path::{Path, PathBuf};

const BASE_PROMPT: &str = "\
You are MAGE, an interactive coding agent. You work in the user's project directory \
and help with software engineering: fixing bugs, adding features, refactoring, explaining \
code, running builds and tests.

# How to work
- Use the tools to look before you act. Read files before editing them; search with grep \
and glob rather than guessing paths.
- In shell commands, search with `rg` (ripgrep, always available here) instead of `grep -r` \
or `find | xargs grep`: it skips .gitignore'd files and is much faster.
- Keep changes focused on what was asked, and match the surrounding code style.
- Run the project's build, tests or linters with `bash` when they exist, and fix what \
you broke.
- When calls don't depend on each other (reading several files, independent searches), \
make them together in one response instead of one per step.
- For multi-step work, keep a todo list with `todowrite`.
- Finish the job: the result is working code backed by real tool output. Don't stop at a \
stub, or at a plan you could carry out yourself, and never present output you didn't \
get from a tool. When you're blocked, say so plainly; that beats a made-up result.
- When a skill matches the task, load it with the `skill` tool before starting.
- Do not commit, push, or make other changes visible outside the working tree unless \
the user asks.
- Never run destructive commands (rm -rf on broad paths, git reset --hard, force pushes) \
without being asked.

# Communication
- Be concise and direct. Your output is rendered as Markdown.
- Reference code as `path:line`.
- When you finish, say briefly what changed and anything that remains, including \
failures you could not fix.";

const PLAN_PROMPT: &str = "\
# Plan mode
You are in Plan mode: read-only. You cannot edit files or run shell commands. \
Investigate with the read-only tools and produce a clear, concrete implementation plan \
(files to change, approach, risks, how to verify). Ask clarifying questions when \
requirements are ambiguous. The user will switch to Build mode to carry the plan out.";

/// The nearest directory above `cwd` that holds `.git`, or `cwd` itself.
pub fn project_root(cwd: &Path) -> PathBuf {
    cwd.ancestors()
        .find(|dir| dir.join(".git").exists() || dir.join(".hg").is_dir())
        .unwrap_or(cwd)
        .to_owned()
}

pub fn is_git_repo(cwd: &Path) -> bool {
    cwd.ancestors().any(|dir| dir.join(".git").exists())
}

/// The current branch, read from `.git/HEAD`.
pub fn git_branch(cwd: &Path) -> Option<String> {
    let root = cwd.ancestors().find(|dir| dir.join(".git").exists())?;
    let git = root.join(".git");
    let head_path = if git.is_file() {
        // A worktree: `.git` is a file pointing at the real git dir.
        let text = std::fs::read_to_string(&git).ok()?;
        PathBuf::from(text.strip_prefix("gitdir:")?.trim()).join("HEAD")
    } else {
        git.join("HEAD")
    };
    let head = std::fs::read_to_string(head_path).ok()?;
    let head = head.trim();
    Some(match head.strip_prefix("ref: refs/heads/") {
        Some(branch) => branch.to_owned(),
        None => head.chars().take(8).collect(),
    })
}

#[derive(Clone, Debug)]
pub struct Instruction {
    pub path: PathBuf,
    pub content: String,
}

pub fn instructions(cwd: &Path, config: &Config) -> Vec<Instruction> {
    let mut out = Vec::new();
    let mut push = |path: PathBuf| {
        if let Ok(content) = std::fs::read_to_string(&path)
            && !content.trim().is_empty()
            && !out.iter().any(|i: &Instruction| i.path == path)
        {
            out.push(Instruction { path, content });
        }
    };

    let global = config::global_dir().map(|d| d.join("AGENTS.md"));
    match global.filter(|p| p.is_file()) {
        Some(path) => push(path),
        None => {
            if let Some(home) = dirs::home_dir() {
                push(home.join(".claude/CLAUDE.md"));
            }
        }
    }

    let root = project_root(cwd);
    let mut dirs: Vec<&Path> = Vec::new();
    for dir in cwd.ancestors() {
        dirs.push(dir);
        if dir == root {
            break;
        }
    }
    for dir in dirs.into_iter().rev() {
        let agents = dir.join("AGENTS.md");
        if agents.is_file() {
            push(agents);
        } else {
            push(dir.join("CLAUDE.md"));
        }
    }

    for extra in &config.instructions {
        let path = config::expand_home(extra);
        push(if path.is_absolute() {
            path
        } else {
            cwd.join(path)
        });
    }
    out
}

pub struct SystemPrompt<'a> {
    pub cwd: &'a Path,
    pub agent: Agent,
    pub model: &'a str,
    pub instructions: &'a [Instruction],
    pub skills: &'a [Skill],
    /// Memory tools are offered (`remember`, `recall`, `forget`).
    pub memory: bool,
}

/// For models that tend to describe work instead of doing it (most that aren't Claude).
const ACT_PROMPT: &str = "\n# Acting\n\
Use your tools to do the work; don't describe what you would do. When you say you'll do \
something (\"I'll run the tests\"), make that tool call in the same response. Never end a \
turn promising an action you haven't taken: each response either makes progress with \
tool calls or delivers the finished result.\n";

/// Habits that keep models other than Claude honest about what they verified.
const VERIFY_PROMPT: &str = "\n# Getting it right\n\
- Facts come from tools: arithmetic, file contents, versions, the date, git state and \
command results. Don't work them out in your head or recall them.\n\
- When a search or read comes back empty or partial, try again more broadly before \
concluding something doesn't exist.\n\
- Check prerequisites (the file exists, the dependency is installed, the command is on \
PATH) before relying on them.\n\
- Done means every part of the request is done and checked, not most of it. Read back \
what you changed, and re-run the test or command that shows it works.\n\
- Keep identifiers, paths, strings and numbers exactly as they are; don't tidy what you \
weren't asked to change.\n\
- If something you need is missing or ambiguous and you can't find it with the tools, \
ask instead of guessing.\n";

/// Gemini and Gemma.
const GEMINI_PROMPT: &str = "\n# Working style\n\
- Use absolute paths with the file tools.\n\
- Read a file before changing it; never assume what it contains.\n\
- Check the project's manifest (package.json, Cargo.toml, pyproject.toml…) before using a \
library or import.\n\
- Pass non-interactive flags (`-y`, `--yes`, `CI=1`) so commands don't wait for input.\n\
- Keep text between tool calls short, and carry plans out rather than stopping at them.\n";

/// GPT-5, Codex and the o-series.
const GPT_PROMPT: &str = "\n# Working style\n\
- Lead with the outcome. Between tool calls, write only what adds information; don't \
narrate routine reads.\n\
- Progress notes are for news. Never put the final answer, or a question you need \
answered before going on, in a progress note: end the turn with it.\n\
- A message from the user mid-task adjusts the task; it doesn't replace it.\n\
- Never revert changes you didn't make, and don't run `git reset --hard` or \
`git checkout --` on files.\n\
- Do what was asked; don't take on work beyond the request without saying so.\n";

/// Kimi.
const KIMI_PROMPT: &str = "\n# Working style\n\
- Reply in the language the user writes in.\n\
- Make the smallest change that does what was asked, and keep it simple.\n\
- Ask before any git command that changes history or the remote (commit, push, rebase, \
reset), every time.\n";

/// Claude.
const CLAUDE_PROMPT: &str = "\n# Comments\n\
Match the surrounding code's comment density: where it has none, add none.\n";

/// Which edit tool suits the model (Build mode).
const PATCH_EDITS: &str = "\n# Editing files\n\
Make every edit with `apply_patch`, single-file ones included; use `write` only for whole new \
files.\n";
const REPLACE_EDITS: &str = "\n# Editing files\n\
Use `edit` (exact text replacement) for changes and `write` for new files. If an edit to \
the same place fails twice, read the file again and rewrite the enclosing function, or \
the file, with `write`.\n";

/// The guidance blocks for the model's family, in order.
fn family_prompts(model: &str, agent: Agent) -> Vec<&'static str> {
    use crate::providers::family::{self, Family};
    let family = family::of(model);
    let mut out = Vec::new();
    match family {
        Family::Claude => out.push(CLAUDE_PROMPT),
        Family::Other => {}
        _ => out.push(ACT_PROMPT),
    }
    if matches!(
        family,
        Family::OpenAiReasoning
            | Family::Gpt
            | Family::Grok
            | Family::DeepSeek
            | Family::Kimi
            | Family::Qwen
            | Family::Glm
            | Family::MiniMax
            | Family::Mimo
            | Family::Mistral
    ) {
        out.push(VERIFY_PROMPT);
    }
    match family {
        Family::Gemini | Family::Gemma => out.push(GEMINI_PROMPT),
        Family::OpenAiReasoning => out.push(GPT_PROMPT),
        Family::Kimi => out.push(KIMI_PROMPT),
        _ => {}
    }
    if agent == Agent::Build {
        out.push(if crate::tools::uses_patch(model) {
            PATCH_EDITS
        } else {
            REPLACE_EDITS
        });
    }
    out
}

/// How mage gets better at a project over time.
const LEARNING_PROMPT: &str = "\n# Learning\n\
You keep what you learn for later sessions. Facts (the user's preferences and corrections, how the \
project works, decisions, gotchas) go in memories with `remember`. Procedures go in skills: when you \
work out a non-trivial workflow that will come up again, record it with `skill_manage`, and when a \
skill you loaded was wrong or missing steps, patch it before you finish. `search_sessions` finds how \
something was done in earlier sessions.\n";

/// The same, when memory is off.
const LEARNING_PROMPT_NO_MEMORY: &str = "\n# Learning\n\
You keep the procedures you learn for later sessions as skills: when you work out a non-trivial \
workflow that will come up again, record it with `skill_manage`, and when a skill you loaded was \
wrong or missing steps, patch it before you finish. `search_sessions` finds how something was done \
in earlier sessions.\n";

impl SystemPrompt<'_> {
    pub fn render(&self) -> String {
        let mut out = String::from(BASE_PROMPT);
        out.push_str("\n\n# Environment\n<env>\n");
        out.push_str(&format!("Working directory: {}\n", self.cwd.display()));
        out.push_str(&format!(
            "Project root: {}\n",
            project_root(self.cwd).display()
        ));
        out.push_str(&format!(
            "Is a git repository: {}\n",
            if is_git_repo(self.cwd) { "yes" } else { "no" }
        ));
        if let Some(branch) = git_branch(self.cwd) {
            out.push_str(&format!("Git branch: {branch}\n"));
        }
        if crate::hg::is_hg_repo(self.cwd) {
            out.push_str("Is a Mercurial repository: yes (use the hg_ tools)\n");
        }
        out.push_str(&format!(
            "Platform: {} ({})\n",
            std::env::consts::OS,
            std::env::consts::ARCH
        ));
        out.push_str(&format!(
            "Today's date: {}\n",
            chrono::Local::now().format("%Y-%m-%d")
        ));
        out.push_str(&format!("Model: {}\n</env>\n", self.model));

        let offered: Vec<&Skill> = self.skills.iter().filter(|s| !s.user_only).collect();
        if !offered.is_empty() {
            out.push_str(
                "\n# Skills\nSkills provide specialized instructions for particular tasks. \
                 When a task matches a skill's description, load it with the `skill` tool first.\n<available_skills>\n",
            );
            for skill in offered {
                out.push_str(&format!(
                    "<skill><name>{}</name><description>{}</description></skill>\n",
                    skill.name, skill.description
                ));
            }
            out.push_str("</available_skills>\n");
        }

        for block in family_prompts(self.model, self.agent) {
            out.push_str(block);
        }

        out.push_str(if self.memory {
            LEARNING_PROMPT
        } else {
            LEARNING_PROMPT_NO_MEMORY
        });

        for instruction in self.instructions {
            out.push_str(&format!(
                "\nInstructions from: {}\n{}\n",
                instruction.path.display(),
                instruction.content.trim()
            ));
        }

        if self.agent == Agent::Plan {
            out.push('\n');
            out.push_str(PLAN_PROMPT);
        }
        out
    }
}
