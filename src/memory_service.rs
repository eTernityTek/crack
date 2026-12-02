//! An outside memory service alongside mage's own memory: mem0, Zep or Honcho. MAGE's
//! memory stays the record (the Memory panel, review, pins); a service gets a copy of
//! what `remember` saves, and what it finds for a prompt joins the reminder and
//! `recall`, marked as coming from it. From the user's own config only, since a
//! project's could otherwise send every memory to a server of its choosing:
//!
//! ```toml
//! [memory_service]
//! kind = "mem0"               # or "zep", "honcho"
//! api_key = "op://Private/mem0/key"   # a key, or a password-manager reference
//! api_key_env = "MEM0_API_KEY"        # or the variable holding it
//! user = "me"                 # whose memory (mem0 user, Honcho peer; Zep: made once)
//! workspace = "mage"         # honcho: the workspace
//! base_url = "https://..."    # a self-hosted server (default: the service's own)
//! ```
//!
//! The services reach the internet, so builds without `cloud` leave them out.

use serde::Deserialize;

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub kind: Option<String>,
    pub api_key: Option<String>,
    pub api_key_env: Option<String>,
    pub user: Option<String>,
    pub workspace: Option<String>,
    pub base_url: Option<String>,
}

impl Settings {
    /// The service's name, when one is set up.
    pub fn name(&self) -> Option<&str> {
        self.kind.as_deref().filter(|k| !k.trim().is_empty())
    }
}

#[cfg(feature = "cloud")]
pub use online::{remember, search};

#[cfg(not(feature = "cloud"))]
pub fn remember(_: &Settings, _: &str, _: &str) {}

#[cfg(not(feature = "cloud"))]
pub async fn search(_: &Settings, _: &str, _: usize) -> anyhow::Result<Vec<String>> {
    Ok(Vec::new())
}

#[cfg(feature = "cloud")]
mod online {
    use super::Settings;
    use serde_json::{Value, json};
    use std::time::Duration;

    /// How long a search may hold up a turn.
    const SEARCH_TIMEOUT: Duration = Duration::from_secs(4);

    struct Service {
        kind: String,
        base: String,
        key: String,
        user: String,
        workspace: String,
        http: reqwest::Client,
    }

    impl Service {
        fn new(settings: &Settings) -> anyhow::Result<Option<Service>> {
            let Some(kind) = settings.name() else {
                return Ok(None);
            };
            let kind = kind.trim().to_ascii_lowercase();
            let default_base = match kind.as_str() {
                "mem0" => "https://api.mem0.ai",
                "zep" => "https://api.getzep.com/api/v4",
                "honcho" => "https://api.honcho.dev",
                other => anyhow::bail!("[memory_service] kind {other:?}: use mem0, zep or honcho"),
            };
            let key = settings
                .api_key
                .as_deref()
                .map(crate::secrets::resolve)
                .filter(|k| !k.is_empty())
                .or_else(|| {
                    settings
                        .api_key_env
                        .as_deref()
                        .and_then(|name| std::env::var(name).ok())
                })
                .unwrap_or_default();
            anyhow::ensure!(
                !key.is_empty(),
                "[memory_service] needs an `api_key` or `api_key_env`"
            );
            Ok(Some(Service {
                kind,
                base: settings
                    .base_url
                    .clone()
                    .filter(|b| !b.trim().is_empty())
                    .unwrap_or_else(|| default_base.to_owned())
                    .trim_end_matches('/')
                    .to_owned(),
                key,
                user: settings
                    .user
                    .clone()
                    .filter(|u| !u.trim().is_empty())
                    .unwrap_or_else(|| "mage".into()),
                workspace: settings
                    .workspace
                    .clone()
                    .filter(|w| !w.trim().is_empty())
                    .unwrap_or_else(|| "mage".into()),
                http: crate::workspace::http_client()?,
            }))
        }

        async fn post(&self, path: &str, body: Value) -> anyhow::Result<Value> {
            let auth = match self.kind.as_str() {
                "mem0" => format!("Token {}", self.key),
                "zep" => format!("Api-Key {}", self.key),
                _ => format!("Bearer {}", self.key),
            };
            let response = self
                .http
                .post(format!("{}{path}", self.base))
                .header("authorization", auth)
                .json(&body)
                .timeout(Duration::from_secs(30))
                .send()
                .await?;
            let status = response.status();
            let text = response.text().await?;
            anyhow::ensure!(
                status.is_success(),
                "{} answered {status}: {}",
                self.kind,
                text.chars().take(300).collect::<String>()
            );
            Ok(serde_json::from_str(&text).unwrap_or(Value::Null))
        }

        /// Zep addresses a user by the uuid it makes: made once, then kept.
        async fn zep_user(&self) -> anyhow::Result<String> {
            let key = format!("memory-service:zep:{}:{}", self.base, self.user);
            if let Some(uuid) = crate::store::get().kv(&key) {
                return Ok(uuid);
            }
            let made = self.post("/users", json!({"user_id": self.user})).await?;
            let uuid = made["uuid"]
                .as_str()
                .ok_or_else(|| anyhow::anyhow!("zep made no user uuid"))?
                .to_owned();
            crate::store::get().set_kv(&key, uuid.clone());
            Ok(uuid)
        }

        /// Honcho's peer and the session mage's memories go into, made if missing.
        async fn honcho_session(&self) -> anyhow::Result<String> {
            let ws = &self.workspace;
            let session = "mage-memory";
            self.post("/v3/workspaces", json!({"id": ws})).await?;
            self.post(
                &format!("/v3/workspaces/{ws}/peers"),
                json!({"id": self.user}),
            )
            .await?;
            self.post(
                &format!("/v3/workspaces/{ws}/sessions"),
                json!({"id": session, "peers": {self.user.clone(): {}}}),
            )
            .await?;
            Ok(session.to_owned())
        }

        async fn add(&self, project: &str, text: &str) -> anyhow::Result<()> {
            match self.kind.as_str() {
                "mem0" => {
                    self.post(
                        "/v3/memories/add/",
                        json!({
                            "messages": [{"role": "user", "content": text}],
                            "user_id": self.user,
                            "metadata": {"project": project, "source": "mage"},
                            "infer": false,
                        }),
                    )
                    .await?;
                }
                "zep" => {
                    let user = self.zep_user().await?;
                    self.post(
                        &format!("/graphs/{user}/episodes"),
                        json!({
                            "data": text,
                            "type": "text",
                            "source_description": "mage memory",
                            "metadata": {"project": project},
                        }),
                    )
                    .await?;
                }
                _ => {
                    let session = self.honcho_session().await?;
                    self.post(
                        &format!(
                            "/v3/workspaces/{}/sessions/{session}/messages",
                            self.workspace
                        ),
                        json!({"messages": [{
                            "content": text,
                            "peer_id": self.user,
                            "metadata": {"project": project, "source": "mage"},
                        }]}),
                    )
                    .await?;
                }
            }
            Ok(())
        }

        async fn find(&self, query: &str, limit: usize) -> anyhow::Result<Vec<String>> {
            let texts = |list: &Value, field: &str| -> Vec<String> {
                list.as_array()
                    .map(|items| {
                        items
                            .iter()
                            .filter_map(|item| item[field].as_str())
                            .map(|t| t.trim().to_owned())
                            .filter(|t| !t.is_empty())
                            .take(limit)
                            .collect()
                    })
                    .unwrap_or_default()
            };
            Ok(match self.kind.as_str() {
                "mem0" => {
                    let found = self
                        .post(
                            "/v3/memories/search/",
                            json!({"query": query, "filters": {"user_id": self.user}, "top_k": limit}),
                        )
                        .await?;
                    texts(&found["results"], "memory")
                }
                "zep" => {
                    let user = self.zep_user().await?;
                    let found = self
                        .post(
                            &format!("/graphs/{user}/search/edges?page_size={limit}"),
                            json!({"query": query}),
                        )
                        .await?;
                    texts(&found["items"], "fact")
                }
                _ => {
                    let found = self
                        .post(
                            &format!(
                                "/v3/workspaces/{}/peers/{}/search",
                                self.workspace, self.user
                            ),
                            json!({"query": query, "limit": limit}),
                        )
                        .await?;
                    texts(&found, "content")
                }
            })
        }
    }

    /// Sends a saved memory to the service in the background (a failure is logged).
    pub fn remember(settings: &Settings, project: &str, text: &str) {
        let service = match Service::new(settings) {
            Ok(Some(service)) => service,
            Ok(None) => return,
            Err(error) => {
                tracing::warn!(error = %format!("{error:#}"), "memory service not set up");
                return;
            }
        };
        let (project, text) = (project.to_owned(), text.to_owned());
        crate::runtime::spawn(async move {
            if let Err(error) = service.add(&project, &text).await {
                tracing::warn!(error = %format!("{error:#}"), "couldn't save to the memory service");
            }
        });
    }

    /// What the service holds that bears on `query` (nothing, when none is set up).
    pub async fn search(
        settings: &Settings,
        query: &str,
        limit: usize,
    ) -> anyhow::Result<Vec<String>> {
        let Some(service) = Service::new(settings)? else {
            return Ok(Vec::new());
        };
        tokio::time::timeout(SEARCH_TIMEOUT, service.find(query, limit))
            .await
            .map_err(|_| anyhow::anyhow!("{} took too long", service.kind))?
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use std::sync::{Arc, Mutex};
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        /// A server that answers every request with `answer` and keeps what it was sent:
        /// (path, authorization, body).
        async fn mock(answer: Value) -> (String, Arc<Mutex<Vec<(String, String, Value)>>>) {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let base = format!("http://{}", listener.local_addr().unwrap());
            let seen = Arc::new(Mutex::new(Vec::new()));
            let log = seen.clone();
            tokio::spawn(async move {
                loop {
                    let Ok((mut socket, _)) = listener.accept().await else {
                        return;
                    };
                    let mut buffer = Vec::new();
                    let mut chunk = [0u8; 8192];
                    // Read the head, then as much body as it says.
                    loop {
                        let n = socket.read(&mut chunk).await.unwrap_or(0);
                        if n == 0 {
                            break;
                        }
                        buffer.extend_from_slice(&chunk[..n]);
                        let text = String::from_utf8_lossy(&buffer);
                        if let Some(end) = text.find("\r\n\r\n") {
                            let length = text[..end]
                                .lines()
                                .find_map(|l| {
                                    l.to_ascii_lowercase()
                                        .strip_prefix("content-length:")
                                        .map(|v| v.trim().parse::<usize>().unwrap_or(0))
                                })
                                .unwrap_or(0);
                            if buffer.len() >= end + 4 + length {
                                break;
                            }
                        }
                    }
                    let text = String::from_utf8_lossy(&buffer).to_string();
                    let (head, body) = text.split_once("\r\n\r\n").unwrap_or((&text, ""));
                    let path = head
                        .split_whitespace()
                        .nth(1)
                        .unwrap_or_default()
                        .to_owned();
                    let auth = head
                        .lines()
                        .find_map(|l| {
                            l.strip_prefix("authorization: ")
                                .or_else(|| l.strip_prefix("Authorization: "))
                        })
                        .unwrap_or_default()
                        .to_owned();
                    log.lock().unwrap().push((
                        path,
                        auth,
                        serde_json::from_str(body).unwrap_or(Value::Null),
                    ));
                    let reply = answer.to_string();
                    let _ = socket
                        .write_all(format!("HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{reply}", reply.len()).as_bytes())
                        .await;
                }
            });
            (base, seen)
        }

        fn settings(kind: &str, base: &str) -> Settings {
            Settings {
                kind: Some(kind.into()),
                api_key: Some("k".into()),
                user: Some("me".into()),
                base_url: Some(base.into()),
                ..Default::default()
            }
        }

        #[tokio::test]
        async fn mem0_saves_and_searches_by_user() {
            let (base, seen) =
                mock(json!({"results": [{"memory": "Uses tabs."}, {"memory": " "}]})).await;
            let service = Service::new(&settings("mem0", &base)).unwrap().unwrap();
            service.add("/proj", "Uses tabs.").await.unwrap();
            assert_eq!(service.find("tabs?", 5).await.unwrap(), ["Uses tabs."]);
            let seen = seen.lock().unwrap();
            assert_eq!(seen[0].0, "/v3/memories/add/");
            assert_eq!(seen[0].1, "Token k");
            assert_eq!(seen[0].2["user_id"], "me");
            assert_eq!(seen[0].2["messages"][0]["content"], "Uses tabs.");
            assert_eq!(seen[1].0, "/v3/memories/search/");
            assert_eq!(
                seen[1].2["filters"]["user_id"], "me",
                "entity ids go in filters"
            );
        }

        #[tokio::test]
        async fn honcho_keeps_memories_in_a_session_of_the_peer() {
            let (base, seen) = mock(json!([{"content": "Deploys on Fridays."}])).await;
            let service = Service::new(&settings("honcho", &base)).unwrap().unwrap();
            service.add("/proj", "Deploys on Fridays.").await.unwrap();
            assert_eq!(
                service.find("deploys", 5).await.unwrap(),
                ["Deploys on Fridays."]
            );
            let seen = seen.lock().unwrap();
            let paths: Vec<&str> = seen.iter().map(|s| s.0.as_str()).collect();
            assert_eq!(
                paths,
                [
                    "/v3/workspaces",
                    "/v3/workspaces/mage/peers",
                    "/v3/workspaces/mage/sessions",
                    "/v3/workspaces/mage/sessions/mage-memory/messages",
                    "/v3/workspaces/mage/peers/me/search",
                ]
            );
            assert_eq!(seen[0].1, "Bearer k");
            assert_eq!(seen[3].2["messages"][0]["peer_id"], "me");
        }

        #[tokio::test]
        async fn a_missing_key_or_unknown_kind_is_said() {
            let mut s = settings("mem0", "http://127.0.0.1:9");
            s.api_key = None;
            assert!(
                Service::new(&s)
                    .err()
                    .unwrap()
                    .to_string()
                    .contains("api_key")
            );
            assert!(Service::new(&settings("letta", "http://127.0.0.1:9")).is_err());
            assert!(Service::new(&Settings::default()).unwrap().is_none());
        }
    }
}
