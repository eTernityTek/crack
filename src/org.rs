//! Organisation policy: a file the machine's administrator controls
//! (`config::policy_path()`, normally `/etc/mage/policy.toml`), applied over every other
//! setting. Its settings win (and its `[permissions] deny` rules can't be undone, since
//! deny rules are checked first), `[network]` limits where traffic goes, and `[policy]`
//! says what's off:
//!
//! ```toml
//! [policy]
//! providers = ["anthropic", "bedrock"]     # only these model providers
//! disable = ["yolo", "web_ui", "browser", "plugins"]
//! require_sandbox = true                   # shell commands always sandboxed
//! message = "Ask #it-help to change these."
//! ```
//!
//! `disable` takes tool names (`webfetch`, `execute`, …) and these groups: `yolo`,
//! `web_ui`, `browser`, `plugins` (installing plugins and extensions), `mcp` (MCP
//! servers' tools), `media` (image and video generation), `schedule`, `web` (fetching
//! and searching the web).

use std::sync::OnceLock;

#[derive(Clone, Debug, Default, serde::Deserialize)]
#[serde(default)]
pub struct Policy {
    pub providers: Vec<String>,
    pub disable: Vec<String>,
    pub require_sandbox: bool,
    pub message: Option<String>,
}

/// The policy, read once.
pub fn get() -> &'static Policy {
    static POLICY: OnceLock<Policy> = OnceLock::new();
    POLICY.get_or_init(|| {
        let path = crate::config::policy_path();
        let Ok(text) = std::fs::read_to_string(&path) else {
            return Policy::default();
        };
        match text.parse::<toml::Table>() {
            Ok(table) => table
                .get("policy")
                .cloned()
                .and_then(|p| p.try_into().ok())
                .unwrap_or_default(),
            Err(error) => {
                // A policy that doesn't read can't be ignored: everything it could limit is off.
                eprintln!(
                    "error: {}: {error}; everything a policy can turn off is off",
                    path.display()
                );
                Policy {
                    providers: vec!["none".into()],
                    disable: [
                        "yolo", "web_ui", "browser", "plugins", "mcp", "media", "schedule", "web",
                    ]
                    .map(str::to_owned)
                    .to_vec(),
                    require_sandbox: true,
                    message: Some(format!("{} couldn't be read", path.display())),
                }
            }
        }
    })
}

impl Policy {
    /// Whether `what` (a group or a tool) is turned off.
    pub fn disables(&self, what: &str) -> bool {
        self.disable.iter().any(|d| d == what)
    }

    /// Whether the tool `name` is turned off, by name or by its group.
    pub fn disables_tool(&self, name: &str) -> bool {
        let group = match name {
            "browser" => Some("browser"),
            "generate_image" | "generate_video" => Some("media"),
            "schedule" => Some("schedule"),
            "webfetch" | "websearch" => Some("web"),
            n if n.starts_with("mcp__") || n == "mcp_search" || n == "read_mcp_resource" => {
                Some("mcp")
            }
            _ => None,
        };
        self.disables(name) || group.is_some_and(|g| self.disables(g))
    }

    pub fn allows_provider(&self, id: &str) -> bool {
        self.providers.is_empty() || self.providers.iter().any(|p| p == id)
    }

    /// Why something was refused, for the user.
    pub fn refusal(&self, what: &str) -> String {
        format!(
            "{what} is turned off by your organisation's policy ({}).{}",
            crate::config::policy_path().display(),
            self.message
                .as_deref()
                .map(|m| format!(" {m}"))
                .unwrap_or_default()
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn groups_cover_their_tools() {
        let policy = Policy {
            disable: vec!["mcp".into(), "media".into(), "execute".into()],
            providers: vec!["anthropic".into()],
            ..Default::default()
        };
        assert!(
            policy.disables_tool("mcp__github__create_issue") && policy.disables_tool("mcp_search")
        );
        assert!(policy.disables_tool("generate_video") && policy.disables_tool("execute"));
        assert!(!policy.disables_tool("read") && !policy.disables_tool("webfetch"));
        assert!(policy.allows_provider("anthropic") && !policy.allows_provider("openai"));
        assert!(Policy::default().allows_provider("anything"));
    }
}
