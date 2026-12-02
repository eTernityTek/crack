//! `apply_patch`: file changes in the patch format OpenAI's GPT-5 and Codex models are
//! trained on (they edit more reliably with it than with text replacement).
//!
//! ```text
//! *** Begin Patch
//! *** Update File: src/app.rs
//! @@ fn main() {
//!      let x = 1;
//! -    println!("{x}");
//! +    println!("x = {x}");
//! *** Add File: notes.md
//! +hello
//! *** Delete File: old.txt
//! *** End Patch
//! ```
//!
//! A hunk's context and `-` lines are found in order down the file (exactly, then
//! ignoring trailing space, then ignoring indentation); an `@@` line names a line to
//! find first. Every change is checked before any file is written.

use crate::tools::{DisplayKind, ToolContext, ToolMeta, ToolOutput};
use serde_json::Value;
use std::path::PathBuf;

#[derive(Debug, PartialEq)]
enum Line {
    Context(String),
    Remove(String),
    Add(String),
}

#[derive(Debug, PartialEq)]
struct Hunk {
    /// A line to find before the hunk (`@@ fn main() {`).
    anchor: Option<String>,
    lines: Vec<Line>,
    /// `*** End of File`: the hunk ends the file.
    at_end: bool,
}

#[derive(Debug, PartialEq)]
enum Change {
    Add {
        path: String,
        content: String,
    },
    Delete {
        path: String,
    },
    Update {
        path: String,
        to: Option<String>,
        hunks: Vec<Hunk>,
    },
}

fn parse(text: &str) -> anyhow::Result<Vec<Change>> {
    let mut lines = text.lines().peekable();
    // The envelope is optional (models sometimes leave it off).
    while lines.peek().is_some_and(|l| l.trim().is_empty()) {
        lines.next();
    }
    if lines.peek().is_some_and(|l| l.trim() == "*** Begin Patch") {
        lines.next();
    }
    let mut changes = Vec::new();
    while let Some(line) = lines.next() {
        let trimmed = line.trim_end();
        if trimmed == "*** End Patch" {
            break;
        }
        if trimmed.is_empty() {
            continue;
        }
        if let Some(path) = trimmed.strip_prefix("*** Add File: ") {
            let mut content = String::new();
            while let Some(next) = lines.peek() {
                if next.starts_with("*** ") {
                    break;
                }
                let next = lines.next().unwrap();
                let body = next.strip_prefix('+').ok_or_else(|| {
                    anyhow::anyhow!("in *** Add File: {path}, every line starts with +: {next:?}")
                })?;
                content.push_str(body);
                content.push('\n');
            }
            changes.push(Change::Add {
                path: path.trim().to_owned(),
                content,
            });
        } else if let Some(path) = trimmed.strip_prefix("*** Delete File: ") {
            changes.push(Change::Delete {
                path: path.trim().to_owned(),
            });
        } else if let Some(path) = trimmed.strip_prefix("*** Update File: ") {
            let mut to = None;
            if let Some(next) = lines.peek()
                && let Some(dest) = next.trim_end().strip_prefix("*** Move to: ")
            {
                to = Some(dest.trim().to_owned());
                lines.next();
            }
            let mut hunks: Vec<Hunk> = Vec::new();
            while let Some(next) = lines.peek() {
                let next_trim = next.trim_end();
                if next_trim == "*** End of File" {
                    lines.next();
                    if let Some(hunk) = hunks.last_mut() {
                        hunk.at_end = true;
                    }
                    continue;
                }
                if next.starts_with("*** ") {
                    break;
                }
                let next = lines.next().unwrap();
                if let Some(anchor) = next.strip_prefix("@@") {
                    let anchor = anchor.trim();
                    hunks.push(Hunk {
                        anchor: (!anchor.is_empty()).then(|| anchor.to_owned()),
                        lines: Vec::new(),
                        at_end: false,
                    });
                    continue;
                }
                if hunks.is_empty() {
                    hunks.push(Hunk {
                        anchor: None,
                        lines: Vec::new(),
                        at_end: false,
                    });
                }
                let hunk = hunks.last_mut().unwrap();
                let line = match next.chars().next() {
                    Some('+') => Line::Add(next[1..].to_owned()),
                    Some('-') => Line::Remove(next[1..].to_owned()),
                    Some(' ') => Line::Context(next[1..].to_owned()),
                    // An empty line in a hunk is an empty context line.
                    None => Line::Context(String::new()),
                    Some(_) => anyhow::bail!(
                        "in *** Update File: {path}, a hunk line starts with a space, - or +: {next:?}"
                    ),
                };
                hunk.lines.push(line);
            }
            hunks.retain(|h| !h.lines.is_empty());
            if hunks.is_empty() && to.is_none() {
                anyhow::bail!("*** Update File: {path} has no changes");
            }
            changes.push(Change::Update {
                path: path.trim().to_owned(),
                to,
                hunks,
            });
        } else {
            anyhow::bail!(
                "expected *** Add File:, *** Update File:, *** Delete File: or *** End Patch, got {trimmed:?}"
            );
        }
    }
    if changes.is_empty() {
        anyhow::bail!("the patch changes nothing");
    }
    Ok(changes)
}

/// Every file a patch touches (moves count twice), for permission checks.
pub fn paths(patch: &str) -> Vec<String> {
    parse(patch)
        .map(|changes| {
            changes
                .into_iter()
                .flat_map(|c| match c {
                    Change::Add { path, .. } | Change::Delete { path } => vec![path],
                    Change::Update { path, to, .. } => std::iter::once(path).chain(to).collect(),
                })
                .collect()
        })
        .unwrap_or_default()
}

/// The files a patch leaves in place (added, updated, moved to), as full paths.
pub fn plan_paths(patch: &str, cwd: &std::path::Path) -> Vec<PathBuf> {
    parse(patch)
        .map(|changes| {
            changes
                .into_iter()
                .filter_map(|c| match c {
                    Change::Add { path, .. } => Some(path),
                    Change::Update { path, to, .. } => Some(to.unwrap_or(path)),
                    Change::Delete { .. } => None,
                })
                .map(|p| crate::tools::resolve_path(cwd, &p))
                .collect()
        })
        .unwrap_or_default()
}

/// Where `wanted` occurs in `lines` at or after `from`: exactly, else ignoring trailing
/// space, else ignoring indentation too.
fn seek(lines: &[&str], wanted: &[&str], from: usize, at_end: bool) -> Option<usize> {
    if wanted.is_empty() {
        return Some(if at_end {
            lines.len()
        } else {
            from.min(lines.len())
        });
    }
    if wanted.len() > lines.len() {
        return None;
    }
    let compare: [fn(&str, &str) -> bool; 3] = [
        |a, b| a == b,
        |a, b| a.trim_end() == b.trim_end(),
        |a, b| a.trim() == b.trim(),
    ];
    let last = lines.len() - wanted.len();
    for same in compare {
        let fits = |at: usize| (0..wanted.len()).all(|i| same(lines[at + i], wanted[i]));
        if at_end {
            if fits(last) {
                return Some(last);
            }
            continue;
        }
        if let Some(at) = (from.min(last + 1)..=last).find(|&at| fits(at)) {
            return Some(at);
        }
    }
    None
}

fn apply(path: &str, original: &str, hunks: &[Hunk]) -> anyhow::Result<String> {
    let ends_with_newline = original.ends_with('\n') || original.is_empty();
    let mut lines: Vec<String> = original.lines().map(str::to_owned).collect();
    let mut cursor = 0;
    for (n, hunk) in hunks.iter().enumerate() {
        let view: Vec<&str> = lines.iter().map(String::as_str).collect();
        if let Some(anchor) = &hunk.anchor
            && let Some(at) = (cursor..view.len())
                .find(|&i| view[i].trim() == anchor.trim())
                .or_else(|| (cursor..view.len()).find(|&i| view[i].contains(anchor.trim())))
        {
            cursor = at + 1;
        }
        let old: Vec<&str> = hunk
            .lines
            .iter()
            .filter_map(|l| match l {
                Line::Context(t) | Line::Remove(t) => Some(t.as_str()),
                Line::Add(_) => None,
            })
            .collect();
        let new: Vec<String> = hunk
            .lines
            .iter()
            .filter_map(|l| match l {
                Line::Context(t) | Line::Add(t) => Some(t.clone()),
                Line::Remove(_) => None,
            })
            .collect();
        let at = seek(&view, &old, cursor, hunk.at_end)
            .or_else(|| seek(&view, &old, 0, hunk.at_end))
            .ok_or_else(|| {
                let hint = crate::fuzzy::closest_line(original, &old.join("\n"))
                    .map(|(line, text)| format!(" The closest line is {line}: {text}"))
                    .unwrap_or_default();
                anyhow::anyhow!(
                    "hunk {} of {path} doesn't match the file: its context and - lines weren't found in order.{hint} Read the file and make the patch again.",
                    n + 1
                )
            })?;
        let added = new.len();
        lines.splice(at..at + old.len(), new);
        cursor = at + added;
    }
    let mut out = lines.join("\n");
    if ends_with_newline && !out.is_empty() {
        out.push('\n');
    }
    Ok(out)
}

pub fn spec() -> crate::providers::ToolSpec {
    crate::providers::ToolSpec {
        name: "apply_patch".into(),
        description: "Change files with a patch. Format:\n\
            *** Begin Patch\n\
            *** Update File: <path>\n\
            @@ <optional line to find first, e.g. a function signature>\n\
            <space>unchanged context line\n\
            -removed line\n\
            +added line\n\
            *** Add File: <path>\n\
            +every line of the new file\n\
            *** Delete File: <path>\n\
            *** End Patch\n\
            Update hunks give about three lines of context above and below each change. \
            `*** Move to: <new path>` right after an Update line renames the file. Several \
            files go in one patch; nothing is written unless every hunk applies."
            .into(),
        schema: serde_json::json!({"type": "object", "properties": {
            "patch": {"type": "string", "description": "The whole patch, from *** Begin Patch to *** End Patch."}
        }, "required": ["patch"]}),
    }
}

/// One file a patch changes, worked out before anything is written.
pub struct Planned {
    pub path: PathBuf,
    /// The path as the patch named it.
    pub shown: String,
    pub before: String,
    /// The new contents; `None` deletes the file.
    pub after: Option<String>,
}

/// What every file would become, checked in full before any is written: `Err` when a
/// hunk doesn't apply or a file is missing (or already there, for an add). Also the
/// one-line summary of each change.
pub fn plan(patch: &str, cwd: &std::path::Path) -> anyhow::Result<(Vec<Planned>, Vec<String>)> {
    let changes = parse(patch)?;
    let resolve = |p: &str| crate::tools::resolve_path(cwd, p);
    let mut planned = Vec::new();
    let mut summary = Vec::new();
    for change in &changes {
        match change {
            Change::Add { path, content } => {
                let target = resolve(path);
                if target.exists() {
                    anyhow::bail!("{path} already exists; update it instead of adding it");
                }
                planned.push(Planned {
                    path: target,
                    shown: path.clone(),
                    before: String::new(),
                    after: Some(content.clone()),
                });
                summary.push(format!("A {path}"));
            }
            Change::Delete { path } => {
                let target = resolve(path);
                let before = std::fs::read_to_string(&target)
                    .map_err(|e| anyhow::anyhow!("can't delete {path}: {e}"))?;
                planned.push(Planned {
                    path: target,
                    shown: path.clone(),
                    before,
                    after: None,
                });
                summary.push(format!("D {path}"));
            }
            Change::Update { path, to, hunks } => {
                let source = resolve(path);
                let before = std::fs::read_to_string(&source)
                    .map_err(|e| anyhow::anyhow!("can't update {path}: {e}"))?;
                let after = apply(path, &before, hunks)?;
                match to {
                    Some(dest) => {
                        planned.push(Planned {
                            path: resolve(dest),
                            shown: dest.clone(),
                            before: String::new(),
                            after: Some(after),
                        });
                        planned.push(Planned {
                            path: source,
                            shown: path.clone(),
                            before,
                            after: None,
                        });
                        summary.push(format!("R {path} -> {dest}"));
                    }
                    None => {
                        planned.push(Planned {
                            path: source,
                            shown: path.clone(),
                            before,
                            after: Some(after),
                        });
                        summary.push(format!("M {path}"));
                    }
                }
            }
        }
    }
    Ok((planned, summary))
}

pub async fn tool(input: &Value, ctx: &ToolContext) -> anyhow::Result<ToolOutput> {
    // Review mode, some hunks kept: the files as the user left them.
    if let Some(writes) = input.get("__writes").and_then(Value::as_array) {
        return partial(writes, input, ctx);
    }
    let patch = input
        .get("patch")
        .or_else(|| input.get("input"))
        .and_then(Value::as_str)
        .ok_or_else(|| anyhow::anyhow!("missing patch"))?;
    let (planned, summary) = plan(patch, &ctx.cwd)?;
    let mut diffs = String::new();
    for file in &planned {
        diffs.push_str(&crate::tools::unified_diff(
            &file.shown,
            &file.before,
            file.after.as_deref().unwrap_or(""),
        ));
    }
    for file in &planned {
        match &file.after {
            Some(text) => {
                if let Some(parent) = file.path.parent() {
                    std::fs::create_dir_all(parent)?;
                }
                std::fs::write(&file.path, text)?;
            }
            None => std::fs::remove_file(&file.path)?,
        }
    }
    let files = summary.len();
    Ok(ToolOutput::ok(
        format!("Applied the patch:\n{}", summary.join("\n")),
        ToolMeta {
            kind: DisplayKind::Diff,
            title: format!("Patch {files} file{}", if files == 1 { "" } else { "s" }),
            detail: Some(crate::tools::truncate_middle(&diffs, 12_000)),
            link: None,
        },
    ))
}

/// Writes the files of a patch the user accepted in part (review mode): each entry
/// is `{path, content}`, or `{path, delete: true}`.
fn partial(writes: &[Value], input: &Value, ctx: &ToolContext) -> anyhow::Result<ToolOutput> {
    let mut diffs = String::new();
    let mut changed = Vec::new();
    for write in writes {
        let shown = write["path"].as_str().unwrap_or_default();
        let path = crate::tools::resolve_path(&ctx.cwd, shown);
        let before = std::fs::read_to_string(&path).unwrap_or_default();
        if write["delete"] == Value::Bool(true) {
            std::fs::remove_file(&path)?;
            diffs.push_str(&crate::tools::unified_diff(shown, &before, ""));
        } else {
            let content = write["content"].as_str().unwrap_or_default();
            if let Some(parent) = path.parent() {
                std::fs::create_dir_all(parent)?;
            }
            std::fs::write(&path, content)?;
            diffs.push_str(&crate::tools::unified_diff(shown, &before, content));
        }
        changed.push(shown.to_owned());
    }
    let note = input["__review_note"].as_str().unwrap_or_default();
    Ok(ToolOutput::ok(
        format!("{note}\n\nWrote: {}", changed.join(", "))
            .trim()
            .to_owned(),
        ToolMeta {
            kind: DisplayKind::Diff,
            title: format!(
                "Patch {} file{} (in part)",
                changed.len(),
                if changed.len() == 1 { "" } else { "s" }
            ),
            detail: Some(crate::tools::truncate_middle(&diffs, 12_000)),
            link: None,
        },
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    const PATCH: &str = "*** Begin Patch
*** Update File: src/app.rs
@@ fn main() {
     let x = 1;
-    println!(\"{x}\");
+    println!(\"x = {x}\");
 }
*** Add File: notes.md
+hello
+world
*** Delete File: old.txt
*** End Patch";

    #[test]
    fn parses_every_kind_of_change() {
        let changes = parse(PATCH).unwrap();
        assert_eq!(changes.len(), 3);
        assert!(
            matches!(&changes[1], Change::Add { path, content } if path == "notes.md" && content == "hello\nworld\n")
        );
        assert_eq!(paths(PATCH), ["src/app.rs", "notes.md", "old.txt"]);
        assert!(parse("*** Begin Patch\nnonsense\n*** End Patch").is_err());
    }

    #[test]
    fn hunks_apply_in_order_with_some_slack() {
        let file = "fn helper() {\n    let x = 1;\n    println!(\"{x}\");\n}\n\nfn main() {\n    let x = 1;\n    println!(\"{x}\");\n}\n";
        let Change::Update { hunks, .. } = parse(PATCH).unwrap().remove(0) else {
            panic!()
        };
        // The anchor picks main, not the identical lines in helper.
        let out = apply("src/app.rs", file, &hunks).unwrap();
        assert!(out.starts_with("fn helper() {\n    let x = 1;\n    println!(\"{x}\");"));
        assert!(out.ends_with("fn main() {\n    let x = 1;\n    println!(\"x = {x}\");\n}\n"));
        // Different indentation still applies.
        let tabbed = file.replace("    ", "\t");
        assert!(apply("src/app.rs", &tabbed, &hunks).is_ok());
        // A hunk that isn't there says so, with the nearest line.
        let wrong = parse("*** Update File: a\n-    let y = 2;\n+    let y = 3;\n").unwrap();
        let Change::Update { hunks, .. } = &wrong[0] else {
            panic!()
        };
        let error = apply("a", file, hunks).unwrap_err().to_string();
        assert!(error.contains("doesn't match"), "{error}");
    }

    #[tokio::test]
    async fn the_tool_writes_all_or_nothing() {
        let dir = std::env::temp_dir().join(format!("mage-patch-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(dir.join("src")).unwrap();
        std::fs::write(
            dir.join("src/app.rs"),
            "fn main() {\n    let x = 1;\n    println!(\"{x}\");\n}\n",
        )
        .unwrap();
        std::fs::write(dir.join("old.txt"), "bye\n").unwrap();
        let ctx = crate::tools::tests::ctx(&dir);
        // One bad hunk: nothing changes.
        let bad = PATCH.replace("let x = 1;", "let x = 99;");
        assert!(
            tool(&serde_json::json!({"patch": bad}), &ctx)
                .await
                .is_err()
        );
        assert!(dir.join("old.txt").exists() && !dir.join("notes.md").exists());
        let out = tool(&serde_json::json!({"patch": PATCH}), &ctx)
            .await
            .unwrap();
        assert_eq!(out.meta.title, "Patch 3 files");
        assert!(
            std::fs::read_to_string(dir.join("src/app.rs"))
                .unwrap()
                .contains("x = {x}")
        );
        assert_eq!(
            std::fs::read_to_string(dir.join("notes.md")).unwrap(),
            "hello\nworld\n"
        );
        assert!(!dir.join("old.txt").exists());
        let _ = std::fs::remove_dir_all(dir);
    }
}
