//! Mixture of models: the `mixture` tool asks several models the same question at once
//! and has one more (the aggregator) weigh their answers into one. For a hard design
//! question, a second opinion on a plan, or checking work against other models' takes.
//!
//! ```toml
//! [mixture]
//! models = ["anthropic/claude-opus-5-5", "openai/gpt-5.2", "google/gemini-3-pro"]
//! aggregator = "anthropic/claude-opus-5-5"   # default: the session's model
//! ```

use crate::agent::Fallback;
use crate::providers::{ChatRequest, Effort, Message};
use serde_json::{Value, json};

#[derive(Clone, Debug, Default, serde::Deserialize)]
#[serde(default)]
pub struct Settings {
    pub models: Vec<String>,
    pub aggregator: Option<String>,
}

/// The models, resolved for a turn.
#[derive(Clone)]
pub struct Mixture {
    pub models: Vec<Fallback>,
    pub aggregator: Fallback,
}

pub fn spec(mixture: &Mixture) -> crate::providers::ToolSpec {
    let names: Vec<&str> = mixture
        .models
        .iter()
        .map(|m| m.model_ref.as_str())
        .collect();
    crate::providers::ToolSpec {
        name: "mixture".into(),
        description: format!(
            "Ask several other models the same question at once ({}) and get their answers weighed into one \
             (with each answer below it). For hard questions where other views help: a design choice, a tricky \
             bug's cause, a second opinion on a plan or a review. They can't see the project or use tools, so \
             put everything they need in `question` (the code, the error, what you know). It costs a request \
             to each model.",
            names.join(", ")
        ),
        schema: json!({"type": "object", "properties": {
            "question": {"type": "string", "description": "The question with all the context the models need."}
        }, "required": ["question"]}),
    }
}

const ANSWER: &str = "You're one of several experts asked the same question. Answer it directly and \
    well: reason it through, be concrete, say what you're unsure of. Your answer will be weighed with \
    the others'.";

const AGGREGATE: &str = "Several models answered the question below. Weigh their answers: where they \
    agree, where they differ and who's right, and anything one caught that the others missed. Then give \
    the best single answer, in your own words. Don't summarize each answer in turn; synthesize.";

/// Asks every model, then the aggregator; returns the synthesis with the answers under
/// it, and the usage of every request (to log under each model).
pub async fn run(
    mixture: &Mixture,
    question: &str,
    http: &reqwest::Client,
) -> anyhow::Result<(
    String,
    Vec<(
        String,
        crate::providers::Usage,
        crate::providers::models::ModelCaps,
    )>,
)> {
    let ask = |model: &Fallback, system: &'static str, prompt: String| {
        let (endpoint, model_id, http) =
            (model.endpoint.clone(), model.model.clone(), http.clone());
        async move {
            let messages = [Message::user_text(prompt)];
            let mut sink = |_| {};
            endpoint
                .complete(
                    &http,
                    ChatRequest {
                        model: &model_id,
                        system,
                        messages: &messages,
                        tools: &[],
                        effort: Effort::Medium,
                        max_tokens: 8_000,
                        compaction: false,
                        clear_tool_results_at: None,
                        web_search: false,
                        sampling: Default::default(),
                    },
                    &mut sink,
                )
                .await
        }
    };
    let answers = futures::future::join_all(
        mixture
            .models
            .iter()
            .map(|m| ask(m, ANSWER, question.to_owned())),
    )
    .await;
    let mut usage = Vec::new();
    let mut gathered = Vec::new();
    for (model, answer) in mixture.models.iter().zip(answers) {
        match answer {
            Ok(completion) => {
                usage.push((model.model_ref.clone(), completion.usage, model.caps));
                gathered.push((model.model_ref.clone(), completion.message.text()));
            }
            Err(error) => {
                gathered.push((model.model_ref.clone(), format!("(no answer: {error:#})")))
            }
        }
    }
    if gathered.iter().all(|(_, a)| a.starts_with("(no answer")) {
        anyhow::bail!(
            "no model answered: {}",
            gathered
                .iter()
                .map(|(m, a)| format!("{m} {a}"))
                .collect::<Vec<_>>()
                .join("; ")
        );
    }
    let mut prompt = format!("<question>\n{question}\n</question>\n");
    for (i, (model, answer)) in gathered.iter().enumerate() {
        prompt.push_str(&format!(
            "\n<answer n=\"{}\" model=\"{model}\">\n{answer}\n</answer>\n",
            i + 1
        ));
    }
    let synthesis = ask(&mixture.aggregator, AGGREGATE, prompt).await?;
    usage.push((
        mixture.aggregator.model_ref.clone(),
        synthesis.usage,
        mixture.aggregator.caps,
    ));
    let mut out = format!(
        "{}\n\n---\nThe answers it weighed:\n",
        synthesis.message.text().trim()
    );
    for (model, answer) in &gathered {
        out.push_str(&format!("\n## {model}\n{}\n", answer.trim()));
    }
    Ok((out, usage))
}

/// The tool's input, checked.
pub fn question(input: &Value) -> anyhow::Result<&str> {
    input["question"]
        .as_str()
        .map(str::trim)
        .filter(|q| !q.is_empty())
        .ok_or_else(|| anyhow::anyhow!("missing question"))
}
