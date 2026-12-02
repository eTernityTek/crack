//! Egress control: where mage's traffic, and its shell commands', may go.
//!
//! In the user's own config (never a project's, which could loosen it):
//!
//! ```toml
//! [network]
//! proxy = "http://proxy.corp:3128"            # send everything through this proxy
//! allow = ["api.anthropic.com", "*.github.com"] # and only to these hosts
//! ```
//!
//! With `allow`, mage runs a small filtering proxy on localhost that lets through only
//! the hosts listed (passing them on to `proxy` when there is one) and refuses the rest.
//! MAGE's own requests go through it, and so do commands it runs, MCP servers and git,
//! by way of `HTTPS_PROXY`/`HTTP_PROXY`, which are set before anything starts. Programs
//! that ignore those variables aren't held back by them; keep the sandbox's network off
//! for those. Local addresses never go through a proxy.

use std::sync::OnceLock;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

#[derive(Clone, Debug, Default, serde::Deserialize)]
#[serde(default)]
pub struct Settings {
    pub proxy: Option<String>,
    pub allow: Vec<String>,
}

/// The proxy mage's own requests use, once settled.
static PROXY: OnceLock<Option<String>> = OnceLock::new();

const LOCAL: &str = "localhost,127.0.0.1,::1";

/// Reads `[network]` from the user's config (and the profile's), and when it asks for
/// anything, starts the filter and sets the proxy variables. Call it first thing in
/// `main`, before any other thread exists.
pub fn init() {
    let settings = user_settings();
    let proxy = if !settings.allow.is_empty() {
        match start_filter(settings.clone()) {
            Ok(port) => Some(format!("http://127.0.0.1:{port}")),
            Err(error) => {
                // Without its filter mage mustn't run unfiltered: everything is refused.
                eprintln!(
                    "error: couldn't start the [network] allow filter ({error}); network access is off"
                );
                Some("http://127.0.0.1:9".to_owned())
            }
        }
    } else {
        settings.proxy.clone()
    };
    if let Some(url) = &proxy {
        // SAFETY: called at the top of main, before any other thread is started.
        unsafe {
            for name in [
                "HTTPS_PROXY",
                "HTTP_PROXY",
                "https_proxy",
                "http_proxy",
                "ALL_PROXY",
            ] {
                std::env::set_var(name, url);
            }
            std::env::set_var("NO_PROXY", LOCAL);
            std::env::set_var("no_proxy", LOCAL);
        }
    }
    let _ = PROXY.set(proxy);
}

/// Adds the proxy to a client being built.
pub fn configure(builder: reqwest::ClientBuilder) -> reqwest::ClientBuilder {
    match PROXY
        .get()
        .and_then(Option::as_ref)
        .and_then(|url| reqwest::Proxy::all(url).ok())
    {
        Some(proxy) => builder.proxy(proxy.no_proxy(reqwest::NoProxy::from_string(LOCAL))),
        None => builder,
    }
}

fn user_settings() -> Settings {
    let Some(dir) = crate::config::global_dir() else {
        return Settings::default();
    };
    let mut settings = Settings::default();
    let mut files = vec![dir.join("config.toml")];
    if let Some(profile) = crate::config::profile() {
        files.push(dir.join("profiles").join(format!("{profile}.toml")));
    }
    files.push(crate::config::policy_path());
    for file in files {
        let Some(table) = std::fs::read_to_string(&file)
            .ok()
            .and_then(|t| t.parse::<toml::Table>().ok())
        else {
            continue;
        };
        let Some(network) = table.get("network").cloned() else {
            continue;
        };
        if let Ok(layer) = network.try_into::<Settings>() {
            if layer.proxy.is_some() {
                settings.proxy = layer.proxy;
            }
            // A later file (a profile, the organisation's policy) narrows the list.
            if !layer.allow.is_empty() {
                settings.allow = layer.allow;
            }
        }
    }
    settings
}

/// Whether `host` is on the list: exact names, and `*.example.com` for it and its
/// subdomains. Local addresses always are.
pub fn allowed(host: &str, allow: &[String]) -> bool {
    let host = host.trim_end_matches('.').to_ascii_lowercase();
    if matches!(host.as_str(), "localhost" | "127.0.0.1" | "::1" | "[::1]") {
        return true;
    }
    allow.iter().any(|pattern| {
        let pattern = pattern.trim().to_ascii_lowercase();
        match pattern.strip_prefix("*.") {
            Some(domain) => host == domain || host.ends_with(&format!(".{domain}")),
            None => host == pattern,
        }
    })
}

/// Binds the filter now (so its port is known before any thread starts) and serves it
/// on a thread of its own.
fn start_filter(settings: Settings) -> std::io::Result<u16> {
    let listener = std::net::TcpListener::bind("127.0.0.1:0")?;
    listener.set_nonblocking(true)?;
    let port = listener.local_addr()?.port();
    std::thread::Builder::new()
        .name("mage-egress".into())
        .spawn(move || {
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .expect("a runtime");
            runtime.block_on(async move {
                let listener =
                    tokio::net::TcpListener::from_std(listener).expect("the bound socket");
                let settings = std::sync::Arc::new(settings);
                while let Ok((client, _)) = listener.accept().await {
                    let settings = settings.clone();
                    tokio::spawn(async move {
                        if let Err(error) = relay(client, &settings).await {
                            tracing::debug!(%error, "egress filter connection ended");
                        }
                    });
                }
            });
        })?;
    Ok(port)
}

/// One connection through the filter: a `CONNECT host:port` tunnel (HTTPS) or a plain
/// HTTP request with an absolute URL.
async fn relay(mut client: tokio::net::TcpStream, settings: &Settings) -> anyhow::Result<()> {
    let mut head = Vec::new();
    let mut byte = [0u8; 1];
    while !head.ends_with(b"\r\n\r\n") {
        if client.read(&mut byte).await? == 0 || head.len() > 16_384 {
            return Ok(());
        }
        head.push(byte[0]);
    }
    let text = String::from_utf8_lossy(&head).to_string();
    let first = text.lines().next().unwrap_or_default().to_owned();
    let mut words = first.split_whitespace();
    let (method, target) = (
        words.next().unwrap_or_default(),
        words.next().unwrap_or_default(),
    );
    let (host, port, tunnel) = if method.eq_ignore_ascii_case("CONNECT") {
        let (host, port) = target.rsplit_once(':').unwrap_or((target, "443"));
        (
            host.trim_matches(['[', ']']).to_owned(),
            port.parse().unwrap_or(443),
            true,
        )
    } else {
        let url = reqwest::Url::parse(target)?;
        (
            url.host_str().unwrap_or_default().to_owned(),
            url.port_or_known_default().unwrap_or(80),
            false,
        )
    };
    if !allowed(&host, &settings.allow) {
        eprintln!("mage: blocked a connection to {host} (not in [network] allow)");
        tracing::warn!(host, "egress filter refused a host");
        client
            .write_all(b"HTTP/1.1 403 Forbidden\r\ncontent-type: text/plain\r\nconnection: close\r\n\r\nThis host isn't in mage's [network] allow list.\n")
            .await?;
        return Ok(());
    }
    let mut upstream = match &settings.proxy {
        // Passed on to the configured proxy as it came.
        Some(parent) => {
            let parent = reqwest::Url::parse(parent)?;
            let address = format!(
                "{}:{}",
                parent.host_str().unwrap_or("127.0.0.1"),
                parent.port_or_known_default().unwrap_or(3128)
            );
            let mut stream = tokio::net::TcpStream::connect(address).await?;
            stream.write_all(&head).await?;
            if tunnel {
                // The parent's answer to CONNECT goes back to the client as it is.
                tokio::io::copy_bidirectional(&mut client, &mut stream).await?;
                return Ok(());
            }
            stream
        }
        None => tokio::net::TcpStream::connect((host.as_str(), port)).await?,
    };
    if tunnel {
        client
            .write_all(b"HTTP/1.1 200 Connection established\r\n\r\n")
            .await?;
    } else if settings.proxy.is_none() {
        // Straight to the server: the request line takes the path alone.
        let url = reqwest::Url::parse(target)?;
        let path = match url.query() {
            Some(q) => format!("{}?{q}", url.path()),
            None => url.path().to_owned(),
        };
        let rest = text.split_once("\r\n").map_or("", |(_, r)| r);
        let version = first.split_whitespace().nth(2).unwrap_or("HTTP/1.1");
        upstream
            .write_all(format!("{method} {path} {version}\r\n{rest}").as_bytes())
            .await?;
    }
    tokio::io::copy_bidirectional(&mut client, &mut upstream).await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hosts_match_exactly_or_by_wildcard() {
        let allow = vec!["api.anthropic.com".to_owned(), "*.github.com".to_owned()];
        assert!(allowed("api.anthropic.com", &allow));
        assert!(allowed("API.Anthropic.com.", &allow));
        assert!(allowed("github.com", &allow) && allowed("api.github.com", &allow));
        assert!(!allowed("evilgithub.com", &allow));
        assert!(!allowed("anthropic.com", &allow));
        assert!(allowed("localhost", &[]) && allowed("127.0.0.1", &[]));
    }

    #[test]
    fn the_filter_tunnels_allowed_hosts_and_refuses_others() {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        runtime.block_on(async {
            // An "upstream" server on localhost, reached by tunnel.
            let server = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let server_port = server.local_addr().unwrap().port();
            tokio::spawn(async move {
                let (mut s, _) = server.accept().await.unwrap();
                s.write_all(b"hello through the tunnel").await.unwrap();
            });
            let port = start_filter(Settings {
                proxy: None,
                allow: vec!["example.com".into()],
            })
            .unwrap();
            let ask = |target: String| async move {
                let mut c = tokio::net::TcpStream::connect(("127.0.0.1", port))
                    .await
                    .unwrap();
                c.write_all(
                    format!("CONNECT {target} HTTP/1.1\r\nhost: {target}\r\n\r\n").as_bytes(),
                )
                .await
                .unwrap();
                let mut reply = Vec::new();
                let _ = tokio::time::timeout(
                    std::time::Duration::from_secs(2),
                    c.read_to_end(&mut reply),
                )
                .await;
                String::from_utf8_lossy(&reply).to_string()
            };
            let through = ask(format!("127.0.0.1:{server_port}")).await;
            assert!(
                through.starts_with("HTTP/1.1 200")
                    && through.ends_with("hello through the tunnel"),
                "{through}"
            );
            let refused = ask("blocked.example.org:443".into()).await;
            assert!(refused.starts_with("HTTP/1.1 403"), "{refused}");
        });
    }
}
