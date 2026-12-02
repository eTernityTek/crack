//! A scripted model server for testing mage without an API key.
//!
//!   cargo run --example mock_provider            # listens on 127.0.0.1:8765
//!   MAGE_BASE_URL=http://127.0.0.1:8765/v1 mage run -m custom/mock "hi"
//!   ANTHROPIC_BASE_URL=http://127.0.0.1:8765 ANTHROPIC_API_KEY=x mage run -m anthropic/mock "hi"
//!
//! It speaks OpenAI chat completions (`/v1/chat/completions`, `/v1/models`) and the
//! Anthropic Messages API (`/v1/messages`). The first reply in a turn thinks, then
//! calls `bash` with the user's text when it starts with `run:`, or `list` otherwise;
//! once a tool result arrives it answers with a summary of it.

use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

#[allow(dead_code)] // The end-to-end tests include this file and use `serve`.
#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let addr = std::env::var("MOCK_ADDR").unwrap_or_else(|_| "127.0.0.1:8765".into());
    let listener = TcpListener::bind(&addr).await?;
    eprintln!("mock provider on http://{addr}");
    serve(listener).await
}

/// Answers requests on `listener` until it fails.
pub async fn serve(listener: TcpListener) -> anyhow::Result<()> {
    loop {
        let (mut socket, _) = listener.accept().await?;
        tokio::spawn(async move {
            let _ = handle(&mut socket).await;
        });
    }
}

async fn read_request(
    socket: &mut tokio::net::TcpStream,
) -> anyhow::Result<(String, String, Vec<u8>, String)> {
    let mut buffer = Vec::new();
    let mut chunk = [0u8; 8192];
    let header_end = loop {
        let n = socket.read(&mut chunk).await?;
        if n == 0 {
            anyhow::bail!("closed");
        }
        buffer.extend_from_slice(&chunk[..n]);
        if let Some(pos) = buffer.windows(4).position(|w| w == b"\r\n\r\n") {
            break pos + 4;
        }
    };
    let head = String::from_utf8_lossy(&buffer[..header_end]).to_string();
    let mut lines = head.lines();
    let first = lines.next().unwrap_or_default().to_owned();
    let mut parts = first.split_whitespace();
    let method = parts.next().unwrap_or_default().to_owned();
    let path = parts.next().unwrap_or_default().to_owned();
    let length: usize = lines
        .filter_map(|l| l.split_once(':'))
        .find(|(k, _)| k.eq_ignore_ascii_case("content-length"))
        .and_then(|(_, v)| v.trim().parse().ok())
        .unwrap_or(0);
    let mut body = buffer[header_end..].to_vec();
    while body.len() < length {
        let n = socket.read(&mut chunk).await?;
        if n == 0 {
            break;
        }
        body.extend_from_slice(&chunk[..n]);
    }
    Ok((method, path, body, head))
}

async fn handle(socket: &mut tokio::net::TcpStream) -> anyhow::Result<()> {
    let (method, path, body, head) = read_request(socket).await?;
    // Test hooks: the model "broken" is refused as unauthorized; the key "key-a" is
    // always rate limited.
    let refuse = |status: &str, message: &str| {
        let body = json!({"error": {"message": message}}).to_string();
        format!(
            "HTTP/1.1 {status}\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
            body.len()
        )
    };
    if head
        .to_ascii_lowercase()
        .contains("authorization: bearer key-wrong")
    {
        socket
            .write_all(refuse("401 Unauthorized", "invalid api key: key-wrong").as_bytes())
            .await?;
        return Ok(());
    }
    if head
        .to_ascii_lowercase()
        .contains("authorization: bearer key-a")
    {
        socket
            .write_all(refuse("429 Too Many Requests", "rate limit reached for key-a").as_bytes())
            .await?;
        return Ok(());
    }
    if serde_json::from_slice::<Value>(&body).is_ok_and(|r| r["model"] == "broken") {
        socket
            .write_all(refuse("401 Unauthorized", "invalid api key").as_bytes())
            .await?;
        return Ok(());
    }
    let path = path.split('?').next().unwrap_or_default().to_owned();
    if method == "GET" && path.ends_with("/models") {
        let body = json!({"data": [{"id": "mock"}, {"id": "mock-large"}]}).to_string();
        let response = format!(
            "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
            body.len()
        );
        socket.write_all(response.as_bytes()).await?;
        return Ok(());
    }
    // Video generation, Sora's way: create a job, report it done, serve the clip.
    if path.ends_with("/videos") && method == "POST" {
        return reply_json(socket, json!({"id": "vid_mock", "status": "queued"})).await;
    }
    if path.contains("/videos/") && method == "GET" {
        if !path.ends_with("/content") {
            return reply_json(socket, json!({"id": "vid_mock", "status": "completed"})).await;
        }
        // A real two-second clip with sound when ffmpeg is there; otherwise bytes
        // shaped like an MP4 header, enough to be saved.
        let seconds = std::env::var("MOCK_VIDEO_SECONDS").unwrap_or_else(|_| "2".into());
        let clip = std::process::Command::new("ffmpeg")
            .args([
                "-v",
                "error",
                "-f",
                "lavfi",
                "-i",
                &format!("testsrc=duration={seconds}:size=320x180:rate=15"),
                "-f",
                "lavfi",
                "-i",
                &format!("sine=frequency=440:duration={seconds}"),
                "-shortest",
                "-pix_fmt",
                "yuv420p",
                "-movflags",
                "frag_keyframe+empty_moov",
                "-f",
                "mp4",
                "pipe:1",
            ])
            .output()
            .ok()
            .filter(|o| o.status.success() && !o.stdout.is_empty())
            .map(|o| o.stdout)
            .unwrap_or_else(|| {
                let mut fake = b"\0\0\0\x18ftypmp42".to_vec();
                fake.resize(4096, 0);
                fake
            });
        let head = format!(
            "HTTP/1.1 200 OK\r\ncontent-type: video/mp4\r\ncontent-length: {}\r\nconnection: close\r\n\r\n",
            clip.len()
        );
        socket.write_all(head.as_bytes()).await?;
        socket.write_all(&clip).await?;
        return Ok(());
    }
    // Image generation: a gradient as big as asked for, `n` of them.
    if method == "POST" && path.ends_with("/images/generations") {
        let request: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
        let n = request["n"].as_u64().unwrap_or(1);
        let picture = image::RgbImage::from_fn(96, 64, |x, y| {
            image::Rgb([(x * 2) as u8, (y * 3) as u8, 160])
        });
        let mut png = Vec::new();
        picture
            .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
            .unwrap();
        use base64::Engine as _;
        let data = base64::engine::general_purpose::STANDARD.encode(png);
        let body = json!({"data": (0..n).map(|_| json!({"b64_json": data})).collect::<Vec<_>>()})
            .to_string();
        let response = format!(
            "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
            body.len()
        );
        socket.write_all(response.as_bytes()).await?;
        return Ok(());
    }
    let request: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
    eprintln!(
        "{method} {path} effort={} reasoning={}",
        request["output_config"]["effort"], request["reasoning_effort"]
    );
    let events = if path.ends_with("/messages") {
        anthropic(&request)
    } else if path.ends_with("/responses") {
        responses(&request)
    } else {
        openai(&request)
    };
    // MOCK_DELAY_MS: think before answering, to exercise "waiting" states.
    if let Some(ms) = std::env::var("MOCK_DELAY_MS")
        .ok()
        .and_then(|v| v.parse().ok())
    {
        tokio::time::sleep(std::time::Duration::from_millis(ms)).await;
    }
    socket
        .write_all(
            b"HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\nconnection: close\r\n\r\n",
        )
        .await?;
    for event in events {
        socket.write_all(event.as_bytes()).await?;
        socket.flush().await?;
        tokio::time::sleep(std::time::Duration::from_millis(30)).await;
    }
    Ok(())
}

enum Plan {
    Call {
        name: String,
        input: Value,
    },
    /// Several calls in one response (`parallel: N <prompt>` starts N subagents).
    Calls(Vec<(String, Value)>),
    Answer(String),
}

/// Decides the reply from the last message: a tool call for a fresh prompt, an
/// answer after a tool result.
fn plan(last_user_text: Option<&str>, tool_result: Option<&str>) -> Plan {
    if last_user_text.is_some_and(|t| t.contains("Summarize this conversation so that")) {
        return Plan::Answer(
            "## Goal\nThe user is testing mage.\n\n## Next\nAnswer the latest request.".into(),
        );
    }
    if let Some(result) = tool_result {
        let first: String = result.lines().take(3).collect::<Vec<_>>().join(" / ");
        return Plan::Answer(format!(
            "## Done\n\nThe tool returned:\n\n```\n{first}\n```\n\nEverything **worked**. Use `mage` again any time."
        ));
    }
    let text = last_user_text.unwrap_or_default();
    if text.contains("Summarize this conversation so that") {
        return Plan::Answer(
            "## Goal\nThe user is testing mage.\n\n## Next\nAnswer the latest request.".into(),
        );
    }
    if text.starts_with("This conversation was compacted") {
        return Plan::Answer("Picking up from the summary.".into());
    }
    if let Some(i) = text.find("parallel:") {
        let rest = text[i + 9..].trim();
        let (n, prompt) = rest
            .split_once(' ')
            .unwrap_or((rest, "explore the project"));
        let n: usize = n.parse().unwrap_or(2);
        return Plan::Calls(
            (1..=n)
                .map(|k| {
                    let input = json!({"description": format!("area {k}"), "prompt": format!("{prompt} (part {k})"), "subagent_type": "explore"});
                    ("task".to_owned(), input)
                })
                .collect(),
        );
    }
    // "say: <markdown>" answers with that text (`\n` for newlines), no tools.
    if let Some(i) = text.find("say:") {
        let rest = text[i + 4..].lines().next().unwrap_or("").trim();
        return Plan::Answer(rest.replace("\\n", "\n"));
    }
    // "call: <tool> <json args>" calls any tool, e.g. an MCP one.
    if let Some(i) = text.find("call:") {
        // Only the first line: mage may append context (memories) after it.
        let rest = text[i + 5..].lines().next().unwrap_or("").trim();
        let (name, args) = rest.split_once(' ').unwrap_or((rest, "{}"));
        return Plan::Call {
            name: name.to_owned(),
            input: serde_json::from_str(args).unwrap_or(json!({})),
        };
    }
    match text.find("run:") {
        Some(i) => Plan::Call {
            name: "bash".into(),
            input: json!({"command": text[i + 4..].trim(), "description": "Run the requested command"}),
        },
        None => Plan::Call {
            name: "list".into(),
            input: json!({}),
        },
    }
}

/// "steps: [[\"tool\", {args}], ...]" in the first user message: one tool call per
/// request, in order, then an answer quoting the last result.
fn scripted_step(first_user: Option<&str>, done: usize, last: Option<&str>) -> Option<Plan> {
    let text = first_user?;
    let start = text
        .lines()
        .find(|l| l.trim_start().starts_with("steps:"))
        .and_then(|l| text.find(l.trim_start()))
        .or_else(|| text.find("steps:"))?
        + 6;
    let json = text[start..].lines().next()?.trim();
    // A step is ["tool", {args}], or a list of those to call together.
    let steps: Vec<Value> = serde_json::from_str(json).ok()?;
    let one = |v: &Value| -> Option<(String, Value)> {
        Some((
            v.get(0)?.as_str()?.to_owned(),
            v.get(1).cloned().unwrap_or(json!({})),
        ))
    };
    // Steps run so far: each multi-call step counts its calls.
    let mut seen = 0;
    let mut current = None;
    for step in &steps {
        let width = if step.get(0).is_some_and(Value::is_array) {
            step.as_array().map_or(1, Vec::len)
        } else {
            1
        };
        if seen == done {
            current = Some(step.clone());
            break;
        }
        seen += width;
    }
    Some(match current {
        Some(step) if step.get(0).is_some_and(Value::is_array) => {
            Plan::Calls(step.as_array().unwrap().iter().filter_map(one).collect())
        }
        Some(step) => match one(&step) {
            Some((name, input)) => Plan::Call { name, input },
            None => return None,
        },
        None => Plan::Answer(format!(
            "Steps done. Last result:\n\n{}",
            last.unwrap_or("")
        )),
    })
}

fn words(text: &str) -> Vec<String> {
    text.split_inclusive(' ').map(str::to_owned).collect()
}

/// mage's goal judge: "continue" with "finish now" until the turn it's shown was that
/// one, then "done"; a goal that mentions "endless" is never done.
fn judge_reply(request: &Value) -> Option<String> {
    let messages = request["messages"].as_array()?;
    let system = messages.first()?["content"].as_str()?;
    if !system.starts_with("You check whether a coding agent has reached its goal") {
        return None;
    }
    let asked = messages.last()?["content"].as_str().unwrap_or_default();
    Some(if asked.contains("endless") {
        r#"{"done": false, "next": "keep going"}"#.to_owned()
    } else if asked.contains("USER: finish now") {
        r#"{"done": true, "reason": "the work is finished"}"#.to_owned()
    } else {
        r#"{"done": false, "next": "finish now"}"#.to_owned()
    })
}

fn openai(request: &Value) -> Vec<String> {
    if let Some(reply) = judge_reply(request) {
        let chunk = json!({"choices": [{"index": 0, "delta": {"content": reply}, "finish_reason": "stop"}]});
        return vec![format!("data: {chunk}\n\n"), "data: [DONE]\n\n".into()];
    }
    let messages = request["messages"].as_array().cloned().unwrap_or_default();
    let last = messages.last().cloned().unwrap_or(Value::Null);
    // The script is the latest user message with a line starting "steps:" (so a continued
    // session or a resumed agent can be given new steps); steps done are the tool
    // results since it.
    let scripted = messages.iter().rposition(|m| {
        m["role"] == "user"
            && m["content"]
                .as_str()
                .is_some_and(|t| t.lines().any(|l| l.trim_start().starts_with("steps:")))
    });
    let anchor = scripted.unwrap_or(0);
    let done = messages[anchor..]
        .iter()
        .filter(|m| m["role"] == "tool")
        .count();
    let first_user = match scripted {
        Some(i) => messages[i]["content"].as_str(),
        None => messages
            .iter()
            .find(|m| m["role"] == "user")
            .and_then(|m| m["content"].as_str()),
    };
    // mage's learning review comes after the turn: it follows the script's `review:`
    // line (steps like `steps:`), counting the tool results since the review began.
    let review = messages.iter().rposition(|m| {
        m["role"] == "user"
            && m["content"]
                .as_str()
                .is_some_and(|t| t.contains("<learning_review>"))
    });
    let review_script = review.filter(|&r| r > anchor).map(|r| {
        let script = first_user
            .and_then(|t| t.lines().find(|l| l.trim_start().starts_with("review:")))
            .map(|l| {
                format!(
                    "steps: {}",
                    l.trim_start().trim_start_matches("review:").trim()
                )
            })
            .unwrap_or_else(|| "steps: []".into());
        let done = messages[r..].iter().filter(|m| m["role"] == "tool").count();
        (script, done)
    });
    let plan = if let Some((script, done)) = &review_script {
        match scripted_step(Some(script), *done, last["content"].as_str()) {
            Some(Plan::Answer(_)) | None => Plan::Answer("Nothing to save.".into()),
            Some(step) => step,
        }
    } else if let Some(step) = scripted_step(first_user, done, last["content"].as_str()) {
        step
    } else if last["role"] == "tool" {
        plan(None, last["content"].as_str())
    } else {
        plan(last["content"].as_str(), None)
    };
    let chunk = |delta: Value, finish: Value| {
        format!(
            "data: {}\n\n",
            json!({"choices": [{"index": 0, "delta": delta, "finish_reason": finish}]})
        )
    };
    let mut out = vec![chunk(
        json!({"reasoning_content": "The user wants me to look at the project first, so I will check the files and the build setup before answering, and keep the reply short and friendly because this looks like a quick request."}),
        Value::Null,
    )];
    match plan {
        Plan::Calls(calls) => {
            out.push(chunk(
                json!({"content": "Splitting this up. "}),
                Value::Null,
            ));
            for (index, (name, input)) in calls.into_iter().enumerate() {
                out.push(chunk(
                    json!({"tool_calls": [{"index": index, "id": format!("call_{index}"), "type": "function",
                        "function": {"name": name, "arguments": input.to_string()}}]}),
                    Value::Null,
                ));
            }
            out.push(chunk(json!({}), json!("tool_calls")));
        }
        Plan::Call { name, input } => {
            out.push(chunk(json!({"content": "I'll check that. "}), Value::Null));
            out.push(chunk(
                json!({"tool_calls": [{"index": 0, "id": "call_1", "type": "function",
                    "function": {"name": name, "arguments": ""}}]}),
                Value::Null,
            ));
            let args = input.to_string();
            let (a, b) = args.split_at(args.len() / 2);
            for piece in [a, b] {
                out.push(chunk(
                    json!({"tool_calls": [{"index": 0, "function": {"arguments": piece}}]}),
                    Value::Null,
                ));
            }
            out.push(chunk(json!({}), json!("tool_calls")));
        }
        Plan::Answer(text) => {
            for word in words(&text) {
                out.push(chunk(json!({"content": word}), Value::Null));
            }
            out.push(chunk(json!({}), json!("stop")));
        }
    }
    out.push(format!(
        "data: {}\n\n",
        json!({"choices": [], "usage": {"prompt_tokens": request.to_string().len() / 4, "completion_tokens": 56}})
    ));
    out.push("data: [DONE]\n\n".into());
    out
}

/// OpenAI's Responses API: the same scripts, as output items. Each reply carries an
/// encrypted reasoning item, so a test can see it come back in the next request.
fn responses(request: &Value) -> Vec<String> {
    let input = request["input"].as_array().cloned().unwrap_or_default();
    let text_of = |item: &Value| -> String {
        item["content"]
            .as_array()
            .map(|parts| {
                parts
                    .iter()
                    .filter_map(|p| p["text"].as_str())
                    .collect::<Vec<_>>()
                    .join("\n")
            })
            .unwrap_or_default()
    };
    let scripted = input.iter().rposition(|i| {
        i["role"] == "user"
            && text_of(i)
                .lines()
                .any(|l| l.trim_start().starts_with("steps:"))
    });
    let anchor = scripted.unwrap_or(0);
    let outputs = |t: &str| t == "function_call_output" || t == "custom_tool_call_output";
    let done = input[anchor..]
        .iter()
        .filter(|i| i["type"].as_str().is_some_and(outputs))
        .count();
    let last_output = input
        .iter()
        .rev()
        .find(|i| i["type"].as_str().is_some_and(outputs))
        .and_then(|i| i["output"].as_str())
        .map(str::to_owned);
    let first_user = scripted.map(|i| text_of(&input[i]));
    let plan = scripted_step(first_user.as_deref(), done, last_output.as_deref())
        .unwrap_or_else(|| Plan::Answer("Hello from the mock Responses API.".into()));
    let event = |value: Value| {
        format!(
            "event: {}\ndata: {value}\n\n",
            value["type"].as_str().unwrap_or("")
        )
    };
    let mut out = vec![
        event(
            json!({"type": "response.reasoning_summary_text.delta", "output_index": 0, "delta": "Thinking it over."}),
        ),
        event(
            json!({"type": "response.output_item.done", "output_index": 0, "item": {
                "type": "reasoning", "id": format!("rs_{done}"), "encrypted_content": format!("enc-{done}"),
                "summary": [{"type": "summary_text", "text": "Thinking it over."}]
            }}),
        ),
    ];
    let calls = match plan {
        Plan::Call { name, input } => vec![(name, input)],
        Plan::Calls(calls) => calls,
        Plan::Answer(text) => {
            for word in words(&text) {
                out.push(event(
                    json!({"type": "response.output_text.delta", "output_index": 1, "delta": word}),
                ));
            }
            out.push(event(json!({"type": "response.output_item.done", "output_index": 1, "item": {
                "type": "message", "role": "assistant", "content": [{"type": "output_text", "text": text}]
            }})));
            Vec::new()
        }
    };
    for (n, (name, args)) in calls.into_iter().enumerate() {
        let index = n + 1;
        let call_id = format!("call_{done}_{n}");
        let item = if name == "apply_patch" {
            json!({"type": "custom_tool_call", "call_id": call_id, "name": name, "input": args["patch"]})
        } else {
            json!({"type": "function_call", "call_id": call_id, "name": name, "arguments": args.to_string()})
        };
        out.push(event(
            json!({"type": "response.output_item.added", "output_index": index, "item": item}),
        ));
        out.push(event(
            json!({"type": "response.output_item.done", "output_index": index, "item": item}),
        ));
    }
    out.push(event(json!({"type": "response.completed", "response": {
        "status": "completed",
        "usage": {"input_tokens": request.to_string().len() / 4, "input_tokens_details": {"cached_tokens": 0}, "output_tokens": 40}
    }})));
    out
}

fn anthropic(request: &Value) -> Vec<String> {
    let messages = request["messages"].as_array().cloned().unwrap_or_default();
    let last = messages.last().cloned().unwrap_or(Value::Null);
    let blocks = last["content"].as_array().cloned().unwrap_or_default();
    let tool_result = blocks
        .iter()
        .find(|b| b["type"] == "tool_result")
        .and_then(|b| b["content"].as_str());
    let text = blocks
        .iter()
        .rev()
        .find(|b| b["type"] == "text")
        .and_then(|b| b["text"].as_str());
    let plan = plan(text, tool_result);
    let event = |name: &str, data: Value| format!("event: {name}\ndata: {data}\n\n");
    let mut out = vec![
        event(
            "message_start",
            json!({"type": "message_start", "message": {"usage": {"input_tokens": 900, "cache_read_input_tokens": 300, "output_tokens": 1}}}),
        ),
        event(
            "content_block_start",
            json!({"type": "content_block_start", "index": 0, "content_block": {"type": "thinking", "thinking": ""}}),
        ),
        event(
            "content_block_delta",
            json!({"type": "content_block_delta", "index": 0, "delta": {"type": "thinking_delta", "thinking": "**Inspecting** the request."}}),
        ),
        event(
            "content_block_delta",
            json!({"type": "content_block_delta", "index": 0, "delta": {"type": "signature_delta", "signature": "sig-abc"}}),
        ),
        event(
            "content_block_stop",
            json!({"type": "content_block_stop", "index": 0}),
        ),
    ];
    let stop = match plan {
        Plan::Calls(calls) => {
            for (k, (name, input)) in calls.into_iter().enumerate() {
                let index = k + 1;
                out.push(event("content_block_start", json!({"type": "content_block_start", "index": index, "content_block": {"type": "tool_use", "id": format!("toolu_{index}"), "name": name, "input": {}}})));
                out.push(event("content_block_delta", json!({"type": "content_block_delta", "index": index, "delta": {"type": "input_json_delta", "partial_json": input.to_string()}})));
                out.push(event(
                    "content_block_stop",
                    json!({"type": "content_block_stop", "index": index}),
                ));
            }
            "tool_use"
        }
        Plan::Call { name, input } => {
            out.push(event("content_block_start", json!({"type": "content_block_start", "index": 1, "content_block": {"type": "tool_use", "id": "toolu_1", "name": name, "input": {}}})));
            let args = input.to_string();
            let (a, b) = args.split_at(args.len() / 2);
            for piece in [a, b] {
                out.push(event("content_block_delta", json!({"type": "content_block_delta", "index": 1, "delta": {"type": "input_json_delta", "partial_json": piece}})));
            }
            out.push(event(
                "content_block_stop",
                json!({"type": "content_block_stop", "index": 1}),
            ));
            "tool_use"
        }
        Plan::Answer(text) => {
            out.push(event("content_block_start", json!({"type": "content_block_start", "index": 1, "content_block": {"type": "text", "text": ""}})));
            for word in words(&text) {
                out.push(event("content_block_delta", json!({"type": "content_block_delta", "index": 1, "delta": {"type": "text_delta", "text": word}})));
            }
            out.push(event(
                "content_block_stop",
                json!({"type": "content_block_stop", "index": 1}),
            ));
            "end_turn"
        }
    };
    out.push(event("message_delta", json!({"type": "message_delta", "delta": {"stop_reason": stop}, "usage": {"output_tokens": 42}})));
    out.push(event("message_stop", json!({"type": "message_stop"})));
    out
}

async fn reply_json(socket: &mut tokio::net::TcpStream, value: Value) -> anyhow::Result<()> {
    let body = value.to_string();
    let response = format!(
        "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
        body.len()
    );
    socket.write_all(response.as_bytes()).await?;
    Ok(())
}
