//! Checkpoints: snapshots of the project's files around each turn, for undo, redo and
//! rewinding to any message.
//!
//! Snapshots live in a private git repository per project under mage's data folder
//! (the project's own `.git` is never read or written). A snapshot is `git add -A` into a
//! private index followed by `git write-tree`: it respects `.gitignore`, deduplicates
//! content, and after the first one only re-reads files whose size or time changed.
//!
//! Some folders are never snapshotted: the home folder, anything above it, and the
//! private folders where keys and app data live. Files that look like secrets, and
//! build output (`target/`, `node_modules/` and the like), are left out of every
//! snapshot. Taking a snapshot can be interrupted, and gives up rather
//! than copy a huge amount of data or run without end.
//!
//! A turn's checkpoint holds the tree from before its first change and the tree from
//! when it ended. Restoring checks every file against the tree mage last left it in,
//! and refuses files someone changed since, rather than overwrite their work.

use std::collections::BTreeSet;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, TryLockError};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

/// One turn: where it starts in the conversation, and the files it changed with the
/// snapshots on either side (empty trees when it changed nothing).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Checkpoint {
    /// Model messages before the turn's user message.
    pub messages: usize,
    /// Transcript entries before the turn's user message.
    pub entries: usize,
    /// What the user asked, to put back in the prompt on undo.
    pub prompt: String,
    pub before: String,
    pub after: String,
    /// `(status, path)`: `A` added, `M` modified, `D` deleted.
    pub files: Vec<(char, String)>,
    /// The conversation was compacted after this turn began, so it can't be rewound
    /// to here (files still can).
    #[serde(default)]
    pub compacted: bool,
}

/// A project's snapshot store.
#[derive(Clone, Debug)]
pub struct Snapshots {
    git_dir: PathBuf,
    index: PathBuf,
    work_tree: PathBuf,
}

/// What a restore did.
#[derive(Debug, Default, PartialEq)]
pub struct Restored {
    pub changed: Vec<String>,
    /// Files left alone because they changed outside mage, with a diff of how.
    pub conflicts: Vec<(String, String)>,
}

static GIT_LOCK: Mutex<()> = Mutex::new(());

/// The longest one snapshot may take.
const TIME_LIMIT: Duration = Duration::from_secs(120);
/// The most new or changed data one snapshot may copy.
const SIZE_LIMIT: u64 = 2 << 30;
const POLL: Duration = Duration::from_millis(20);

/// Folders under home that hold keys or app data, so are never a snapshot's project.
const PRIVATE_DIRS: [&str; 8] = [
    ".ssh",
    ".gnupg",
    ".aws",
    ".azure",
    ".kube",
    ".docker",
    ".config/gcloud",
    ".password-store",
];

/// Whether `project` is too broad or too private to copy: home, a folder holding it,
/// the top of the config or data folders, or somewhere keys are kept.
fn is_private_project(project: &Path, home: &Path) -> bool {
    home.starts_with(project)
        || [".config", ".local", ".local/share"]
            .iter()
            .any(|d| project == home.join(d))
        || PRIVATE_DIRS
            .iter()
            .any(|d| project.starts_with(home.join(d)))
}

/// Whether a file (relative to the project) looks like a secret, so stays out.
fn is_sensitive(project: &Path, relative: &str) -> bool {
    let path = Path::new(relative);
    let private_part = path.components().any(|part| {
        let part = part.as_os_str().to_string_lossy();
        part == ".key" || PRIVATE_DIRS.contains(&part.as_ref())
    });
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().to_lowercase())
        .unwrap_or_default();
    private_part
        || crate::policy::is_secret_path(&project.join(path))
        || matches!(
            name.as_str(),
            "id_ecdsa" | "id_dsa" | ".git-credentials" | "credentials.json" | ".credentials.json"
        )
        || [".p12", ".pfx", ".jks", ".keystore", ".kdbx"]
            .iter()
            .any(|end| name.ends_with(end))
}

/// Folders of build output and installed dependencies. They're rebuilt rather than
/// edited, can run to gigabytes, and rewriting them on every build made snapshots
/// slow (in projects without a `.gitignore`), so they're never snapshotted.
const BUILD_OUTPUT: &[&str] = &["target", "node_modules", ".venv", "__pycache__"];

/// Whether a path (relative to the project) is inside a build output folder.
fn is_build_output(relative: &str) -> bool {
    Path::new(relative)
        .components()
        .any(|part| BUILD_OUTPUT.contains(&part.as_os_str().to_string_lossy().as_ref()))
}

/// Whether a path stays out of snapshots: a secret, or build output.
fn left_out(project: &Path, relative: &str) -> bool {
    is_build_output(relative) || is_sensitive(project, relative)
}
/// The NUL-separated names in git's output.
fn names(output: &[u8]) -> impl Iterator<Item = &str> {
    output
        .split(|b| *b == 0)
        .filter_map(|n| std::str::from_utf8(n).ok())
        .filter(|n| !n.is_empty())
}

fn nul_list<'a>(paths: impl IntoIterator<Item = &'a str>) -> Vec<u8> {
    let mut list = Vec::new();
    for path in paths {
        list.extend_from_slice(path.as_bytes());
        list.push(0);
    }
    list
}

/// Asks git to stop (so it can tidy up after itself), then makes sure it has.
fn stop_child(child: &mut Child) {
    #[cfg(unix)]
    {
        // SAFETY: signals our own child, which hasn't been waited for yet.
        unsafe { libc::kill(child.id() as libc::pid_t, libc::SIGTERM) };
        let asked = Instant::now();
        while asked.elapsed() < Duration::from_secs(2) {
            if !matches!(child.try_wait(), Ok(None)) {
                return;
            }
            std::thread::sleep(POLL);
        }
    }
    let _ = child.kill();
    let _ = child.wait();
}

impl Snapshots {
    /// The snapshot store for `project`, created on first use. `None` without git.
    pub fn open(project: &Path, session: &str) -> Option<Snapshots> {
        Self::open_in(
            &crate::config::data_dir().join("snapshots"),
            project,
            session,
        )
    }

    pub fn open_in(root: &Path, project: &Path, session: &str) -> Option<Snapshots> {
        crate::policy::which("git")?;
        let project = project.canonicalize().ok()?;
        if let Some(home) = dirs::home_dir()
            && is_private_project(&project, &home.canonicalize().unwrap_or(home))
        {
            return None;
        }
        let key = {
            use sha2::Digest;
            hex::encode(&sha2::Sha256::digest(project.display().to_string().as_bytes())[..8])
        };
        let git_dir = root.join(key);
        let snapshots = Snapshots {
            index: git_dir.join(format!("index-{session}")),
            git_dir,
            work_tree: project,
        };
        if !snapshots.git_dir.join("HEAD").exists() {
            std::fs::create_dir_all(&snapshots.git_dir).ok()?;
            let ok = Command::new("git")
                .args(["init", "-q", "--bare"])
                .arg(&snapshots.git_dir)
                .status()
                .ok()?
                .success();
            if !ok {
                return None;
            }
            // Keep the store out of the user's way: no automatic gc output, no hooks.
            let _ = snapshots.git(&["config", "gc.auto", "0"]);
            let _ = snapshots.git(&["config", "core.autocrlf", "false"]);
            let _ = std::fs::write(
                snapshots.git_dir.join("mage-project"),
                snapshots.work_tree.display().to_string(),
            );
        }
        // Git doesn't even look inside build output (written each time, so stores made
        // before this get it too).
        let exclude: String = BUILD_OUTPUT.iter().map(|d| format!("{d}/\n")).collect();
        let exclude_file = snapshots.git_dir.join("info/exclude");
        if std::fs::read_to_string(&exclude_file).ok().as_deref() != Some(exclude.as_str()) {
            let _ = std::fs::create_dir_all(snapshots.git_dir.join("info"));
            let _ = std::fs::write(&exclude_file, exclude);
        }
        // Start from another session's index, so the first snapshot can skip unchanged files.
        if !snapshots.index.exists()
            && let Some(newest) = std::fs::read_dir(&snapshots.git_dir)
                .ok()?
                .flatten()
                .filter(|e| e.file_name().to_string_lossy().starts_with("index-"))
                .max_by_key(|e| e.metadata().and_then(|m| m.modified()).ok())
        {
            let _ = std::fs::copy(newest.path(), &snapshots.index);
        }
        Some(snapshots)
    }

    fn command(&self) -> Command {
        let mut command = Command::new("git");
        command
            .arg("--git-dir")
            .arg(&self.git_dir)
            .arg("--work-tree")
            .arg(&self.work_tree)
            .current_dir(&self.work_tree)
            .env("GIT_INDEX_FILE", &self.index)
            // Never pick up the user's hooks, templates or global excludes.
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_TERMINAL_PROMPT", "0")
            .args([
                "-c",
                "core.hooksPath=/dev/null",
                "-c",
                "core.excludesFile=/dev/null",
                "-c",
                "core.quotepath=false",
            ]);
        command
    }

    fn git(&self, args: &[&str]) -> anyhow::Result<String> {
        let output = self.command().args(args).output()?;
        if !output.status.success() {
            anyhow::bail!(
                "git {}: {}",
                args.join(" "),
                String::from_utf8_lossy(&output.stderr).trim()
            );
        }
        Ok(String::from_utf8_lossy(&output.stdout).into_owned())
    }

    /// Records the project's files and returns the tree id.
    pub fn snapshot(&self) -> anyhow::Result<String> {
        self.snapshot_unless(&AtomicBool::new(false))
    }

    /// Like [`Snapshots::snapshot`], but gives up as soon as `stop` is set.
    pub fn snapshot_unless(&self, stop: &AtomicBool) -> anyhow::Result<String> {
        self.snapshot_within(stop, TIME_LIMIT, SIZE_LIMIT)
    }

    fn snapshot_within(
        &self,
        stop: &AtomicBool,
        time: Duration,
        size: u64,
    ) -> anyhow::Result<String> {
        let started = Instant::now();
        let check = || -> anyhow::Result<()> {
            if stop.load(Ordering::SeqCst) {
                anyhow::bail!("interrupted");
            }
            if started.elapsed() >= time {
                anyhow::bail!(
                    "gave up after {} seconds: the project is too big to snapshot",
                    time.as_secs()
                );
            }
            Ok(())
        };
        let _guard = loop {
            check()?;
            match GIT_LOCK.try_lock() {
                Ok(guard) => break guard,
                Err(TryLockError::Poisoned(e)) => break e.into_inner(),
                Err(TryLockError::WouldBlock) => std::thread::sleep(POLL),
            }
        };
        // Secrets and build output an earlier version recorded are dropped from the index.
        let tracked = self.git_unless(&["ls-files", "-z"], Vec::new(), &check)?;
        let dropped = nul_list(names(&tracked).filter(|p| left_out(&self.work_tree, p)));
        if !dropped.is_empty() {
            self.git_unless(
                &["update-index", "--force-remove", "-z", "--stdin"],
                dropped,
                &check,
            )?;
        }
        // List what changed first, so secrets are never read into the store.
        let listing = self.git_unless(
            &[
                "ls-files",
                "-z",
                "--others",
                "--modified",
                "--exclude-standard",
            ],
            Vec::new(),
            &check,
        )?;
        let mut paths = BTreeSet::new();
        let mut bytes = 0u64;
        for path in names(&listing) {
            check()?;
            // A name ending in `/` is a repository inside the project: not ours to copy.
            if path.ends_with('/') || left_out(&self.work_tree, path) {
                continue;
            }
            let file = self.work_tree.join(path);
            if let Ok(meta) = std::fs::symlink_metadata(&file)
                && meta.is_file()
            {
                // Leave out what can't be read rather than fail the whole snapshot.
                if std::fs::File::open(&file).is_err() {
                    continue;
                }
                if paths.insert(path) {
                    bytes = bytes.saturating_add(meta.len());
                }
                if bytes > size {
                    anyhow::bail!(
                        "more than {} MB of files to copy: the project is too big to snapshot",
                        size >> 20
                    );
                }
            } else {
                paths.insert(path);
            }
        }
        if !paths.is_empty() {
            self.git_unless(
                &[
                    "update-index",
                    "--add",
                    "--remove",
                    "--replace",
                    "-z",
                    "--stdin",
                ],
                nul_list(paths),
                &check,
            )?;
        }
        let tree = self.git_unless(&["write-tree"], Vec::new(), &check)?;
        Ok(String::from_utf8_lossy(&tree).trim().to_owned())
    }

    /// Runs git with `input` on its stdin, killing it as soon as `check` fails.
    fn git_unless(
        &self,
        args: &[&str],
        input: Vec<u8>,
        check: &dyn Fn() -> anyhow::Result<()>,
    ) -> anyhow::Result<Vec<u8>> {
        check()?;
        let mut child = self
            .command()
            .args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()?;
        let mut stdin = child.stdin.take().expect("stdin is piped");
        let writer = std::thread::spawn(move || stdin.write_all(&input));
        let drain = |mut pipe: Box<dyn Read + Send>| {
            std::thread::spawn(move || {
                let mut out = Vec::new();
                let _ = pipe.read_to_end(&mut out);
                out
            })
        };
        let stdout = drain(Box::new(child.stdout.take().expect("stdout is piped")));
        let stderr = drain(Box::new(child.stderr.take().expect("stderr is piped")));
        let status = loop {
            if let Some(status) = child.try_wait()? {
                break status;
            }
            if let Err(error) = check() {
                stop_child(&mut child);
                // The index is private to mage, and its only writer has just stopped.
                let mut lock = self.index.clone().into_os_string();
                lock.push(".lock");
                let _ = std::fs::remove_file(lock);
                return Err(error);
            }
            std::thread::sleep(POLL);
        };
        let _ = writer.join();
        let out = stdout.join().unwrap_or_default();
        let err = stderr.join().unwrap_or_default();
        if !status.success() {
            anyhow::bail!(
                "git {}: {}",
                args.join(" "),
                String::from_utf8_lossy(&err).trim()
            );
        }
        Ok(out)
    }

    /// Files that differ between two trees: `(status, path)`.
    pub fn changes(&self, from: &str, to: &str) -> anyhow::Result<Vec<(char, String)>> {
        let out = self.git(&[
            "diff-tree",
            "-r",
            "--no-renames",
            "--name-status",
            "-z",
            from,
            to,
        ])?;
        let mut fields = out.split('\0').filter(|s| !s.is_empty());
        let mut files = Vec::new();
        while let (Some(status), Some(path)) = (fields.next(), fields.next()) {
            if !left_out(&self.work_tree, path) {
                files.push((status.chars().next().unwrap_or('M'), path.to_owned()));
            }
        }
        Ok(files)
    }

    /// A unified diff between two trees, optionally for some paths only.
    pub fn diff(&self, from: &str, to: &str, paths: &[String]) -> anyhow::Result<String> {
        let mut args = vec![
            "diff",
            "--no-color",
            "--no-renames",
            "--no-ext-diff",
            from,
            to,
            "--",
        ];
        let shown = paths
            .iter()
            .map(String::as_str)
            .filter(|p| !left_out(&self.work_tree, p));
        args.extend(shown);
        // With every path filtered out, git would diff everything instead.
        if !paths.is_empty() && args.last() == Some(&"--") {
            return Ok(String::new());
        }
        self.git(&args)
    }

    /// Puts `paths` back to how they are in `target`, but only where the file is still
    /// as mage left it in `expected`; files missing from `target` are deleted.
    pub fn restore(
        &self,
        target: &str,
        expected: &str,
        paths: &[String],
    ) -> anyhow::Result<Restored> {
        let now = self.snapshot()?;
        let drifted: std::collections::HashSet<String> = self
            .changes(expected, &now)?
            .into_iter()
            .map(|(_, p)| p)
            .collect();
        let mut restored = Restored::default();
        for path in paths {
            // A secret or build output an old snapshot holds is left as it is now.
            if path.starts_with(".git/") || path == ".git" || left_out(&self.work_tree, path) {
                continue;
            }
            if drifted.contains(path) {
                let diff = self
                    .diff(expected, &now, std::slice::from_ref(path))
                    .unwrap_or_default();
                restored.conflicts.push((path.clone(), diff));
                continue;
            }
            let file = self.work_tree.join(path);
            match self.blob(target, path)? {
                Some((mode, bytes)) => {
                    if let Some(parent) = file.parent() {
                        std::fs::create_dir_all(parent)?;
                    }
                    if mode == "120000" {
                        let _ = std::fs::remove_file(&file);
                        #[cfg(unix)]
                        std::os::unix::fs::symlink(
                            String::from_utf8_lossy(&bytes).as_ref(),
                            &file,
                        )?;
                    } else {
                        std::fs::write(&file, &bytes)?;
                        #[cfg(unix)]
                        {
                            use std::os::unix::fs::PermissionsExt;
                            let exec = if mode == "100755" { 0o755 } else { 0o644 };
                            std::fs::set_permissions(&file, std::fs::Permissions::from_mode(exec))?;
                        }
                    }
                }
                None => {
                    if std::fs::symlink_metadata(&file).is_ok() {
                        std::fs::remove_file(&file)?;
                        remove_empty_parents(&file, &self.work_tree);
                    }
                }
            }
            restored.changed.push(path.clone());
        }
        Ok(restored)
    }

    /// A file's mode and bytes in a tree, or `None` if it isn't there.
    fn blob(&self, tree: &str, path: &str) -> anyhow::Result<Option<(String, Vec<u8>)>> {
        let listing = self.git(&["ls-tree", "-z", tree, "--", path])?;
        let Some(entry) = listing.split('\0').find(|e| !e.is_empty()) else {
            return Ok(None);
        };
        let (meta, _) = entry.split_once('\t').unwrap_or((entry, ""));
        let mut parts = meta.split_whitespace();
        let mode = parts.next().unwrap_or("100644").to_owned();
        let _kind = parts.next();
        let id = parts.next().unwrap_or_default();
        let output = self.command().args(["cat-file", "blob", id]).output()?;
        if !output.status.success() {
            anyhow::bail!("couldn't read {path} from the snapshot");
        }
        Ok(Some((mode, output.stdout)))
    }
}

fn remove_empty_parents(file: &Path, root: &Path) {
    let mut dir = file.parent();
    while let Some(d) = dir {
        if d == root || std::fs::remove_dir(d).is_err() {
            break;
        }
        dir = d.parent();
    }
}

/// A finished turn's snapshots: `(before, after, changed files)`.
pub type TurnChanges = (String, String, Vec<(char, String)>);

/// Watches one turn: snapshots lazily before the first change.
#[derive(Debug, Default)]
pub struct Tracker {
    snapshots: Option<Snapshots>,
    before: Mutex<Option<String>>,
    /// Where to note the starting snapshot, so a crash mid-turn can still be undone.
    record_as: Option<String>,
    /// Set when the turn is interrupted, to stop a starting snapshot.
    stop: Arc<AtomicBool>,
    /// A snapshot failed this turn, so later tool calls don't wait for another try.
    failed: AtomicBool,
}

impl Tracker {
    pub fn new(snapshots: Option<Snapshots>) -> Tracker {
        Tracker {
            snapshots,
            ..Default::default()
        }
    }

    /// Saves the starting snapshot under `turn-before:<session>` too.
    pub fn for_session(mut self, session: &str) -> Tracker {
        self.record_as = Some(format!("turn-before:{session}"));
        self
    }

    /// A new turn begins: forget an earlier interrupt or failure.
    pub fn begin_turn(&self) {
        self.stop.store(false, Ordering::SeqCst);
        self.failed.store(false, Ordering::SeqCst);
    }

    /// Stops a starting snapshot that is still being taken.
    pub fn interrupt(&self) {
        self.stop.store(true, Ordering::SeqCst);
    }

    /// Call before a tool may change files.
    pub fn before_change(&self) {
        let Some(snapshots) = &self.snapshots else {
            return;
        };
        let mut before = self.before.lock().unwrap_or_else(|e| e.into_inner());
        if before.is_none() && !self.failed.load(Ordering::SeqCst) {
            match snapshots.snapshot_unless(&self.stop) {
                Ok(tree) => {
                    if let Some(key) = &self.record_as {
                        crate::store::get().set_kv(key, tree.clone());
                    }
                    *before = Some(tree);
                }
                Err(error) => {
                    self.failed.store(true, Ordering::SeqCst);
                    eprintln!("mage: couldn't snapshot files for undo: {error:#}");
                }
            }
        }
    }

    #[cfg(test)]
    fn finish(&self) -> Option<TurnChanges> {
        self.finish_unless(&AtomicBool::new(false))
    }

    /// Ends the turn: `(before, after, files)` if anything was snapshotted and changed.
    /// Gives up as soon as `stop` is set.
    pub fn finish_unless(&self, stop: &AtomicBool) -> Option<TurnChanges> {
        let snapshots = self.snapshots.as_ref()?;
        let before = self
            .before
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take()?;
        let after = snapshots
            .snapshot_unless(stop)
            .map_err(|error| eprintln!("mage: couldn't snapshot files for undo: {error:#}"))
            .ok()?;
        let files = snapshots.changes(&before, &after).ok()?;
        (!files.is_empty()).then_some((before, after, files))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn setup() -> (PathBuf, Snapshots) {
        let root = std::env::temp_dir().join(format!("mage-cp-{}", uuid::Uuid::new_v4()));
        let project = root.join("project");
        std::fs::create_dir_all(project.join("src")).unwrap();
        std::fs::write(project.join("src/main.rs"), "fn main() {}\n").unwrap();
        std::fs::write(project.join("gone.txt"), "delete me\n").unwrap();
        std::fs::write(project.join("data.bin"), [0u8, 159, 146, 150, 255, 0, 10]).unwrap();
        std::fs::write(project.join(".gitignore"), "target/\n").unwrap();
        std::fs::create_dir_all(project.join("target")).unwrap();
        std::fs::write(project.join("target/out"), "ignored").unwrap();
        let snapshots =
            Snapshots::open_in(&root.join("store"), &project, "s1").expect("git is installed");
        (root, snapshots)
    }

    fn read(s: &Snapshots, path: &str) -> Option<Vec<u8>> {
        std::fs::read(s.work_tree.join(path)).ok()
    }

    #[test]
    fn undo_and_redo_round_trip() {
        let (root, s) = setup();
        let tracker = Tracker::new(Some(s.clone()));
        let original_main = read(&s, "src/main.rs");
        let original_bin = read(&s, "data.bin");

        tracker.before_change();
        // A turn edits, creates, deletes, and rewrites a binary file.
        std::fs::write(
            s.work_tree.join("src/main.rs"),
            "fn main() { println!(\"hi\"); }\n",
        )
        .unwrap();
        std::fs::create_dir_all(s.work_tree.join("src/new")).unwrap();
        std::fs::write(s.work_tree.join("src/new/lib.rs"), "pub fn x() {}\n").unwrap();
        std::fs::remove_file(s.work_tree.join("gone.txt")).unwrap();
        std::fs::write(s.work_tree.join("data.bin"), [1u8, 2, 3]).unwrap();
        std::fs::write(s.work_tree.join("target/out"), "still ignored").unwrap();
        let (before, after, files) = tracker.finish().unwrap();
        let mut statuses: Vec<_> = files.iter().map(|(c, p)| format!("{c} {p}")).collect();
        statuses.sort();
        assert_eq!(
            statuses,
            [
                "A src/new/lib.rs",
                "D gone.txt",
                "M data.bin",
                "M src/main.rs"
            ]
        );
        let edited_main = read(&s, "src/main.rs");

        // Undo: back to exactly the old bytes; the new file and its folder are gone.
        let paths: Vec<String> = files.iter().map(|(_, p)| p.clone()).collect();
        let undone = s.restore(&before, &after, &paths).unwrap();
        assert!(undone.conflicts.is_empty());
        assert_eq!(read(&s, "src/main.rs"), original_main);
        assert_eq!(read(&s, "data.bin"), original_bin);
        assert_eq!(read(&s, "gone.txt").as_deref(), Some(&b"delete me\n"[..]));
        assert!(!s.work_tree.join("src/new").exists());
        assert_eq!(
            read(&s, "target/out").as_deref(),
            Some(&b"still ignored"[..])
        );

        // Redo: forward again, byte for byte.
        let redone = s.restore(&after, &before, &paths).unwrap();
        assert!(redone.conflicts.is_empty());
        assert_eq!(read(&s, "src/main.rs"), edited_main);
        assert_eq!(read(&s, "data.bin").as_deref(), Some(&[1u8, 2, 3][..]));
        assert!(read(&s, "gone.txt").is_none());
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn files_changed_since_are_not_clobbered() {
        let (root, s) = setup();
        let tracker = Tracker::new(Some(s.clone()));
        tracker.before_change();
        std::fs::write(s.work_tree.join("src/main.rs"), "mage's change\n").unwrap();
        std::fs::write(s.work_tree.join("gone.txt"), "mage's other change\n").unwrap();
        let (before, after, files) = tracker.finish().unwrap();
        // The user edits one of the files afterwards.
        std::fs::write(s.work_tree.join("src/main.rs"), "the user's own work\n").unwrap();
        let paths: Vec<String> = files.iter().map(|(_, p)| p.clone()).collect();
        let restored = s.restore(&before, &after, &paths).unwrap();
        assert_eq!(restored.changed, ["gone.txt"]);
        assert_eq!(restored.conflicts.len(), 1);
        assert_eq!(restored.conflicts[0].0, "src/main.rs");
        assert!(restored.conflicts[0].1.contains("+the user's own work"));
        assert_eq!(
            read(&s, "src/main.rs").as_deref(),
            Some(&b"the user's own work\n"[..])
        );
        assert_eq!(read(&s, "gone.txt").as_deref(), Some(&b"delete me\n"[..]));
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn turns_without_changes_leave_no_checkpoint() {
        let (root, s) = setup();
        let tracker = Tracker::new(Some(s));
        assert!(tracker.finish().is_none());
        tracker.before_change();
        assert!(tracker.finish().is_none());
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn home_and_private_folders_are_never_snapshotted() {
        let home = dirs::home_dir().unwrap();
        let store = std::env::temp_dir().join(format!("mage-cp-{}", uuid::Uuid::new_v4()));
        assert!(Snapshots::open_in(&store, &home, "s1").is_none());
        assert!(Snapshots::open_in(&store, Path::new("/"), "s1").is_none());
        assert!(!store.exists());
        let home = Path::new("/home/someone");
        for private in ["", ".ssh", ".config", ".local/share", ".aws/cli"] {
            assert!(is_private_project(&home.join(private), home), "{private}");
        }
        assert!(is_private_project(Path::new("/home"), home));
        assert!(!is_private_project(&home.join("code/app"), home));
        assert!(!is_private_project(Path::new("/data/work/app"), home));
    }

    #[test]
    fn secrets_stay_out_even_when_unignored_or_already_recorded() {
        let (root, s) = setup();
        let secrets = [".env", "deploy.key", "sub/.ssh/config", "credentials.json"];
        std::fs::create_dir_all(s.work_tree.join("sub/.ssh")).unwrap();
        for path in secrets {
            std::fs::write(s.work_tree.join(path), "hunter2\n").unwrap();
        }
        std::fs::write(s.work_tree.join(".env.example"), "KEY=\n").unwrap();
        std::fs::write(s.work_tree.join(".gitignore"), "target/\n!*.key\n").unwrap();
        // As an older version would have: the secret is already in the index.
        s.git(&["add", "-f", "--", ".env"]).unwrap();
        let tree = s.snapshot().unwrap();
        let listed = s.git(&["ls-tree", "-r", "--name-only", &tree]).unwrap();
        for path in secrets {
            assert!(!listed.lines().any(|l| l == path), "{path} was recorded");
        }
        assert!(listed.lines().any(|l| l == ".env.example"));
        assert!(listed.lines().any(|l| l == "src/main.rs"));
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn build_output_stays_out_without_a_gitignore_and_is_dropped_if_recorded() {
        let (root, s) = setup();
        std::fs::remove_file(s.work_tree.join(".gitignore")).unwrap();
        let built = [
            "target/debug/app",
            "web/node_modules/x/index.js",
            ".venv/bin/python",
            "src/__pycache__/m.pyc",
        ];
        for path in built {
            let file = s.work_tree.join(path);
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            std::fs::write(file, "built\n").unwrap();
        }
        // As an older version would have: build output already in the index.
        s.git(&["add", "-f", "--", "target/debug/app"]).unwrap();
        let before = s.git(&["write-tree"]).unwrap().trim().to_owned();
        let tree = s.snapshot().unwrap();
        let listed = s.git(&["ls-tree", "-r", "--name-only", &tree]).unwrap();
        for path in built {
            assert!(!listed.lines().any(|l| l == path), "{path} was recorded");
        }
        assert!(listed.lines().any(|l| l == "src/main.rs"));
        // Dropping it isn't a change a turn made, so undo never deletes it.
        assert!(
            !s.changes(&before, &tree)
                .unwrap()
                .iter()
                .any(|(_, p)| p.starts_with("target/"))
        );
        // A folder that only contains the word is still recorded.
        assert!(!is_build_output("src/targets/a.rs"));
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn snapshots_can_be_interrupted_and_have_limits() {
        let (root, s) = setup();
        let go = AtomicBool::new(false);
        let stop = AtomicBool::new(true);
        let error = s.snapshot_unless(&stop).unwrap_err();
        assert_eq!(error.to_string(), "interrupted");
        assert!(s.snapshot_within(&go, Duration::ZERO, SIZE_LIMIT).is_err());
        let error = s.snapshot_within(&go, TIME_LIMIT, 4).unwrap_err();
        assert!(error.to_string().contains("too big"), "{error}");
        // A git left waiting on its input is killed when the turn is interrupted.
        let asked = Instant::now();
        let check = || -> anyhow::Result<()> {
            anyhow::ensure!(asked.elapsed() < Duration::from_millis(100), "interrupted");
            Ok(())
        };
        let slow = ["-c", "alias.wait=!exec sleep 30", "wait"];
        assert!(s.git_unless(&slow, Vec::new(), &check).is_err());
        assert!(asked.elapsed() < Duration::from_secs(10));
        // None of that gets in the way of the next snapshot.
        s.snapshot().unwrap();
        std::fs::remove_dir_all(root).unwrap();
    }
}
