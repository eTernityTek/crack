//! Where autokan may connect. Builds without the `internet` feature reach only this
//! computer and its local network (private and link-local addresses, single-label
//! names, and names under `.local`, `.internal`, `.lan`, `.home.arpa`, `.localhost` and
//! `.test`): an identity provider, directory, Jira, GitLab or model server of the
//! organisation's own works, and anything on the internet is refused.

/// Whether this build connects to the internet.
pub const INTERNET: bool = cfg!(feature = "internet");

/// Whether `url` is on this computer or its local network.
pub fn is_local(url: &str) -> bool {
    let Ok(parsed) = reqwest::Url::parse(url.trim()) else {
        return false;
    };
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

/// Refuses `url` (with a message saying why) when this build stays off the internet and
/// it isn't local. An empty address passes: it means the setting is unused.
pub fn check(url: &str) -> Result<(), String> {
    if INTERNET || url.trim().is_empty() || is_local(url) {
        Ok(())
    } else {
        Err(format!(
            "{} isn't on this network, and this build of autokan doesn't connect to the internet",
            url.trim()
        ))
    }
}

/// An HTTP client builder that, in builds without the internet, sends every request for
/// a non-local address (redirects included) to a closed port, so it fails.
pub fn guard(builder: reqwest::ClientBuilder) -> reqwest::ClientBuilder {
    #[cfg(not(feature = "internet"))]
    {
        let refuse: reqwest::Url = "http://127.0.0.1:9".parse().expect("a valid URL");
        builder.proxy(reqwest::Proxy::custom(move |url| {
            (!is_local(url.as_str())).then(|| refuse.clone())
        }))
    }
    #[cfg(feature = "internet")]
    builder
}

#[cfg(test)]
mod tests {
    #[test]
    fn local_addresses_are_on_this_machine_or_network() {
        for url in [
            "http://localhost:3000",
            "https://10.1.2.3/jira",
            "ldaps://dc01:636",
            "https://sso.corp.internal/realms/main",
            "http://[::1]:8080",
        ] {
            assert!(super::is_local(url), "{url}");
        }
        for url in [
            "https://github.com",
            "https://api.openai.com/v1",
            "http://8.8.8.8",
            "nonsense",
        ] {
            assert!(!super::is_local(url), "{url}");
        }
    }

    /// The guarded client sends a public address to the closed port, so nothing leaves
    /// the machine, and still reaches one on this computer.
    #[cfg(not(feature = "internet"))]
    #[tokio::test]
    async fn the_guarded_client_refuses_the_internet() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut buffer = [0u8; 1024];
            let _ = socket.read(&mut buffer).await;
            let _ = socket
                .write_all(b"HTTP/1.1 200 OK\r\ncontent-length: 2\r\nconnection: close\r\n\r\nok")
                .await;
        });
        let client = super::guard(reqwest::Client::builder()).build().unwrap();
        let local = client
            .get(format!("http://127.0.0.1:{port}/"))
            .send()
            .await
            .unwrap();
        assert_eq!(local.text().await.unwrap(), "ok");
        assert!(client.get("http://93.184.215.14/").send().await.is_err());
    }

    #[test]
    fn without_the_internet_only_local_addresses_pass() {
        assert!(super::check("").is_ok());
        assert!(super::check("https://jira.corp.internal").is_ok());
        assert_eq!(super::check("https://github.com").is_ok(), super::INTERNET);
    }
}
