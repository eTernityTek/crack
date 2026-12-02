//! Where shell commands run: on this machine (the default, sandboxed), in a Docker or
//! Podman container, or on another machine over SSH. From the user's own config only
//! (a project's could otherwise send every command somewhere of its choosing):
//!
//! ```toml
//! [shell]
//! backend = "docker"          # or "ssh"; "local" is the default
//! image = "rust:1.90"         # docker: a fresh container per command from this image,
//! container = "dev"           #   or commands run in this running container
//! runtime = "podman"          # docker: the program (default docker)
//! network = false             # docker: no network in the container
//! host = "me@build-box"       # ssh: where commands run
//! remote_dir = "/srv/app"     # ssh, modal: the project's copy there (default: the same path)
//! sandbox = "sb-abc123"       # modal: commands run in this running sandbox,
//! gpu = "a10g"                #   or in a fresh container from `image` (with a GPU)
//! volumes = ["data"]          # modal: volumes mounted at /mnt/<name>
//! upload = false              # modal: don't upload the project with each command
//! ```
//!
//! Modal (`modal shell`, its CLI, signed in) runs each command in a fresh container
//! with a copy of the project uploaded to `/mnt/<folder>`, so what commands change there
//! doesn't come back; or in a running sandbox, where it stays. Builds without `cloud`
//! have no Modal backend.
//!
//! A container gets the project mounted at the same path, so the file tools and the
//! commands see the same files. Over SSH, commands run in the remote copy: keep it in
//! step (a shared filesystem, or a sync tool), since the file tools work on this
//! machine's copy.

use serde::Deserialize;
use std::path::Path;

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
pub struct ShellConfig {
    pub backend: Option<String>,
    pub image: Option<String>,
    pub container: Option<String>,
    pub runtime: Option<String>,
    pub network: Option<bool>,
    pub host: Option<String>,
    pub remote_dir: Option<String>,
    pub sandbox: Option<String>,
    pub gpu: Option<String>,
    pub volumes: Vec<String>,
    pub upload: Option<bool>,
}

fn quote(text: &str) -> String {
    format!("'{}'", text.replace('\'', r"'\''"))
}

impl ShellConfig {
    fn backend(&self) -> &str {
        self.backend.as_deref().unwrap_or("local")
    }

    /// Whether commands run somewhere other than this machine's sandbox.
    pub fn remote(&self) -> bool {
        matches!(self.backend(), "docker" | "podman" | "ssh" | "modal")
    }

    /// The command line that runs `command` in `workdir` there, or `None` to run it here.
    pub fn argv(
        &self,
        command: &str,
        workdir: &Path,
        root: &Path,
    ) -> anyhow::Result<Option<Vec<String>>> {
        // Where `workdir` is inside the project, in `/` form.
        let inside = posix(workdir.strip_prefix(root).unwrap_or(Path::new("")));
        let below = |top: &str| {
            if inside.is_empty() {
                top.to_owned()
            } else {
                format!("{}/{inside}", top.trim_end_matches('/'))
            }
        };
        match self.backend() {
            "local" | "" => Ok(None),
            "docker" | "podman" => {
                let runtime = self.runtime.clone().unwrap_or_else(|| {
                    if self.backend() == "podman" {
                        "podman".into()
                    } else {
                        "docker".into()
                    }
                });
                let mut argv = vec![runtime];
                // The project, mounted where it is here; a Windows path can't be one in a
                // Linux container, so there it's /workspace.
                let mounted = if cfg!(windows) {
                    "/workspace".to_owned()
                } else {
                    root.display().to_string()
                };
                let workdir = below(&mounted);
                if let Some(container) = self.container.as_deref().filter(|c| !c.is_empty()) {
                    argv.extend([
                        "exec".into(),
                        "-i".into(),
                        "-w".into(),
                        workdir,
                        container.to_owned(),
                    ]);
                } else {
                    let image =
                        self.image
                            .as_deref()
                            .filter(|i| !i.is_empty())
                            .ok_or_else(|| {
                                anyhow::anyhow!(
                                    "[shell] backend = \"docker\" needs an `image` or a `container`"
                                )
                            })?;
                    let mount = format!("{}:{mounted}", root.display());
                    argv.extend(
                        [
                            "run", "--rm", "-i", "--init", "-v", &mount, "-w", &workdir, "-e",
                            "MAGE=1",
                        ]
                        .map(str::to_owned),
                    );
                    if self.network == Some(false) {
                        argv.extend(["--network".into(), "none".into()]);
                    }
                    // Files the command makes belong to the user, not root.
                    #[cfg(unix)]
                    {
                        // SAFETY: getuid and getgid can't fail.
                        let (uid, gid) = unsafe { (libc::getuid(), libc::getgid()) };
                        argv.extend(["--user".into(), format!("{uid}:{gid}")]);
                    }
                    argv.push(image.to_owned());
                }
                argv.extend(["bash".into(), "-lc".into(), command.to_owned()]);
                Ok(Some(argv))
            }
            "ssh" => {
                let host = self
                    .host
                    .as_deref()
                    .filter(|h| !h.is_empty())
                    .ok_or_else(|| anyhow::anyhow!("[shell] backend = \"ssh\" needs a `host`"))?;
                let there = match self.remote_dir.as_deref().filter(|d| !d.is_empty()) {
                    Some(dir) => below(dir),
                    None => below(&posix(root)),
                };
                let remote = format!("cd {} && bash -lc {}", quote(&there), quote(command));
                Ok(Some(
                    [
                        "ssh",
                        "-o",
                        "BatchMode=yes",
                        "-o",
                        "ConnectTimeout=15",
                        host,
                        "--",
                        &remote,
                    ]
                    .map(str::to_owned)
                    .to_vec(),
                ))
            }
            "modal" => self.modal_argv(command, root, &below),
            other => {
                anyhow::bail!("[shell] backend {other:?}: use local, docker, podman, ssh or modal")
            }
        }
    }

    /// `modal shell`: in the running sandbox, or a fresh container with the project
    /// uploaded (where commands start in `/mnt/<folder>`, the folder they ran in here).
    #[cfg_attr(not(feature = "cloud"), allow(unused_variables))]
    fn modal_argv(
        &self,
        command: &str,
        root: &Path,
        below: &dyn Fn(&str) -> String,
    ) -> anyhow::Result<Option<Vec<String>>> {
        #[cfg(not(feature = "cloud"))]
        anyhow::bail!(
            "[shell] backend = \"modal\" runs commands in Modal's cloud, which this build leaves out"
        );
        #[cfg(feature = "cloud")]
        {
            let mut argv: Vec<String> = vec!["modal".into(), "shell".into()];
            let there = match self.sandbox.as_deref().filter(|s| !s.is_empty()) {
                Some(sandbox) => {
                    argv.push(sandbox.to_owned());
                    self.remote_dir
                        .as_deref()
                        .filter(|d| !d.is_empty())
                        .map(below)
                }
                None => {
                    if let Some(image) = self.image.as_deref().filter(|i| !i.is_empty()) {
                        argv.extend(["--image".into(), image.to_owned()]);
                    }
                    if let Some(gpu) = self.gpu.as_deref().filter(|g| !g.is_empty()) {
                        argv.extend(["--gpu".into(), gpu.to_owned()]);
                    }
                    for volume in &self.volumes {
                        argv.extend(["--volume".into(), volume.clone()]);
                    }
                    if let Some(dir) = self.remote_dir.as_deref().filter(|d| !d.is_empty()) {
                        Some(below(dir))
                    } else if self.upload != Some(false) {
                        let name = root
                            .file_name()
                            .map(|n| n.to_string_lossy().into_owned())
                            .unwrap_or_else(|| "project".into());
                        argv.extend(["--add-local".into(), root.display().to_string()]);
                        Some(below(&format!("/mnt/{name}")))
                    } else {
                        None
                    }
                }
            };
            let run = match there {
                Some(dir) => format!("cd {} && bash -lc {}", quote(&dir), quote(command)),
                None => format!("bash -lc {}", quote(command)),
            };
            argv.extend(["--no-pty".into(), "--cmd".into(), run]);
            Ok(Some(argv))
        }
    }

    /// Where commands run, in a few words (the sidebar).
    pub fn summary(&self) -> String {
        match self.backend() {
            "ssh" => format!("ssh {}", self.host.as_deref().unwrap_or("?")),
            "modal" => match (&self.sandbox, &self.image) {
                (Some(s), _) => format!("modal {s}"),
                (None, Some(i)) => format!("modal {i}"),
                _ => "modal".into(),
            },
            other => match (&self.container, &self.image) {
                (Some(c), _) => format!("{other} exec {c}"),
                (None, Some(i)) => format!("{other} {i}"),
                _ => other.to_owned(),
            },
        }
    }

    /// A line for the system prompt saying where commands run.
    pub fn describe(&self) -> Option<String> {
        let place = match self.backend() {
            "docker" | "podman" => match (&self.container, &self.image) {
                (Some(c), _) => format!("inside the running container `{c}`"),
                (None, Some(i)) => format!(
                    "in a fresh `{i}` container each time (the project mounted at the same path)"
                ),
                _ => return None,
            },
            "modal" => match self.sandbox.as_deref() {
                Some(sandbox) => format!("in the Modal sandbox `{sandbox}`"),
                None if self.remote_dir.is_some() || self.upload == Some(false) => {
                    "in a fresh Modal container each time".into()
                }
                None => "in a fresh Modal container each time, with a copy of the project under /mnt that's \
                     thrown away afterwards (changes there don't reach the user's copy)"
                    .into(),
            },
            "ssh" => format!(
                "on {} over SSH, in {}",
                self.host.as_deref().unwrap_or("?"),
                self.remote_dir.as_deref().unwrap_or("the same path")
            ),
            _ => return None,
        };
        Some(format!(
            "\n# Shell\nYour shell commands run {place}, not on the user's machine: tools and files there are \
             what count. The file tools (read, edit, write) work on the user's copy of the project.\n"
        ))
    }
}

/// `path` with `/` between its parts, as the far side (a container, an SSH host) wants.
fn posix(path: &Path) -> String {
    use std::path::Component;
    let parts: Vec<String> = path
        .components()
        .filter_map(|c| match c {
            // The root becomes the empty part before the first `/`.
            Component::RootDir => Some(String::new()),
            Component::CurDir => None,
            other => Some(other.as_os_str().to_string_lossy().into_owned()),
        })
        .collect();
    match parts.as_slice() {
        [only] if only.is_empty() => "/".into(),
        _ => parts.join("/"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn commands_are_wrapped_for_where_they_run() {
        let root = Path::new("/home/me/app");
        let docker = ShellConfig {
            backend: Some("docker".into()),
            image: Some("rust:1".into()),
            network: Some(false),
            ..Default::default()
        };
        let argv = docker
            .argv("cargo test", &root.join("crates/a"), root)
            .unwrap()
            .unwrap();
        let line = argv.join(" ");
        // On Windows the project is mounted at /workspace.
        let there = if cfg!(windows) {
            "/workspace"
        } else {
            "/home/me/app"
        };
        assert!(
            line.starts_with(&format!(
                "docker run --rm -i --init -v /home/me/app:{there} -w {there}/crates/a"
            )),
            "{line}"
        );
        assert!(
            line.contains("--network none") && line.ends_with("rust:1 bash -lc cargo test"),
            "{line}"
        );

        let exec = ShellConfig {
            backend: Some("docker".into()),
            container: Some("dev".into()),
            ..Default::default()
        };
        assert_eq!(
            exec.argv("ls", root, root).unwrap().unwrap().join(" "),
            format!("docker exec -i -w {there} dev bash -lc ls")
        );
        assert_eq!(posix(Path::new("/")), "/");

        #[cfg(feature = "cloud")]
        {
            let fresh = ShellConfig {
                backend: Some("modal".into()),
                image: Some("python:3.13".into()),
                gpu: Some("a10g".into()),
                volumes: vec!["data".into()],
                ..Default::default()
            };
            assert_eq!(
                fresh
                    .argv("pytest", &root.join("tests"), root)
                    .unwrap()
                    .unwrap(),
                [
                    "modal",
                    "shell",
                    "--image",
                    "python:3.13",
                    "--gpu",
                    "a10g",
                    "--volume",
                    "data",
                    "--add-local",
                    &root.display().to_string(),
                    "--no-pty",
                    "--cmd",
                    "cd '/mnt/app/tests' && bash -lc 'pytest'",
                ]
            );
            let sandbox = ShellConfig {
                backend: Some("modal".into()),
                sandbox: Some("sb-123".into()),
                remote_dir: Some("/work".into()),
                ..Default::default()
            };
            assert_eq!(
                sandbox.argv("ls", root, root).unwrap().unwrap().join(" "),
                "modal shell sb-123 --no-pty --cmd cd '/work' && bash -lc 'ls'"
            );
            assert!(
                sandbox
                    .describe()
                    .unwrap()
                    .contains("Modal sandbox `sb-123`")
            );
        }
        #[cfg(not(feature = "cloud"))]
        assert!(
            ShellConfig {
                backend: Some("modal".into()),
                ..Default::default()
            }
            .argv("ls", root, root)
            .is_err()
        );
        assert_eq!(posix(Path::new("a/./b")), "a/b");

        let ssh = ShellConfig {
            backend: Some("ssh".into()),
            host: Some("me@box".into()),
            remote_dir: Some("/srv/app".into()),
            ..Default::default()
        };
        let argv = ssh
            .argv("echo 'hi'", &root.join("src"), root)
            .unwrap()
            .unwrap();
        assert_eq!(
            argv.last().unwrap(),
            r"cd '/srv/app/src' && bash -lc 'echo '\''hi'\'''"
        );
        assert_eq!(
            argv[..6],
            [
                "ssh",
                "-o",
                "BatchMode=yes",
                "-o",
                "ConnectTimeout=15",
                "me@box"
            ]
        );

        assert!(
            ShellConfig::default()
                .argv("ls", root, root)
                .unwrap()
                .is_none()
        );
        assert!(
            ShellConfig {
                backend: Some("docker".into()),
                ..Default::default()
            }
            .argv("ls", root, root)
            .is_err()
        );
    }
}
