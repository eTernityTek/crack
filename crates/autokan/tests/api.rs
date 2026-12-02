//! The JSON API, driven the way mage's window drives it: requests sent to the router in
//! process with a bearer token, against a fresh SQLite database.

use axum::body::Body;
use axum::http::{Method, Request, StatusCode};
use serde_json::{json, Value};
use tower::ServiceExt;

struct Server {
    app: axum::Router,
    state: autokan::AppState,
    _dir: TempDir,
}

struct TempDir(std::path::PathBuf);

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

async fn server() -> Server {
    let dir = std::env::temp_dir().join(format!(
        "autokan-api-{}-{}",
        std::process::id(),
        uuid::Uuid::new_v4().simple()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let cfg = autokan::Config {
        public_url: "http://localhost:3000".into(),
        bind: "127.0.0.1:0".into(),
        data_dir: dir.clone(),
        max_upload_bytes: 1 << 20,
    };
    let state = autokan::start(cfg).await.unwrap();
    Server {
        app: autokan::router(state.clone()),
        state,
        _dir: TempDir(dir),
    }
}

impl Server {
    async fn call(
        &self,
        token: &str,
        method: Method,
        path: &str,
        body: Option<Value>,
    ) -> (StatusCode, Value) {
        let mut request = Request::builder()
            .method(method)
            .uri(path)
            .header("authorization", format!("Bearer {token}"));
        let body = match body {
            Some(b) => {
                request = request.header("content-type", "application/json");
                Body::from(b.to_string())
            }
            None => Body::empty(),
        };
        let response = self
            .app
            .clone()
            .oneshot(request.body(body).unwrap())
            .await
            .unwrap();
        let status = response.status();
        let bytes = axum::body::to_bytes(response.into_body(), 1 << 20)
            .await
            .unwrap();
        let value = serde_json::from_slice(&bytes)
            .unwrap_or_else(|_| json!(String::from_utf8_lossy(&bytes)));
        (status, value)
    }

    async fn get(&self, token: &str, path: &str) -> Value {
        let (status, value) = self.call(token, Method::GET, path, None).await;
        assert_eq!(status, StatusCode::OK, "GET {path}: {value}");
        value
    }

    async fn send(&self, token: &str, method: Method, path: &str, body: Value) -> Value {
        let (status, value) = self.call(token, method.clone(), path, Some(body)).await;
        assert_eq!(status, StatusCode::OK, "{method} {path}: {value}");
        value
    }

    /// An ordinary (directory) user and a session for them.
    async fn user(&self, name: &str) -> (i64, String) {
        let id = autokan::auth::upsert_external_user(
            &self.state.db,
            "ldap",
            &format!("ldap|{name}"),
            name,
            name,
            None,
            &[],
        )
        .await
        .unwrap();
        (
            id,
            autokan::auth::new_session(&self.state, id, 1)
                .await
                .unwrap(),
        )
    }
}

#[tokio::test]
async fn the_break_glass_account_builds_a_board_and_works_its_cards() {
    let s = server().await;
    let root = autokan::api::local_session(&s.state).await.unwrap();
    let me = s.get(&root, "/api/v1/me").await;
    assert_eq!(me["breakglass"], true);

    let team = s
        .send(
            &root,
            Method::POST,
            "/api/v1/teams",
            json!({"name": "Platform"}),
        )
        .await["id"]
        .as_i64()
        .unwrap();
    let project = s
        .send(
            &root,
            Method::POST,
            &format!("/api/v1/teams/{team}/projects"),
            json!({"name": "MAGE"}),
        )
        .await["id"]
        .as_i64()
        .unwrap();
    let board = s
        .send(
            &root,
            Method::POST,
            &format!("/api/v1/projects/{project}/boards"),
            json!({"name": "Release"}),
        )
        .await["id"]
        .as_i64()
        .unwrap();
    let home = s.get(&root, "/api/v1/home").await;
    assert_eq!(
        home["teams"][0]["projects"][0]["boards"][0]["name"],
        "Release"
    );

    let view = s.get(&root, &format!("/api/v1/boards/{board}")).await;
    let columns: Vec<&str> = view["columns"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c["name"].as_str().unwrap())
        .collect();
    assert_eq!(columns, ["Todo", "In Progress", "Human Review", "Done"]);
    let (todo, doing) = (
        view["columns"][0]["id"].as_i64().unwrap(),
        view["columns"][1]["id"].as_i64().unwrap(),
    );

    let card = s
        .send(
            &root,
            Method::POST,
            &format!("/api/v1/columns/{todo}/cards"),
            json!({"title": "Ship autokan in mage"}),
        )
        .await["id"]
        .as_i64()
        .unwrap();
    s.send(
        &root,
        Method::PUT,
        &format!("/api/v1/cards/{card}"),
        json!({"description": "Natively."}),
    )
    .await;
    s.send(
        &root,
        Method::POST,
        &format!("/api/v1/cards/{card}/move"),
        json!({"column_id": doing}),
    )
    .await;
    let label = s
        .send(
            &root,
            Method::POST,
            &format!("/api/v1/boards/{board}/labels"),
            json!({"name": "urgent", "color": "red"}),
        )
        .await["id"]
        .as_i64()
        .unwrap();
    s.call(
        &root,
        Method::PUT,
        &format!("/api/v1/cards/{card}/labels/{label}"),
        None,
    )
    .await;
    s.send(
        &root,
        Method::POST,
        &format!("/api/v1/cards/{card}/comments"),
        json!({"body": "On it."}),
    )
    .await;

    let detail = s.get(&root, &format!("/api/v1/cards/{card}")).await;
    assert_eq!(detail["column_name"], "In Progress");
    assert_eq!(detail["description"], "Natively.");
    assert_eq!(detail["labels"][0]["name"], "urgent");
    assert_eq!(detail["comments"][0]["body"], "On it.");
    assert_eq!(detail["comments"][0]["mine"], true);
    let jira = s.get(&root, &format!("/api/v1/cards/{card}/jira")).await;
    assert_eq!(jira["enabled"], false);

    let settings = s
        .get(&root, &format!("/api/v1/boards/{board}/settings"))
        .await;
    assert_eq!(settings["name"], "Release");
    assert!(settings["label_colors"].as_array().unwrap().len() > 3);
}

#[tokio::test]
async fn people_only_do_what_their_project_switches_allow() {
    let s = server().await;
    let root = autokan::api::local_session(&s.state).await.unwrap();
    let team = s
        .send(&root, Method::POST, "/api/v1/teams", json!({"name": "Ops"}))
        .await["id"]
        .as_i64()
        .unwrap();
    let project = s
        .send(
            &root,
            Method::POST,
            &format!("/api/v1/teams/{team}/projects"),
            json!({"name": "Infra"}),
        )
        .await["id"]
        .as_i64()
        .unwrap();
    let board = s
        .send(
            &root,
            Method::POST,
            &format!("/api/v1/projects/{project}/boards"),
            json!({"name": "Oncall"}),
        )
        .await["id"]
        .as_i64()
        .unwrap();
    let todo = s.get(&root, &format!("/api/v1/boards/{board}")).await["columns"][0]["id"]
        .as_i64()
        .unwrap();
    let theirs = s
        .send(
            &root,
            Method::POST,
            &format!("/api/v1/columns/{todo}/cards"),
            json!({"title": "Root's card"}),
        )
        .await["id"]
        .as_i64()
        .unwrap();

    let (ana, ana_token) = s.user("ana").await;
    // Not on the team: the board is hidden.
    let (status, _) = s
        .call(
            &ana_token,
            Method::GET,
            &format!("/api/v1/boards/{board}"),
            None,
        )
        .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    // On the team: they can see it, and joining lets them make and edit their own cards only.
    s.send(
        &root,
        Method::PUT,
        &format!("/api/v1/teams/{team}/members/{ana}"),
        json!({"role": "member"}),
    )
    .await;
    let view = s.get(&ana_token, &format!("/api/v1/boards/{board}")).await;
    assert_eq!(view["access"]["create_cards"], false);
    s.call(
        &ana_token,
        Method::POST,
        &format!("/api/v1/projects/{project}/join"),
        None,
    )
    .await;
    let mine = s
        .send(
            &ana_token,
            Method::POST,
            &format!("/api/v1/columns/{todo}/cards"),
            json!({"title": "Ana's card"}),
        )
        .await["id"]
        .as_i64()
        .unwrap();
    s.send(
        &ana_token,
        Method::PUT,
        &format!("/api/v1/cards/{mine}"),
        json!({"title": "Ana's card, edited"}),
    )
    .await;
    let (status, _) = s
        .call(
            &ana_token,
            Method::PUT,
            &format!("/api/v1/cards/{theirs}"),
            Some(json!({"title": "no"})),
        )
        .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "someone else's card");
    let view = s.get(&ana_token, &format!("/api/v1/boards/{board}")).await;
    let editable: Vec<(String, bool)> = view["cards"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| {
            (
                c["title"].as_str().unwrap().to_owned(),
                c["editable"].as_bool().unwrap(),
            )
        })
        .collect();
    assert!(
        editable.contains(&("Ana's card, edited".into(), true))
            && editable.contains(&("Root's card".into(), false))
    );
    // Managing columns needs the Manage switch.
    let (status, _) = s
        .call(
            &ana_token,
            Method::POST,
            &format!("/api/v1/boards/{board}/columns"),
            Some(json!({"name": "x"})),
        )
        .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let switches = json!({"manage": true, "create_cards": true, "comment": true, "edit_own": true, "edit_all": false});
    s.send(
        &root,
        Method::PUT,
        &format!("/api/v1/projects/{project}/members/{ana}"),
        switches,
    )
    .await;
    s.send(
        &ana_token,
        Method::POST,
        &format!("/api/v1/boards/{board}/columns"),
        json!({"name": "Blocked"}),
    )
    .await;
}

#[tokio::test]
async fn signing_in_gives_a_token_and_signing_out_ends_it() {
    let s = server().await;
    let (status, _) = s.call("nope", Method::GET, "/api/v1/me", None).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    let methods = s.get("", "/api/v1/auth/methods").await;
    assert_eq!(
        (methods["password"].as_bool(), methods["oidc"].as_bool()),
        (Some(true), Some(false))
    );
    let (status, _) = s
        .call(
            "",
            Method::POST,
            "/api/v1/login",
            Some(json!({"method": "password", "username": "breakglass", "password": "wrong"})),
        )
        .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    // A known password, as mage's tests set it.
    let (id,): (i64,) = autokan::db::query_as("SELECT id FROM users WHERE kind = 'breakglass'")
        .fetch_one(&s.state.db)
        .await
        .unwrap();
    autokan::auth::set_password(&s.state.db, id, "correct horse")
        .await
        .unwrap();
    let signed_in = s
        .send(
            "",
            Method::POST,
            "/api/v1/login",
            json!({"method": "password", "username": "breakglass", "password": "correct horse"}),
        )
        .await;
    let token = signed_in["token"].as_str().unwrap().to_owned();
    assert_eq!(s.get(&token, "/api/v1/me").await["username"], "breakglass");
    s.call(&token, Method::POST, "/api/v1/logout", None).await;
    let (status, _) = s.call(&token, Method::GET, "/api/v1/me", None).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn admins_see_settings_without_secrets_and_save_them() {
    let s = server().await;
    let root = autokan::api::local_session(&s.state).await.unwrap();
    let (_, ana_token) = s.user("ana").await;
    let (status, _) = s.call(&ana_token, Method::GET, "/api/v1/admin", None).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "no admin permission");

    // A service, its key stored but never shown back. Builds that stay off the internet
    // only take one on this network.
    let service = json!({"name": "Claude", "kind": "anthropic", "api_key": "sk-secret", "models": "claude-opus-5-5\nclaude-sonnet-5-5", "enabled": "on"});
    let mut service = service;
    if !autokan::net::INTERNET {
        let refused = s
            .call(
                &root,
                Method::POST,
                "/api/v1/admin/services",
                Some(service.clone()),
            )
            .await;
        assert_eq!(refused.0, StatusCode::BAD_REQUEST, "{}", refused.1);
        service["base_url"] = json!("http://models.internal:8080");
    }
    let saved = s
        .send(&root, Method::POST, "/api/v1/admin/services", service)
        .await;
    assert_eq!(saved["ok"], true, "{saved}");
    let overview = s.get(&root, "/api/v1/admin").await;
    let service = &overview["agent"]["services"][0];
    assert_eq!(
        (
            service["has_api_key"].as_bool(),
            service["models"][1].as_str()
        ),
        (Some(true), Some("claude-sonnet-5-5"))
    );
    assert!(!overview.to_string().contains("sk-secret"));

    // A role with a permission, mapped to a group.
    s.send(
        &root,
        Method::POST,
        "/api/v1/admin/roles",
        json!({"name": "Leads"}),
    )
    .await;
    let role = s.get(&root, "/api/v1/admin").await["rbac"]["roles"][0]["id"]
        .as_i64()
        .unwrap();
    s.send(
        &root,
        Method::PUT,
        &format!("/api/v1/admin/roles/{role}"),
        json!({"name": "Leads", "perms": ["teams.create", "nonsense"]}),
    )
    .await;
    s.send(
        &root,
        Method::POST,
        "/api/v1/admin/mappings",
        json!({"group_name": "leads", "role_id": role}),
    )
    .await;
    let rbac = &s.get(&root, "/api/v1/admin").await["rbac"];
    assert_eq!(
        rbac["roles"][0]["permissions"],
        json!(["teams.create"]),
        "unknown permissions dropped"
    );
    assert_eq!(rbac["mappings"][0]["group_name"], "leads");

    // OIDC that can't be reached is saved but left off, with why.
    let oidc = s
        .send(&root, Method::PUT, "/api/v1/admin/oidc", json!({"issuer": "http://127.0.0.1:9/", "client_id": "mage", "client_secret": "shh", "enabled": "on"}))
        .await;
    assert_eq!(oidc["ok"], false, "{oidc}");
    let overview = s.get(&root, "/api/v1/admin").await;
    assert_eq!(
        (
            overview["oidc"]["enabled"].as_bool(),
            overview["oidc"]["has_client_secret"].as_bool()
        ),
        (Some(false), Some(true))
    );
    assert!(!overview.to_string().contains("\"shh\""));
}
