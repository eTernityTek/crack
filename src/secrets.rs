//! Secrets kept in a password manager: anywhere mage takes a key (a provider's
//! `api_key`, a key variable, an MCP server's environment or headers), the value can
//! name where the secret is instead of being it:
//!
//! - `op://Vault/Item/field`: 1Password (`op read`)
//! - `bw://Item` or `bw://Item/field`: Bitwarden (`bw get`; the password by default)
//! - `pass://path/to/entry`: pass (its first line)
//! - `keyring://service/account`: the system keyring (`secret-tool` on Linux, the
//!   keychain on macOS)
//!
//! Each is fetched the first time it's needed (the password manager may ask to be
//! unlocked) and kept for the rest of the process.

use std::collections::HashMap;
use std::process::{Command, Stdio};
use std::sync::Mutex;

static CACHE: Mutex<Option<HashMap<String, String>>> = Mutex::new(None);

/// Whether `value` names a secret rather than being one.
pub fn is_reference(value: &str) -> bool {
    ["op://", "bw://", "pass://", "keyring://"]
        .iter()
        .any(|p| value.trim_start().starts_with(p))
}

/// The secret `value` names, or `value` itself when it isn't a reference. A secret
/// that can't be fetched comes back empty (with a warning), so it reads as no key.
pub fn resolve(value: &str) -> String {
    let value = value.trim();
    if !is_reference(value) {
        return value.to_owned();
    }
    if let Some(found) = CACHE
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get_or_insert_default()
        .get(value)
    {
        return found.clone();
    }
    let fetched = fetch(value).unwrap_or_else(|error| {
        eprintln!("warning: couldn't read the secret {value}: {error:#}");
        tracing::warn!(reference = value, error = %format!("{error:#}"), "couldn't read a secret");
        String::new()
    });
    CACHE
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get_or_insert_default()
        .insert(value.to_owned(), fetched.clone());
    fetched
}

fn fetch(reference: &str) -> anyhow::Result<String> {
    let (scheme, rest) = reference.split_once("://").unwrap_or(("", reference));
    let (program, args): (&str, Vec<String>) = match scheme {
        "op" => (
            "op",
            vec!["read".into(), "--no-newline".into(), reference.into()],
        ),
        "bw" => {
            let (item, field) = rest.split_once('/').unwrap_or((rest, "password"));
            match field {
                "password" | "username" | "totp" | "notes" | "uri" => {
                    ("bw", vec!["get".into(), field.into(), item.into()])
                }
                // A custom field: from the item's JSON.
                custom => {
                    let item = run("bw", &["get".into(), "item".into(), item.into()])?;
                    let item: serde_json::Value = serde_json::from_str(&item)?;
                    return item["fields"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .find(|f| f["name"] == custom)
                        .and_then(|f| f["value"].as_str())
                        .map(str::to_owned)
                        .ok_or_else(|| anyhow::anyhow!("the item has no field {custom:?}"));
                }
            }
        }
        "pass" => {
            let entry = run("pass", &["show".into(), rest.into()])?;
            return Ok(entry.lines().next().unwrap_or_default().to_owned());
        }
        "keyring" => {
            let (service, account) = rest.split_once('/').unwrap_or((rest, ""));
            if cfg!(target_os = "macos") {
                let mut args = vec![
                    "find-generic-password".to_owned(),
                    "-s".into(),
                    service.into(),
                    "-w".into(),
                ];
                if !account.is_empty() {
                    args.extend(["-a".into(), account.into()]);
                }
                ("security", args)
            } else {
                let mut args = vec!["lookup".to_owned(), "service".into(), service.into()];
                if !account.is_empty() {
                    args.extend(["username".into(), account.into()]);
                }
                ("secret-tool", args)
            }
        }
        other => anyhow::bail!("no password manager {other:?}"),
    };
    let secret = run(program, &args)?;
    let secret = secret.trim_end_matches(['\n', '\r']).to_owned();
    if secret.is_empty() {
        anyhow::bail!("{program} returned nothing");
    }
    Ok(secret)
}

/// Runs the password manager's command; its output, or why it failed. It may ask for
/// the vault to be unlocked, on the terminal or in its own window.
fn run(program: &str, args: &[String]) -> anyhow::Result<String> {
    let output = Command::new(program)
        .args(args)
        .stdin(Stdio::inherit())
        .stderr(Stdio::piped())
        .output()
        .map_err(|e| anyhow::anyhow!("couldn't run {program} ({e}); is it installed?"))?;
    if !output.status.success() {
        anyhow::bail!(
            "{program}: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        );
    }
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_references_are_fetched() {
        assert!(is_reference("op://Work/OpenAI/credential") && is_reference(" pass://ai/key"));
        assert!(!is_reference("sk-proj-abc") && !is_reference("https://example.com"));
        assert_eq!(resolve("sk-plain"), "sk-plain");
        // A manager that isn't there gives no key rather than the reference itself.
        assert_eq!(
            resolve("bogus-manager-not-real://x"),
            "bogus-manager-not-real://x"
        );
        assert_eq!(
            fetch("nope://x").unwrap_err().to_string(),
            "no password manager \"nope\""
        );
    }

    #[test]
    fn pass_entries_give_their_first_line() {
        // A stand-in `pass` on PATH prints an entry with more lines after the secret.
        let dir = std::env::temp_dir().join(format!("mage-secrets-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let fake = dir.join("pass");
        std::fs::write(
            &fake,
            "#!/bin/sh\nprintf 'sk-from-pass\\nurl: example\\n'\n",
        )
        .unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&fake, std::fs::Permissions::from_mode(0o755)).unwrap();
            let secret = run(fake.to_str().unwrap(), &["show".into(), "ai/key".into()]).unwrap();
            assert_eq!(secret.lines().next(), Some("sk-from-pass"));
        }
        let _ = std::fs::remove_dir_all(dir);
    }
}
