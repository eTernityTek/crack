//! What a provider has refused, remembered for the rest of the run so the request is
//! fixed and sent again rather than failing: a field it doesn't take (`temperature`,
//! `reasoning_content`, `verbosity`…), schema features its grammar compiler can't
//! handle (`pattern`, `format`, enum values with `/`), images on a model that can't
//! read them, Claude thinking signatures it won't accept after a model switch.
//!
//! Keyed by endpoint and model: one model's refusals don't change another's requests.

use std::collections::{HashMap, HashSet};
use std::sync::{Mutex, OnceLock};

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Learned {
    /// Request fields to leave out.
    pub fields: HashSet<String>,
    /// Drop `pattern` and `format` from tool schemas.
    pub strip_patterns: bool,
    /// Drop enum values containing `/` from tool schemas.
    pub slash_enums: bool,
    /// Replace images with a note.
    pub no_images: bool,
    /// Drop signed thinking from the history.
    pub no_signed_thinking: bool,
}

fn table() -> std::sync::MutexGuard<'static, HashMap<String, Learned>> {
    static TABLE: OnceLock<Mutex<HashMap<String, Learned>>> = OnceLock::new();
    TABLE
        .get_or_init(Default::default)
        .lock()
        .unwrap_or_else(|e| e.into_inner())
}

pub fn get(key: &str) -> Learned {
    table().get(key).cloned().unwrap_or_default()
}

/// Request fields mage adds that a strict API may refuse by name.
pub const OPTIONAL_FIELDS: &[&str] = &[
    "reasoning_content",
    "clear_thinking",
    "tool_stream",
    "prompt_cache_key",
    "verbosity",
    "temperature",
    "top_p",
    "top_k",
    "reasoning_effort",
    "enable_thinking",
    "stream_options",
    "strict",
    "interleaved-thinking",
    "max_output_tokens",
    "parallel_tool_calls",
];

/// Reads a refusal; records what to change and returns true when there's something
/// new to try. `anthropic`: the Messages API (where thinking signatures matter).
pub fn learn(key: &str, error: &anyhow::Error, anthropic: bool) -> bool {
    let text = format!("{error:#}").to_ascii_lowercase();
    let refused = ["http 400", "http 422", "http 415"]
        .iter()
        .any(|code| text.contains(code));
    if !refused {
        return false;
    }
    let mut table = table();
    let learned = table.entry(key.to_owned()).or_default();
    let before = learned.clone();
    let rejects = [
        "unknown",
        "unrecognized",
        "unsupported",
        "not supported",
        "does not support",
        "doesn't support",
        "extra",
        "not permitted",
        "not allowed",
        "invalid",
        "unexpected",
        "deprecated",
    ]
    .iter()
    .any(|w| text.contains(w));
    if anthropic
        && (text.contains("signature")
            || (text.contains("thinking")
                && (text.contains("cannot be modified") || text.contains("redacted"))))
    {
        learned.no_signed_thinking = true;
    } else if text.contains("image")
        && (rejects || text.contains("vision") || text.contains("multimodal"))
    {
        learned.no_images = true;
    } else if text.contains("grammar") || text.contains("lookaround") || text.contains("regex") {
        // llama.cpp and xAI compile schemas into grammars and refuse some features.
        learned.strip_patterns = true;
        learned.slash_enums = true;
    } else if rejects {
        for field in OPTIONAL_FIELDS {
            if text.contains(field) {
                learned.fields.insert((*field).to_owned());
            }
        }
        // "reasoning" alone (OpenRouter-style or effort) names the effort field.
        if text.contains("reasoning") && !text.contains("reasoning_content") {
            learned.fields.insert("reasoning_effort".into());
        }
    }
    let changed = *learned != before;
    if changed {
        tracing::warn!(
            key,
            ?learned,
            "a provider refused part of a request; adjusting and retrying"
        );
    }
    changed
}

/// Whether an error is a stream that went quiet or broke before finishing.
pub fn interrupted_stream(error: &anyhow::Error) -> bool {
    let text = format!("{error:#}").to_ascii_lowercase();
    text.contains("stalled")
        || text.contains("error decoding response body")
        || text.contains("connection reset")
        || text.contains("unexpected eof")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn refusals_are_learned_per_key() {
        let key = "test-adapt-1";
        let error = anyhow::anyhow!(
            "HTTP 400 Bad Request: Unsupported parameter: 'temperature' is not supported with this model."
        );
        assert!(learn(key, &error, false));
        assert!(get(key).fields.contains("temperature"));
        // The same refusal again: nothing new.
        assert!(!learn(key, &error, false));
        assert!(get("another-key").fields.is_empty());

        let key = "test-adapt-2";
        assert!(learn(
            key,
            &anyhow::anyhow!(
                "HTTP 400: Extra inputs are not permitted: messages.1.reasoning_content"
            ),
            false
        ));
        assert!(get(key).fields.contains("reasoning_content"));
        assert!(learn(
            key,
            &anyhow::anyhow!("HTTP 400: failed to parse grammar: lookaround not supported"),
            false
        ));
        assert!(get(key).strip_patterns);
        assert!(learn(
            key,
            &anyhow::anyhow!("HTTP 400: Image input is not supported for this model"),
            false
        ));
        assert!(get(key).no_images);
        assert!(learn(
            "test-adapt-3",
            &anyhow::anyhow!(
                "HTTP 400: messages.1.content.0: Invalid `signature` in `thinking` block"
            ),
            true
        ));
        assert!(get("test-adapt-3").no_signed_thinking);
        // Rate limits and server errors teach nothing.
        assert!(!learn(
            "test-adapt-4",
            &anyhow::anyhow!("HTTP 429: temperature too high lol"),
            false
        ));
    }
}
