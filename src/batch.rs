//! `mage batch`: many prompts, run headless side by side, each kept as a transcript.
//!
//! The input is a text file (one prompt a line) or JSON lines (`{"id": …, "prompt": …}`).
//! Each prompt runs as `mage run --format json` in the project, or in a git worktree
//! of its own with `--worktrees` (so parallel edits don't collide; each one's changes are
//! saved as a patch). For every prompt the output folder gets the session as mage JSON
//! (`mage import` reads it back) and as a ShareGPT conversation (`from`/`value`
//! turns, the shape fine-tuning tools read), and `results.jsonl` sums them up.

use crate::providers::{Part, Role};
use serde_json::{Value, json};
use std::io::{BufRead, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

pub struct Options {
    pub input: PathBuf,
    pub project: PathBuf,
    pub out: PathBuf,
    pub parallel: usize,
    pub worktrees: bool,
    /// Passed through to each `mage run` (`-m`, `--permission-mode`, `--max-steps`, …).
    pub run_args: Vec<String>,
}

struct Job {
    id: String,
    prompt: String,
}

fn read_jobs(path: &Path) -> anyhow::Result<Vec<Job>> {
    let text =
        std::fs::read_to_string(path).map_err(|e| anyhow::anyhow!("{}: {e}", path.display()))?;
    let mut jobs = Vec::new();
    for (n, line) in text.lines().enumerate() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let (id, prompt) = match serde_json::from_str::<Value>(line) {
            Ok(Value::Object(o)) => (
                o.get("id").map(|v| {
                    v.as_str()
                        .map(str::to_owned)
                        .unwrap_or_else(|| v.to_string())
                }),
                o.get("prompt")
                    .and_then(Value::as_str)
                    .map(str::to_owned)
                    .ok_or_else(|| {
                        anyhow::anyhow!(
                            "{}:{}: a JSON line needs a \"prompt\"",
                            path.display(),
                            n + 1
                        )
                    })?,
            ),
            _ => (None, line.to_owned()),
        };
        let id = id.unwrap_or_else(|| format!("{:04}", jobs.len() + 1));
        let id: String = id
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || matches!(c, '-' | '_') {
                    c
                } else {
                    '_'
                }
            })
            .collect();
        jobs.push(Job { id, prompt });
    }
    if jobs.is_empty() {
        anyhow::bail!("{} has no prompts", path.display());
    }
    Ok(jobs)
}

/// Runs the batch; returns how many prompts failed.
pub fn run(options: Options) -> anyhow::Result<usize> {
    let jobs = read_jobs(&options.input)?;
    std::fs::create_dir_all(&options.out)?;
    let total = jobs.len();
    eprintln!(
        "Running {total} prompt(s), {} at a time, into {}",
        options.parallel.max(1),
        options.out.display()
    );
    let queue = Arc::new(Mutex::new(
        jobs.into_iter().collect::<std::collections::VecDeque<_>>(),
    ));
    let results = Arc::new(Mutex::new(std::fs::File::create(
        options.out.join("results.jsonl"),
    )?));
    let failed = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let done = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let options = Arc::new(options);
    let workers: Vec<_> = (0..options.parallel.clamp(1, 32))
        .map(|_| {
            let (queue, results, failed, done, options) = (
                queue.clone(),
                results.clone(),
                failed.clone(),
                done.clone(),
                options.clone(),
            );
            std::thread::spawn(move || {
                loop {
                    let Some(job) = queue.lock().unwrap_or_else(|e| e.into_inner()).pop_front()
                    else {
                        break;
                    };
                    let started = std::time::Instant::now();
                    let summary = match run_one(&job, &options) {
                        Ok(summary) => summary,
                        Err(error) => {
                            json!({"id": job.id, "ok": false, "error": format!("{error:#}")})
                        }
                    };
                    if summary["ok"] != true {
                        failed.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    }
                    let n = done.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1;
                    eprintln!(
                        "[{n}/{total}] {} {} ({:.0}s)",
                        job.id,
                        if summary["ok"] == true {
                            "done"
                        } else {
                            "failed"
                        },
                        started.elapsed().as_secs_f32()
                    );
                    let mut file = results.lock().unwrap_or_else(|e| e.into_inner());
                    let _ = writeln!(file, "{summary}");
                }
            })
        })
        .collect();
    for worker in workers {
        let _ = worker.join();
    }
    Ok(failed.load(std::sync::atomic::Ordering::Relaxed))
}

fn run_one(job: &Job, options: &Options) -> anyhow::Result<Value> {
    let worktree = if options.worktrees {
        Some(crate::delegate::Worktree::create(
            &options.project,
            &format!("batch-{}", job.id),
        )?)
    } else {
        None
    };
    let dir = worktree
        .as_ref()
        .map_or(options.project.as_path(), |w| w.dir());
    let exe = std::env::current_exe().unwrap_or_else(|_| PathBuf::from("mage"));
    let mut child = std::process::Command::new(exe)
        .arg("-C")
        .arg(dir)
        .args([
            "run",
            "--format",
            "json",
            "--title",
            &format!("batch {}", job.id),
        ])
        .args(&options.run_args)
        .arg(&job.prompt)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()?;
    let stdout = child.stdout.take().expect("piped");
    let mut done = Value::Null;
    let mut errors = Vec::new();
    for line in std::io::BufReader::new(stdout).lines() {
        let Ok(line) = line else { break };
        let Ok(event) = serde_json::from_str::<Value>(&line) else {
            continue;
        };
        match event["type"].as_str() {
            Some("done") => done = event,
            Some("error") => errors.push(event["text"].as_str().unwrap_or_default().to_owned()),
            _ => {}
        }
    }
    let status = child.wait()?;
    let stderr = child
        .stderr
        .take()
        .map(|mut e| {
            let mut text = String::new();
            let _ = std::io::Read::read_to_string(&mut e, &mut text);
            text
        })
        .unwrap_or_default();
    let mut summary = json!({
        "id": job.id,
        "ok": status.success() && done.is_object() && errors.is_empty(),
        "exit": status.code(),
        "session": done["session"],
        "model": done["model"],
        "seconds": done["seconds"],
        "cost": done["cost"],
        "usage": done["usage"],
        "result": done["result"],
    });
    if !errors.is_empty() {
        summary["errors"] = json!(errors);
    }
    if !done.is_object() {
        summary["error"] = json!(
            stderr
                .trim()
                .lines()
                .last()
                .unwrap_or("the run ended without finishing")
        );
    }
    if let Some(id) = done["session"].as_str() {
        // A separate `mage export` reads the session as the run left it.
        let file = options.out.join(format!("{}.json", job.id));
        let exported = std::process::Command::new(
            std::env::current_exe().unwrap_or_else(|_| PathBuf::from("mage")),
        )
        .arg("-C")
        .arg(dir)
        .args(["export", id, "json"])
        .arg(&file)
        .stdin(std::process::Stdio::null())
        .output()?;
        if !exported.status.success() {
            anyhow::bail!(
                "couldn't export {id}: {} (the run said: {})",
                String::from_utf8_lossy(&exported.stderr).trim(),
                stderr.trim()
            );
        }
        let session: crate::session::Session =
            serde_json::from_str(&std::fs::read_to_string(&file)?)?;
        std::fs::write(
            options.out.join(format!("{}.sharegpt.json", job.id)),
            serde_json::to_string_pretty(&sharegpt(&session))?,
        )?;
    }
    if let Some(worktree) = &worktree {
        let patch = worktree.changes().unwrap_or_default();
        if !patch.trim().is_empty() {
            let file = options.out.join(format!("{}.patch", job.id));
            std::fs::write(&file, patch)?;
            summary["patch"] = json!(file.display().to_string());
        }
    }
    Ok(summary)
}

/// The conversation as ShareGPT turns: `system`, `human`, `gpt` (with its tool calls as
/// `<tool_call>` blocks) and `tool` (results).
pub fn sharegpt(session: &crate::session::Session) -> Value {
    let mut turns = Vec::new();
    for message in &session.messages {
        let mut text = String::new();
        let mut results = Vec::new();
        for part in &message.parts {
            match part {
                Part::Text { text: t } => text.push_str(t),
                Part::ToolUse { name, input, .. } => text.push_str(&format!(
                    "\n<tool_call>\n{}\n</tool_call>",
                    json!({"name": name, "arguments": input})
                )),
                Part::ToolResult {
                    content, is_error, ..
                } => results.push(json!({
                    "from": "tool",
                    "value": if *is_error { format!("(error) {content}") } else { content.clone() },
                })),
                Part::Image { .. } => text.push_str("[image]"),
                _ => {}
            }
        }
        turns.extend(results);
        let text = text.trim().to_owned();
        if !text.is_empty() {
            let from = match message.role {
                Role::User => "human",
                Role::Assistant => "gpt",
            };
            turns.push(json!({"from": from, "value": text}));
        }
    }
    json!({"id": session.id, "model": session.model, "conversations": turns})
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prompts_come_as_lines_or_json() {
        let dir = std::env::temp_dir().join(format!("mage-batch-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("in.jsonl");
        std::fs::write(&file, "# a comment\nfix the build\n{\"id\": \"two/b\", \"prompt\": \"add tests\"}\n\n{\"prompt\": \"x\"}\n").unwrap();
        let jobs = read_jobs(&file).unwrap();
        let ids: Vec<&str> = jobs.iter().map(|j| j.id.as_str()).collect();
        assert_eq!(ids, ["0001", "two_b", "0003"]);
        assert_eq!(jobs[1].prompt, "add tests");
        std::fs::write(&file, "{\"id\": 1}\n").unwrap();
        assert!(read_jobs(&file).is_err());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn sessions_become_sharegpt_turns() {
        let mut session = crate::session::Session::new(Path::new("/p"));
        session.messages = vec![
            crate::providers::Message::user_text("list the files"),
            crate::providers::Message {
                role: Role::Assistant,
                parts: vec![
                    Part::Text {
                        text: "Looking.".into(),
                    },
                    Part::ToolUse {
                        id: "t".into(),
                        name: "list".into(),
                        input: json!({}),
                    },
                ],
            },
            crate::providers::Message {
                role: Role::User,
                parts: vec![Part::ToolResult {
                    id: "t".into(),
                    content: "a.rs".into(),
                    is_error: false,
                }],
            },
            crate::providers::Message {
                role: Role::Assistant,
                parts: vec![Part::Text {
                    text: "One file.".into(),
                }],
            },
        ];
        let turns = sharegpt(&session)["conversations"].clone();
        let from: Vec<&str> = turns
            .as_array()
            .unwrap()
            .iter()
            .map(|t| t["from"].as_str().unwrap())
            .collect();
        assert_eq!(from, ["human", "gpt", "tool", "gpt"]);
        assert!(turns[1]["value"].as_str().unwrap().contains("<tool_call>"));
        assert_eq!(turns[2]["value"], "a.rs");
    }
}
