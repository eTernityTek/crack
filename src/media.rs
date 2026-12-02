//! Image and video generation: the `generate_image` and `generate_video` tools. What
//! they make is saved under mage's data directory and shown in the transcript (videos
//! play there); images, and a video's first frame, are sent to the model so it can see
//! what it made.
//!
//! Backends, by where they're based: OpenAI, xAI, Google, fal and Replicate (USA);
//! Black Forest Labs (`intl`); MiniMax (`china`). `image_model = "<backend>/<model>"`
//! picks one; otherwise the first with a key set is used.

use base64::Engine as _;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::time::Duration;

/// A backend and the model it uses when none is named.
struct Backend {
    id: &'static str,
    default_model: &'static str,
    /// Key variables, after the provider config's own key (for those that are providers).
    env: &'static [&'static str],
}

const BACKENDS: &[Backend] = &[
    Backend {
        id: "openai",
        default_model: "gpt-image-1",
        env: &["OPENAI_API_KEY"],
    },
    Backend {
        id: "xai",
        default_model: "grok-2-image",
        env: &["XAI_API_KEY"],
    },
    Backend {
        id: "google",
        default_model: "imagen-4.0-generate-001",
        env: &["GEMINI_API_KEY", "GOOGLE_API_KEY"],
    },
    Backend {
        id: "fal",
        default_model: "fal-ai/flux/dev",
        env: &["FAL_KEY", "FAL_API_KEY"],
    },
    Backend {
        id: "replicate",
        default_model: "black-forest-labs/flux-schnell",
        env: &["REPLICATE_API_TOKEN"],
    },
    #[cfg(feature = "intl")]
    Backend {
        id: "bfl",
        default_model: "flux-pro-1.1",
        env: &["BFL_API_KEY"],
    },
    #[cfg(feature = "china")]
    Backend {
        id: "minimax",
        default_model: "image-01",
        env: &["MINIMAX_API_KEY"],
    },
];

pub fn spec() -> crate::providers::ToolSpec {
    crate::providers::ToolSpec {
        name: "generate_image".into(),
        description: "Generate an image from a description (a logo, an icon, an illustration, a mockup, a \
            texture). The picture is saved to a file (its path comes back), shown to the user, and shown to \
            you. Describe it fully: subject, style, colors, composition, any text in it. It costs money, so \
            the user approves each one. To use it in the project, copy it there."
            .into(),
        schema: json!({"type": "object", "properties": {
            "prompt": {"type": "string"},
            "size": {"type": "string", "description": "WIDTHxHEIGHT, e.g. 1024x1024 (the default), 1536x1024, 1024x1536."},
            "count": {"type": "integer", "description": "How many to make, 1 to 4 (default 1)."}
        }, "required": ["prompt"]}),
    }
}

/// The backend, model and key to use: `image_model`, or the first backend with a key.
fn choose(config: &crate::config::Config) -> anyhow::Result<(&'static Backend, String, String)> {
    choose_from(
        BACKENDS,
        config.image_model.as_deref(),
        config,
        "image_model",
    )
}

/// From `backends`: the one `chosen` names (`<backend>/<model>`, from the `setting`),
/// else the first with a key.
fn choose_from(
    backends: &'static [Backend],
    chosen: Option<&str>,
    config: &crate::config::Config,
    setting: &str,
) -> anyhow::Result<(&'static Backend, String, String)> {
    let key = |backend: &Backend| -> Option<String> {
        let provider = crate::providers::registry::provider_config(config, backend.id);
        provider
            .api_key
            .filter(|k| !k.trim().is_empty())
            .or_else(|| {
                provider
                    .api_key_env
                    .iter()
                    .find_map(|v| std::env::var(v).ok())
            })
            .or_else(|| backend.env.iter().find_map(|v| std::env::var(v).ok()))
            .map(|k| crate::secrets::resolve(&k))
            .filter(|k| !k.trim().is_empty())
    };
    if let Some(chosen) = chosen.filter(|m| !m.is_empty()) {
        let (id, model) = chosen.split_once('/').unwrap_or((chosen, ""));
        let backend = backends.iter().find(|b| b.id == id).ok_or_else(|| {
            anyhow::anyhow!(
                "{setting} {chosen:?}: no backend {id:?} in this build (there are: {})",
                backends.iter().map(|b| b.id).collect::<Vec<_>>().join(", ")
            )
        })?;
        let key = key(backend)
            .ok_or_else(|| anyhow::anyhow!("{setting} {chosen:?}: set a key for {id}"))?;
        let model = if model.is_empty() {
            backend.default_model
        } else {
            model
        };
        return Ok((backend, model.to_owned(), key));
    }
    backends
        .iter()
        .find_map(|b| key(b).map(|k| (b, b.default_model.to_owned(), k)))
        .ok_or_else(|| {
            anyhow::anyhow!(
                "no service has a key: set one of {} (or {setting} in the config)",
                backends
                    .iter()
                    .flat_map(|b| b.env.first())
                    .copied()
                    .collect::<Vec<_>>()
                    .join(", ")
            )
        })
}

/// Generates the images; returns their files and who made them.
pub async fn generate(
    config: &crate::config::Config,
    http: &reqwest::Client,
    prompt: &str,
    size: &str,
    count: u32,
    out_dir: &Path,
) -> anyhow::Result<(Vec<PathBuf>, String)> {
    let (backend, model, key) = choose(config)?;
    let base = |default: &str| {
        crate::providers::registry::provider_config(config, backend.id)
            .base_url
            .unwrap_or_else(|| default.to_owned())
            .trim_end_matches('/')
            .to_owned()
    };
    let images: Vec<Vec<u8>> = match backend.id {
        "openai" | "xai" => {
            let url = format!(
                "{}/images/generations",
                base(if backend.id == "openai" {
                    "https://api.openai.com/v1"
                } else {
                    "https://api.x.ai/v1"
                })
            );
            let mut body = json!({"model": model, "prompt": prompt, "n": count});
            if backend.id == "openai" {
                body["size"] = json!(size);
            }
            if backend.id == "xai" || model.starts_with("dall-e") {
                body["response_format"] = json!("b64_json");
            }
            let reply = post(http.post(url).bearer_auth(&key).json(&body)).await?;
            from_list(http, &reply["data"]).await?
        }
        "google" => {
            let url =
                format!("https://generativelanguage.googleapis.com/v1beta/models/{model}:predict");
            let (w, h) = dimensions(size);
            let aspect = match (w, h) {
                (w, h) if w > h => "16:9",
                (w, h) if w < h => "9:16",
                _ => "1:1",
            };
            let body = json!({"instances": [{"prompt": prompt}], "parameters": {"sampleCount": count, "aspectRatio": aspect}});
            let reply = post(http.post(url).header("x-goog-api-key", &key).json(&body)).await?;
            reply["predictions"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|p| p["bytesBase64Encoded"].as_str())
                .map(decode)
                .collect::<anyhow::Result<_>>()?
        }
        "fal" => {
            let (w, h) = dimensions(size);
            let body = json!({"prompt": prompt, "num_images": count, "image_size": {"width": w, "height": h}});
            let reply = post(
                http.post(format!("https://fal.run/{model}"))
                    .header("authorization", format!("Key {key}"))
                    .json(&body),
            )
            .await?;
            from_list(http, &reply["images"]).await?
        }
        "replicate" => {
            let (w, h) = dimensions(size);
            let body = json!({"input": {"prompt": prompt, "num_outputs": count, "aspect_ratio": ratio(w, h)}});
            let mut reply = post(
                http.post(format!(
                    "https://api.replicate.com/v1/models/{model}/predictions"
                ))
                .bearer_auth(&key)
                .header("prefer", "wait")
                .json(&body),
            )
            .await?;
            // `Prefer: wait` usually answers finished; otherwise poll.
            for _ in 0..60 {
                match reply["status"].as_str() {
                    Some("succeeded") => break,
                    Some("failed" | "canceled") => anyhow::bail!("Replicate: {}", reply["error"]),
                    _ => {}
                }
                tokio::time::sleep(Duration::from_secs(2)).await;
                let url = reply["urls"]["get"].as_str().unwrap_or_default().to_owned();
                reply = post(http.get(url).bearer_auth(&key)).await?;
            }
            let output = match &reply["output"] {
                Value::String(url) => vec![json!(url)],
                Value::Array(list) => list.clone(),
                _ => Vec::new(),
            };
            from_list(http, &Value::Array(output)).await?
        }
        #[cfg(feature = "intl")]
        "bfl" => {
            let (w, h) = dimensions(size);
            let mut images = Vec::new();
            for _ in 0..count {
                let started = post(
                    http.post(format!("https://api.bfl.ai/v1/{model}"))
                        .header("x-key", &key)
                        .json(&json!({"prompt": prompt, "width": w, "height": h})),
                )
                .await?;
                let poll = started["polling_url"]
                    .as_str()
                    .unwrap_or_default()
                    .to_owned();
                let mut url = None;
                for _ in 0..120 {
                    tokio::time::sleep(Duration::from_secs(1)).await;
                    let status = post(http.get(&poll).header("x-key", &key)).await?;
                    match status["status"].as_str() {
                        Some("Ready") => {
                            url = status["result"]["sample"].as_str().map(str::to_owned);
                            break;
                        }
                        Some("Error" | "Failed" | "Content Moderated" | "Request Moderated") => {
                            anyhow::bail!("Black Forest Labs: {}", status["status"])
                        }
                        _ => {}
                    }
                }
                let url = url.ok_or_else(|| anyhow::anyhow!("Black Forest Labs took too long"))?;
                images.push(download(http, &url).await?);
            }
            images
        }
        #[cfg(feature = "china")]
        "minimax" => {
            let (w, h) = dimensions(size);
            let body = json!({"model": model, "prompt": prompt, "n": count, "aspect_ratio": ratio(w, h), "response_format": "base64"});
            let reply = post(
                http.post(format!(
                    "{}/image_generation",
                    base("https://api.minimax.io/v1")
                ))
                .bearer_auth(&key)
                .json(&body),
            )
            .await?;
            reply["data"]["image_base64"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .map(decode)
                .collect::<anyhow::Result<_>>()?
        }
        other => anyhow::bail!("no image backend {other}"),
    };
    if images.is_empty() {
        anyhow::bail!("{} returned no image", backend.id);
    }
    std::fs::create_dir_all(out_dir)?;
    let stamp = chrono::Local::now().format("%Y%m%d-%H%M%S");
    let mut files = Vec::new();
    for (i, bytes) in images.iter().enumerate() {
        let extension = match image::guess_format(bytes) {
            Ok(image::ImageFormat::Jpeg) => "jpg",
            Ok(image::ImageFormat::WebP) => "webp",
            _ => "png",
        };
        let path = out_dir.join(format!("image-{stamp}-{}.{extension}", i + 1));
        std::fs::write(&path, bytes)?;
        files.push(path);
    }
    Ok((files, format!("{}/{model}", backend.id)))
}

/// Sends the request; the reply's JSON, or the service's error.
async fn post(request: reqwest::RequestBuilder) -> anyhow::Result<Value> {
    let response = request.timeout(Duration::from_secs(300)).send().await?;
    let status = response.status();
    let text = response.text().await?;
    if !status.is_success() {
        let message = serde_json::from_str::<Value>(&text)
            .ok()
            .and_then(|v| {
                v["error"]["message"]
                    .as_str()
                    .or(v["error"].as_str())
                    .or(v["detail"].as_str())
                    .map(str::to_owned)
            })
            .unwrap_or_else(|| text.chars().take(300).collect());
        anyhow::bail!("HTTP {}: {message}", status.as_u16());
    }
    Ok(serde_json::from_str(&text)?)
}

/// Images given as base64 (`b64_json`) or by URL, in a list.
async fn from_list(http: &reqwest::Client, list: &Value) -> anyhow::Result<Vec<Vec<u8>>> {
    let mut images = Vec::new();
    for item in list.as_array().into_iter().flatten() {
        if let Some(data) = item["b64_json"].as_str() {
            images.push(decode(data)?);
        } else if let Some(url) = item["url"].as_str().or(item.as_str()) {
            images.push(download(http, url).await?);
        }
    }
    Ok(images)
}

fn decode(data: &str) -> anyhow::Result<Vec<u8>> {
    let data = data.split_once("base64,").map_or(data, |(_, d)| d);
    Ok(base64::engine::general_purpose::STANDARD.decode(data.trim())?)
}

async fn download(http: &reqwest::Client, url: &str) -> anyhow::Result<Vec<u8>> {
    if let Some(data) = url.strip_prefix("data:") {
        return decode(data);
    }
    let response = http
        .get(url)
        .timeout(Duration::from_secs(120))
        .send()
        .await?
        .error_for_status()?;
    Ok(response.bytes().await?.to_vec())
}

/// `1536x1024` as numbers (1024×1024 when it doesn't read).
fn dimensions(size: &str) -> (u32, u32) {
    size.split_once(['x', 'X', '×'])
        .and_then(|(w, h)| Some((w.trim().parse().ok()?, h.trim().parse().ok()?)))
        .filter(|(w, h): &(u32, u32)| (64..=4096).contains(w) && (64..=4096).contains(h))
        .unwrap_or((1024, 1024))
}

/// The nearest common aspect ratio.
fn ratio(w: u32, h: u32) -> &'static str {
    let r = w as f32 / h as f32;
    [
        ("1:1", 1.0),
        ("16:9", 16. / 9.),
        ("9:16", 9. / 16.),
        ("4:3", 4. / 3.),
        ("3:4", 3. / 4.),
        ("3:2", 1.5),
        ("2:3", 2. / 3.),
    ]
    .into_iter()
    .min_by(|a, b| (a.1 - r).abs().total_cmp(&(b.1 - r).abs()))
    .map(|(name, _)| name)
    .unwrap_or("1:1")
}

// --- Video ---

const VIDEO_BACKENDS: &[Backend] = &[
    Backend {
        id: "openai",
        default_model: "sora-2",
        env: &["OPENAI_API_KEY"],
    },
    Backend {
        id: "google",
        default_model: "veo-3.0-generate-001",
        env: &["GEMINI_API_KEY", "GOOGLE_API_KEY"],
    },
    Backend {
        id: "fal",
        default_model: "fal-ai/veo3/fast",
        env: &["FAL_KEY", "FAL_API_KEY"],
    },
    Backend {
        id: "replicate",
        default_model: "google/veo-3-fast",
        env: &["REPLICATE_API_TOKEN"],
    },
    Backend {
        id: "luma",
        default_model: "ray-2",
        env: &["LUMAAI_API_KEY", "LUMA_API_KEY"],
    },
    Backend {
        id: "runway",
        default_model: "veo3",
        env: &["RUNWAYML_API_SECRET", "RUNWAY_API_KEY"],
    },
    #[cfg(feature = "china")]
    Backend {
        id: "minimax",
        default_model: "MiniMax-Hailuo-02",
        env: &["MINIMAX_API_KEY"],
    },
    #[cfg(feature = "china")]
    Backend {
        id: "wan",
        default_model: "wan2.2-t2v-plus",
        env: &["DASHSCOPE_API_KEY"],
    },
];

pub fn video_spec() -> crate::providers::ToolSpec {
    crate::providers::ToolSpec {
        name: "generate_video".into(),
        description: "Generate a short video clip from a description. It takes a minute or more; the clip is \
            saved to a file (its path comes back) and plays in the chat, and you see its first frame. Describe \
            the scene, the motion, the camera and the style. It costs money (more than an image), so the user \
            approves each one."
            .into(),
        schema: json!({"type": "object", "properties": {
            "prompt": {"type": "string"},
            "seconds": {"type": "integer", "description": "Length, about 4 to 10 (default 5; services round to what they offer)."},
            "size": {"type": "string", "description": "WIDTHxHEIGHT: 1280x720 (default, landscape) or 720x1280 (portrait)."}
        }, "required": ["prompt"]}),
    }
}

/// Generates a clip; returns its file and who made it.
pub async fn generate_video(
    config: &crate::config::Config,
    http: &reqwest::Client,
    prompt: &str,
    seconds: u32,
    size: &str,
    out_dir: &Path,
) -> anyhow::Result<(PathBuf, String)> {
    let (backend, model, key) = choose_from(
        VIDEO_BACKENDS,
        config.video_model.as_deref(),
        config,
        "video_model",
    )?;
    let (w, h) = dimensions(size);
    let landscape = w >= h;
    let aspect = if landscape { "16:9" } else { "9:16" };
    let base = |default: &str| {
        crate::providers::registry::provider_config(config, backend.id)
            .base_url
            .unwrap_or_else(|| default.to_owned())
            .trim_end_matches('/')
            .to_owned()
    };
    let url: String = match backend.id {
        "openai" => {
            let base = base("https://api.openai.com/v1");
            let sizes = if landscape { "1280x720" } else { "720x1280" };
            let seconds = [4u32, 8, 12]
                .into_iter()
                .min_by_key(|s| s.abs_diff(seconds))
                .unwrap_or(4);
            let form = reqwest::multipart::Form::new()
                .text("model", model.clone())
                .text("prompt", prompt.to_owned())
                .text("seconds", seconds.to_string())
                .text("size", sizes);
            let job = post(
                http.post(format!("{base}/videos"))
                    .bearer_auth(&key)
                    .multipart(form),
            )
            .await?;
            let id = job["id"].as_str().unwrap_or_default().to_owned();
            poll(
                || async { post(http.get(format!("{base}/videos/{id}")).bearer_auth(&key)).await },
                |v| match v["status"].as_str() {
                    Some("completed") => Ok(Some(String::new())),
                    Some("failed") => Err(anyhow::anyhow!(
                        "Sora: {}",
                        v["error"]["message"].as_str().unwrap_or("it failed")
                    )),
                    _ => Ok(None),
                },
            )
            .await?;
            // The finished clip comes from its own endpoint, with the key.
            let bytes = http
                .get(format!("{base}/videos/{id}/content"))
                .bearer_auth(&key)
                .timeout(Duration::from_secs(300))
                .send()
                .await?
                .error_for_status()?
                .bytes()
                .await?;
            return save_video(&bytes, out_dir, &format!("{}/{model}", backend.id));
        }
        "google" => {
            let root = "https://generativelanguage.googleapis.com/v1beta";
            let body =
                json!({"instances": [{"prompt": prompt}], "parameters": {"aspectRatio": aspect}});
            let job = post(
                http.post(format!("{root}/models/{model}:predictLongRunning"))
                    .header("x-goog-api-key", &key)
                    .json(&body),
            )
            .await?;
            let name = job["name"].as_str().unwrap_or_default().to_owned();
            let uri = poll(
                || async {
                    post(
                        http.get(format!("{root}/{name}"))
                            .header("x-goog-api-key", &key),
                    )
                    .await
                },
                |v| {
                    if v["done"] != true {
                        return Ok(None);
                    }
                    if let Some(error) = v["error"]["message"].as_str() {
                        anyhow::bail!("Veo: {error}");
                    }
                    v["response"]["generateVideoResponse"]["generatedSamples"][0]["video"]["uri"]
                        .as_str()
                        .map(|u| Some(u.to_owned()))
                        .ok_or_else(|| anyhow::anyhow!("Veo returned no video"))
                },
            )
            .await?;
            let bytes = http
                .get(uri)
                .header("x-goog-api-key", &key)
                .timeout(Duration::from_secs(300))
                .send()
                .await?
                .error_for_status()?
                .bytes()
                .await?;
            return save_video(&bytes, out_dir, &format!("{}/{model}", backend.id));
        }
        "fal" => {
            let auth = format!("Key {key}");
            let body = json!({"prompt": prompt, "aspect_ratio": aspect, "duration": format!("{seconds}s")});
            let job = post(
                http.post(format!("https://queue.fal.run/{model}"))
                    .header("authorization", &auth)
                    .json(&body),
            )
            .await?;
            let status = job["status_url"].as_str().unwrap_or_default().to_owned();
            let result = job["response_url"].as_str().unwrap_or_default().to_owned();
            poll(
                || async { post(http.get(&status).header("authorization", &auth)).await },
                |v| match v["status"].as_str() {
                    Some("COMPLETED") => Ok(Some(String::new())),
                    Some("FAILED" | "ERROR") => Err(anyhow::anyhow!("fal: {v}")),
                    _ => Ok(None),
                },
            )
            .await?;
            let done = post(http.get(&result).header("authorization", &auth)).await?;
            done["video"]["url"].as_str().unwrap_or_default().to_owned()
        }
        "replicate" => {
            let body =
                json!({"input": {"prompt": prompt, "aspect_ratio": aspect, "duration": seconds}});
            let job = post(
                http.post(format!(
                    "https://api.replicate.com/v1/models/{model}/predictions"
                ))
                .bearer_auth(&key)
                .json(&body),
            )
            .await?;
            let get = job["urls"]["get"].as_str().unwrap_or_default().to_owned();
            poll(
                || async { post(http.get(&get).bearer_auth(&key)).await },
                |v| match v["status"].as_str() {
                    Some("succeeded") => Ok(match &v["output"] {
                        Value::String(u) => Some(u.clone()),
                        Value::Array(a) => a.first().and_then(Value::as_str).map(str::to_owned),
                        _ => None,
                    }),
                    Some("failed" | "canceled") => {
                        Err(anyhow::anyhow!("Replicate: {}", v["error"]))
                    }
                    _ => Ok(None),
                },
            )
            .await?
        }
        "luma" => {
            let root = "https://api.lumalabs.ai/dream-machine/v1/generations";
            let duration = if seconds > 7 { "9s" } else { "5s" };
            let body = json!({"prompt": prompt, "model": model, "aspect_ratio": aspect, "duration": duration});
            let job = post(http.post(root).bearer_auth(&key).json(&body)).await?;
            let id = job["id"].as_str().unwrap_or_default().to_owned();
            poll(
                || async { post(http.get(format!("{root}/{id}")).bearer_auth(&key)).await },
                |v| match v["state"].as_str() {
                    Some("completed") => Ok(v["assets"]["video"].as_str().map(str::to_owned)),
                    Some("failed") => Err(anyhow::anyhow!("Luma: {}", v["failure_reason"])),
                    _ => Ok(None),
                },
            )
            .await?
        }
        "runway" => {
            let root = "https://api.dev.runwayml.com/v1";
            let ratio = if landscape { "1280:720" } else { "720:1280" };
            let body = json!({"model": model, "promptText": prompt, "ratio": ratio, "duration": seconds.clamp(4, 10)});
            let job = post(
                http.post(format!("{root}/text_to_video"))
                    .bearer_auth(&key)
                    .header("x-runway-version", "2024-11-06")
                    .json(&body),
            )
            .await?;
            let id = job["id"].as_str().unwrap_or_default().to_owned();
            poll(
                || async {
                    post(
                        http.get(format!("{root}/tasks/{id}"))
                            .bearer_auth(&key)
                            .header("x-runway-version", "2024-11-06"),
                    )
                    .await
                },
                |v| match v["status"].as_str() {
                    Some("SUCCEEDED") => Ok(v["output"][0].as_str().map(str::to_owned)),
                    Some("FAILED" | "CANCELLED") => {
                        Err(anyhow::anyhow!("Runway: {}", v["failure"]))
                    }
                    _ => Ok(None),
                },
            )
            .await?
        }
        #[cfg(feature = "china")]
        "minimax" => {
            let root = base("https://api.minimax.io/v1");
            let body = json!({"model": model, "prompt": prompt, "duration": if seconds > 7 { 10 } else { 6 }});
            let job = post(
                http.post(format!("{root}/video_generation"))
                    .bearer_auth(&key)
                    .json(&body),
            )
            .await?;
            let task = job["task_id"].as_str().unwrap_or_default().to_owned();
            let file = poll(
                || async {
                    post(
                        http.get(format!("{root}/query/video_generation?task_id={task}"))
                            .bearer_auth(&key),
                    )
                    .await
                },
                |v| match v["status"].as_str() {
                    Some("Success") => Ok(v["file_id"].as_str().map(str::to_owned)),
                    Some("Fail") => {
                        Err(anyhow::anyhow!("MiniMax: {}", v["base_resp"]["status_msg"]))
                    }
                    _ => Ok(None),
                },
            )
            .await?;
            let info = post(
                http.get(format!("{root}/files/retrieve?file_id={file}"))
                    .bearer_auth(&key),
            )
            .await?;
            info["file"]["download_url"]
                .as_str()
                .unwrap_or_default()
                .to_owned()
        }
        #[cfg(feature = "china")]
        "wan" => {
            let root = base("https://dashscope-intl.aliyuncs.com/api/v1");
            let size = if landscape { "1920*1080" } else { "1080*1920" };
            let body =
                json!({"model": model, "input": {"prompt": prompt}, "parameters": {"size": size}});
            let job = post(
                http.post(format!(
                    "{root}/services/aigc/video-generation/video-synthesis"
                ))
                .bearer_auth(&key)
                .header("x-dashscope-async", "enable")
                .json(&body),
            )
            .await?;
            let task = job["output"]["task_id"]
                .as_str()
                .unwrap_or_default()
                .to_owned();
            poll(
                || async { post(http.get(format!("{root}/tasks/{task}")).bearer_auth(&key)).await },
                |v| match v["output"]["task_status"].as_str() {
                    Some("SUCCEEDED") => Ok(v["output"]["video_url"].as_str().map(str::to_owned)),
                    Some("FAILED" | "CANCELED") => {
                        Err(anyhow::anyhow!("Wan: {}", v["output"]["message"]))
                    }
                    _ => Ok(None),
                },
            )
            .await?
        }
        other => anyhow::bail!("no video backend {other}"),
    };
    if url.is_empty() {
        anyhow::bail!("{} returned no video", backend.id);
    }
    let bytes = download(http, &url).await?;
    save_video(&bytes, out_dir, &format!("{}/{model}", backend.id))
}

/// Polls `check` every five seconds, for up to fifteen minutes, until `done` says it
/// finished (with its value) or failed.
async fn poll<F, Fut>(
    check: F,
    done: impl Fn(&Value) -> anyhow::Result<Option<String>>,
) -> anyhow::Result<String>
where
    F: Fn() -> Fut,
    Fut: std::future::Future<Output = anyhow::Result<Value>>,
{
    for _ in 0..180 {
        let status = check().await?;
        if let Some(value) = done(&status)? {
            return Ok(value);
        }
        tokio::time::sleep(Duration::from_secs(5)).await;
    }
    anyhow::bail!("the video took longer than fifteen minutes")
}

fn save_video(bytes: &[u8], out_dir: &Path, by: &str) -> anyhow::Result<(PathBuf, String)> {
    if bytes.len() < 1000 {
        anyhow::bail!("the service returned {} bytes, not a video", bytes.len());
    }
    std::fs::create_dir_all(out_dir)?;
    let stamp = chrono::Local::now().format("%Y%m%d-%H%M%S");
    // MP4 and QuickTime files have `ftyp` four bytes in; WebM starts 1A 45 DF A3.
    let extension = if bytes.starts_with(&[0x1A, 0x45, 0xDF, 0xA3]) {
        "webm"
    } else {
        "mp4"
    };
    let path = out_dir.join(format!("video-{stamp}.{extension}"));
    std::fs::write(&path, bytes)?;
    Ok((path, by.to_owned()))
}

/// The first frame of a video as PNG bytes (needs ffmpeg).
pub fn first_frame(path: &Path) -> Option<Vec<u8>> {
    let output = std::process::Command::new("ffmpeg")
        .args(["-v", "error", "-i"])
        .arg(path)
        .args(["-frames:v", "1", "-f", "image2", "-c:v", "png", "-"])
        .stdin(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .output()
        .ok()?;
    (output.status.success() && !output.stdout.is_empty()).then_some(output.stdout)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sizes_and_ratios_read_as_written() {
        assert_eq!(dimensions("1536x1024"), (1536, 1024));
        assert_eq!(dimensions("800 × 600"), (800, 600));
        assert_eq!(dimensions("huge"), (1024, 1024));
        assert_eq!(dimensions("99999x1"), (1024, 1024));
        assert_eq!(ratio(1920, 1080), "16:9");
        assert_eq!(ratio(1024, 1536), "2:3");
        assert_eq!(ratio(1000, 1000), "1:1");
    }

    #[test]
    fn image_model_names_a_backend_with_a_key() {
        let mut config = crate::config::Config {
            image_model: Some("nope/x".into()),
            ..Default::default()
        };
        let error = choose(&config).err().unwrap().to_string();
        assert!(
            error.contains("no backend \"nope\"") && error.contains("openai"),
            "{error}"
        );
        config.image_model = Some("fal/fal-ai/flux/schnell".into());
        config.provider.insert(
            "fal".into(),
            crate::config::ProviderConfig {
                api_key: Some("k".into()),
                ..Default::default()
            },
        );
        let (backend, model, key) = choose(&config).unwrap();
        assert_eq!(
            (backend.id, model.as_str(), key.as_str()),
            ("fal", "fal-ai/flux/schnell", "k")
        );
    }
}
