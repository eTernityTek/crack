//! The web UI: mage in a browser, served by mage itself. Off until it's started with
//! `mage serve` or turned on in Settings.
//!
//! Each turn runs as `mage run --format json --permission-prompt stdio` in the
//! project, so it works exactly like a headless run: sessions are the same ones the
//! window lists, and approvals and questions go to the browser. The page is opened
//! with a link that carries a random token; the token becomes a cookie, and every API
//! call needs it. The server listens on this machine only, unless it has a TLS
//! certificate to serve HTTPS with.

use axum::extract::{Path as UrlPath, Query, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::sse::{Event, Sse};
use axum::response::{Html, IntoResponse, Redirect, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt};

const PAGE: &str = include_str!("web.html");

pub struct Options {
    pub project: PathBuf,
    pub addr: SocketAddr,
    /// A model for new turns (`provider/model`), else the project's default.
    pub model: Option<String>,
    /// PEM certificate and key, for HTTPS.
    pub tls: Option<(PathBuf, PathBuf)>,
}

/// A running server: its link, and a handle that stops it.
pub struct Server {
    pub url: String,
    handle: axum_server::Handle<SocketAddr>,
}

impl Server {
    pub fn stop(&self) {
        self.handle.shutdown();
    }
}

struct Shared {
    project: PathBuf,
    token: String,
    model: Option<String>,
    /// Served over HTTPS: the cookie is `Secure`.
    https: bool,
    turns: Mutex<HashMap<String, Arc<Turn>>>,
}

/// Carries each new line of a turn, with its number.
type Lines = tokio::sync::broadcast::Sender<(usize, String)>;

/// A turn running as a child process.
struct Turn {
    /// Every line it has written, and the channel that carries new ones.
    lines: Mutex<(Vec<String>, Lines)>,
    stdin: tokio::sync::Mutex<Option<tokio::process::ChildStdin>>,
    /// For stopping it with SIGINT and signalling its process group; read only on
    /// Unix, elsewhere stopping closes its stdin instead.
    #[cfg_attr(not(unix), allow(dead_code))]
    pid: Option<u32>,
}

/// Starts the server; returns once it's listening.
pub async fn start(options: Options) -> anyhow::Result<Server> {
    let loopback = options.addr.ip().is_loopback();
    if !loopback && options.tls.is_none() {
        anyhow::bail!(
            "the web UI listens beyond this machine only over HTTPS: give it a certificate \
             (--tls-cert and --tls-key), or reach it through an SSH tunnel"
        );
    }
    let token = uuid::Uuid::new_v4().simple().to_string();
    let shared = Arc::new(Shared {
        project: options.project,
        token: token.clone(),
        model: options.model,
        https: options.tls.is_some(),
        turns: Mutex::default(),
    });
    let app = Router::new()
        .route("/", get(page))
        .route("/api/state", get(state))
        .route("/api/sessions/{id}", get(session))
        .route("/api/generated/{session}/{name}", get(generated))
        .route("/api/turns", post(start_turn))
        .route("/api/turns/{id}/events", get(events))
        .route("/api/turns/{id}/reply", post(reply))
        .route("/api/turns/{id}/stop", post(stop))
        .with_state(shared);
    let handle = axum_server::Handle::new();
    let server_handle = handle.clone();
    let addr = options.addr;
    let tls = match &options.tls {
        Some((cert, key)) => {
            Some(axum_server::tls_rustls::RustlsConfig::from_pem_file(cert, key).await?)
        }
        None => None,
    };
    let https = tls.is_some();
    tokio::spawn(async move {
        let service = app.into_make_service();
        let served = match tls {
            Some(tls) => {
                axum_server::bind_rustls(addr, tls)
                    .handle(server_handle)
                    .serve(service)
                    .await
            }
            None => {
                axum_server::bind(addr)
                    .handle(server_handle)
                    .serve(service)
                    .await
            }
        };
        if let Err(error) = served {
            tracing::warn!(%error, "the web UI stopped");
        }
    });
    let bound = handle
        .listening()
        .await
        .ok_or_else(|| anyhow::anyhow!("couldn't listen on {addr}"))?;
    let host = if bound.ip().is_unspecified() {
        "localhost".to_owned()
    } else {
        bound.ip().to_string()
    };
    let scheme = if https { "https" } else { "http" };
    Ok(Server {
        url: format!("{scheme}://{host}:{}/?token={token}", bound.port()),
        handle,
    })
}

/// Whether the request carries the token (the cookie, or `Authorization: Bearer`).
fn authorized(headers: &HeaderMap, shared: &Shared) -> bool {
    let bearer = headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "));
    let cookie = headers
        .get_all(header::COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(';'))
        .find_map(|c| c.trim().strip_prefix("mage_token="));
    [bearer, cookie]
        .into_iter()
        .flatten()
        .any(|t| same(t.as_bytes(), shared.token.as_bytes()))
}

/// Compares in constant time, so the token can't be guessed byte by byte.
fn same(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0u8, |d, (x, y)| d | (x ^ y)) == 0
}

fn refuse() -> Response {
    (
        StatusCode::UNAUTHORIZED,
        "Open the link mage printed (it carries the token).",
    )
        .into_response()
}

#[derive(Deserialize)]
struct TokenQuery {
    token: Option<String>,
}

async fn page(
    State(shared): State<Arc<Shared>>,
    Query(query): Query<TokenQuery>,
    headers: HeaderMap,
) -> Response {
    if let Some(token) = query.token {
        if !same(token.as_bytes(), shared.token.as_bytes()) {
            return refuse();
        }
        // The token moves into a cookie, and out of the address bar and history.
        let secure = if shared.https { "; Secure" } else { "" };
        let cookie = format!("mage_token={token}; HttpOnly; SameSite=Strict; Path=/{secure}");
        return ([(header::SET_COOKIE, cookie)], Redirect::to("/")).into_response();
    }
    if !authorized(&headers, &shared) {
        return refuse();
    }
    Html(PAGE).into_response()
}

async fn state(State(shared): State<Arc<Shared>>, headers: HeaderMap) -> Response {
    if !authorized(&headers, &shared) {
        return refuse();
    }
    let project = shared.project.clone();
    let sessions = tokio::task::spawn_blocking(move || crate::session::Session::list(&project))
        .await
        .unwrap_or_default();
    let running: Vec<String> = shared
        .turns
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .keys()
        .cloned()
        .collect();
    Json(json!({
        "project": shared.project.display().to_string(),
        "model": shared.model,
        "running": running,
        "sessions": sessions.iter().take(100).map(|s| json!({"id": s.id, "title": s.title, "updated": s.updated})).collect::<Vec<_>>(),
    }))
    .into_response()
}

async fn session(
    State(shared): State<Arc<Shared>>,
    UrlPath(id): UrlPath<String>,
    headers: HeaderMap,
) -> Response {
    if !authorized(&headers, &shared) {
        return refuse();
    }
    let loaded = tokio::task::spawn_blocking(move || crate::session::Session::load(&id)).await;
    match loaded {
        Ok(Ok(session)) => {
            Json(json!({"id": session.id, "title": session.title, "entries": session.entries}))
                .into_response()
        }
        _ => (StatusCode::NOT_FOUND, "no such session").into_response(),
    }
}

/// A generated image, from mage's own folder of them (nothing else is served).
async fn generated(
    State(shared): State<Arc<Shared>>,
    UrlPath((session, name)): UrlPath<(String, String)>,
    headers: HeaderMap,
) -> Response {
    if !authorized(&headers, &shared) {
        return refuse();
    }
    let plain = |s: &str| {
        !s.is_empty()
            && s.chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
            && !s.starts_with('.')
    };
    if !plain(&session) || !plain(&name) {
        return StatusCode::NOT_FOUND.into_response();
    }
    let path = crate::config::data_dir()
        .join("generated")
        .join(&session)
        .join(&name);
    let media = match path.extension().and_then(|e| e.to_str()) {
        Some("png") => "image/png",
        Some("jpg") => "image/jpeg",
        Some("webp") => "image/webp",
        Some("mp4") => "video/mp4",
        Some("webm") => "video/webm",
        _ => return StatusCode::NOT_FOUND.into_response(),
    };
    match tokio::fs::read(&path).await {
        Ok(bytes) => ([(header::CONTENT_TYPE, media)], bytes).into_response(),
        Err(_) => StatusCode::NOT_FOUND.into_response(),
    }
}

#[derive(Deserialize)]
struct NewTurn {
    prompt: String,
    session: Option<String>,
}

async fn start_turn(
    State(shared): State<Arc<Shared>>,
    headers: HeaderMap,
    Json(body): Json<NewTurn>,
) -> Response {
    if !authorized(&headers, &shared) {
        return refuse();
    }
    if body.prompt.trim().is_empty() {
        return (StatusCode::BAD_REQUEST, "empty prompt").into_response();
    }
    let exe = std::env::current_exe().unwrap_or_else(|_| PathBuf::from("mage"));
    let mut command = tokio::process::Command::new(exe);
    command.arg("-C").arg(&shared.project).args([
        "run",
        "--format",
        "json",
        "--permission-prompt",
        "stdio",
    ]);
    if let Some(id) = body.session.as_deref().filter(|s| !s.is_empty()) {
        command.args(["-s", id]);
    }
    if let Some(model) = &shared.model {
        command.args(["-m", model]);
    }
    command
        .arg(body.prompt.trim())
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .kill_on_drop(true);
    // Its own process group: a turn cleans up its group when it ends, and the server
    // mustn't be in it.
    #[cfg(unix)]
    command.process_group(0);
    let mut child = match command.spawn() {
        Ok(child) => child,
        Err(error) => {
            return (StatusCode::INTERNAL_SERVER_ERROR, error.to_string()).into_response();
        }
    };
    let id = uuid::Uuid::new_v4().simple().to_string()[..12].to_owned();
    let (tx, _) = tokio::sync::broadcast::channel(1024);
    let turn = Arc::new(Turn {
        lines: Mutex::new((Vec::new(), tx)),
        stdin: tokio::sync::Mutex::new(child.stdin.take()),
        pid: child.id(),
    });
    shared
        .turns
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(id.clone(), turn.clone());
    let stdout = child.stdout.take();
    let (shared_for_task, turn_id) = (shared.clone(), id.clone());
    tokio::spawn(async move {
        let push = |line: String| {
            let mut lines = turn.lines.lock().unwrap_or_else(|e| e.into_inner());
            let seq = lines.0.len();
            lines.0.push(line.clone());
            let _ = lines.1.send((seq, line));
        };
        if let Some(stdout) = stdout {
            let mut reader = tokio::io::BufReader::new(stdout).lines();
            while let Ok(Some(line)) = reader.next_line().await {
                push(line);
            }
        }
        let status = child.wait().await.ok().and_then(|s| s.code());
        push(json!({"type": "exit", "code": status}).to_string());
        // Kept a while for a page that reconnects, then dropped.
        tokio::time::sleep(std::time::Duration::from_secs(60)).await;
        shared_for_task
            .turns
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&turn_id);
    });
    Json(json!({"turn": id})).into_response()
}

fn turn(shared: &Shared, id: &str) -> Option<Arc<Turn>> {
    shared
        .turns
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(id)
        .cloned()
}

/// The turn's lines as server-sent events: everything so far, then each new one.
async fn events(
    State(shared): State<Arc<Shared>>,
    UrlPath(id): UrlPath<String>,
    headers: HeaderMap,
) -> Response {
    if !authorized(&headers, &shared) {
        return refuse();
    }
    let Some(turn) = turn(&shared, &id) else {
        return (StatusCode::NOT_FOUND, "no such turn").into_response();
    };
    // Taking the backlog and subscribing under one lock: nothing is missed or doubled.
    let (backlog, live) = {
        let lines = turn.lines.lock().unwrap_or_else(|e| e.into_inner());
        (lines.0.clone(), lines.1.subscribe())
    };
    let ended = backlog.last().is_some_and(|l| is_exit(l));
    let backlog = futures::stream::iter(
        backlog
            .into_iter()
            .enumerate()
            .map(|(seq, line)| Ok::<_, std::convert::Infallible>(event(seq, line))),
    );
    let live = futures::stream::unfold((live, ended), |(mut live, ended)| async move {
        if ended {
            return None;
        }
        let (seq, line) = loop {
            match live.recv().await {
                Ok(item) => break item,
                Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                Err(_) => return None,
            }
        };
        let ended = is_exit(&line);
        Some((Ok(event(seq, line)), (live, ended)))
    });
    Sse::new(futures::StreamExt::chain(backlog, live))
        .keep_alive(axum::response::sse::KeepAlive::default())
        .into_response()
}

fn event(seq: usize, line: String) -> Event {
    Event::default().id(seq.to_string()).data(line)
}

fn is_exit(line: &str) -> bool {
    serde_json::from_str::<Value>(line).is_ok_and(|v| v["type"] == "exit")
}

async fn reply(
    State(shared): State<Arc<Shared>>,
    UrlPath(id): UrlPath<String>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Response {
    if !authorized(&headers, &shared) {
        return refuse();
    }
    let Some(turn) = turn(&shared, &id) else {
        return (StatusCode::NOT_FOUND, "no such turn").into_response();
    };
    let mut line = json!({"type": "permission_response"});
    for key in ["id", "decision", "answer", "message"] {
        if let Some(value) = body.get(key) {
            line[key] = value.clone();
        }
    }
    let mut stdin = turn.stdin.lock().await;
    let Some(pipe) = stdin.as_mut() else {
        return (StatusCode::GONE, "the turn has ended").into_response();
    };
    match pipe.write_all(format!("{line}\n").as_bytes()).await {
        Ok(()) => StatusCode::NO_CONTENT.into_response(),
        Err(error) => (StatusCode::GONE, error.to_string()).into_response(),
    }
}

/// Interrupts the turn the way ctrl-c would, so it saves what it has.
async fn stop(
    State(shared): State<Arc<Shared>>,
    UrlPath(id): UrlPath<String>,
    headers: HeaderMap,
) -> Response {
    if !authorized(&headers, &shared) {
        return refuse();
    }
    let Some(turn) = turn(&shared, &id) else {
        return (StatusCode::NOT_FOUND, "no such turn").into_response();
    };
    #[cfg(unix)]
    if let Some(pid) = turn.pid {
        // SAFETY: signalling a child process this server started.
        unsafe { libc::kill(pid as libc::pid_t, libc::SIGINT) };
    }
    #[cfg(not(unix))]
    {
        turn.stdin.lock().await.take();
    }
    StatusCode::NO_CONTENT.into_response()
}
