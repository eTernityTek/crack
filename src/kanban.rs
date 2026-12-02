//! MAGE's side of autokan (crates/autokan): where its data lives, and the client the
//! window's kanban views use. The client speaks autokan's JSON API either to a shared
//! server (`kanban_server` in the config, signed in with a token) or, by default, to
//! this machine's own boards: autokan running inside mage, signed in as the break
//! glass account, with requests handed to its router in process.

use serde::de::DeserializeOwned;
use serde_json::Value;

/// Autokan's settings: its `AUTOKAN_*` variables, with the data in mage's data
/// directory (`kanban/`) unless `AUTOKAN_DATA_DIR` says otherwise.
pub fn config() -> autokan::Config {
    let mut cfg = autokan::Config::from_env();
    if std::env::var_os("AUTOKAN_DATA_DIR").is_none() {
        cfg.data_dir = crate::config::data_dir().join("kanban");
    }
    cfg
}

#[derive(Clone)]
pub struct Client {
    kind: Kind,
    /// Where uploads and links point: the server's address, or empty for local.
    pub base: String,
}

#[derive(Clone)]
enum Kind {
    Local {
        app: axum::Router,
        token: String,
    },
    Remote {
        http: reqwest::Client,
        token: String,
    },
}

/// The local boards' client, started once per process.
pub async fn local() -> anyhow::Result<Client> {
    static LOCAL: tokio::sync::OnceCell<Client> = tokio::sync::OnceCell::const_new();
    LOCAL
        .get_or_try_init(|| async {
            let state = autokan::start(config()).await?;
            let app = autokan::router(state.clone());
            // One session, kept across runs (a new one only when it has ended).
            let mut client = Client {
                kind: Kind::Local {
                    app: app.clone(),
                    token: String::new(),
                },
                base: String::new(),
            };
            if let Some(token) = crate::store::get().kv("kanban:local-token") {
                client.kind = Kind::Local {
                    app: app.clone(),
                    token,
                };
                if client.get::<Value>("/api/v1/me").await.is_ok() {
                    return Ok(client);
                }
            }
            let token = autokan::api::local_session(&state).await?;
            crate::store::get().set_kv("kanban:local-token", token.clone());
            client.kind = Kind::Local { app, token };
            Ok(client)
        })
        .await
        .cloned()
}

/// A client for a shared server, with a token from signing in.
pub fn remote(base: &str, token: &str) -> anyhow::Result<Client> {
    Ok(Client {
        kind: Kind::Remote {
            http: crate::workspace::http_client()?,
            token: token.to_owned(),
        },
        base: base.trim_end_matches('/').to_owned(),
    })
}

/// The client the window uses: the configured server's (when signed in to it), else
/// the local boards'.
pub async fn connect(server: Option<&str>) -> anyhow::Result<Client> {
    match server.filter(|s| !s.trim().is_empty()) {
        Some(server) => {
            let token = crate::store::get()
                .kv(&token_key(server))
                .ok_or_else(|| anyhow::anyhow!("sign in to {server} first"))?;
            remote(server, &token)
        }
        None => local().await,
    }
}

fn token_key(server: &str) -> String {
    format!("kanban:token:{}", server.trim_end_matches('/'))
}

/// Keeps the token for `server` (after signing in).
pub fn save_token(server: &str, token: &str) {
    crate::store::get().set_kv(&token_key(server), token.to_owned());
    crate::store::get().flush();
}

impl Client {
    pub async fn get<T: DeserializeOwned>(&self, path: &str) -> anyhow::Result<T> {
        self.call("GET", path, None).await
    }

    pub async fn send<T: DeserializeOwned>(
        &self,
        method: &str,
        path: &str,
        body: Value,
    ) -> anyhow::Result<T> {
        self.call(method, path, Some(body)).await
    }

    /// For calls whose answer doesn't matter beyond success.
    pub async fn act(&self, method: &str, path: &str, body: Value) -> anyhow::Result<()> {
        self.call::<Value>(method, path, Some(body))
            .await
            .map(|_| ())
    }

    async fn call<T: DeserializeOwned>(
        &self,
        method: &str,
        path: &str,
        body: Option<Value>,
    ) -> anyhow::Result<T> {
        let body = body.map(|b| ("application/json".to_owned(), b.to_string().into_bytes()));
        Ok(serde_json::from_slice(
            &self.raw(method, path, body).await?,
        )?)
    }

    /// A file attached to a card (`id` from its `/uploads/<id>` link).
    pub async fn file(&self, id: &str) -> anyhow::Result<Vec<u8>> {
        self.raw("GET", &format!("/uploads/{id}"), None).await
    }

    /// Attaches a file to `board`; returns the Markdown that shows or links it.
    pub async fn upload(
        &self,
        board: i64,
        filename: &str,
        bytes: Vec<u8>,
    ) -> anyhow::Result<String> {
        let boundary = format!("mage-{}", uuid::Uuid::new_v4().simple());
        let name = filename.replace(['"', '\r', '\n'], "_");
        let mut body = format!(
            "--{boundary}\r\ncontent-disposition: form-data; name=\"file\"; filename=\"{name}\"\r\ncontent-type: application/octet-stream\r\n\r\n"
        )
        .into_bytes();
        body.extend_from_slice(&bytes);
        body.extend_from_slice(format!("\r\n--{boundary}--\r\n").as_bytes());
        let answer = self
            .raw(
                "POST",
                &format!("/boards/{board}/uploads"),
                Some((format!("multipart/form-data; boundary={boundary}"), body)),
            )
            .await?;
        let answer: Value = serde_json::from_slice(&answer)?;
        Ok(answer["markdown"].as_str().unwrap_or_default().to_owned())
    }

    /// Sends a request with an optional (content type, body); the answer's bytes, or its
    /// error.
    async fn raw(
        &self,
        method: &str,
        path: &str,
        body: Option<(String, Vec<u8>)>,
    ) -> anyhow::Result<Vec<u8>> {
        let (status, bytes) = match &self.kind {
            Kind::Local { app, token } => {
                use tower::ServiceExt;
                let mut request = axum::http::Request::builder()
                    .method(method)
                    .uri(path)
                    .header("authorization", format!("Bearer {token}"));
                let body = match body {
                    Some((kind, bytes)) => {
                        request = request.header("content-type", kind);
                        axum::body::Body::from(bytes)
                    }
                    None => axum::body::Body::empty(),
                };
                let response = app.clone().oneshot(request.body(body)?).await?;
                let status = response.status().as_u16();
                (
                    status,
                    axum::body::to_bytes(response.into_body(), 256 << 20)
                        .await?
                        .to_vec(),
                )
            }
            Kind::Remote { http, token } => {
                let method = reqwest::Method::from_bytes(method.as_bytes())?;
                let mut request = http
                    .request(method, format!("{}{path}", self.base))
                    .bearer_auth(token);
                if let Some((kind, bytes)) = body {
                    request = request.header("content-type", kind).body(bytes);
                }
                let response = request
                    .timeout(std::time::Duration::from_secs(300))
                    .send()
                    .await?;
                let status = response.status().as_u16();
                (status, response.bytes().await?.to_vec())
            }
        };
        if !(200..300).contains(&status) {
            let text = String::from_utf8_lossy(&bytes).trim().to_owned();
            anyhow::bail!(match status {
                401 => "Signed out of the kanban: sign in again".to_owned(),
                403 =>
                    if text.is_empty() {
                        "You don't have permission to do that".to_owned()
                    } else {
                        text
                    },
                _ if text.is_empty() => format!("the kanban answered {status}"),
                _ => text,
            });
        }
        Ok(bytes)
    }
}

/// Signs in to a shared server with a password (`password` for the break glass
/// account, `ldap` for the directory); keeps the token.
pub async fn sign_in(
    server: &str,
    method: &str,
    username: &str,
    password: &str,
) -> anyhow::Result<()> {
    let http = crate::workspace::http_client()?;
    let response = http
        .post(format!("{}/api/v1/login", server.trim_end_matches('/')))
        .json(&serde_json::json!({"method": method, "username": username, "password": password}))
        .send()
        .await?;
    let status = response.status();
    let text = response.text().await?;
    anyhow::ensure!(
        status.is_success(),
        "{}",
        if text.trim().is_empty() {
            format!("sign-in failed ({status})")
        } else {
            text
        }
    );
    let token: Value = serde_json::from_str(&text)?;
    save_token(server, token["token"].as_str().unwrap_or_default());
    Ok(())
}

/// Single sign-on through the browser: opens the server's sign-in page and waits (up to
/// ten minutes) for it to hand a token to a localhost callback; keeps the token.
pub async fn sign_in_browser(server: &str, open: impl FnOnce(String)) -> anyhow::Result<()> {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let port = listener.local_addr()?.port();
    let state = uuid::Uuid::new_v4().simple().to_string();
    open(format!(
        "{}/api/v1/auth/native?port={port}&state={state}",
        server.trim_end_matches('/')
    ));
    let wait = async {
        loop {
            let (mut socket, _) = listener.accept().await?;
            let mut buffer = vec![0u8; 8192];
            let n = socket.read(&mut buffer).await?;
            let request = String::from_utf8_lossy(&buffer[..n]).to_string();
            let target = request
                .split_whitespace()
                .nth(1)
                .unwrap_or_default()
                .to_owned();
            let url = reqwest::Url::parse(&format!("http://127.0.0.1{target}"))?;
            let query: std::collections::HashMap<_, _> = url.query_pairs().into_owned().collect();
            let answer = |text: &str| {
                format!(
                    "HTTP/1.1 200 OK\r\ncontent-type: text/html; charset=utf-8\r\nconnection: close\r\n\r\n<!doctype html><title>mage</title><p style=\"font-family:sans-serif\">{text}</p>"
                )
            };
            if url.path() == "/callback"
                && query.get("state") == Some(&state)
                && let Some(token) = query.get("token").filter(|t| !t.is_empty())
            {
                socket
                    .write_all(answer("mage is signed in. You can close this tab.").as_bytes())
                    .await?;
                return anyhow::Ok(token.clone());
            }
            socket
                .write_all(answer("This isn't the sign-in mage is waiting for.").as_bytes())
                .await?;
        }
    };
    let token = tokio::time::timeout(std::time::Duration::from_secs(600), wait)
        .await
        .map_err(|_| anyhow::anyhow!("signing in took longer than ten minutes"))??;
    save_token(server, &token);
    Ok(())
}

/// The `kanban` tool: the boards the window shows, for the agent to read and work
/// through (Send To Agent names the board and its cards in the prompt).
pub fn spec() -> crate::providers::ToolSpec {
    crate::providers::ToolSpec {
        name: "kanban".into(),
        description: "The kanban boards in mage's window (autokan), shared with the user. `boards` lists them; \
            `list` shows a board's columns and cards; `read` shows a card in full with its comments; `add` puts a \
            new card in a column; `move` a card to another column when its work starts or is done; `comment` on a \
            card with progress or questions; `update` its title or description."
            .into(),
        schema: serde_json::json!({"type": "object", "properties": {
            "action": {"type": "string", "enum": ["boards", "list", "read", "add", "move", "comment", "update"]},
            "board": {"type": "integer", "description": "The board's id (for list and add)."},
            "card": {"type": "integer", "description": "The card's id (for read, move, comment, update)."},
            "column": {"type": "string", "description": "A column's name (for add and move)."},
            "title": {"type": "string"},
            "description": {"type": "string", "description": "Markdown."},
            "body": {"type": "string", "description": "The comment (Markdown)."}
        }, "required": ["action"]}),
    }
}

/// Runs the `kanban` tool against the configured server, or this computer's boards.
pub async fn tool(input: &Value, server: Option<&str>) -> anyhow::Result<String> {
    run(&connect(server).await?, input).await
}

async fn run(client: &Client, input: &Value) -> anyhow::Result<String> {
    use autokan::actions::boards::BoardView;
    use autokan::actions::cards::CardDetail;
    use autokan::actions::org::TeamSummary;
    let id = |key: &str| {
        input[key]
            .as_i64()
            .ok_or_else(|| anyhow::anyhow!("which {key}? give its id as `{key}`"))
    };
    let text = |key: &str| input[key].as_str().map(str::trim).filter(|t| !t.is_empty());
    // A column of `board` by name, ignoring case.
    let column = |board: &BoardView| -> anyhow::Result<i64> {
        let name = text("column")
            .ok_or_else(|| anyhow::anyhow!("which column? give its name as `column`"))?;
        board
            .columns
            .iter()
            .find(|c| c.name.eq_ignore_ascii_case(name))
            .map(|c| c.id)
            .ok_or_else(|| {
                let names: Vec<&str> = board.columns.iter().map(|c| c.name.as_str()).collect();
                anyhow::anyhow!(
                    "board {} has no column \"{name}\" (it has: {})",
                    board.id,
                    names.join(", ")
                )
            })
    };
    match input["action"].as_str().unwrap_or("boards") {
        "boards" => {
            let home: Value = client.get("/api/v1/home").await?;
            let teams: Vec<TeamSummary> = serde_json::from_value(home["teams"].clone())?;
            let mut out = String::new();
            for team in &teams {
                for project in &team.projects {
                    for board in &project.boards {
                        out.push_str(&format!(
                            "board {}: {} / {} / {} ({} cards)\n",
                            board.id, team.name, project.name, board.name, board.cards
                        ));
                    }
                }
            }
            Ok(if out.is_empty() {
                "There are no boards yet.".into()
            } else {
                out.trim_end().to_owned()
            })
        }
        "list" => {
            let board: BoardView = client
                .get(&format!("/api/v1/boards/{}", id("board")?))
                .await?;
            Ok(render_board(&board))
        }
        "read" => {
            let card: CardDetail = client
                .get(&format!("/api/v1/cards/{}", id("card")?))
                .await?;
            Ok(render_card(&card))
        }
        "add" => {
            let board: BoardView = client
                .get(&format!("/api/v1/boards/{}", id("board")?))
                .await?;
            let column = column(&board)?;
            let title = text("title").ok_or_else(|| anyhow::anyhow!("a card needs a `title`"))?;
            let made: Value = client
                .send(
                    "POST",
                    &format!("/api/v1/columns/{column}/cards"),
                    serde_json::json!({"title": title, "description": text("description").unwrap_or_default()}),
                )
                .await?;
            Ok(format!(
                "Added card #{} \"{title}\" to board {}.",
                made["id"], board.id
            ))
        }
        "move" => {
            let card: CardDetail = client
                .get(&format!("/api/v1/cards/{}", id("card")?))
                .await?;
            let board: BoardView = client
                .get(&format!("/api/v1/boards/{}", card.board_id))
                .await?;
            let to = column(&board)?;
            client
                .act(
                    "POST",
                    &format!("/api/v1/cards/{}/move", card.id),
                    serde_json::json!({"column_id": to}),
                )
                .await?;
            let name = board
                .columns
                .iter()
                .find(|c| c.id == to)
                .map(|c| c.name.as_str())
                .unwrap_or_default();
            Ok(format!(
                "Moved #{} \"{}\" from {} to {name}.",
                card.id, card.title, card.column_name
            ))
        }
        "comment" => {
            let card = id("card")?;
            let body = text("body").ok_or_else(|| anyhow::anyhow!("a comment needs a `body`"))?;
            client
                .act(
                    "POST",
                    &format!("/api/v1/cards/{card}/comments"),
                    serde_json::json!({"body": body}),
                )
                .await?;
            Ok(format!("Commented on #{card}."))
        }
        "update" => {
            let card = id("card")?;
            let (title, description) = (input["title"].as_str(), input["description"].as_str());
            anyhow::ensure!(
                title.is_some() || description.is_some(),
                "give a new `title` or `description`"
            );
            client
                .act(
                    "PUT",
                    &format!("/api/v1/cards/{card}"),
                    serde_json::json!({"title": title, "description": description}),
                )
                .await?;
            Ok(format!("Updated #{card}."))
        }
        other => anyhow::bail!("unknown action \"{other}\""),
    }
}

/// A board as text: each column with its cards.
fn render_board(board: &autokan::actions::boards::BoardView) -> String {
    let mut out = format!(
        "{} / {} / {} (board {})\n",
        board.team_name, board.project_name, board.name, board.id
    );
    for column in &board.columns {
        let cards: Vec<_> = board
            .cards
            .iter()
            .filter(|c| c.column_id == column.id)
            .collect();
        out.push_str(&format!("\n{} ({})\n", column.name, cards.len()));
        for card in cards {
            let mut line = format!("  #{} {}", card.id, card.title);
            if !card.labels.is_empty() {
                let labels: Vec<&str> = card.labels.iter().map(|l| l.name.as_str()).collect();
                line.push_str(&format!(" [{}]", labels.join(", ")));
            }
            if !card.assignees.is_empty() {
                let people: Vec<&str> = card
                    .assignees
                    .iter()
                    .map(|p| p.display_name.as_str())
                    .collect();
                line.push_str(&format!(" (assigned: {})", people.join(", ")));
            }
            if card.comment_count > 0 {
                line.push_str(&format!(" · {} comments", card.comment_count));
            }
            out.push_str(&line);
            out.push('\n');
        }
    }
    out.trim_end().to_owned()
}

/// A card as text: where it is, its description and its comments.
fn render_card(card: &autokan::actions::cards::CardDetail) -> String {
    let mut out = format!(
        "#{} {}\nColumn: {} (board {})\n",
        card.id, card.title, card.column_name, card.board_id
    );
    if !card.labels.is_empty() {
        let labels: Vec<&str> = card.labels.iter().map(|l| l.name.as_str()).collect();
        out.push_str(&format!("Labels: {}\n", labels.join(", ")));
    }
    if !card.assignees.is_empty() {
        let people: Vec<&str> = card
            .assignees
            .iter()
            .map(|p| p.display_name.as_str())
            .collect();
        out.push_str(&format!("Assigned: {}\n", people.join(", ")));
    }
    out.push_str(&format!(
        "Opened by {} on {}\n\n",
        card.author.as_deref().unwrap_or("a former user"),
        card.created_at
    ));
    out.push_str(if card.description.trim().is_empty() {
        "(No description.)"
    } else {
        card.description.trim()
    });
    out.push('\n');
    for comment in &card.comments {
        out.push_str(&format!(
            "\n--- {} on {}\n{}\n",
            comment.author.as_deref().unwrap_or("a former user"),
            comment.created_at,
            comment.body.trim()
        ));
    }
    out.trim_end().to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// A client for fresh boards in a temporary directory, signed in as break glass.
    async fn fresh() -> (Client, std::path::PathBuf) {
        let dir =
            std::env::temp_dir().join(format!("mage-kanban-{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(&dir).unwrap();
        let mut cfg = autokan::Config::from_env();
        cfg.data_dir = dir.clone();
        let state = autokan::start(cfg).await.unwrap();
        let token = autokan::api::local_session(&state).await.unwrap();
        let client = Client {
            kind: Kind::Local {
                app: autokan::router(state),
                token,
            },
            base: String::new(),
        };
        (client, dir)
    }

    #[tokio::test]
    async fn files_go_up_and_come_back() {
        let (client, dir) = fresh().await;
        let team: Value = client
            .send("POST", "/api/v1/teams", json!({"name": "T"}))
            .await
            .unwrap();
        let project: Value = client
            .send(
                "POST",
                &format!("/api/v1/teams/{}/projects", team["id"]),
                json!({"name": "P"}),
            )
            .await
            .unwrap();
        let board: Value = client
            .send(
                "POST",
                &format!("/api/v1/projects/{}/boards", project["id"]),
                json!({"name": "B"}),
            )
            .await
            .unwrap();
        let png = b"\x89PNG\r\n\x1a\nnot really".to_vec();
        let markdown = client
            .upload(board["id"].as_i64().unwrap(), "shot.png", png.clone())
            .await
            .unwrap();
        assert!(
            markdown.starts_with("![shot.png](/uploads/") && markdown.ends_with(".png)"),
            "{markdown}"
        );
        let id = markdown
            .split("/uploads/")
            .nth(1)
            .unwrap()
            .trim_end_matches(')');
        assert_eq!(client.file(id).await.unwrap(), png);
        // Unknown kinds of file are refused with the reason.
        let refused = client
            .upload(board["id"].as_i64().unwrap(), "tool.exe", vec![1])
            .await
            .unwrap_err();
        assert!(
            refused.to_string().contains("Unsupported file type"),
            "{refused}"
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn the_kanban_reaches_the_internet_only_in_builds_with_cloud() {
        assert_eq!(autokan::net::INTERNET, cfg!(feature = "cloud"));
    }

    #[tokio::test]
    async fn the_tool_reads_and_works_through_a_board() {
        let (client, dir) = fresh().await;
        assert_eq!(
            run(&client, &json!({"action": "boards"})).await.unwrap(),
            "There are no boards yet."
        );
        let team: Value = client
            .send("POST", "/api/v1/teams", json!({"name": "Platform"}))
            .await
            .unwrap();
        let project: Value = client
            .send(
                "POST",
                &format!("/api/v1/teams/{}/projects", team["id"]),
                json!({"name": "MAGE"}),
            )
            .await
            .unwrap();
        let board: Value = client
            .send(
                "POST",
                &format!("/api/v1/projects/{}/boards", project["id"]),
                json!({"name": "Release"}),
            )
            .await
            .unwrap();
        let board = board["id"].as_i64().unwrap();

        let boards = run(&client, &json!({"action": "boards"})).await.unwrap();
        assert_eq!(
            boards,
            format!("board {board}: Platform / MAGE / Release (0 cards)")
        );

        let added = run(&client, &json!({"action": "add", "board": board, "column": "todo", "title": "Fix the login test", "description": "Flaky on CI."}))
            .await
            .unwrap();
        let card: i64 = added
            .split('#')
            .nth(1)
            .unwrap()
            .split(' ')
            .next()
            .unwrap()
            .parse()
            .unwrap();
        run(
            &client,
            &json!({"action": "move", "card": card, "column": "In progress"}),
        )
        .await
        .unwrap();
        run(
            &client,
            &json!({"action": "comment", "card": card, "body": "Started; it's a race."}),
        )
        .await
        .unwrap();

        let listed = run(&client, &json!({"action": "list", "board": board}))
            .await
            .unwrap();
        assert!(
            listed.contains("Todo (0)")
                && listed.contains(&format!(
                    "In Progress (1)\n  #{card} Fix the login test · 1 comments"
                )),
            "{listed}"
        );
        let read = run(&client, &json!({"action": "read", "card": card}))
            .await
            .unwrap();
        assert!(
            read.contains("Column: In Progress")
                && read.contains("Flaky on CI.")
                && read.contains("Started; it's a race."),
            "{read}"
        );

        // Mistakes say what would have worked.
        let wrong = run(
            &client,
            &json!({"action": "move", "card": card, "column": "Doing"}),
        )
        .await
        .unwrap_err()
        .to_string();
        assert!(
            wrong.contains("no column \"Doing\"") && wrong.contains("Human Review"),
            "{wrong}"
        );
        assert!(run(&client, &json!({"action": "read"})).await.is_err());
        let _ = std::fs::remove_dir_all(dir);
    }
}
