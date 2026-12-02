//! Mercurial tools, for projects in an `hg` repository: status, diff, log and show,
//! plus a commit tool that always asks first, like the git ones. They run in the
//! sandbox like shell commands, with `HGPLAIN` set so the user's aliases, pager and
//! colors stay out of the output.

use serde_json::{Value, json};
use std::path::Path;
use std::time::Duration;

use crate::tools::{DisplayKind, ToolContext, ToolMeta, ToolOutput};

const MAX_OUTPUT: usize = 30_000;

pub fn is_hg_repo(cwd: &Path) -> bool {
    cwd.ancestors()
        .find(|d| d.join(".git").exists() || d.join(".hg").is_dir())
        .is_some_and(|d| d.join(".hg").is_dir())
}

/// A word for the shell, quoted when it needs to be.
fn quote(arg: &str) -> String {
    if !arg.is_empty()
        && arg
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "-_./=:@^~+,".contains(c))
    {
        arg.to_owned()
    } else {
        format!("'{}'", arg.replace('\'', r"'\''"))
    }
}

/// A revision or path from the model: never an option.
fn checked<'a>(value: Option<&'a str>, what: &str) -> anyhow::Result<Option<&'a str>> {
    match value.map(str::trim).filter(|v| !v.is_empty()) {
        Some(v) if v.starts_with('-') => anyhow::bail!("{what} can't start with '-'"),
        other => Ok(other),
    }
}

pub async fn run_in(
    cwd: &Path,
    sandbox: Option<&crate::policy::Sandbox>,
    args: &[&str],
) -> anyhow::Result<String> {
    let mut words = vec![
        "hg".to_owned(),
        "--pager=never".to_owned(),
        "--color=never".to_owned(),
    ];
    words.extend(args.iter().map(|a| (*a).to_owned()));
    let command = words.iter().map(|w| quote(w)).collect::<Vec<_>>().join(" ");
    let root = crate::context::project_root(cwd);
    let argv = match sandbox {
        Some(sandbox) if sandbox.active() => crate::policy::sandboxed(&command, sandbox, &root)
            .ok_or_else(|| anyhow::anyhow!("the sandbox isn't available"))?,
        _ => vec!["bash".into(), "-c".into(), command],
    };
    let output = tokio::time::timeout(
        Duration::from_secs(30),
        tokio::process::Command::new(&argv[0])
            .args(&argv[1..])
            .current_dir(cwd)
            .env("HGPLAIN", "1")
            .env("HGENCODING", "utf-8")
            .stdin(std::process::Stdio::null())
            .kill_on_drop(true)
            .output(),
    )
    .await
    .map_err(|_| anyhow::anyhow!("hg timed out"))??;
    if !output.status.success() {
        anyhow::bail!("{}", String::from_utf8_lossy(&output.stderr).trim());
    }
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

/// The branch and changed files, in git's shape so the sidebar shows either.
pub async fn status_in(
    cwd: &Path,
    sandbox: Option<&crate::policy::Sandbox>,
) -> anyhow::Result<crate::git::Status> {
    let branch = run_in(cwd, sandbox, &["branch"]).await.unwrap_or_default();
    let text = run_in(cwd, sandbox, &["status"]).await?;
    Ok(parse_status(branch.trim(), &text))
}

fn parse_status(branch: &str, text: &str) -> crate::git::Status {
    let mut status = crate::git::Status {
        branch: branch.to_owned(),
        ..Default::default()
    };
    for line in text.lines() {
        let Some((code, path)) = line.split_once(' ') else {
            continue;
        };
        let path = path.to_owned();
        match code {
            "?" => status.untracked.push(path),
            // Mercurial has no staging area: every change is in the next commit.
            "M" => status.unstaged.push(('M', path)),
            "A" => status.unstaged.push(('A', path)),
            "R" | "!" => status.unstaged.push(('D', path)),
            _ => {}
        }
    }
    status
}

fn truncate(mut text: String) -> String {
    if text.len() > MAX_OUTPUT {
        let mut cut = MAX_OUTPUT;
        while !text.is_char_boundary(cut) {
            cut -= 1;
        }
        text.truncate(cut);
        text.push_str("\n… (truncated; narrow it with `path`)");
    }
    text
}

const LOG_TEMPLATE: &str = "{node|short} {date|shortdate} {author|person}{if(tags, \" ({tags})\")}{if(bookmarks, \" [{bookmarks}]\")}\\n    {desc|firstline}\\n";

pub async fn tool(name: &str, input: &Value, ctx: &ToolContext) -> anyhow::Result<ToolOutput> {
    let sandbox = ctx.sandbox.as_ref();
    let run = |args: Vec<&str>| {
        let cwd = ctx.cwd.clone();
        let args: Vec<String> = args.into_iter().map(str::to_owned).collect();
        async move {
            let args: Vec<&str> = args.iter().map(String::as_str).collect();
            run_in(&cwd, sandbox, &args).await
        }
    };
    let path = checked(input["path"].as_str(), "path")?;
    let revision = checked(input["ref"].as_str(), "ref")?;
    let (content, title, kind) = match name {
        "hg_status" => {
            let status = status_in(&ctx.cwd, sandbox).await?;
            (
                status.render(),
                format!("hg status ({} changed)", status.changed()),
                DisplayKind::Inline,
            )
        }
        "hg_diff" => {
            let mut args = vec!["diff", "--git"];
            if input["stat"].as_bool().unwrap_or(false) {
                args.push("--stat");
            }
            if let Some(r) = revision {
                args.extend(["-r", r]);
            }
            args.extend(path);
            let diff = run(args).await?;
            let diff = if diff.trim().is_empty() {
                "No differences.".to_owned()
            } else {
                truncate(diff)
            };
            (
                diff,
                format!(
                    "hg diff{}",
                    path.map(|p| format!(" {p}")).unwrap_or_default()
                ),
                DisplayKind::Diff,
            )
        }
        "hg_log" => {
            let limit = input["limit"]
                .as_u64()
                .unwrap_or(20)
                .clamp(1, 200)
                .to_string();
            let mut args = vec!["log", "-l", &limit, "-T", LOG_TEMPLATE];
            if let Some(r) = revision {
                args.extend(["-r", r]);
            }
            args.extend(path);
            let log = run(args).await?;
            let log = if log.trim().is_empty() {
                "No commits.".to_owned()
            } else {
                truncate(log)
            };
            (
                log,
                format!(
                    "hg log{}",
                    path.map(|p| format!(" {p}")).unwrap_or_default()
                ),
                DisplayKind::Inline,
            )
        }
        "hg_show" => {
            let revision = revision.unwrap_or(".");
            let mut args = vec!["log", "-r", revision, "--stat", "-p", "--git", "-v"];
            args.extend(path);
            (
                truncate(run(args).await?),
                format!("hg show {revision}"),
                DisplayKind::Diff,
            )
        }
        "hg_commit" => {
            let message = input["message"]
                .as_str()
                .map(str::trim)
                .filter(|m| !m.is_empty())
                .ok_or_else(|| anyhow::anyhow!("missing message"))?;
            let mut args = vec!["commit", "-m", message];
            if input["all"].as_bool().unwrap_or(false) {
                // New files are added and missing ones removed.
                args.push("--addremove");
            }
            let out = run(args).await?;
            let out = if out.trim().is_empty() {
                "Committed.".to_owned()
            } else {
                out.trim().to_owned()
            };
            (
                out,
                format!("hg commit: {}", message.lines().next().unwrap_or("")),
                DisplayKind::Inline,
            )
        }
        other => anyhow::bail!("unknown hg tool {other}"),
    };
    Ok(ToolOutput::ok(
        content,
        ToolMeta {
            title,
            kind,
            ..Default::default()
        },
    ))
}

pub fn specs() -> Vec<crate::providers::ToolSpec> {
    let spec = |name: &str, description: &str, schema: Value| crate::providers::ToolSpec {
        name: name.into(),
        description: description.into(),
        schema,
    };
    vec![
        spec(
            "hg_status",
            "The Mercurial branch and changed files (this project is an hg repository).",
            json!({"type": "object", "properties": {}}),
        ),
        spec(
            "hg_diff",
            "Uncommitted changes as a diff, or the changes since `ref` (a revision), for one `path` or all.",
            json!({"type": "object", "properties": {
                "path": {"type": "string"}, "ref": {"type": "string"},
                "stat": {"type": "boolean", "description": "Only a summary of what changed."}
            }}),
        ),
        spec(
            "hg_log",
            "Recent commits (newest first), for one `path` or all; `ref` is a revset (e.g. `draft()`).",
            json!({"type": "object", "properties": {
                "path": {"type": "string"}, "ref": {"type": "string"},
                "limit": {"type": "integer", "description": "How many (default 20)."}
            }}),
        ),
        spec(
            "hg_show",
            "One commit: its message, the files it changed and its diff (default: the working copy's parent).",
            json!({"type": "object", "properties": {"ref": {"type": "string"}, "path": {"type": "string"}}}),
        ),
        spec(
            "hg_commit",
            "Commit the working copy's changes with a message. The user approves every commit. `all` also adds \
             new files and forgets missing ones.",
            json!({"type": "object", "properties": {
                "message": {"type": "string"}, "all": {"type": "boolean"}
            }, "required": ["message"]}),
        ),
    ]
}

#[cfg(test)]
mod tests {
    #[test]
    fn hg_status_reads_into_git_shape() {
        let status = super::parse_status(
            "default",
            "M src/a.rs\nA new.rs\nR gone.rs\n! lost.rs\n? scratch.txt\n",
        );
        assert_eq!(status.branch, "default");
        assert_eq!(
            status.unstaged,
            [
                ('M', "src/a.rs".into()),
                ('A', "new.rs".into()),
                ('D', "gone.rs".into()),
                ('D', "lost.rs".into())
            ]
        );
        assert_eq!(status.untracked, ["scratch.txt"]);
        assert_eq!(status.changed(), 5);
    }
}
