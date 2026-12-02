//! OpenAI's Responses API, for GPT-5 and Codex on OpenAI's own servers. Over chat
//! completions these models lose their reasoning between requests and can't have a
//! grammar-defined tool; here their encrypted reasoning comes back each turn (mage
//! doesn't let OpenAI store conversations, so it carries them itself), and
//! `apply_patch` is a freeform tool whose input must match the patch grammar.

use super::openai::OpenAiEndpoint;
use super::sse::SseReader;
use super::{
    ChatRequest, Completion, Effort, EventSink, Message, Part, Role, StopReason, StreamEvent, Usage,
};
use anyhow::anyhow;
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashSet};

/// The patch format as a Lark grammar (the model's output is held to it).
const PATCH_GRAMMAR: &str = r#"start: begin_patch hunk+ end_patch
begin_patch: "*** Begin Patch" LF
end_patch: "*** End Patch" LF?

hunk: add_hunk | delete_hunk | update_hunk
add_hunk: "*** Add File: " filename LF add_line+
delete_hunk: "*** Delete File: " filename LF
update_hunk: "*** Update File: " filename LF change_move? change?

filename: /(.+)/
add_line: "+" /(.*)/ LF -> line

change_move: "*** Move to: " filename LF
change: (change_context | change_line)+ eof_line?
change_context: ("@@" | "@@ " /(.+)/) LF
change_line: ("+" | "-" | " ") /(.*)/ LF
eof_line: "*** End of File" LF

%import common.LF
"#;

/// What a reasoning item holds, kept in a thinking part's `redacted` field.
fn reasoning_item(id: &str, encrypted: &str) -> String {
    json!({"id": id, "encrypted_content": encrypted}).to_string()
}

fn effort(effort: Effort) -> Option<&'static str> {
    match effort {
        Effort::Default => None,
        Effort::Minimal => Some("minimal"),
        Effort::Low => Some("low"),
        Effort::Medium => Some("medium"),
        Effort::High | Effort::XHigh | Effort::Max => Some("high"),
    }
}

pub(crate) fn body(request: &ChatRequest<'_>) -> Value {
    let mut input: Vec<Value> = Vec::new();
    // Instructions as the first input item: OpenAI caches those (top-level
    // `instructions` aren't, on newer models).
    if !request.system.is_empty() {
        input.push(json!({"role": "developer", "content": [{"type": "input_text", "text": request.system}]}));
    }
    // Which calls were to the freeform tool (their results go back as such).
    let mut custom: HashSet<String> = HashSet::new();
    for message in request.messages {
        match message.role {
            Role::User => {
                let mut content = Vec::new();
                for part in &message.parts {
                    match part {
                        Part::Text { text } if !text.is_empty() => {
                            content.push(json!({"type": "input_text", "text": text}))
                        }
                        Part::Image { media_type, data } => content.push(json!({
                            "type": "input_image",
                            "image_url": format!("data:{media_type};base64,{data}"),
                        })),
                        Part::ToolResult {
                            id,
                            content: output,
                            ..
                        } => {
                            let output = if output.is_empty() {
                                "(no output)"
                            } else {
                                output.as_str()
                            };
                            input.push(if custom.contains(id) {
                                json!({"type": "custom_tool_call_output", "call_id": id, "output": output})
                            } else {
                                json!({"type": "function_call_output", "call_id": id, "output": output})
                            });
                        }
                        Part::Compaction {
                            content: summary, ..
                        } => content.push(json!({
                            "type": "input_text",
                            "text": format!("Summary of the conversation so far:\n\n{summary}"),
                        })),
                        _ => {}
                    }
                }
                if !content.is_empty() {
                    input.push(json!({"role": "user", "content": content}));
                }
            }
            Role::Assistant => {
                for part in &message.parts {
                    match part {
                        // This model's own reasoning, encrypted, goes back as it came.
                        Part::Thinking {
                            text,
                            redacted: Some(item),
                            model: Some(signer),
                            ..
                        } if signer == request.model => {
                            if let Ok(item) = serde_json::from_str::<Value>(item) {
                                let summary: Vec<Value> = if text.is_empty() {
                                    Vec::new()
                                } else {
                                    vec![json!({"type": "summary_text", "text": text})]
                                };
                                input.push(json!({
                                    "type": "reasoning",
                                    "id": item["id"],
                                    "encrypted_content": item["encrypted_content"],
                                    "summary": summary,
                                }));
                            }
                        }
                        Part::Text { text } if !text.is_empty() => input.push(json!({
                            "role": "assistant",
                            "content": [{"type": "output_text", "text": text}],
                        })),
                        Part::ToolUse { id, name, input: args } if name == "apply_patch" => {
                            custom.insert(id.clone());
                            input.push(json!({
                                "type": "custom_tool_call",
                                "call_id": id,
                                "name": name,
                                "input": args["patch"].as_str().unwrap_or_default(),
                            }));
                        }
                        Part::ToolUse { id, name, input: args } => input.push(json!({
                            "type": "function_call",
                            "call_id": id,
                            "name": name,
                            "arguments": args.to_string(),
                        })),
                        Part::Compaction { content: summary, .. } => input.push(json!({
                            "role": "user",
                            "content": [{"type": "input_text", "text": format!("Summary of the conversation so far:\n\n{summary}")}],
                        })),
                        _ => {}
                    }
                }
            }
        }
    }
    let tools: Vec<Value> = request
        .tools
        .iter()
        .map(|tool| {
            if tool.name == "apply_patch" {
                json!({
                    "type": "custom",
                    "name": tool.name,
                    "description": "Change files with a patch in the grammar below (several files per patch; nothing is written unless every hunk applies). Update hunks give about three lines of context around each change.",
                    "format": {"type": "grammar", "syntax": "lark", "definition": PATCH_GRAMMAR},
                })
            } else {
                json!({
                    "type": "function",
                    "name": tool.name,
                    "description": tool.description,
                    "parameters": tool.schema,
                    "strict": false,
                })
            }
        })
        .collect();
    let mut body = json!({
        "model": request.model,
        "input": input,
        "stream": true,
        // mage keeps the conversation; OpenAI doesn't, so reasoning comes back encrypted.
        "store": false,
        "include": ["reasoning.encrypted_content"],
        "reasoning": {"summary": "auto"},
        "text": {"verbosity": "low"},
        "max_output_tokens": request.max_tokens,
    });
    if let Some(effort) = effort(request.effort) {
        body["reasoning"]["effort"] = json!(effort);
    }
    if !tools.is_empty() {
        body["tools"] = Value::Array(tools);
        body["tool_choice"] = json!("auto");
        body["parallel_tool_calls"] = json!(true);
    }
    let mut key = String::from(request.system);
    for tool in request.tools {
        key.push_str(&tool.name);
    }
    let hash = key.bytes().fold(0xcbf29ce484222325u64, |h, b| {
        (h ^ b as u64).wrapping_mul(0x100000001b3)
    });
    body["prompt_cache_key"] = json!(format!("mage-{hash:016x}"));
    body
}

pub(crate) async fn complete(
    endpoint: &OpenAiEndpoint,
    client: &reqwest::Client,
    request: ChatRequest<'_>,
    sink: EventSink<'_>,
) -> anyhow::Result<Completion> {
    let model = request.model.to_owned();
    let url = format!("{}/responses", endpoint.base_url.trim_end_matches('/'));
    let mut body = body(&request);
    // Whatever this server refused before stays out (see `adapt`).
    let learned = super::adapt::get(&format!("openai|{}|{model}", endpoint.base_url));
    for field in &learned.fields {
        if let Some(object) = body.as_object_mut() {
            object.remove(field);
        }
        match field.as_str() {
            "verbosity" => {
                if let Some(object) = body.as_object_mut() {
                    object.remove("text");
                }
            }
            "strict" => {
                for tool in body["tools"].as_array_mut().into_iter().flatten() {
                    if let Some(t) = tool.as_object_mut() {
                        t.remove("strict");
                    }
                }
            }
            _ => {}
        }
    }
    let body = serde_json::to_vec(&body)?;
    super::dump_request(&body);
    let response = super::send_with_retry(
        || async {
            let builder = client
                .post(&url)
                .header("content-type", "application/json")
                .body(body.clone());
            endpoint.authorize_builder(builder).await
        },
        endpoint.key_ring(),
    )
    .await?;
    read_stream(response, sink, super::family::stream_idle(&model), &model).await
}

#[derive(Default)]
struct Item {
    call_id: String,
    name: String,
    /// Function arguments, or a freeform tool's input.
    arguments: String,
}

async fn read_stream(
    response: reqwest::Response,
    sink: EventSink<'_>,
    idle: std::time::Duration,
    model: &str,
) -> anyhow::Result<Completion> {
    let mut reader = SseReader::new(response).with_idle(idle);
    // Output items by position: what's streaming, then what finished.
    let mut items: BTreeMap<u64, Item> = BTreeMap::new();
    let mut done: BTreeMap<u64, Value> = BTreeMap::new();
    let mut usage = Usage::default();
    let mut stop = StopReason::EndTurn;
    while let Some(event) = reader.next().await? {
        let data = event.data.trim();
        if data.is_empty() || data == "[DONE]" {
            continue;
        }
        let json: Value =
            serde_json::from_str(data).map_err(|e| anyhow!("bad stream event ({e}): {data}"))?;
        let index = json["output_index"].as_u64().unwrap_or(0);
        match json["type"].as_str().unwrap_or_default() {
            "response.output_text.delta" => {
                if let Some(delta) = json["delta"].as_str() {
                    sink(StreamEvent::Text(delta.to_owned()));
                }
            }
            "response.reasoning_summary_text.delta" => {
                if let Some(delta) = json["delta"].as_str() {
                    sink(StreamEvent::Thinking(delta.to_owned()));
                }
            }
            "response.output_item.added" => {
                let item = &json["item"];
                let kind = item["type"].as_str().unwrap_or_default().to_owned();
                if kind == "function_call" || kind == "custom_tool_call" {
                    let call = Item {
                        call_id: item["call_id"].as_str().unwrap_or_default().to_owned(),
                        name: item["name"].as_str().unwrap_or_default().to_owned(),
                        arguments: String::new(),
                    };
                    sink(StreamEvent::ToolStart {
                        id: call.call_id.clone(),
                        name: call.name.clone(),
                    });
                    items.insert(index, call);
                }
            }
            "response.function_call_arguments.delta" | "response.custom_tool_call_input.delta" => {
                if let (Some(item), Some(delta)) = (items.get_mut(&index), json["delta"].as_str()) {
                    item.arguments.push_str(delta);
                }
            }
            "response.output_item.done" => {
                done.insert(index, json["item"].clone());
            }
            "response.completed" | "response.incomplete" => {
                let response = &json["response"];
                let u = &response["usage"];
                let cached = u["input_tokens_details"]["cached_tokens"]
                    .as_u64()
                    .unwrap_or(0);
                usage.input_tokens = u["input_tokens"]
                    .as_u64()
                    .unwrap_or(0)
                    .saturating_sub(cached);
                usage.cache_read_tokens = cached;
                usage.output_tokens = u["output_tokens"].as_u64().unwrap_or(0);
                if response["incomplete_details"]["reason"] == "max_output_tokens" {
                    stop = StopReason::MaxTokens;
                } else if response["incomplete_details"]["reason"] == "content_filter" {
                    stop = StopReason::Refusal(None);
                }
            }
            "response.failed" | "error" => {
                let message = json["response"]["error"]["message"]
                    .as_str()
                    .or_else(|| json["error"]["message"].as_str())
                    .or_else(|| json["message"].as_str())
                    .unwrap_or("the response failed");
                return Err(anyhow!("{message}"));
            }
            _ => {}
        }
    }

    let mut parts = Vec::new();
    let mut has_calls = false;
    for (index, item) in done {
        match item["type"].as_str().unwrap_or_default() {
            "reasoning" => {
                let text: String = item["summary"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|s| s["text"].as_str())
                    .collect::<Vec<_>>()
                    .join("\n\n");
                let encrypted = item["encrypted_content"].as_str().unwrap_or_default();
                parts.push(Part::Thinking {
                    text,
                    signature: None,
                    redacted: (!encrypted.is_empty()).then(|| {
                        reasoning_item(item["id"].as_str().unwrap_or_default(), encrypted)
                    }),
                    model: Some(model.to_owned()),
                });
            }
            "message" => {
                let text: String = item["content"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter(|c| c["type"] == "output_text")
                    .filter_map(|c| c["text"].as_str())
                    .collect();
                if !text.is_empty() {
                    parts.push(Part::Text { text });
                }
            }
            "function_call" => {
                has_calls = true;
                let streamed = items.remove(&index).unwrap_or_default();
                let arguments = item["arguments"]
                    .as_str()
                    .map(str::to_owned)
                    .unwrap_or(streamed.arguments);
                let input = if arguments.trim().is_empty() {
                    json!({})
                } else {
                    serde_json::from_str(&arguments)
                        .unwrap_or_else(|_| json!({"__invalid_json": arguments}))
                };
                parts.push(Part::ToolUse {
                    id: item["call_id"]
                        .as_str()
                        .map(str::to_owned)
                        .unwrap_or(streamed.call_id),
                    name: item["name"]
                        .as_str()
                        .map(str::to_owned)
                        .unwrap_or(streamed.name),
                    input,
                });
            }
            "custom_tool_call" => {
                has_calls = true;
                let streamed = items.remove(&index).unwrap_or_default();
                let text = item["input"]
                    .as_str()
                    .map(str::to_owned)
                    .unwrap_or(streamed.arguments);
                let name = item["name"]
                    .as_str()
                    .map(str::to_owned)
                    .unwrap_or(streamed.name);
                parts.push(Part::ToolUse {
                    id: item["call_id"]
                        .as_str()
                        .map(str::to_owned)
                        .unwrap_or(streamed.call_id),
                    input: if name == "apply_patch" {
                        json!({"patch": text})
                    } else {
                        json!({"input": text})
                    },
                    name,
                });
            }
            _ => {}
        }
    }
    if has_calls {
        stop = StopReason::ToolUse;
    }
    Ok(Completion {
        message: Message {
            role: Role::Assistant,
            parts,
        },
        stop,
        usage,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::providers::ToolSpec;

    #[test]
    fn history_becomes_input_items() {
        let history = vec![
            Message::user_text("fix it"),
            Message {
                role: Role::Assistant,
                parts: vec![
                    Part::Thinking {
                        text: "look first".into(),
                        signature: None,
                        redacted: Some(reasoning_item("rs_1", "ENC")),
                        model: Some("gpt-5.4".into()),
                    },
                    Part::Thinking {
                        text: "someone else's".into(),
                        signature: None,
                        redacted: Some(reasoning_item("rs_0", "OLD")),
                        model: Some("gpt-5.1".into()),
                    },
                    Part::ToolUse {
                        id: "c1".into(),
                        name: "apply_patch".into(),
                        input: json!({"patch": "*** Begin Patch\n*** End Patch"}),
                    },
                    Part::ToolUse {
                        id: "c2".into(),
                        name: "bash".into(),
                        input: json!({"command": "ls"}),
                    },
                ],
            },
            Message {
                role: Role::User,
                parts: vec![
                    Part::ToolResult {
                        id: "c1".into(),
                        content: "Applied".into(),
                        is_error: false,
                    },
                    Part::ToolResult {
                        id: "c2".into(),
                        content: "".into(),
                        is_error: false,
                    },
                ],
            },
        ];
        let tools = [
            ToolSpec {
                name: "apply_patch".into(),
                description: String::new(),
                schema: json!({}),
            },
            ToolSpec {
                name: "bash".into(),
                description: String::new(),
                schema: json!({"type": "object"}),
            },
        ];
        let body = body(&ChatRequest {
            model: "gpt-5.4",
            system: "sys",
            messages: &history,
            tools: &tools,
            effort: Effort::High,
            max_tokens: 1000,
            compaction: false,
            clear_tool_results_at: None,
            web_search: false,
            sampling: Default::default(),
        });
        let input = body["input"].as_array().unwrap();
        let kinds: Vec<String> = input
            .iter()
            .map(|i| {
                i["type"]
                    .as_str()
                    .or(i["role"].as_str())
                    .unwrap()
                    .to_owned()
            })
            .collect();
        // The other model's reasoning isn't sent.
        assert_eq!(
            kinds,
            [
                "developer",
                "user",
                "reasoning",
                "custom_tool_call",
                "function_call",
                "custom_tool_call_output",
                "function_call_output"
            ]
        );
        assert_eq!(input[2]["encrypted_content"], "ENC");
        assert_eq!(input[3]["input"], "*** Begin Patch\n*** End Patch");
        assert_eq!(input[6]["output"], "(no output)");
        assert_eq!(body["tools"][0]["type"], "custom");
        assert_eq!(body["tools"][0]["format"]["syntax"], "lark");
        assert_eq!(body["tools"][1]["strict"], false);
        assert_eq!(
            body["reasoning"],
            json!({"summary": "auto", "effort": "high"})
        );
        assert_eq!(body["store"], false);
    }
}
