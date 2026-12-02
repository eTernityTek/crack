//! Formatting files after the model changes them, with the formatter the project
//! already uses (rustfmt, gofmt, prettier, biome, ruff, black, clang-format, shfmt).
//!
//! A file is formatted only when it was formatted before the change (or is new): a
//! project that doesn't keep a file formatted shouldn't get a whole-file rewrite
//! hidden in a one-line edit. Formatters run on the text through stdin and stdout, in
//! the sandbox when it's on, with a short timeout; one that fails is reported and the
//! file is left as the model wrote it.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

/// `formatter = true | false | { rs = "cargo fmt -- {file}", ... }`.
#[derive(Clone, Debug, Default)]
pub struct Settings {
    pub enabled: bool,
    /// Commands by file extension, run on the file in place (`{file}` is its path).
    pub custom: BTreeMap<String, String>,
}

impl Settings {
    pub fn from_config(value: Option<&toml::Value>) -> Settings {
        match value {
            None => Settings {
                enabled: true,
                custom: BTreeMap::new(),
            },
            Some(toml::Value::Boolean(on)) => Settings {
                enabled: *on,
                custom: BTreeMap::new(),
            },
            Some(toml::Value::Table(table)) => Settings {
                enabled: true,
                custom: table
                    .iter()
                    .filter_map(|(ext, cmd)| {
                        Some((
                            ext.trim_start_matches('.').to_owned(),
                            cmd.as_str()?.to_owned(),
                        ))
                    })
                    .collect(),
            },
            Some(_) => Settings::default(),
        }
    }
}

/// How to format one file.
#[derive(Clone, Debug, PartialEq)]
pub enum Formatter {
    /// Reads the text on stdin, writes the formatted text on stdout.
    Stdin { name: String, argv: Vec<String> },
    /// The user's command, run on the file in place.
    InPlace { command: String },
}

impl Formatter {
    pub fn name(&self) -> &str {
        match self {
            Formatter::Stdin { name, .. } => name,
            Formatter::InPlace { .. } => "the configured formatter",
        }
    }
}

fn on_path(program: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path)
        .map(|dir| dir.join(program))
        .find(|candidate| candidate.is_file())
}

/// The nearest ancestor of `file` (up to `root`) holding one of `names`.
fn nearest(file: &Path, root: &Path, names: &[&str]) -> Option<PathBuf> {
    for dir in file.ancestors().skip(1) {
        for name in names {
            let candidate = dir.join(name);
            if candidate.exists() {
                return Some(candidate);
            }
        }
        if dir == root {
            break;
        }
    }
    None
}

/// The project's own copy of a node tool, else one on PATH.
fn node_tool(root: &Path, name: &str) -> Option<String> {
    let local = root.join("node_modules/.bin").join(name);
    if local.is_file() {
        return Some(local.display().to_string());
    }
    on_path(name).map(|p| p.display().to_string())
}

fn stdin(name: &str, argv: Vec<String>) -> Formatter {
    Formatter::Stdin {
        name: name.to_owned(),
        argv,
    }
}

/// The formatter for `file`, when the project uses one and it's installed.
pub fn find(file: &Path, root: &Path, settings: &Settings) -> Option<Formatter> {
    if !settings.enabled {
        return None;
    }
    let ext = file.extension()?.to_str()?.to_ascii_lowercase();
    if let Some(command) = settings.custom.get(&ext) {
        return Some(Formatter::InPlace {
            command: command.clone(),
        });
    }
    let shown = file.display().to_string();
    match ext.as_str() {
        "rs" => {
            let manifest = nearest(file, root, &["Cargo.toml"])?;
            let edition = std::fs::read_to_string(&manifest)
                .ok()
                .and_then(|text| {
                    text.lines()
                        .map(str::trim)
                        .find(|l| l.starts_with("edition"))
                        .and_then(|l| l.split('"').nth(1).map(str::to_owned))
                })
                .unwrap_or_else(|| "2021".into());
            on_path("rustfmt")?;
            Some(stdin(
                "rustfmt",
                vec!["rustfmt".into(), "--edition".into(), edition],
            ))
        }
        "go" => {
            on_path("gofmt")?;
            Some(stdin("gofmt", vec!["gofmt".into()]))
        }
        "py" | "pyi" => {
            let pyproject = nearest(file, root, &["pyproject.toml"])
                .and_then(|p| std::fs::read_to_string(p).ok())
                .unwrap_or_default();
            let ruff = pyproject.contains("[tool.ruff")
                || nearest(file, root, &["ruff.toml", ".ruff.toml"]).is_some();
            if ruff && on_path("ruff").is_some() {
                return Some(stdin(
                    "ruff",
                    vec![
                        "ruff".into(),
                        "format".into(),
                        "--stdin-filename".into(),
                        shown,
                        "-".into(),
                    ],
                ));
            }
            if pyproject.contains("[tool.black") && on_path("black").is_some() {
                return Some(stdin(
                    "black",
                    vec![
                        "black".into(),
                        "-q".into(),
                        "--stdin-filename".into(),
                        shown,
                        "-".into(),
                    ],
                ));
            }
            None
        }
        "js" | "jsx" | "ts" | "tsx" | "mjs" | "cjs" | "mts" | "cts" | "json" | "jsonc" | "css"
        | "scss" | "less" | "html" | "vue" | "svelte" | "md" | "mdx" | "yaml" | "yml"
        | "graphql" => {
            if nearest(file, root, &["biome.json", "biome.jsonc"]).is_some()
                && let Some(bin) = node_tool(root, "biome")
            {
                return Some(stdin(
                    "biome",
                    vec![bin, "format".into(), format!("--stdin-file-path={shown}")],
                ));
            }
            let configured = nearest(
                file,
                root,
                &[
                    ".prettierrc",
                    ".prettierrc.json",
                    ".prettierrc.yaml",
                    ".prettierrc.yml",
                    ".prettierrc.js",
                    ".prettierrc.cjs",
                    ".prettierrc.mjs",
                    ".prettierrc.toml",
                    "prettier.config.js",
                    "prettier.config.cjs",
                    "prettier.config.mjs",
                ],
            )
            .is_some()
                || nearest(file, root, &["package.json"])
                    .and_then(|p| std::fs::read_to_string(p).ok())
                    .is_some_and(|text| text.contains("\"prettier\""));
            if configured && let Some(bin) = node_tool(root, "prettier") {
                return Some(stdin(
                    "prettier",
                    vec![bin, "--stdin-filepath".into(), shown],
                ));
            }
            None
        }
        "c" | "h" | "cc" | "cpp" | "cxx" | "hpp" | "hh" | "hxx" | "m" | "mm" => {
            nearest(file, root, &[".clang-format", "_clang-format"])?;
            on_path("clang-format")?;
            Some(stdin(
                "clang-format",
                vec!["clang-format".into(), format!("--assume-filename={shown}")],
            ))
        }
        "sh" | "bash" => {
            on_path("shfmt")?;
            Some(stdin(
                "shfmt",
                vec!["shfmt".into(), "-filename".into(), shown],
            ))
        }
        _ => None,
    }
}

fn quote(arg: &str) -> String {
    if !arg.is_empty()
        && arg
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "-_./=:@+".contains(c))
    {
        arg.to_owned()
    } else {
        format!("'{}'", arg.replace('\'', "'\\''"))
    }
}

/// Runs a shell command (in the sandbox when it's on) with `input` on stdin; its
/// stdout when it succeeds.
async fn run(
    command: &str,
    input: &str,
    cwd: &Path,
    root: &Path,
    sandbox: Option<&crate::policy::Sandbox>,
) -> Option<String> {
    use tokio::io::AsyncWriteExt;
    let argv: Vec<String> = match sandbox {
        Some(s) if s.active() => crate::policy::sandboxed(command, s, root)?,
        Some(s) if s.forced => return None,
        _ => crate::procs::shell_argv(command),
    };
    let mut child = tokio::process::Command::new(&argv[0])
        .args(&argv[1..])
        .current_dir(cwd)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .ok()?;
    let mut pipe = child.stdin.take()?;
    let text = input.to_owned();
    tokio::spawn(async move {
        let _ = pipe.write_all(text.as_bytes()).await;
    });
    let output = tokio::time::timeout(Duration::from_secs(15), child.wait_with_output())
        .await
        .ok()?
        .ok()?;
    if !output.status.success() {
        return None;
    }
    String::from_utf8(output.stdout).ok()
}

/// `text` as `formatter` would have it (stdin formatters only).
async fn formatted(
    formatter: &Formatter,
    text: &str,
    file: &Path,
    root: &Path,
    sandbox: Option<&crate::policy::Sandbox>,
) -> Option<String> {
    let Formatter::Stdin { argv, .. } = formatter else {
        return None;
    };
    let command = argv.iter().map(|a| quote(a)).collect::<Vec<_>>().join(" ");
    let dir = file.parent().unwrap_or(root);
    run(&command, text, dir, root, sandbox).await
}

/// After the model changed `file` (whose text was `before`, `None` when it's new):
/// formats it when the project keeps it formatted. Returns a note for the model when
/// the formatter changed the file, or couldn't run.
pub async fn after_change(
    file: &Path,
    before: Option<&str>,
    root: &Path,
    settings: &Settings,
    sandbox: Option<&crate::policy::Sandbox>,
) -> Option<String> {
    let formatter = find(file, root, settings)?;
    let after = std::fs::read_to_string(file).ok()?;
    let name = formatter.name().to_owned();
    let shown = file
        .strip_prefix(root)
        .unwrap_or(file)
        .display()
        .to_string();
    match &formatter {
        Formatter::InPlace { command } => {
            let command = command.replace("{file}", &quote(&file.display().to_string()));
            let ran = run(&command, "", root, root, sandbox).await;
            let now = std::fs::read_to_string(file).ok()?;
            match ran {
                None => Some(format!(
                    "[format] {name} failed on {shown}; the file is as you wrote it."
                )),
                Some(_) if now != after => Some(format!(
                    "[format] {name} reformatted {shown}; read it before editing it again."
                )),
                Some(_) => None,
            }
        }
        Formatter::Stdin { .. } => {
            // Only a file that was formatted to begin with (or is new) is kept formatted.
            if let Some(before) = before
                && !before.is_empty()
            {
                let as_formatted = formatted(&formatter, before, file, root, sandbox).await?;
                if as_formatted != before {
                    return None;
                }
            }
            let Some(result) = formatted(&formatter, &after, file, root, sandbox).await else {
                return Some(format!(
                    "[format] {name} couldn't format {shown} (a syntax error?); it's as you wrote it."
                ));
            };
            if result == after || result.trim().is_empty() {
                return None;
            }
            std::fs::write(file, &result).ok()?;
            Some(format!(
                "[format] {name} reformatted {shown}; read it before editing it again."
            ))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_from_config() {
        assert!(Settings::from_config(None).enabled);
        assert!(!Settings::from_config(Some(&toml::Value::Boolean(false))).enabled);
        let table: toml::Value = toml::from_str("rs = \"cargo fmt -- {file}\"").unwrap();
        let custom = Settings::from_config(Some(&table));
        assert!(custom.enabled && custom.custom["rs"].contains("{file}"));
    }

    #[test]
    fn formatters_follow_the_project() {
        let dir = std::env::temp_dir().join(format!("mage-format-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(dir.join("src")).unwrap();
        let on = Settings::from_config(None);
        // No Cargo.toml: rustfmt isn't assumed.
        assert_eq!(find(&dir.join("src/a.rs"), &dir, &on), None);
        std::fs::write(dir.join("Cargo.toml"), "[package]\nedition = \"2024\"\n").unwrap();
        if on_path("rustfmt").is_some() {
            assert_eq!(
                find(&dir.join("src/a.rs"), &dir, &on),
                Some(stdin(
                    "rustfmt",
                    vec!["rustfmt".into(), "--edition".into(), "2024".into()]
                ))
            );
        }
        // A JS file without prettier or biome configured: nothing.
        assert_eq!(find(&dir.join("a.ts"), &dir, &on), None);
        // Off means off; a custom command wins.
        assert_eq!(
            find(&dir.join("src/a.rs"), &dir, &Settings::default()),
            None
        );
        let mut custom = Settings::from_config(None);
        custom.custom.insert("rs".into(), "my-fmt {file}".into());
        assert!(matches!(
            find(&dir.join("src/a.rs"), &dir, &custom),
            Some(Formatter::InPlace { .. })
        ));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn formats_only_files_that_were_formatted() {
        if on_path("rustfmt").is_none() {
            return;
        }
        let dir = std::env::temp_dir().join(format!("mage-format-run-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(dir.join("src")).unwrap();
        std::fs::write(dir.join("Cargo.toml"), "[package]\nedition = \"2021\"\n").unwrap();
        let file = dir.join("src/lib.rs");
        let on = Settings::from_config(None);
        // A tidy file, edited untidily: formatted, and the model is told.
        let tidy = "fn a() -> u32 {\n    1\n}\n";
        std::fs::write(&file, "fn a() -> u32 {  1 }\n").unwrap();
        let note = after_change(&file, Some(tidy), &dir, &on, None).await;
        assert!(note.unwrap().contains("rustfmt reformatted"));
        assert_eq!(std::fs::read_to_string(&file).unwrap(), tidy);
        // An untidy file stays the project's business.
        let messy = "fn a()->u32{1}\n";
        std::fs::write(&file, "fn a()->u32{2}\n").unwrap();
        assert_eq!(
            after_change(&file, Some(messy), &dir, &on, None).await,
            None
        );
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "fn a()->u32{2}\n");
        // A new file is formatted.
        std::fs::write(&file, "fn b()->u8{3}\n").unwrap();
        assert!(after_change(&file, None, &dir, &on, None).await.is_some());
        let _ = std::fs::remove_dir_all(dir);
    }
}
