//! Session titles written by a model. A new session is first titled with the start of
//! its first prompt; meanwhile a small model (the provider's cheap one, or the
//! session's own) reads that prompt and names the session in a few words. A title the
//! user set with `/rename` is never replaced.

use crate::agent::{AgentEvent, Events, TurnConfig};
use crate::providers::{ChatRequest, Effort, Endpoint, Message, Part, Role};

const PROMPT: &str = "You name coding sessions. Read the user's first request and reply with \
a title for the session: 3 to 7 words, saying what the work is about (\"Fix flaky login test\", \
\"Add CSV export to reports\"). Plain words only: no quotes, no trailing period, no emoji, \
nothing else in the reply.";

/// Starts naming the session when `history` is its first request (and titles are on).
pub fn spawn_if_first(config: &TurnConfig, history: &[Message], events: &Events, session: &str) {
    if !config.titles || history.len() != 1 || history[0].role != Role::User {
        return;
    }
    let request: String = history[0]
        .parts
        .iter()
        .filter_map(|p| match p {
            Part::Text { text } => Some(text.as_str()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("\n")
        .chars()
        .take(3_000)
        .collect();
    if request.trim().is_empty() {
        return;
    }
    let (model_ref, endpoint, model) = pick_model(config);
    let caps = config
        .subagents
        .as_ref()
        .map(|env| env.registry.caps(&model_ref))
        .unwrap_or(config.caps);
    let events = events.clone();
    let session = session.to_owned();
    let project = config.policy.root.display().to_string();
    let http = crate::workspace::http_client().unwrap_or_default();
    crate::runtime::spawn(async move {
        match generate(&endpoint, &model, &http, &request).await {
            Ok((title, usage)) => {
                let cost = caps.cost(&usage);
                crate::usage::get().record(&session, &project, &model_ref, &usage, cost);
                let _ = events.send(AgentEvent::SubagentUsage(usage));
                let _ = events.send(AgentEvent::Cost(cost.unwrap_or(0.0)));
                if let Some(title) = title {
                    tracing::info!(%title, model = %model_ref, "named the session");
                    let _ = events.send(AgentEvent::Title(title));
                }
            }
            Err(error) => tracing::warn!("couldn't name the session: {error:#}"),
        }
    });
}

/// The provider's small model when there is one, else the session's.
pub(crate) fn pick_model(config: &TurnConfig) -> (String, Endpoint, String) {
    let same = (
        config.model_ref.clone(),
        config.endpoint.clone(),
        config.model.clone(),
    );
    let Some(env) = &config.subagents else {
        return same;
    };
    let small = crate::subagents::AgentDef {
        name: "title".into(),
        description: String::new(),
        tools: None,
        model: Some("small".into()),
        effort: None,
        worktree: false,
        prompt: String::new(),
        path: None,
    };
    let model_ref = crate::subagents::choose_model(
        &small,
        &config.model_ref,
        &env.registry,
        env.small_model.as_deref(),
    );
    match env.registry.resolve(&model_ref) {
        Ok((provider, model)) => (model_ref, provider.endpoint.clone(), model),
        Err(_) => same,
    }
}

async fn generate(
    endpoint: &Endpoint,
    model: &str,
    http: &reqwest::Client,
    request: &str,
) -> anyhow::Result<(Option<String>, crate::providers::Usage)> {
    let messages = [Message::user_text(format!(
        "<request>\n{request}\n</request>\n\nThe title:"
    ))];
    let mut sink = |_| {};
    let completion = endpoint
        .complete(
            http,
            ChatRequest {
                model,
                system: PROMPT,
                messages: &messages,
                tools: &[],
                effort: Effort::Minimal,
                // Room for a reasoning model's thinking before the few words.
                max_tokens: 2_000,
                compaction: false,
                clear_tool_results_at: None,
                web_search: false,
                sampling: Default::default(),
            },
            &mut sink,
        )
        .await?;
    Ok((clean(&completion.message.text()), completion.usage))
}

/// The title in a reply: its first line, without quotes, markup, a label or a final
/// period, at most 60 characters (cut at a word). `None` when there's nothing usable.
pub fn clean(reply: &str) -> Option<String> {
    // Reasoning some servers leave inline.
    let reply = match (reply.find("<think>"), reply.find("</think>")) {
        (Some(_), Some(end)) => &reply[end + "</think>".len()..],
        _ => reply,
    };
    let line = reply.lines().map(str::trim).find(|l| !l.is_empty())?;
    let line = line
        .strip_prefix("Title:")
        .or_else(|| line.strip_prefix("title:"))
        .unwrap_or(line);
    let line = line
        .trim_matches(|c: char| {
            matches!(c, '"' | '\'' | '`' | '*' | '#' | '“' | '”' | '«' | '»') || c.is_whitespace()
        })
        .trim_end_matches(['.', '!', ':'])
        .trim();
    let words: Vec<&str> = line.split_whitespace().collect();
    if words.is_empty() || words.len() > 14 {
        return None;
    }
    let mut title = String::new();
    for word in words {
        if title.chars().count() + word.chars().count() + 1 > 60 {
            break;
        }
        if !title.is_empty() {
            title.push(' ');
        }
        title.push_str(word);
    }
    (!title.is_empty()).then_some(title)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn replies_become_tidy_titles() {
        assert_eq!(
            clean("Fix flaky login test").as_deref(),
            Some("Fix flaky login test")
        );
        assert_eq!(
            clean("\"Add CSV export to reports.\"\n").as_deref(),
            Some("Add CSV export to reports")
        );
        assert_eq!(
            clean("Title: **Refactor the parser**").as_deref(),
            Some("Refactor the parser")
        );
        assert_eq!(
            clean("<think>hmm</think>\n\nRename mode to most_common").as_deref(),
            Some("Rename mode to most_common")
        );
        assert_eq!(clean("   "), None);
        // An essay isn't a title.
        assert_eq!(clean(&"word ".repeat(30)), None);
        let long = clean(
            "Investigate the intermittent failures in the distributed cache invalidation layer",
        )
        .unwrap();
        assert!(long.chars().count() <= 60 && !long.ends_with(' '), "{long}");
    }
}
