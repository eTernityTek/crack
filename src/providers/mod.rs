//! Model providers.
//!
//! Every provider speaks one of two wire protocols:
//!
//! * the Anthropic Messages API: Anthropic itself, Claude in Amazon Bedrock (the
//!   Mantle endpoint), Claude on Google Vertex AI and Microsoft Foundry;
//! * OpenAI chat completions: OpenAI, Azure OpenAI, Google Gemini, OpenRouter, Groq,
//!   Mistral, DeepSeek, xAI, Together, and every self-hosted server that copies the
//!   API (Ollama, LM Studio, vLLM, llama.cpp, LiteLLM, ...).
//!
//! The agent works with the provider-neutral types in this module; each protocol
//! translates them to and from its own JSON.

pub mod adapt;
pub mod anthropic;
pub mod catalog;
pub mod family;
pub mod models;
pub mod openai;
pub mod registry;
pub(crate) mod responses;
pub mod schema;
#[cfg(feature = "cloud")]
mod sigv4;
pub(crate) mod sse;
pub mod wire;

use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::fmt;

pub use registry::Registry;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Role {
    User,
    Assistant,
}

/// One piece of a message.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Part {
    Text {
        text: String,
    },
    /// An image the user attached (base64), for models that read images.
    Image {
        media_type: String,
        data: String,
    },
    /// Reasoning. Anthropic thinking blocks carry a signature and must be passed back
    /// unchanged; other protocols drop them when replaying history.
    Thinking {
        text: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        signature: Option<String>,
        /// Encrypted reasoning (`redacted_thinking`), passed back as-is.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        redacted: Option<String>,
        /// The model that signed it: a signature only holds for that model.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        model: Option<String>,
    },
    ToolUse {
        id: String,
        name: String,
        input: Value,
    },
    ToolResult {
        id: String,
        content: String,
        #[serde(default)]
        is_error: bool,
    },
    /// A summary of everything before it, written by Claude's server-side compaction.
    /// Claude takes it back byte-for-byte (signature included); other providers get the
    /// summary as text.
    Compaction {
        content: String,
        signature: String,
    },
    /// A block from Claude's server-side tools (web search, the code it runs to filter
    /// results, their results), kept exactly as sent and passed back to Claude as is.
    /// Other providers never see it.
    Server {
        block: Value,
    },
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Message {
    pub role: Role,
    pub parts: Vec<Part>,
}

impl Message {
    pub fn user_text(text: impl Into<String>) -> Self {
        Self {
            role: Role::User,
            parts: vec![Part::Text { text: text.into() }],
        }
    }

    pub fn text(&self) -> String {
        self.parts
            .iter()
            .filter_map(|part| match part {
                Part::Text { text } => Some(text.as_str()),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join("")
    }
}

#[derive(Clone, Debug)]
pub struct ToolSpec {
    pub name: String,
    pub description: String,
    pub schema: Value,
}

/// How hard the model should think. `Default` sends nothing and leaves the choice to
/// the provider.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Effort {
    #[default]
    Default,
    Minimal,
    Low,
    Medium,
    High,
    XHigh,
    Max,
}

impl Effort {
    pub const ALL: [Effort; 7] = [
        Effort::Default,
        Effort::Minimal,
        Effort::Low,
        Effort::Medium,
        Effort::High,
        Effort::XHigh,
        Effort::Max,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            Effort::Default => "default",
            Effort::Minimal => "minimal",
            Effort::Low => "low",
            Effort::Medium => "medium",
            Effort::High => "high",
            Effort::XHigh => "xhigh",
            Effort::Max => "max",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|effort| effort.as_str().eq_ignore_ascii_case(value.trim()))
    }

    pub fn next(self) -> Self {
        let index = Self::ALL.iter().position(|e| *e == self).unwrap_or(0);
        Self::ALL[(index + 1) % Self::ALL.len()]
    }
}

impl fmt::Display for Effort {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

pub struct ChatRequest<'a> {
    pub model: &'a str,
    pub system: &'a str,
    pub messages: &'a [Message],
    pub tools: &'a [ToolSpec],
    pub effort: Effort,
    pub max_tokens: u32,
    /// Ask Claude to summarize the conversation (on-demand server compaction) instead of
    /// answering. Only first-party Anthropic endpoints honor it.
    pub compaction: bool,
    /// Let Claude clear old tool results once the prompt passes this many tokens
    /// (context editing). Only first-party Anthropic endpoints honor it.
    pub clear_tool_results_at: Option<u64>,
    /// Give Claude Anthropic's own web search tool (first-party Anthropic only).
    pub web_search: bool,
    /// Temperature and top_p the user set for this model; unset ones fall back to what
    /// the model's makers recommend (see [`family::Sampling::recommended`]).
    pub sampling: family::Sampling,
}

/// What a provider reports while a response streams in.
#[derive(Clone, Debug)]
pub enum StreamEvent {
    Text(String),
    Thinking(String),
    /// The model started a tool call; its input is still streaming.
    ToolStart {
        id: String,
        name: String,
    },
}

#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize)]
pub struct Usage {
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub cache_read_tokens: u64,
    pub cache_write_tokens: u64,
}

impl Usage {
    pub fn add(&mut self, other: Usage) {
        self.input_tokens += other.input_tokens;
        self.output_tokens += other.output_tokens;
        self.cache_read_tokens += other.cache_read_tokens;
        self.cache_write_tokens += other.cache_write_tokens;
    }

    /// Tokens the last request put in front of the model: its context size.
    pub fn context(&self) -> u64 {
        self.input_tokens + self.cache_read_tokens + self.cache_write_tokens
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StopReason {
    EndTurn,
    ToolUse,
    MaxTokens,
    Refusal(Option<String>),
    Other(String),
}

pub struct Completion {
    pub message: Message,
    pub stop: StopReason,
    pub usage: Usage,
}

pub type EventSink<'a> = &'a mut (dyn FnMut(StreamEvent) + Send);

/// A configured endpoint that can run a chat request.
#[derive(Clone, Debug)]
pub enum Endpoint {
    Anthropic(anthropic::AnthropicEndpoint),
    OpenAi(openai::OpenAiEndpoint),
}

impl Endpoint {
    /// Whether the endpoint is Anthropic's own API, which offers server-side compaction
    /// and context editing.
    pub fn is_first_party_claude(&self) -> bool {
        match self {
            Endpoint::Anthropic(endpoint) => endpoint.first_party(),
            Endpoint::OpenAi(_) => false,
        }
    }

    /// Whether this endpoint has a "medium" reasoning level. When it does, the
    /// `default` effort means medium; otherwise the provider's own default applies.
    pub fn has_medium_effort(&self) -> bool {
        match self {
            // Adaptive thinking takes `medium`; older models get a medium budget.
            Endpoint::Anthropic(_) => true,
            Endpoint::OpenAi(endpoint) => match &endpoint.reasoning {
                openai::ReasoningParam::Effort | openai::ReasoningParam::Nested => true,
                openai::ReasoningParam::Levels { levels, .. } => {
                    levels.iter().any(|l| l == "medium")
                }
                // On/off switches and servers without a reasoning parameter.
                _ => false,
            },
        }
    }

    /// The effort actually sent: `default` becomes medium where the endpoint has it.
    pub fn effective_effort(&self, effort: Effort) -> Effort {
        if effort == Effort::Default && self.has_medium_effort() {
            Effort::Medium
        } else {
            effort
        }
    }

    /// What [`adapt`] files this endpoint's lessons under, for one model.
    pub(crate) fn adapt_key(&self, model: &str) -> String {
        match self {
            Endpoint::Anthropic(endpoint) => format!("anthropic|{}|{model}", endpoint.key()),
            Endpoint::OpenAi(endpoint) => format!("openai|{}|{model}", endpoint.base_url),
        }
    }

    pub async fn complete(
        &self,
        client: &reqwest::Client,
        mut request: ChatRequest<'_>,
        sink: EventSink<'_>,
    ) -> anyhow::Result<Completion> {
        request.effort = self.effective_effort(request.effort);
        let anthropic_api = matches!(self, Endpoint::Anthropic(_));
        let key = self.adapt_key(request.model);
        let flavor = schema::Flavor::pick(anthropic_api, request.model);
        let original_tools = request.tools;
        let original_messages = request.messages;
        // A broken stream is sent again when nothing of it had arrived; a refusal is,
        // once something was learned from it.
        let mut broken_retries = 0;
        let mut attempts = 0;
        loop {
            attempts += 1;
            let learned = adapt::get(&key);
            // Tool schemas the receiving provider accepts…
            let strip = schema::Strip {
                patterns: learned.strip_patterns,
                slash_enums: learned.slash_enums,
            };
            let tools: Vec<ToolSpec> = original_tools
                .iter()
                .map(|tool| ToolSpec {
                    schema: schema::sanitize_with(&tool.schema, flavor, strip),
                    ..tool.clone()
                })
                .collect();
            // …tool call ids in its shape, and no images or foreign thinking it refuses.
            let mut messages = wire::normalize(
                original_messages,
                wire::IdRule::pick(anthropic_api, request.model),
            );
            let text_only =
                learned.no_images || family::of(request.model) == family::Family::DeepSeek;
            if text_only || learned.no_signed_thinking {
                let list = messages.get_or_insert_with(|| original_messages.to_vec());
                strip_parts(list, text_only, learned.no_signed_thinking);
            }
            let attempt = ChatRequest {
                tools: &tools,
                messages: messages.as_deref().unwrap_or(original_messages),
                ..request
            };
            let mut streamed = false;
            let mut counting = |event: StreamEvent| {
                streamed = true;
                sink(event)
            };
            let result = match self {
                Endpoint::Anthropic(endpoint) => {
                    endpoint.complete(client, attempt, &mut counting).await
                }
                Endpoint::OpenAi(endpoint) => {
                    endpoint.complete(client, attempt, &mut counting).await
                }
            };
            match result {
                Ok(mut completion) => {
                    // Property names the sanitizer changed come back as the tool knows them.
                    for part in &mut completion.message.parts {
                        if let Part::ToolUse { name, input, .. } = part
                            && let Some(tool) = original_tools.iter().find(|t| t.name == *name)
                        {
                            schema::restore_keys(input, &tool.schema);
                        }
                    }
                    return Ok(completion);
                }
                Err(error)
                    if !streamed && broken_retries < 2 && adapt::interrupted_stream(&error) =>
                {
                    broken_retries += 1;
                    tracing::warn!(
                        "the response stream broke before anything arrived; sending again: {error:#}"
                    );
                }
                Err(error) if attempts < 4 && adapt::learn(&key, &error, anthropic_api) => {}
                Err(error) => return Err(error),
            }
        }
    }
}

/// Takes images (for a model that can't read them) and signed thinking (that a model
/// refused) out of a history, leaving a note where an image was.
fn strip_parts(messages: &mut [Message], images: bool, signed_thinking: bool) {
    for message in messages {
        let parts = std::mem::take(&mut message.parts);
        message.parts = parts
            .into_iter()
            .filter_map(|part| match part {
                Part::Image { .. } if images => Some(Part::Text {
                    text: "[An image was attached here, but this model can't read images. Tell the user if it matters.]".into(),
                }),
                Part::Thinking { signature, redacted, .. }
                    if signed_thinking && (signature.is_some() || redacted.is_some()) =>
                {
                    None
                }
                other => Some(other),
            })
            .collect();
    }
}

/// Reads an error response body into a short message.
pub(crate) async fn http_error(response: reqwest::Response) -> anyhow::Error {
    let status = response.status();
    let body = response.text().await.unwrap_or_default();
    let detail = serde_json::from_str::<Value>(&body)
        .ok()
        .and_then(|json| {
            json.pointer("/error/message")
                .or_else(|| json.pointer("/message"))
                .or_else(|| json.pointer("/error"))
                .and_then(|v| v.as_str().map(str::to_owned))
        })
        .unwrap_or_else(|| body.chars().take(600).collect());
    anyhow::anyhow!("HTTP {status}: {detail}")
}

/// Whether a failed request says the prompt didn't fit the model's context window
/// (each provider words it its own way). A rate limit is never an overflow, even when
/// it talks about tokens.
pub fn is_context_overflow(error: &anyhow::Error) -> bool {
    let text = format!("{error:#}").to_ascii_lowercase();
    if text.contains("http 429")
        || text.contains("rate limit")
        || text.contains("too many requests")
    {
        return false;
    }
    const PHRASES: &[&str] = &[
        "prompt is too long",
        "context_length_exceeded",
        "context length exceeded",
        "maximum context length",
        "context window",
        "exceeds the context",
        "exceed the context",
        "input is too long",
        "input too long",
        "too many tokens",
        "token limit",
        "tokens exceeds",
        "reduce the length",
        "request too large",
        "prompt too long",
        "string too long",
        "too large for model",
        "longer than the model",
        "maximum input length",
        "max_model_len",
        "model_context_window_exceeded",
        "context size",
        "n_ctx",
        "out of context",
        "上下文",
    ];
    text.contains("http 413") || PHRASES.iter().any(|p| text.contains(p))
}

/// Several API keys for one provider, used in turn: a rate limit or quota error on one
/// moves the request to the next (see [`send_with_retry`]).
#[derive(Debug, Default)]
pub struct KeyRing {
    keys: Vec<String>,
    at: std::sync::atomic::AtomicUsize,
}

impl KeyRing {
    pub fn new(keys: Vec<String>) -> KeyRing {
        KeyRing {
            keys,
            at: Default::default(),
        }
    }

    pub fn len(&self) -> usize {
        self.keys.len()
    }

    /// The key in use.
    pub fn current(&self) -> &str {
        let at = self.at.load(std::sync::atomic::Ordering::Relaxed);
        self.keys
            .get(at % self.keys.len().max(1))
            .map_or("", String::as_str)
    }

    /// Moves to the next key.
    pub fn advance(&self) {
        self.at.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    }
}

/// What a failed response means for retrying it.
#[derive(Debug, PartialEq, Eq)]
enum Failure {
    /// Out of credit or over a plan's quota: retrying won't help.
    Quota,
    /// Busy or rate limited: wait, then try again.
    Busy,
    /// A server error worth another try.
    Server,
    /// Anything else (the request itself is wrong).
    Final,
}

fn classify(status: u16, body: &str) -> Failure {
    let lower = body.to_ascii_lowercase();
    let quota = [
        "insufficient_quota",
        "exceeded your current quota",
        "billing",
        "credit balance",
        "insufficient balance",
        "insufficient_balance",
        "余额不足",
        "payment required",
        "quota exceeded",
        "out of credits",
    ]
    .iter()
    .any(|p| lower.contains(p))
        // Z.ai's codes for no balance and an expired plan.
        || (lower.contains("\"code\":\"1113\"") || lower.contains("\"code\":1113"));
    match status {
        402 => Failure::Quota,
        429 if quota => Failure::Quota,
        429 | 529 => Failure::Busy,
        // Overloaded servers sometimes answer 503 or even 400 with a busy message.
        _ if lower.contains("overloaded")
            || lower.contains("server is busy")
            || lower.contains("\"code\":\"1305\"")
            || lower.contains("\"code\":1305") =>
        {
            Failure::Busy
        }
        408 | 409 | 500.. => Failure::Server,
        _ => Failure::Final,
    }
}

/// How long the server asks to wait: `retry-after-ms`, or `retry-after` in seconds or
/// as an HTTP date.
fn retry_after(headers: &reqwest::header::HeaderMap) -> Option<std::time::Duration> {
    let text = |name: &str| {
        headers
            .get(name)
            .and_then(|v| v.to_str().ok())
            .map(str::trim)
    };
    if let Some(ms) = text("retry-after-ms").and_then(|v| v.parse::<f64>().ok()) {
        return Some(std::time::Duration::from_millis(ms.max(0.0) as u64));
    }
    let value = text("retry-after")?;
    if let Ok(seconds) = value.parse::<f64>() {
        return Some(std::time::Duration::from_millis(
            (seconds.max(0.0) * 1000.0) as u64,
        ));
    }
    let when = chrono::DateTime::parse_from_rfc2822(value).ok()?;
    let wait = when
        .signed_duration_since(chrono::Utc::now())
        .num_milliseconds();
    Some(std::time::Duration::from_millis(wait.max(0) as u64))
}

/// The error for a failed response whose body was already read.
fn error_from(status: reqwest::StatusCode, body: &str) -> anyhow::Error {
    let detail = serde_json::from_str::<Value>(body)
        .ok()
        .and_then(|json| {
            json.pointer("/error/message")
                .or_else(|| json.pointer("/message"))
                .or_else(|| json.pointer("/error"))
                .and_then(|v| v.as_str().map(str::to_owned))
        })
        .unwrap_or_else(|| body.chars().take(600).collect());
    anyhow::anyhow!("HTTP {status}: {detail}")
}

/// Sends a request, retrying rate limits, overload and server errors with backoff
/// (honouring `retry-after` and `x-should-retry`), and network failures on a budget of
/// their own. Quota and billing errors fail at once: waiting won't fix them.
/// `build` makes a fresh request each attempt (signatures and tokens can expire).
pub(crate) async fn send_with_retry<F, Fut>(
    build: F,
    keys: Option<&KeyRing>,
) -> anyhow::Result<reqwest::Response>
where
    F: Fn() -> Fut,
    Fut: std::future::Future<Output = anyhow::Result<reqwest::RequestBuilder>>,
{
    use std::time::Duration;
    const ATTEMPTS: u32 = 6;
    const NETWORK_ATTEMPTS: u32 = 8;
    let (mut attempts, mut network_attempts) = (0, 0);
    let mut busy_streak = 0u32;
    // Other keys tried for this request after a rate limit or quota error.
    let mut rotated = 0;
    loop {
        let result = build().await?.send().await;
        let response = match result {
            Ok(response) => response,
            // Couldn't connect, or the connection dropped: its own, longer budget.
            Err(error) if error.is_connect() || error.is_timeout() || error.is_request() => {
                network_attempts += 1;
                if network_attempts >= NETWORK_ATTEMPTS {
                    return Err(error.into());
                }
                let delay = Duration::from_secs((2u64 << network_attempts.min(4)).min(30));
                tracing::warn!(
                    attempt = network_attempts,
                    delay_secs = delay.as_secs(),
                    "can't reach the model's server; retrying: {error}"
                );
                tokio::time::sleep(delay).await;
                continue;
            }
            Err(error) => return Err(error.into()),
        };
        let status = response.status();
        if status.is_success() {
            return Ok(response);
        }
        attempts += 1;
        let should_retry = response
            .headers()
            .get("x-should-retry")
            .and_then(|v| v.to_str().ok())
            .map(|v| v.eq_ignore_ascii_case("true"));
        let wait = retry_after(response.headers());
        let body = response.text().await.unwrap_or_default();
        let failure = classify(status.as_u16(), &body);
        // Several keys: a rate-limited or exhausted one hands the request to the next.
        if let Some(ring) = keys
            && (status.as_u16() == 429 || failure == Failure::Quota)
            && rotated + 1 < ring.len()
        {
            rotated += 1;
            attempts -= 1;
            ring.advance();
            tracing::warn!(
                status = status.as_u16(),
                "key limited; trying the provider's next key"
            );
            continue;
        }
        let retry = match should_retry {
            Some(said) => said && failure != Failure::Quota,
            None => matches!(failure, Failure::Busy | Failure::Server),
        };
        if !retry || attempts >= ATTEMPTS {
            if failure == Failure::Quota {
                return Err(anyhow::anyhow!(
                    "{}\n(This is a quota or billing limit; retrying won't help. Check the provider account, or switch models.)",
                    error_from(status, &body)
                ));
            }
            return Err(error_from(status, &body));
        }
        let backoff = Duration::from_secs((2u64 << attempts.min(5)).min(60));
        // A provider that stays overloaded (Z.ai's coding plan does) gets longer waits.
        if failure == Failure::Busy {
            busy_streak += 1;
        }
        let floor = if busy_streak >= 2 {
            Duration::from_secs(30 * busy_streak.min(4) as u64)
        } else {
            Duration::ZERO
        };
        let delay = wait
            .map(|w| w.min(Duration::from_secs(900)))
            .unwrap_or(backoff)
            .max(floor);
        tracing::warn!(
            attempt = attempts,
            status = status.as_u16(),
            delay_secs = delay.as_secs(),
            "model request failed; retrying"
        );
        tokio::time::sleep(delay).await;
    }
}

/// With `MAGE_DUMP_REQUESTS=<folder>`, saves every request body there as numbered
/// JSON files: the way to see why a provider's prompt cache misses (compare two
/// consecutive requests; everything before the newest message should be identical).
pub fn dump_request(body: &[u8]) {
    static COUNT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    let Some(dir) = std::env::var_os("MAGE_DUMP_REQUESTS") else {
        return;
    };
    let dir = std::path::PathBuf::from(dir);
    let n = COUNT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let _ = std::fs::create_dir_all(&dir);
    let _ = std::fs::write(
        dir.join(format!("{}-{n:03}.json", std::process::id())),
        body,
    );
}

#[cfg(test)]
mod tests {
    use super::openai::{Auth, OpenAiEndpoint, ReasoningParam};
    use super::*;

    fn openai(reasoning: ReasoningParam) -> Endpoint {
        Endpoint::OpenAi(OpenAiEndpoint {
            base_url: "http://x/v1".into(),
            auth: Auth::None,
            headers: vec![],
            query: vec![],
            reasoning,
            replay_reasoning: false,
            extra_body: vec![],
            max_output_tokens: None,
            responses: None,
        })
    }

    /// A server that refuses any request carrying `temperature`, else streams "ok".
    async fn picky_server() -> (String, std::sync::Arc<std::sync::atomic::AtomicUsize>) {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let count = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let seen = count.clone();
        tokio::spawn(async move {
            loop {
                let (mut socket, _) = listener.accept().await.unwrap();
                seen.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                let mut buffer = vec![0u8; 65536];
                let mut request = Vec::new();
                // Read headers and the body (by content-length).
                loop {
                    let n = socket.read(&mut buffer).await.unwrap();
                    request.extend_from_slice(&buffer[..n]);
                    let text = String::from_utf8_lossy(&request).to_string();
                    if let Some(end) = text.find("\r\n\r\n") {
                        let length: usize = text
                            .lines()
                            .find_map(|l| {
                                l.to_ascii_lowercase()
                                    .strip_prefix("content-length:")
                                    .map(|v| v.trim().parse().unwrap())
                            })
                            .unwrap_or(0);
                        if request.len() >= end + 4 + length {
                            break;
                        }
                    }
                }
                let text = String::from_utf8_lossy(&request).to_string();
                let reply = if text.contains("\"temperature\"") {
                    let body = r#"{"error":{"message":"Unsupported parameter: 'temperature' is not supported with this model."}}"#;
                    format!(
                        "HTTP/1.1 400 Bad Request\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                        body.len()
                    )
                } else {
                    let body = "data: {\"choices\":[{\"index\":0,\"delta\":{\"content\":\"ok\"},\"finish_reason\":\"stop\"}]}\n\ndata: [DONE]\n\n";
                    format!(
                        "HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                        body.len()
                    )
                };
                let _ = socket.write_all(reply.as_bytes()).await;
            }
        });
        (format!("http://{addr}/v1"), count)
    }

    #[tokio::test]
    async fn a_refused_field_is_learned_and_the_request_sent_again() {
        let (url, count) = picky_server().await;
        let Endpoint::OpenAi(mut inner) = openai(ReasoningParam::None) else {
            unreachable!()
        };
        inner.base_url = url;
        let endpoint = Endpoint::OpenAi(inner);
        let history = [Message::user_text("hi")];
        let request = || ChatRequest {
            // Qwen gets a recommended temperature, which this server refuses.
            model: "qwen3-coder",
            system: "",
            messages: &history,
            tools: &[],
            effort: Effort::Default,
            max_tokens: 100,
            compaction: false,
            clear_tool_results_at: None,
            web_search: false,
            sampling: Default::default(),
        };
        let client = reqwest::Client::new();
        let mut sink = |_| {};
        let done = endpoint
            .complete(&client, request(), &mut sink)
            .await
            .unwrap();
        assert_eq!(done.message.text(), "ok");
        assert_eq!(count.load(std::sync::atomic::Ordering::SeqCst), 2);
        // Learned: the next request leaves it out from the start.
        let mut sink = |_| {};
        endpoint
            .complete(&client, request(), &mut sink)
            .await
            .unwrap();
        assert_eq!(count.load(std::sync::atomic::Ordering::SeqCst), 3);
    }

    #[test]
    fn failures_are_classified_for_retrying() {
        assert_eq!(
            classify(429, "{\"error\":{\"code\":\"insufficient_quota\"}}"),
            Failure::Quota
        );
        assert_eq!(classify(429, "Rate limit reached"), Failure::Busy);
        assert_eq!(classify(402, ""), Failure::Quota);
        assert_eq!(classify(503, "The server is overloaded"), Failure::Busy);
        assert_eq!(classify(500, "oops"), Failure::Server);
        assert_eq!(classify(400, "bad tool schema"), Failure::Final);
        assert_eq!(
            classify(
                429,
                "{\"error\":{\"code\":\"1113\",\"message\":\"余额不足\"}}"
            ),
            Failure::Quota
        );
        let mut headers = reqwest::header::HeaderMap::new();
        headers.insert("retry-after-ms", "1500".parse().unwrap());
        assert_eq!(
            retry_after(&headers),
            Some(std::time::Duration::from_millis(1500))
        );
        let mut headers = reqwest::header::HeaderMap::new();
        headers.insert("retry-after", "7".parse().unwrap());
        assert_eq!(
            retry_after(&headers),
            Some(std::time::Duration::from_secs(7))
        );
    }

    #[test]
    fn context_overflows_are_told_from_rate_limits() {
        let overflow = |text: &str| is_context_overflow(&anyhow::anyhow!("{text}"));
        assert!(overflow(
            "HTTP 400 Bad Request: prompt is too long: 210000 tokens > 200000 maximum"
        ));
        assert!(overflow(
            "HTTP 400: This model's maximum context length is 131072 tokens"
        ));
        assert!(overflow("HTTP 400: context_length_exceeded"));
        assert!(overflow("HTTP 413 Payload Too Large: request entity"));
        assert!(!overflow(
            "HTTP 429 Too Many Requests: too many tokens per minute"
        ));
        assert!(!overflow("HTTP 400: tools.0.name: invalid"));
    }

    #[test]
    fn default_effort_is_medium_where_the_model_has_it() {
        let levels = |l: &[&str]| ReasoningParam::Levels {
            levels: l.iter().map(|s| s.to_string()).collect(),
            off: false,
        };
        // OpenAI-style and GLM (which lists medium) default to medium.
        assert_eq!(
            openai(ReasoningParam::Effort).effective_effort(Effort::Default),
            Effort::Medium
        );
        assert_eq!(
            openai(levels(&["minimal", "low", "medium", "high"])).effective_effort(Effort::Default),
            Effort::Medium
        );
        // Kimi/DeepSeek (low, high, max), Qwen's on/off switch and plain servers keep
        // the provider's own default.
        assert_eq!(
            openai(levels(&["low", "high", "max"])).effective_effort(Effort::Default),
            Effort::Default
        );
        assert_eq!(
            openai(ReasoningParam::EnableThinking).effective_effort(Effort::Default),
            Effort::Default
        );
        assert_eq!(
            openai(ReasoningParam::None).effective_effort(Effort::Default),
            Effort::Default
        );
        // An explicit choice is never changed.
        assert_eq!(
            openai(ReasoningParam::Effort).effective_effort(Effort::High),
            Effort::High
        );
    }
}
