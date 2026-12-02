//! The `browser` tool: a real browser (Chrome, Chromium, Brave or Edge, headless)
//! driven over the DevTools protocol. The model opens a page, reads it as a list of
//! labelled elements, clicks, types and selects by label, takes screenshots, and reads
//! the console and network log.
//!
//! One browser serves the whole run, started on first use with a profile of its own
//! (in mage's data folder), or one the user already started with remote debugging
//! (`browser_attach = "http://127.0.0.1:9222"`). Opening a page goes through the same
//! permission rules as `webfetch`.

use futures::{SinkExt, StreamExt};
use serde_json::{Value, json};
use std::collections::{HashMap, VecDeque};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::{Mutex, oneshot};
use tokio_tungstenite::tungstenite::Message as WsMessage;

/// How long one DevTools command may take.
const COMMAND_TIMEOUT: Duration = Duration::from_secs(30);
/// Console and network entries kept until read.
const LOG_LIMIT: usize = 200;

type Pending = Arc<std::sync::Mutex<HashMap<u64, oneshot::Sender<Result<Value, String>>>>>;

/// A DevTools connection, with the page it controls.
struct Cdp {
    send: tokio::sync::mpsc::UnboundedSender<String>,
    pending: Pending,
    next: std::sync::atomic::AtomicU64,
    session: String,
    console: Arc<std::sync::Mutex<VecDeque<String>>>,
    network: Arc<std::sync::Mutex<VecDeque<String>>>,
    /// The browser mage started (killed when it's closed or mage exits).
    child: Option<tokio::process::Child>,
}

impl Cdp {
    async fn call(&self, method: &str, params: Value) -> anyhow::Result<Value> {
        self.call_in(Some(&self.session.clone()), method, params)
            .await
    }

    async fn call_in(
        &self,
        session: Option<&str>,
        method: &str,
        params: Value,
    ) -> anyhow::Result<Value> {
        let id = self.next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let mut message = json!({"id": id, "method": method, "params": params});
        if let Some(session) = session.filter(|s| !s.is_empty()) {
            message["sessionId"] = json!(session);
        }
        let (tx, rx) = oneshot::channel();
        self.pending
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(id, tx);
        self.send
            .send(message.to_string())
            .map_err(|_| anyhow::anyhow!("the browser connection closed"))?;
        match tokio::time::timeout(COMMAND_TIMEOUT, rx).await {
            Ok(Ok(Ok(result))) => Ok(result),
            Ok(Ok(Err(error))) => anyhow::bail!("{method}: {error}"),
            Ok(Err(_)) => anyhow::bail!("the browser closed"),
            Err(_) => anyhow::bail!("{method} took longer than {}s", COMMAND_TIMEOUT.as_secs()),
        }
    }

    /// Runs JavaScript in the page and returns its value.
    async fn eval(&self, expression: &str) -> anyhow::Result<Value> {
        let result = self
            .call(
                "Runtime.evaluate",
                json!({"expression": expression, "returnByValue": true, "awaitPromise": true}),
            )
            .await?;
        if let Some(exception) = result.get("exceptionDetails") {
            let text = exception["exception"]["description"]
                .as_str()
                .or_else(|| exception["text"].as_str())
                .unwrap_or("the script threw");
            anyhow::bail!("{text}");
        }
        Ok(result["result"]["value"].clone())
    }

    /// Waits (up to `limit`) for the page to finish loading.
    async fn settle(&self, limit: Duration) {
        let start = std::time::Instant::now();
        while start.elapsed() < limit {
            if let Ok(state) = self.eval("document.readyState").await
                && state == "complete"
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(150)).await;
        }
        // A moment for scripts that render after load.
        tokio::time::sleep(Duration::from_millis(300)).await;
    }
}

fn browser() -> &'static Mutex<Option<Cdp>> {
    static BROWSER: std::sync::OnceLock<Mutex<Option<Cdp>>> = std::sync::OnceLock::new();
    BROWSER.get_or_init(|| Mutex::new(None))
}

/// A Chrome-family browser on this machine: `browser_path`, else the usual names.
fn find_browser(configured: Option<&str>) -> Option<PathBuf> {
    if let Some(path) = configured.filter(|p| !p.is_empty()) {
        return Some(crate::config::expand_home(path));
    }
    let names = [
        "google-chrome",
        "google-chrome-stable",
        "chromium",
        "chromium-browser",
        "brave-browser",
        "brave",
        "microsoft-edge",
        "msedge",
        "chrome",
    ];
    let path = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&path) {
        for name in names {
            let candidate = dir.join(name);
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }
    [
        "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome",
        "/Applications/Chromium.app/Contents/MacOS/Chromium",
        "/Applications/Brave Browser.app/Contents/MacOS/Brave Browser",
        "C:\\Program Files\\Google\\Chrome\\Application\\chrome.exe",
        "C:\\Program Files (x86)\\Microsoft\\Edge\\Application\\msedge.exe",
    ]
    .iter()
    .map(PathBuf::from)
    .find(|p| p.is_file())
}

/// Where the browser lives: started headless by mage, or one to attach to.
#[derive(Clone, Debug, Default)]
pub struct Settings {
    pub path: Option<String>,
    pub attach: Option<String>,
}

/// Starts (or attaches to) the browser and opens a page to control.
async fn connect(settings: &Settings) -> anyhow::Result<Cdp> {
    let (ws_url, child) = match &settings.attach {
        Some(base) => {
            let version: Value =
                reqwest::get(format!("{}/json/version", base.trim_end_matches('/')))
                    .await?
                    .json()
                    .await?;
            let url = version["webSocketDebuggerUrl"]
                .as_str()
                .ok_or_else(|| anyhow::anyhow!("{base} isn't a browser with remote debugging on"))?
                .to_owned();
            (url, None)
        }
        None => {
            let binary = find_browser(settings.path.as_deref()).ok_or_else(|| {
                anyhow::anyhow!(
                    "no Chrome, Chromium, Brave or Edge found; install one, or set browser_path \
                     (or browser_attach to use one already running with --remote-debugging-port)"
                )
            })?;
            let profile = crate::config::data_dir().join("browser-profile");
            std::fs::create_dir_all(&profile)?;
            let mut child = tokio::process::Command::new(&binary)
                .args([
                    "--headless=new",
                    "--remote-debugging-port=0",
                    "--no-first-run",
                    "--no-default-browser-check",
                    "--disable-gpu",
                    "--window-size=1280,900",
                    // Keep saved passwords and cookies in the profile itself, so the
                    // browser never asks the desktop keyring (KDE Wallet, GNOME Keyring,
                    // the macOS keychain) to unlock.
                    "--password-store=basic",
                    "--use-mock-keychain",
                ])
                .arg(format!("--user-data-dir={}", profile.display()))
                .arg("about:blank")
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::piped())
                .kill_on_drop(true)
                .spawn()
                .map_err(|e| anyhow::anyhow!("couldn't start {}: {e}", binary.display()))?;
            // It says where to connect on stderr: "DevTools listening on ws://…".
            let stderr = child.stderr.take().expect("piped");
            let mut lines = tokio::io::AsyncBufReadExt::lines(tokio::io::BufReader::new(stderr));
            let url = tokio::time::timeout(Duration::from_secs(20), async {
                while let Ok(Some(line)) = lines.next_line().await {
                    if let Some(url) = line.split("DevTools listening on ").nth(1) {
                        return Some(url.trim().to_owned());
                    }
                }
                None
            })
            .await
            .ok()
            .flatten()
            .ok_or_else(|| {
                anyhow::anyhow!("{} started but didn't open DevTools", binary.display())
            })?;
            // Keep reading its stderr so it never blocks on a full pipe.
            tokio::spawn(async move { while let Ok(Some(_)) = lines.next_line().await {} });
            (url, Some(child))
        }
    };
    let (socket, _) = tokio_tungstenite::connect_async(&ws_url).await?;
    let (mut write, mut read) = socket.split();
    let (send, mut outgoing) = tokio::sync::mpsc::unbounded_channel::<String>();
    tokio::spawn(async move {
        while let Some(text) = outgoing.recv().await {
            if write.send(WsMessage::Text(text.into())).await.is_err() {
                break;
            }
        }
    });
    let pending: Pending = Arc::default();
    let console: Arc<std::sync::Mutex<VecDeque<String>>> = Arc::default();
    let network: Arc<std::sync::Mutex<VecDeque<String>>> = Arc::default();
    {
        let (pending, console, network) = (pending.clone(), console.clone(), network.clone());
        tokio::spawn(async move {
            while let Some(Ok(message)) = read.next().await {
                let WsMessage::Text(text) = message else {
                    continue;
                };
                let Ok(json) = serde_json::from_str::<Value>(&text) else {
                    continue;
                };
                if let Some(id) = json["id"].as_u64() {
                    if let Some(tx) = pending
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .remove(&id)
                    {
                        let result = match json.get("error") {
                            Some(error) => {
                                Err(error["message"].as_str().unwrap_or("error").to_owned())
                            }
                            None => Ok(json["result"].clone()),
                        };
                        let _ = tx.send(result);
                    }
                    continue;
                }
                let params = &json["params"];
                let push = |log: &Arc<std::sync::Mutex<VecDeque<String>>>, entry: String| {
                    let mut log = log.lock().unwrap_or_else(|e| e.into_inner());
                    if log.len() >= LOG_LIMIT {
                        log.pop_front();
                    }
                    log.push_back(entry);
                };
                match json["method"].as_str().unwrap_or_default() {
                    "Runtime.consoleAPICalled" => {
                        let args: Vec<String> = params["args"]
                            .as_array()
                            .into_iter()
                            .flatten()
                            .map(|a| {
                                a["value"].as_str().map(str::to_owned).unwrap_or_else(|| {
                                    a.get("value").map(Value::to_string).unwrap_or_else(|| {
                                        a["description"].as_str().unwrap_or("").to_owned()
                                    })
                                })
                            })
                            .collect();
                        push(
                            &console,
                            format!(
                                "[{}] {}",
                                params["type"].as_str().unwrap_or("log"),
                                args.join(" ")
                            ),
                        );
                    }
                    "Runtime.exceptionThrown" => {
                        let details = &params["exceptionDetails"];
                        let text = details["exception"]["description"]
                            .as_str()
                            .or_else(|| details["text"].as_str())
                            .unwrap_or("exception");
                        push(&console, format!("[exception] {text}"));
                    }
                    "Network.responseReceived" => {
                        let response = &params["response"];
                        push(
                            &network,
                            format!(
                                "{} {} ({})",
                                response["status"],
                                response["url"].as_str().unwrap_or(""),
                                response["mimeType"].as_str().unwrap_or("")
                            ),
                        );
                    }
                    "Network.loadingFailed" => {
                        push(
                            &network,
                            format!(
                                "failed: {} ({})",
                                params["requestId"].as_str().unwrap_or(""),
                                params["errorText"].as_str().unwrap_or("")
                            ),
                        );
                    }
                    _ => {}
                }
            }
            // The connection is gone: anyone waiting hears so.
            pending.lock().unwrap_or_else(|e| e.into_inner()).clear();
        });
    }
    let mut cdp = Cdp {
        send,
        pending,
        next: std::sync::atomic::AtomicU64::new(1),
        session: String::new(),
        console,
        network,
        child,
    };
    let target = cdp
        .call_in(None, "Target.createTarget", json!({"url": "about:blank"}))
        .await?;
    let target_id = target["targetId"].as_str().unwrap_or_default().to_owned();
    let attached = cdp
        .call_in(
            None,
            "Target.attachToTarget",
            json!({"targetId": target_id, "flatten": true}),
        )
        .await?;
    cdp.session = attached["sessionId"]
        .as_str()
        .unwrap_or_default()
        .to_owned();
    for domain in ["Page.enable", "Runtime.enable", "Network.enable"] {
        cdp.call(domain, json!({})).await?;
    }
    cdp.call(
        "Emulation.setDeviceMetricsOverride",
        json!({"width": 1280, "height": 900, "deviceScaleFactor": 1, "mobile": false}),
    )
    .await?;
    Ok(cdp)
}

/// Labels the page's visible interactive elements (`data-mage-ref`) and returns the
/// page as text: title, URL, an outline of its text, and the elements by label.
const SNAPSHOT: &str = r##"(() => {
  const visible = (el) => {
    const r = el.getBoundingClientRect(), s = getComputedStyle(el);
    return r.width > 0 && r.height > 0 && s.visibility !== "hidden" && s.display !== "none";
  };
  const text = (el) => (el.innerText || el.value || el.getAttribute("aria-label") || el.title || el.placeholder || el.alt || "").replace(/\s+/g, " ").trim().slice(0, 80);
  document.querySelectorAll("[data-mage-ref]").forEach((el) => el.removeAttribute("data-mage-ref"));
  const interactive = "a[href], button, input, select, textarea, summary, [role=button], [role=link], [role=checkbox], [role=tab], [role=menuitem], [contenteditable=true], [onclick]";
  const out = [];
  let n = 0;
  for (const el of document.querySelectorAll(interactive)) {
    if (!visible(el) || n >= 300) continue;
    const ref = "e" + (++n);
    el.setAttribute("data-mage-ref", ref);
    const tag = el.tagName.toLowerCase();
    let desc = tag;
    if (tag === "input") desc += `[type=${el.type}]` + (el.name ? `[name=${el.name}]` : "");
    if (tag === "a") desc = "link";
    const role = el.getAttribute("role"); if (role) desc += `(${role})`;
    let line = `[${ref}] ${desc} "${text(el)}"`;
    if ((tag === "input" || tag === "textarea") && el.type !== "submit" && el.type !== "button") line += ` value="${String(el.value).slice(0, 60)}"`;
    if (tag === "input" && (el.type === "checkbox" || el.type === "radio")) line += el.checked ? " checked" : " unchecked";
    if (tag === "select") line += ` options=[${[...el.options].slice(0, 12).map((o) => (o.selected ? "*" : "") + o.text.trim()).join(", ")}]`;
    if (el.disabled) line += " disabled";
    if (tag === "a") line += ` -> ${el.getAttribute("href").slice(0, 80)}`;
    out.push(line);
  }
  const outline = [];
  for (const el of document.querySelectorAll("h1, h2, h3, h4, p, li, td, th, label, pre, [role=alert], .error")) {
    if (!visible(el)) continue;
    const t = el.innerText.replace(/\s+/g, " ").trim();
    if (t && outline.length < 150) outline.push((/^H/.test(el.tagName) ? "#".repeat(+el.tagName[1]) + " " : "") + t.slice(0, 200));
  }
  return `Title: ${document.title}\nURL: ${location.href}\n\n${outline.join("\n")}\n\nElements (act on them by label):\n${out.join("\n")}`;
})()"##;

fn by_ref(reference: &str) -> String {
    let clean: String = reference
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .collect();
    format!("document.querySelector('[data-mage-ref=\"{clean}\"]')")
}

pub fn spec() -> crate::providers::ToolSpec {
    crate::providers::ToolSpec {
        name: "browser".into(),
        description: "Use a real web browser (headless Chrome/Chromium). Actions:\n\
            - navigate {url}: open a page (localhost dev servers too); returns a snapshot.\n\
            - snapshot: the page as text, with its buttons, links and fields labelled e1, e2…\n\
            - click {ref}: click an element by label; returns the new snapshot.\n\
            - type {ref, text, submit?}: type into a field (submit presses Enter).\n\
            - select {ref, value}: pick an option in a select.\n\
            - screenshot {full_page?}: a picture of the page.\n\
            - console: console messages and errors since last read; network: responses since last read.\n\
            - evaluate {expression}: run JavaScript in the page and get its value.\n\
            - back: go back; close: close the browser.\n\
            Labels change when the page does: take a fresh snapshot after anything that changes it."
            .into(),
        schema: json!({"type": "object", "properties": {
            "action": {"type": "string", "enum": ["navigate", "snapshot", "click", "type", "select", "screenshot", "console", "network", "evaluate", "back", "close"]},
            "url": {"type": "string"},
            "ref": {"type": "string", "description": "An element label from the snapshot, like e12."},
            "text": {"type": "string"},
            "value": {"type": "string"},
            "submit": {"type": "boolean"},
            "full_page": {"type": "boolean"},
            "expression": {"type": "string"}
        }, "required": ["action"]}),
    }
}

/// Runs one browser action. `images` gets a screenshot.
/// Whether `url` stays on this machine or a private network: localhost, private IP
/// ranges, `.local` / `.internal` / `.lan` / `.home.arpa` names, plain host names, files.
pub fn local_url(url: &str) -> bool {
    let Ok(parsed) = reqwest::Url::parse(url) else {
        return false;
    };
    if matches!(parsed.scheme(), "file" | "about" | "data") {
        return true;
    }
    let Some(host) = parsed.host_str() else {
        return false;
    };
    let host = host.trim_start_matches('[').trim_end_matches(']');
    match host.parse::<std::net::IpAddr>() {
        Ok(std::net::IpAddr::V4(ip)) => ip.is_loopback() || ip.is_private() || ip.is_link_local(),
        Ok(std::net::IpAddr::V6(ip)) => {
            ip.is_loopback() || ip.is_unique_local() || ip.is_unicast_link_local()
        }
        Err(_) => {
            let name = host.trim_end_matches('.').to_ascii_lowercase();
            // A single-label name (`http://devbox:8080`) is on the local network.
            !name.contains('.')
                || [
                    ".localhost",
                    ".local",
                    ".internal",
                    ".lan",
                    ".home.arpa",
                    ".test",
                ]
                .iter()
                .any(|suffix| name.ends_with(suffix))
        }
    }
}

pub async fn run(
    input: &Value,
    settings: &Settings,
) -> anyhow::Result<(String, Vec<(String, String)>)> {
    let action = input["action"].as_str().unwrap_or_default();
    let mut guard = browser().lock().await;
    if action == "close" {
        let closed = guard.take().is_some();
        return Ok((
            if closed {
                "Closed the browser."
            } else {
                "No browser was open."
            }
            .into(),
            Vec::new(),
        ));
    }
    if guard.is_none() {
        *guard = Some(connect(settings).await?);
    }
    let cdp = guard.as_ref().expect("connected");
    let arg = |key: &str| input[key].as_str().unwrap_or_default();
    let element = |action: &str| -> anyhow::Result<String> {
        let reference = arg("ref");
        if reference.is_empty() {
            anyhow::bail!("{action} needs a ref (an element label from the snapshot, like e3)");
        }
        Ok(by_ref(reference))
    };
    let missing = |reference: &str| {
        format!("There's no element {reference} on the page now; take a fresh snapshot.")
    };
    let text = match action {
        "navigate" => {
            let url = arg("url");
            if url.is_empty() {
                anyhow::bail!("navigate needs a url");
            }
            // Without `cloud` a build never reaches the internet: local and private
            // networks only (sites being built, intranet servers, files).
            if !cfg!(feature = "cloud") && !local_url(url) {
                anyhow::bail!(
                    "this build has no internet access (built without `cloud`): the browser opens \
                     localhost, private-network and file:// addresses only"
                );
            }
            let result = cdp.call("Page.navigate", json!({"url": url})).await?;
            if let Some(error) = result["errorText"].as_str().filter(|e| !e.is_empty()) {
                anyhow::bail!("couldn't open {url}: {error}");
            }
            cdp.settle(Duration::from_secs(15)).await;
            snapshot(cdp).await?
        }
        "snapshot" => snapshot(cdp).await?,
        "click" => {
            let el = element("click")?;
            let found = cdp
                .eval(&format!(
                    "(() => {{ const el = {el}; if (!el) return false; el.scrollIntoView({{block: 'center'}}); el.focus(); el.click(); return true; }})()"
                ))
                .await?;
            if found != true {
                return Ok((missing(arg("ref")), Vec::new()));
            }
            cdp.settle(Duration::from_secs(10)).await;
            snapshot(cdp).await?
        }
        "type" => {
            let el = element("type")?;
            let found = cdp
                .eval(&format!(
                    "(() => {{ const el = {el}; if (!el) return false; el.scrollIntoView({{block: 'center'}}); el.focus(); if ('value' in el) {{ el.select && el.select(); }} return true; }})()"
                ))
                .await?;
            if found != true {
                return Ok((missing(arg("ref")), Vec::new()));
            }
            // Clear the field, then type as a person would (frameworks see real input).
            cdp.eval(&format!(
                "(() => {{ const el = {el}; if ('value' in el) {{ const set = Object.getOwnPropertyDescriptor(Object.getPrototypeOf(el), 'value').set; set.call(el, ''); el.dispatchEvent(new Event('input', {{bubbles: true}})); }} }})()"
            ))
            .await?;
            cdp.call("Input.insertText", json!({"text": arg("text")}))
                .await?;
            if input["submit"] == true {
                for kind in ["keyDown", "keyUp"] {
                    cdp.call(
                        "Input.dispatchKeyEvent",
                        json!({"type": kind, "key": "Enter", "code": "Enter", "windowsVirtualKeyCode": 13, "text": if kind == "keyDown" { "\r" } else { "" }}),
                    )
                    .await?;
                }
                cdp.settle(Duration::from_secs(10)).await;
            }
            snapshot(cdp).await?
        }
        "select" => {
            let el = element("select")?;
            let value = serde_json::to_string(arg("value"))?;
            let found = cdp
                .eval(&format!(
                    "(() => {{ const el = {el}; if (!el) return null; const want = {value}; const opt = [...el.options].find((o) => o.value === want || o.text.trim() === want); if (!opt) return 'no option'; el.value = opt.value; el.dispatchEvent(new Event('input', {{bubbles: true}})); el.dispatchEvent(new Event('change', {{bubbles: true}})); return true; }})()"
                ))
                .await?;
            if found.is_null() {
                return Ok((missing(arg("ref")), Vec::new()));
            }
            if found == "no option" {
                anyhow::bail!("that select has no option {}", arg("value"));
            }
            snapshot(cdp).await?
        }
        "screenshot" => {
            let shot = cdp
                .call(
                    "Page.captureScreenshot",
                    json!({"format": "png", "captureBeyondViewport": input["full_page"] == true}),
                )
                .await?;
            let data = shot["data"].as_str().unwrap_or_default();
            let bytes = base64::Engine::decode(&base64::engine::general_purpose::STANDARD, data)?;
            let document = crate::docs::image(&bytes)?;
            let url = cdp.eval("location.href").await.unwrap_or_default();
            return Ok((
                format!(
                    "A screenshot of {}: {}",
                    url.as_str().unwrap_or(""),
                    document.text
                ),
                document.images,
            ));
        }
        "console" => {
            let entries: Vec<String> = cdp
                .console
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .drain(..)
                .collect();
            if entries.is_empty() {
                "No console messages since the last read.".into()
            } else {
                entries.join("\n")
            }
        }
        "network" => {
            let entries: Vec<String> = cdp
                .network
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .drain(..)
                .collect();
            if entries.is_empty() {
                "No network activity since the last read.".into()
            } else {
                entries.join("\n")
            }
        }
        "evaluate" => {
            let value = cdp.eval(arg("expression")).await?;
            match value {
                Value::String(s) => s,
                Value::Null => "undefined".into(),
                other => other.to_string(),
            }
        }
        "back" => {
            cdp.eval("history.back()").await?;
            cdp.settle(Duration::from_secs(10)).await;
            snapshot(cdp).await?
        }
        other => anyhow::bail!("unknown browser action '{other}'"),
    };
    Ok((crate::tools::truncate_middle(&text, 40_000), Vec::new()))
}

async fn snapshot(cdp: &Cdp) -> anyhow::Result<String> {
    let value = cdp.eval(SNAPSHOT).await?;
    Ok(value.as_str().unwrap_or_default().to_owned())
}

/// Closes the browser mage started, if any (when mage exits).
pub fn shut_down() {
    if let Ok(mut guard) = browser().try_lock()
        && let Some(mut cdp) = guard.take()
        && let Some(child) = cdp.child.as_mut()
    {
        let _ = child.start_kill();
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn local_addresses_are_the_ones_on_this_machine_or_network() {
        for url in [
            "http://localhost:5173/",
            "http://127.0.0.1:8080",
            "http://[::1]:3000",
            "http://192.168.1.20/",
            "http://10.0.0.5:8000/app",
            "http://devbox:8080",
            "https://wiki.corp.internal/page",
            "http://printer.local",
            "file:///home/me/site/index.html",
        ] {
            assert!(super::local_url(url), "{url}");
        }
        for url in [
            "https://example.com",
            "http://8.8.8.8",
            "https://github.com/x",
            "not a url",
        ] {
            assert!(!super::local_url(url), "{url}");
        }
    }

    use super::*;

    /// A page with a form, served on localhost.
    async fn serve_form() -> String {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            loop {
                let Ok((mut socket, _)) = listener.accept().await else {
                    break;
                };
                let mut buffer = vec![0u8; 8192];
                let n = socket.read(&mut buffer).await.unwrap_or(0);
                let request = String::from_utf8_lossy(&buffer[..n]).to_string();
                let body = if request.starts_with("GET /done") {
                    let name = request
                        .split("name=")
                        .nth(1)
                        .and_then(|r| r.split([' ', '&']).next())
                        .unwrap_or("");
                    format!(
                        "<html><head><title>Thanks</title></head><body><h1>Hello, {name}!</h1><script>console.log('greeted', '{name}')</script></body></html>"
                    )
                } else {
                    "<html><head><title>Form</title></head><body><h1>Sign up</h1>\
                     <form action=\"/done\"><label>Name <input name=\"name\"></label>\
                     <select name=\"plan\"><option>Free</option><option>Pro</option></select>\
                     <button type=\"submit\">Send</button></form></body></html>"
                        .to_owned()
                };
                let reply = format!(
                    "HTTP/1.1 200 OK\r\ncontent-type: text/html\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = socket.write_all(reply.as_bytes()).await;
            }
        });
        format!("http://{addr}/")
    }

    #[tokio::test]
    async fn fills_a_form_and_reads_the_result() {
        let settings = Settings::default();
        if find_browser(None).is_none() {
            eprintln!("no Chrome-family browser here; skipping");
            return;
        }
        let url = serve_form().await;
        let (page, _) = run(&json!({"action": "navigate", "url": url}), &settings)
            .await
            .unwrap();
        assert!(
            page.contains("Title: Form") && page.contains("# Sign up"),
            "{page}"
        );
        let field = page.lines().find(|l| l.contains("[name=name]")).unwrap();
        let field_ref = field
            .split(']')
            .next()
            .unwrap()
            .trim_start_matches('[')
            .to_owned();
        let select_ref = page
            .lines()
            .find(|l| l.contains(" select "))
            .unwrap()
            .split(']')
            .next()
            .unwrap()
            .trim_start_matches('[')
            .to_owned();
        let (page, _) = run(
            &json!({"action": "select", "ref": select_ref, "value": "Pro"}),
            &settings,
        )
        .await
        .unwrap();
        assert!(page.contains("*Pro"), "{page}");
        let (page, _) = run(
            &json!({"action": "type", "ref": field_ref, "text": "Ada", "submit": true}),
            &settings,
        )
        .await
        .unwrap();
        assert!(
            page.contains("Title: Thanks") && page.contains("Hello, Ada!"),
            "{page}"
        );
        let (console, _) = run(&json!({"action": "console"}), &settings).await.unwrap();
        assert!(console.contains("greeted Ada"), "{console}");
        let (_, images) = run(&json!({"action": "screenshot"}), &settings)
            .await
            .unwrap();
        assert_eq!(images.len(), 1);
        let (title, _) = run(
            &json!({"action": "evaluate", "expression": "document.title"}),
            &settings,
        )
        .await
        .unwrap();
        assert_eq!(title, "Thanks");
        run(&json!({"action": "close"}), &settings).await.unwrap();
    }
}
