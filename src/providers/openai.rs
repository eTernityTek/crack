//! OpenAI chat completions, and every server that copies the API.

use super::sse::SseReader;
use super::{
    ChatRequest, Completion, Effort, EventSink, Message, Part, Role, StopReason, StreamEvent, Usage,
};
use anyhow::{Context as _, anyhow};
use serde_json::{Value, json};
use std::collections::BTreeMap;

#[derive(Clone, Debug)]
pub enum Auth {
    /// `Authorization: Bearer <key>`.
    Bearer(String),
    /// A named header, such as Azure's `api-key`.
    Header(String, String),
    #[cfg(feature = "cloud")]
    /// A Google access token (Gemini on Vertex AI).
    Google,
    /// Several keys used in turn, sent as a bearer token or in the named header.
    Keys(std::sync::Arc<super::KeyRing>, Option<String>),
    None,
}

/// How the provider takes reasoning effort.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ReasoningParam {
    /// `reasoning_effort: "low" | "medium" | "high"` (OpenAI, Azure, Gemini, Groq, xAI, vLLM).
    Effort,
    /// `reasoning: {effort: ...}` (OpenRouter).
    Nested,
    /// `thinking: {type: "enabled" | "disabled"}` (Zhipu GLM, Volcengine Doubao, Kimi).
    Thinking,
    /// `enable_thinking: true | false` (Qwen on DashScope, SiliconFlow).
    EnableThinking,
    /// `reasoning_effort` limited to the levels the API accepts; a requested level
    /// snaps up to the nearest one (Kimi: low, high, max). With `off`, the lowest
    /// setting sends `thinking: {type: "disabled"}` instead (DeepSeek).
    Levels { levels: Vec<String>, off: bool },
    /// The server takes no reasoning parameter.
    None,
}

#[derive(Clone, Debug)]
pub struct OpenAiEndpoint {
    pub base_url: String,
    pub auth: Auth,
    pub headers: Vec<(String, String)>,
    pub query: Vec<(String, String)>,
    pub reasoning: ReasoningParam,
    /// Send earlier reasoning back as `reasoning_content` on assistant messages. Some
    /// APIs (DeepSeek, Kimi) require it in thinking mode with tool calls; others reject it.
    pub replay_reasoning: bool,
    /// Extra top-level fields for every request (e.g. MiniMax `reasoning_split`).
    pub extra_body: Vec<(String, Value)>,
    /// Send `max_tokens`, capped at this (some APIs default to very short replies).
    pub max_output_tokens: Option<u32>,
    /// Use the Responses API (`None`: for GPT-5 and Codex on OpenAI's own servers).
    pub responses: Option<bool>,
}

impl OpenAiEndpoint {
    fn url(&self, path: &str) -> String {
        let mut url = format!("{}/{path}", self.base_url.trim_end_matches('/'));
        if !self.query.is_empty() {
            let query = self
                .query
                .iter()
                .map(|(k, v)| format!("{k}={v}"))
                .collect::<Vec<_>>()
                .join("&");
            url = format!("{url}?{query}");
        }
        url
    }

    pub(crate) async fn authorize_builder(
        &self,
        builder: reqwest::RequestBuilder,
    ) -> anyhow::Result<reqwest::RequestBuilder> {
        self.authorize(builder).await
    }

    /// Whether requests for `model` go to the Responses API.
    pub(crate) fn uses_responses(&self, model: &str) -> bool {
        self.responses.unwrap_or_else(|| {
            self.host() == "api.openai.com"
                && super::family::of(model) == super::family::Family::OpenAiReasoning
        })
    }

    async fn authorize(
        &self,
        mut builder: reqwest::RequestBuilder,
    ) -> anyhow::Result<reqwest::RequestBuilder> {
        for (name, value) in &self.headers {
            builder = builder.header(name, value);
        }
        Ok(match &self.auth {
            Auth::Bearer(key) => builder.bearer_auth(key),
            Auth::Header(name, key) => builder.header(name, key),
            #[cfg(feature = "cloud")]
            Auth::Google => builder.bearer_auth(super::anthropic::google_access_token().await?),
            Auth::Keys(ring, None) => builder.bearer_auth(ring.current()),
            Auth::Keys(ring, Some(name)) => builder.header(name, ring.current()),
            Auth::None => builder,
        })
    }

    /// The provider's keys, when it has several to use in turn.
    pub(crate) fn key_ring(&self) -> Option<&super::KeyRing> {
        match &self.auth {
            Auth::Keys(ring, _) => Some(ring),
            _ => None,
        }
    }

    /// The models the server lists at `GET /models`.
    /// The models the server lists at `GET /models`, with their context length when
    /// the server says (OpenRouter, Kimi: `context_length`; Groq: `context_window`;
    /// vLLM: `max_model_len`).
    pub async fn list_models_detailed(
        &self,
        client: &reqwest::Client,
    ) -> anyhow::Result<Vec<(String, Option<u64>)>> {
        let request = self.authorize(client.get(self.url("models"))).await?;
        let response = request
            .timeout(std::time::Duration::from_secs(8))
            .send()
            .await?;
        if !response.status().is_success() {
            return Err(super::http_error(response).await);
        }
        let json: Value = response.json().await?;
        let list = json["data"]
            .as_array()
            .or_else(|| json["models"].as_array())
            .context("no model list in the response")?;
        let mut models: Vec<(String, Option<u64>)> = list
            .iter()
            .filter_map(|m| {
                let id = m["id"].as_str().or_else(|| m["name"].as_str())?;
                let context = [
                    "context_length",
                    "context_window",
                    "max_model_len",
                    "max_context_length",
                    "inputTokenLimit",
                ]
                .iter()
                .find_map(|k| m[*k].as_u64());
                Some((id.trim_start_matches("models/").to_owned(), context))
            })
            .collect();
        models.sort();
        models.dedup_by(|a, b| a.0 == b.0);
        Ok(models)
    }

    pub async fn list_models(&self, client: &reqwest::Client) -> anyhow::Result<Vec<String>> {
        Ok(self
            .list_models_detailed(client)
            .await?
            .into_iter()
            .map(|(id, _)| id)
            .collect())
    }

    /// The server's host name, lowercased.
    fn host(&self) -> String {
        reqwest::Url::parse(&self.base_url)
            .ok()
            .and_then(|u| u.host_str().map(str::to_ascii_lowercase))
            .unwrap_or_default()
    }

    fn body(&self, request: &ChatRequest<'_>) -> Value {
        use super::family::{self, Family};
        let family = family::of(request.model);
        let host = self.host();
        let official_openai = host == "api.openai.com"
            || host.ends_with(".openai.azure.com")
            || host.ends_with(".cognitiveservices.azure.com");
        let zai = host.ends_with("z.ai") || host.ends_with("bigmodel.cn");
        let openrouter = host.ends_with("openrouter.ai");
        let replay = if !self.replay_reasoning {
            Replay::Never
        } else if matches!(family, Family::DeepSeek | Family::Kimi | Family::Mimo)
            || host.contains("deepseek")
            || host.contains("moonshot")
            || host.contains("kimi")
        {
            // These reject an assistant turn without its reasoning in thinking mode.
            Replay::Always
        } else {
            Replay::WhenPresent
        };
        let mut messages = Vec::new();
        if !request.system.is_empty() {
            // GPT-5 and Codex weigh the developer role over system (OpenAI's own API).
            let role = if family == Family::OpenAiReasoning && official_openai {
                "developer"
            } else {
                "system"
            };
            messages.push(json!({"role": role, "content": request.system}));
        }
        for message in request.messages {
            messages.extend(message_json(message, replay));
        }
        // Mistral wants an assistant turn between tool results and the next user text.
        if family == Family::Mistral {
            let mut bridged = Vec::with_capacity(messages.len());
            for message in messages {
                if message["role"] == "user"
                    && bridged.last().is_some_and(|m: &Value| m["role"] == "tool")
                {
                    bridged.push(json!({"role": "assistant", "content": "Done."}));
                }
                bridged.push(message);
            }
            messages = bridged;
        }
        // Claude, Kimi and Qwen behind OpenRouter cache only what's marked.
        if openrouter && matches!(family, Family::Claude | Family::Kimi | Family::Qwen) {
            mark_cache(&mut messages);
        }
        let mut body = json!({
            "model": request.model,
            "messages": messages,
            "stream": true,
            "stream_options": {"include_usage": true},
        });
        if !request.tools.is_empty() {
            body["tools"] = Value::Array(
                request
                    .tools
                    .iter()
                    .map(|tool| {
                        let mut function = json!({
                            "name": tool.name,
                            "description": tool.description,
                            "parameters": tool.schema,
                        });
                        // OpenAI's own API: say plainly the schemas aren't strict ones
                        // (strict mode would refuse optional properties).
                        if official_openai {
                            function["strict"] = json!(false);
                        }
                        json!({"type": "function", "function": function})
                    })
                    .collect(),
            );
        }
        let effort = match request.effort {
            Effort::Default => None,
            Effort::Minimal => Some("minimal"),
            Effort::Low => Some("low"),
            Effort::Medium => Some("medium"),
            Effort::High | Effort::XHigh | Effort::Max => Some("high"),
        };
        if let Some(effort) = effort {
            match &self.reasoning {
                ReasoningParam::Effort => body["reasoning_effort"] = json!(effort),
                ReasoningParam::Nested => body["reasoning"] = json!({"effort": effort}),
                // On/off switches: the lowest setting turns thinking off, anything else on.
                ReasoningParam::Thinking => {
                    let kind = if effort == "minimal" {
                        "disabled"
                    } else {
                        "enabled"
                    };
                    body["thinking"] = json!({"type": kind});
                }
                ReasoningParam::EnableThinking => {
                    body["enable_thinking"] = json!(effort != "minimal")
                }
                ReasoningParam::Levels { levels, off } => {
                    if *off && effort == "minimal" {
                        body["thinking"] = json!({"type": "disabled"});
                    } else if let Some(level) = snap_level(request.effort, levels) {
                        body["reasoning_effort"] = json!(level);
                    }
                }
                ReasoningParam::None => {}
            }
        }
        // GLM on Z.ai keeps earlier turns' reasoning only when asked to, and streams
        // tool call arguments as they're written.
        if zai && family == Family::Glm {
            // (Checked on the coding plan: GLM 5.2 to 5.4 all accept turning it off.)
            let off = request.effort == Effort::Minimal;
            body["thinking"] = if off {
                json!({"type": "disabled"})
            } else {
                json!({"type": "enabled", "clear_thinking": false})
            };
            if !request.tools.is_empty() {
                body["tool_stream"] = json!(true);
            }
        }
        if let Some(cap) = self.max_output_tokens {
            body["max_tokens"] = json!(request.max_tokens.min(cap));
        } else if matches!(family, Family::Gemini | Family::Gemma) {
            // Gemini's thinking counts against its output limit, whose default is small
            // enough for high effort to leave no room for the answer.
            body["max_tokens"] = json!(request.max_tokens.min(65_535));
        }
        // The user's sampling for this model, else what its makers recommend; Kimi's
        // coding plan sets its own.
        let kimi_plan = host.contains("kimi") && self.base_url.contains("/coding");
        let recommended = if kimi_plan {
            family::Sampling::default()
        } else {
            family::Sampling::recommended(request.model)
        };
        let sampling = request.sampling.or(recommended).for_model(request.model);
        if let Some(temperature) = sampling.temperature {
            body["temperature"] = json!(temperature);
        }
        if let Some(top_p) = sampling.top_p {
            body["top_p"] = json!(top_p);
        }
        if let Some(top_k) = sampling.top_k {
            body["top_k"] = json!(top_k);
        }
        if official_openai {
            // Requests with the same instructions and tools share a cache shard.
            let mut key = String::from(request.system);
            for tool in request.tools {
                key.push_str(&tool.name);
            }
            let hash = key.bytes().fold(0xcbf29ce484222325u64, |h, b| {
                (h ^ b as u64).wrapping_mul(0x100000001b3)
            });
            body["prompt_cache_key"] = json!(format!("mage-{hash:016x}"));
        }
        // GPT-5: shorter prose between tool calls (OpenAI's own API takes the field).
        if family == Family::OpenAiReasoning && official_openai {
            body["verbosity"] = json!("low");
        }
        for (key, value) in &self.extra_body {
            body[key] = value.clone();
        }
        // Whatever this server refused before stays out (see `adapt`).
        let learned = super::adapt::get(&format!("openai|{}|{}", self.base_url, request.model));
        for field in &learned.fields {
            if let Some(object) = body.as_object_mut() {
                object.remove(field);
            }
            match field.as_str() {
                "reasoning_content" => {
                    for message in body["messages"].as_array_mut().into_iter().flatten() {
                        if let Some(m) = message.as_object_mut() {
                            m.remove("reasoning_content");
                        }
                    }
                }
                "clear_thinking" => {
                    if let Some(t) = body["thinking"].as_object_mut() {
                        t.remove("clear_thinking");
                    }
                }
                "strict" => {
                    for tool in body["tools"].as_array_mut().into_iter().flatten() {
                        if let Some(f) = tool["function"].as_object_mut() {
                            f.remove("strict");
                        }
                    }
                }
                _ => {}
            }
        }
        body
    }

    pub async fn complete(
        &self,
        client: &reqwest::Client,
        request: ChatRequest<'_>,
        sink: EventSink<'_>,
    ) -> anyhow::Result<Completion> {
        let request_model = request.model;
        if self.uses_responses(request_model) {
            return super::responses::complete(self, client, request, sink).await;
        }
        let url = self.url("chat/completions");
        let body = serde_json::to_vec(&self.body(&request))?;
        super::dump_request(&body);
        let response = super::send_with_retry(
            || async {
                let builder = client
                    .post(&url)
                    .header("content-type", "application/json")
                    .body(body.clone());
                self.authorize(builder).await
            },
            self.key_ring(),
        )
        .await?;
        read_stream(response, sink, super::family::stream_idle(request_model)).await
    }
}

/// When earlier reasoning goes back to the server.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Replay {
    Never,
    WhenPresent,
    /// On every assistant turn, even one with no reasoning (DeepSeek and Kimi reject
    /// the turn otherwise, and an empty string too: a space stands in).
    Always,
}

/// Marks the system prompt and the newest message for caching (OpenRouter passes the
/// markers on to Anthropic, Moonshot and Alibaba).
fn mark_cache(messages: &mut [Value]) {
    let mark = |message: &mut Value| {
        let content = match message["content"].take() {
            Value::String(text) if !text.is_empty() => json!([{"type": "text", "text": text}]),
            Value::Array(parts) => Value::Array(parts),
            other => {
                message["content"] = other;
                return;
            }
        };
        message["content"] = content;
        if let Some(last) = message["content"].as_array_mut().and_then(|a| a.last_mut()) {
            last["cache_control"] = json!({"type": "ephemeral"});
        }
    };
    if let Some(first) = messages.first_mut().filter(|m| m["role"] == "system") {
        mark(first);
    }
    if let Some(last) = messages.last_mut().filter(|m| m["role"] != "system") {
        mark(last);
    }
}

fn message_json(message: &Message, replay: Replay) -> Vec<Value> {
    // A summary from Claude's server-side compaction (the session switched models):
    // other providers read it as a user message.
    if message
        .parts
        .iter()
        .any(|p| matches!(p, Part::Compaction { .. }))
    {
        let mut out: Vec<Value> = message
            .parts
            .iter()
            .filter_map(|p| match p {
                Part::Compaction { content, .. } => Some(json!({
                    "role": "user",
                    "content": format!("Summary of the conversation so far:\n\n{content}"),
                })),
                _ => None,
            })
            .collect();
        let rest = Message {
            role: message.role,
            parts: message
                .parts
                .iter()
                .filter(|p| !matches!(p, Part::Compaction { .. }))
                .cloned()
                .collect(),
        };
        if !rest.parts.is_empty() {
            out.extend(message_json(&rest, replay));
        }
        return out;
    }
    match message.role {
        Role::User => {
            let mut out = Vec::new();
            let mut text = String::new();
            let mut images = Vec::new();
            for part in &message.parts {
                match part {
                    Part::ToolResult { id, content, .. } => out.push(json!({
                        "role": "tool",
                        "tool_call_id": id,
                        "content": if content.is_empty() { "(no output)" } else { content },
                    })),
                    Part::Image { media_type, data } => images.push(json!({
                        "type": "image_url",
                        "image_url": {"url": format!("data:{media_type};base64,{data}")},
                    })),
                    Part::Text { text: t } => {
                        if !text.is_empty() {
                            text.push_str("\n\n");
                        }
                        text.push_str(t);
                    }
                    _ => {}
                }
            }
            if !images.is_empty() {
                // Images go in a content array, after the text.
                let mut content = Vec::new();
                if !text.is_empty() {
                    content.push(json!({"type": "text", "text": text}));
                }
                content.extend(images);
                out.push(json!({"role": "user", "content": content}));
            } else if !text.is_empty() {
                out.push(json!({"role": "user", "content": text}));
            }
            out
        }
        Role::Assistant => {
            let text = message.text();
            let calls: Vec<Value> = message
                .parts
                .iter()
                .filter_map(|part| match part {
                    Part::ToolUse { id, name, input } => Some(json!({
                        "id": id,
                        "type": "function",
                        "function": {"name": name, "arguments": input.to_string()},
                    })),
                    _ => None,
                })
                .collect();
            let mut value = json!({"role": "assistant", "content": text});
            if replay != Replay::Never {
                let reasoning: String = message
                    .parts
                    .iter()
                    .filter_map(|part| match part {
                        Part::Thinking {
                            text,
                            signature: None,
                            redacted: None,
                            ..
                        } => Some(text.as_str()),
                        _ => None,
                    })
                    .collect();
                if !reasoning.is_empty() {
                    value["reasoning_content"] = json!(reasoning);
                } else if replay == Replay::Always {
                    value["reasoning_content"] = json!(" ");
                }
            }
            if !calls.is_empty() {
                value["tool_calls"] = Value::Array(calls);
                if text.is_empty() {
                    value["content"] = Value::Null;
                }
            }
            vec![value]
        }
    }
}

#[derive(Default)]
struct PendingCall {
    id: String,
    name: String,
    arguments: String,
    announced: bool,
}

async fn read_stream(
    response: reqwest::Response,
    sink: EventSink<'_>,
    idle: std::time::Duration,
) -> anyhow::Result<Completion> {
    let mut reader = SseReader::new(response).with_idle(idle);
    let mut text = String::new();
    let mut thinking = String::new();
    let mut calls: BTreeMap<u64, PendingCall> = BTreeMap::new();
    let mut usage = Usage::default();
    let mut finish: Option<String> = None;

    while let Some(event) = reader.next().await? {
        let data = event.data.trim();
        if data.is_empty() || data == "[DONE]" {
            continue;
        }
        let json: Value =
            serde_json::from_str(data).with_context(|| format!("bad stream event: {data}"))?;
        if let Some(error) = json.get("error") {
            let message = error["message"].as_str().unwrap_or("stream error");
            return Err(anyhow!("{message}"));
        }
        if let Some(u) = json.get("usage").filter(|u| u.is_object()) {
            // Providers name cache hits differently: OpenAI, Z.ai, Qwen and OpenRouter use
            // prompt_tokens_details.cached_tokens, DeepSeek prompt_cache_hit_tokens,
            // Kimi a top-level cached_tokens.
            let cached = u["prompt_tokens_details"]["cached_tokens"]
                .as_u64()
                .or_else(|| u["prompt_cache_hit_tokens"].as_u64())
                .or_else(|| u["cached_tokens"].as_u64())
                .unwrap_or(0);
            usage.input_tokens = u["prompt_tokens"]
                .as_u64()
                .unwrap_or(0)
                .saturating_sub(cached);
            usage.cache_read_tokens = cached;
            usage.output_tokens = u["completion_tokens"].as_u64().unwrap_or(0);
        }
        let Some(choice) = json["choices"].get(0) else {
            continue;
        };
        let delta = &choice["delta"];
        if let Some(piece) = delta["content"].as_str().filter(|s| !s.is_empty()) {
            text.push_str(piece);
            sink(StreamEvent::Text(piece.to_owned()));
        }
        // DeepSeek, vLLM, Ollama: `reasoning_content`; OpenRouter, LM Studio: `reasoning`.
        if let Some(piece) = delta["reasoning_content"]
            .as_str()
            .or_else(|| delta["reasoning"].as_str())
            .filter(|s| !s.is_empty())
        {
            thinking.push_str(piece);
            sink(StreamEvent::Thinking(piece.to_owned()));
        }
        if let Some(tool_calls) = delta["tool_calls"].as_array() {
            for (position, call) in tool_calls.iter().enumerate() {
                let index = call["index"].as_u64().unwrap_or(position as u64);
                let pending = calls.entry(index).or_default();
                if let Some(id) = call["id"].as_str().filter(|s| !s.is_empty()) {
                    pending.id = id.to_owned();
                }
                if let Some(name) = call["function"]["name"].as_str() {
                    pending.name.push_str(name);
                }
                if let Some(arguments) = call["function"]["arguments"].as_str() {
                    pending.arguments.push_str(arguments);
                } else if call["function"]["arguments"].is_object() {
                    // Some servers send the arguments as an object.
                    pending.arguments = call["function"]["arguments"].to_string();
                }
                if !pending.announced && !pending.name.is_empty() {
                    pending.announced = true;
                    sink(StreamEvent::ToolStart {
                        id: pending.id.clone(),
                        name: pending.name.clone(),
                    });
                }
            }
        }
        if let Some(reason) = choice["finish_reason"].as_str() {
            finish = Some(reason.to_owned());
        }
    }

    let mut parts = Vec::new();
    if !thinking.is_empty() {
        parts.push(Part::Thinking {
            text: thinking,
            signature: None,
            redacted: None,
            model: None,
        });
    }
    if !text.is_empty() {
        parts.push(Part::Text { text });
    }
    let has_calls = !calls.is_empty();
    for (index, call) in calls {
        let id = if call.id.is_empty() {
            format!("call_{index}_{}", uuid::Uuid::new_v4().simple())
        } else {
            call.id
        };
        let input = if call.arguments.trim().is_empty() {
            json!({})
        } else {
            serde_json::from_str(&call.arguments)
                .unwrap_or_else(|_| json!({ "__invalid_json": call.arguments }))
        };
        parts.push(Part::ToolUse {
            id,
            name: call.name,
            input,
        });
    }

    let stop = match finish.as_deref() {
        _ if has_calls => StopReason::ToolUse,
        Some("length") => StopReason::MaxTokens,
        Some("content_filter") => StopReason::Refusal(None),
        None | Some("stop") => StopReason::EndTurn,
        Some(other) => StopReason::Other(other.to_owned()),
    };
    Ok(Completion {
        message: Message {
            role: Role::Assistant,
            parts,
        },
        stop,
        usage,
    })
}

/// The lowest allowed level at or above the requested effort (or the highest
/// allowed one). `None` for the provider default.
fn snap_level(effort: Effort, levels: &[String]) -> Option<String> {
    if effort == Effort::Default || levels.is_empty() {
        return None;
    }
    let rank = |name: &str| Effort::parse(name).map(|e| e as usize);
    let wanted = effort as usize;
    levels
        .iter()
        .filter(|l| rank(l).is_some_and(|r| r >= wanted))
        .min_by_key(|l| rank(l))
        .or_else(|| levels.iter().max_by_key(|l| rank(l)))
        .cloned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn claude_compaction_reads_as_a_user_summary() {
        let message = Message {
            role: Role::Assistant,
            parts: vec![Part::Compaction {
                content: "Summary".into(),
                signature: "sig".into(),
            }],
        };
        let out = message_json(&message, Replay::Never);
        assert_eq!(out.len(), 1);
        assert_eq!(out[0]["role"], "user");
        assert!(out[0]["content"].as_str().unwrap().ends_with("Summary"));
    }

    #[test]
    fn images_go_in_a_content_array() {
        let message = Message {
            role: Role::User,
            parts: vec![
                Part::Text {
                    text: "what is this?".into(),
                },
                Part::Image {
                    media_type: "image/png".into(),
                    data: "AAAA".into(),
                },
            ],
        };
        let out = message_json(&message, Replay::Never);
        assert_eq!(out.len(), 1);
        assert_eq!(
            out[0]["content"][0],
            json!({"type": "text", "text": "what is this?"})
        );
        assert_eq!(
            out[0]["content"][1]["image_url"]["url"],
            "data:image/png;base64,AAAA"
        );
    }

    fn endpoint(reasoning: ReasoningParam, replay: bool) -> OpenAiEndpoint {
        OpenAiEndpoint {
            base_url: "http://x/v1".into(),
            auth: Auth::None,
            headers: vec![],
            query: vec![],
            reasoning,
            replay_reasoning: replay,
            extra_body: vec![],
            max_output_tokens: None,
            responses: None,
        }
    }

    #[test]
    fn effort_snaps_to_provider_levels() {
        let kimi: Vec<String> = ["low", "high", "max"].map(String::from).into();
        assert_eq!(snap_level(Effort::Minimal, &kimi).as_deref(), Some("low"));
        assert_eq!(snap_level(Effort::Medium, &kimi).as_deref(), Some("high"));
        assert_eq!(snap_level(Effort::XHigh, &kimi).as_deref(), Some("max"));
        assert_eq!(snap_level(Effort::Default, &kimi), None);

        let history = vec![Message::user_text("hi")];
        let request = |effort| ChatRequest {
            model: "m",
            system: "",
            messages: &history,
            tools: &[],
            effort,
            max_tokens: 64_000,
            compaction: false,
            clear_tool_results_at: None,
            web_search: false,

            sampling: Default::default(),
        };
        // DeepSeek: minimal switches thinking off, anything else sets the effort.
        let mut deepseek = endpoint(
            ReasoningParam::Levels {
                levels: kimi.clone(),
                off: true,
            },
            true,
        );
        let body = deepseek.body(&request(Effort::Minimal));
        assert_eq!(body["thinking"]["type"], "disabled");
        assert!(body.get("reasoning_effort").is_none());
        assert_eq!(
            deepseek.body(&request(Effort::High))["reasoning_effort"],
            "high"
        );
        // Output cap and extra fields (Kimi max_tokens, MiniMax reasoning_split).
        deepseek.max_output_tokens = Some(32_768);
        deepseek.extra_body = vec![("reasoning_split".into(), json!(true))];
        let body = deepseek.body(&request(Effort::Default));
        assert_eq!(body["max_tokens"], 32_768);
        assert_eq!(body["reasoning_split"], true);
    }

    #[test]
    fn thinking_switches_and_reasoning_replay() {
        let history = vec![
            Message::user_text("hi"),
            Message {
                role: Role::Assistant,
                parts: vec![
                    Part::Thinking {
                        text: "plan".into(),
                        signature: None,
                        redacted: None,
                        model: None,
                    },
                    Part::ToolUse {
                        id: "c1".into(),
                        name: "read".into(),
                        input: json!({}),
                    },
                ],
            },
        ];
        let request = |effort| ChatRequest {
            model: "m",
            system: "",
            messages: &history,
            tools: &[],
            effort,
            max_tokens: 100,
            compaction: false,
            clear_tool_results_at: None,
            web_search: false,

            sampling: Default::default(),
        };
        let body = endpoint(ReasoningParam::Thinking, false).body(&request(Effort::High));
        assert_eq!(body["thinking"]["type"], "enabled");
        assert!(body["messages"][1].get("reasoning_content").is_none());
        let body = endpoint(ReasoningParam::Thinking, false).body(&request(Effort::Minimal));
        assert_eq!(body["thinking"]["type"], "disabled");
        let body = endpoint(ReasoningParam::EnableThinking, true).body(&request(Effort::Low));
        assert_eq!(body["enable_thinking"], true);
        assert_eq!(body["messages"][1]["reasoning_content"], "plan");
        let body = endpoint(ReasoningParam::EnableThinking, true).body(&request(Effort::Default));
        assert!(body.get("enable_thinking").is_none());
    }

    /// The body for `model` at `base_url`, over a short tool-using history.
    fn tuned(model: &str, base_url: &str, replay: bool, effort: Effort) -> Value {
        let history = vec![
            Message::user_text("go"),
            Message {
                role: Role::Assistant,
                parts: vec![Part::ToolUse {
                    id: "c1".into(),
                    name: "bash".into(),
                    input: json!({}),
                }],
            },
            Message {
                role: Role::User,
                parts: vec![
                    Part::ToolResult {
                        id: "c1".into(),
                        content: "ok".into(),
                        is_error: false,
                    },
                    Part::Text {
                        text: "next".into(),
                    },
                ],
            },
        ];
        let tools = [super::super::ToolSpec {
            name: "bash".into(),
            description: String::new(),
            schema: json!({"type": "object"}),
        }];
        let mut endpoint = endpoint(ReasoningParam::Effort, replay);
        endpoint.base_url = base_url.into();
        endpoint.body(&ChatRequest {
            model,
            system: "sys",
            messages: &history,
            tools: &tools,
            effort,
            max_tokens: 100_000,
            compaction: false,
            clear_tool_results_at: None,
            web_search: false,
            sampling: Default::default(),
        })
    }

    #[test]
    fn model_specific_request_tuning() {
        // GLM on Z.ai keeps its reasoning and streams tool arguments.
        let glm = tuned(
            "glm-5.4",
            "https://api.z.ai/api/coding/paas/v4",
            true,
            Effort::High,
        );
        assert_eq!(
            glm["thinking"],
            json!({"type": "enabled", "clear_thinking": false})
        );
        assert_eq!(glm["tool_stream"], true);
        assert_eq!(glm["temperature"], 1.0);
        let off = tuned(
            "glm-5.4",
            "https://api.z.ai/api/paas/v4",
            true,
            Effort::Minimal,
        );
        assert_eq!(off["thinking"]["type"], "disabled");
        // Elsewhere GLM gets no Z.ai fields.
        assert!(
            tuned(
                "z-ai/glm-5.4",
                "https://openrouter.ai/api/v1",
                true,
                Effort::High
            )
            .get("thinking")
            .is_none()
        );

        // DeepSeek: every assistant turn carries reasoning, a space when there was none.
        let deepseek = tuned(
            "deepseek-v4",
            "https://api.deepseek.com/v1",
            true,
            Effort::High,
        );
        assert_eq!(deepseek["messages"][2]["reasoning_content"], " ");
        let other = tuned("some-model", "http://localhost:8000/v1", true, Effort::High);
        assert!(other["messages"][2].get("reasoning_content").is_none());

        // Mistral: an assistant turn between tool results and user text.
        let mistral = tuned(
            "devstral-medium",
            "https://api.mistral.ai/v1",
            false,
            Effort::High,
        );
        let roles: Vec<&str> = mistral["messages"]
            .as_array()
            .unwrap()
            .iter()
            .map(|m| m["role"].as_str().unwrap())
            .collect();
        assert_eq!(
            roles,
            ["system", "user", "assistant", "tool", "assistant", "user"]
        );

        // Gemini's output limit leaves room for its thinking.
        let gemini = tuned(
            "gemini-3-pro",
            "https://generativelanguage.googleapis.com/v1beta/openai",
            false,
            Effort::High,
        );
        assert_eq!(gemini["max_tokens"], 65_535);
        assert_eq!(gemini["top_p"], 0.95);

        // GPT-5 on OpenAI: developer role, low verbosity, no sampling.
        let gpt = tuned("gpt-5.4", "https://api.openai.com/v1", false, Effort::High);
        assert_eq!(gpt["messages"][0]["role"], "developer");
        assert_eq!(gpt["verbosity"], "low");
        assert!(gpt.get("temperature").is_none());
        let proxied = tuned("gpt-5.4", "http://localhost:4000/v1", false, Effort::High);
        assert_eq!(proxied["messages"][0]["role"], "system");

        // Claude through OpenRouter: cache markers on the system prompt and the newest turn.
        let claude = tuned(
            "anthropic/claude-sonnet-5-5",
            "https://openrouter.ai/api/v1",
            false,
            Effort::High,
        );
        let messages = claude["messages"].as_array().unwrap();
        assert_eq!(
            messages[0]["content"][0]["cache_control"]["type"],
            "ephemeral"
        );
        assert_eq!(
            messages.last().unwrap()["content"][0]["cache_control"]["type"],
            "ephemeral"
        );
        assert!(claude.get("temperature").is_none());

        // Kimi's coding plan sets its own sampling; Moonshot's API gets the recommended.
        assert!(
            tuned(
                "kimi-k2",
                "https://api.kimi.com/coding/v1",
                true,
                Effort::High
            )
            .get("temperature")
            .is_none()
        );
        assert_eq!(
            tuned("kimi-k2", "https://api.moonshot.ai/v1", true, Effort::High)["temperature"],
            0.6
        );
    }

    #[test]
    fn tool_calls_and_results_translate() {
        let assistant = Message {
            role: Role::Assistant,
            parts: vec![
                Part::Thinking {
                    text: "x".into(),
                    signature: Some("s".into()),
                    redacted: None,
                    model: None,
                },
                Part::ToolUse {
                    id: "c1".into(),
                    name: "bash".into(),
                    input: json!({"command": "ls"}),
                },
            ],
        };
        let out = message_json(&assistant, Replay::Never);
        assert_eq!(out.len(), 1);
        assert!(out[0]["content"].is_null());
        assert_eq!(
            out[0]["tool_calls"][0]["function"]["arguments"],
            "{\"command\":\"ls\"}"
        );

        let user = Message {
            role: Role::User,
            parts: vec![
                Part::ToolResult {
                    id: "c1".into(),
                    content: "a\nb".into(),
                    is_error: false,
                },
                Part::Text {
                    text: "and then".into(),
                },
            ],
        };
        let out = message_json(&user, Replay::Never);
        assert_eq!(out[0]["role"], "tool");
        assert_eq!(out[0]["tool_call_id"], "c1");
        assert_eq!(out[1]["role"], "user");
    }
}

#[cfg(test)]
mod usage_tests {
    use super::*;

    async fn usage_from(usage: Value) -> Usage {
        let chunks = [
            json!({"choices": [{"index": 0, "delta": {"content": "hi"}, "finish_reason": "stop"}]}),
            json!({"choices": [], "usage": usage}),
        ];
        let body: String = chunks
            .iter()
            .map(|c| format!("data: {c}\n\n"))
            .chain(std::iter::once("data: [DONE]\n\n".to_owned()))
            .collect();
        let response = reqwest::Response::from(http::Response::new(body));
        let mut sink = |_| {};
        read_stream(response, &mut sink, std::time::Duration::from_secs(60))
            .await
            .unwrap()
            .usage
    }

    #[tokio::test]
    async fn reads_cache_hits_in_every_providers_format() {
        for usage in [
            // OpenAI, Z.ai, Qwen, OpenRouter
            json!({"prompt_tokens": 1000, "completion_tokens": 5, "prompt_tokens_details": {"cached_tokens": 800}}),
            // DeepSeek
            json!({"prompt_tokens": 1000, "completion_tokens": 5, "prompt_cache_hit_tokens": 800, "prompt_cache_miss_tokens": 200}),
            // Kimi
            json!({"prompt_tokens": 1000, "completion_tokens": 5, "cached_tokens": 800}),
        ] {
            let u = usage_from(usage.clone()).await;
            assert_eq!((u.cache_read_tokens, u.input_tokens), (800, 200), "{usage}");
        }
    }
}
