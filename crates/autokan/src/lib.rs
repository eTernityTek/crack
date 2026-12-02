//! Autokan: a self-hosted kanban with single sign-on, group-based RBAC and board
//! agents. MAGE uses it as a library: its boards show natively in mage's window, and
//! `mage kanban serve` runs this server for browsers and other mage clients.

pub mod actions;
pub mod agent;
pub mod api;
pub mod auth;
pub mod db;
pub mod error;
mod handlers;
pub mod jira;
mod ldap;
pub mod llm;
mod markdown;
pub mod net;
mod oidc;
pub mod ops;
pub mod perm;
mod saml;
pub mod sync;
mod tls;
mod views;

use std::path::PathBuf;
use std::sync::{Arc, Mutex};

pub struct Config {
    /// Externally visible base URL, used for the OIDC redirect URI and cookie security.
    pub public_url: String,
    pub bind: String,
    pub data_dir: PathBuf,
    pub max_upload_bytes: usize,
}

impl Config {
    /// The settings from `AUTOKAN_*` variables, with the defaults the README lists.
    pub fn from_env() -> Self {
        let var = |k: &str, d: &str| std::env::var(k).unwrap_or_else(|_| d.to_string());
        Config {
            public_url: var("AUTOKAN_PUBLIC_URL", "http://localhost:3000")
                .trim_end_matches('/')
                .to_string(),
            bind: var("AUTOKAN_BIND", "127.0.0.1:3000"),
            data_dir: PathBuf::from(var("AUTOKAN_DATA_DIR", "data")),
            max_upload_bytes: var("AUTOKAN_MAX_UPLOAD_MB", "200")
                .parse::<usize>()
                .unwrap_or(200)
                * 1024
                * 1024,
        }
    }
}

#[derive(Clone)]
pub struct AppState {
    pub db: db::Db,
    pub cfg: Arc<Config>,
    pub http: reqwest::Client,
    pub throttle: Arc<Mutex<auth::Throttle>>,
    pub ldap_throttle: Arc<Mutex<auth::KeyedThrottle>>,
    /// Asks the background worker to sync a board with GitHub / GitLab soon.
    pub sync: sync::SyncHandle,
    /// Serializes updates to Jira so the same comment is never posted twice.
    pub jira_lock: Arc<tokio::sync::Mutex<()>>,
}

impl AppState {
    pub fn uploads_dir(&self) -> PathBuf {
        self.cfg.data_dir.join("uploads")
    }
}

/// The database the settings name: `AUTOKAN_DATABASE_URL`, else SQLite in the data
/// directory.
pub async fn open_db(cfg: &Config) -> anyhow::Result<db::Db> {
    std::fs::create_dir_all(cfg.data_dir.join("uploads"))?;
    let database_url = std::env::var("AUTOKAN_DATABASE_URL")
        .ok()
        .filter(|u| !u.trim().is_empty())
        .unwrap_or_else(|| format!("sqlite://{}", cfg.data_dir.join("autokan.db").display()));
    let db = db::connect(&database_url).await?;
    tracing::info!("database: {}", db::Conn::dialect(&db).name());
    Ok(db)
}

/// Opens the database (creating the schema and the break glass account when they're
/// new) and starts the background sync worker: everything the server and mage's
/// window share.
pub async fn start(cfg: Config) -> anyhow::Result<AppState> {
    let db = open_db(&cfg).await?;
    auth::ensure_breakglass(&db).await?;
    if db::column_exists(&db, "boards", "agent_base_url").await? {
        llm::migrate_legacy(&db).await?;
    }
    let (sync_handle, sync_requests) = sync::channel();
    let state = AppState {
        sync: sync_handle,
        jira_lock: Default::default(),
        db,
        http: net::guard(reqwest::Client::builder())
            .connect_timeout(std::time::Duration::from_secs(15))
            .build()?,
        throttle: Default::default(),
        ldap_throttle: Default::default(),
        cfg: Arc::new(cfg),
    };
    sync::spawn(state.clone(), sync_requests);
    Ok(state)
}

/// Everything autokan serves: the web pages and the JSON API. MAGE's window sends its
/// requests to this in process for local boards.
pub fn router(state: AppState) -> axum::Router {
    handlers::router(state.clone()).layer(axum::middleware::from_fn_with_state(
        state,
        auth::origin_guard,
    ))
}

/// Serves the web UI on the configured address until the process stops.
pub async fn serve(state: AppState) -> anyhow::Result<()> {
    let app = router(state.clone()).layer(tower_http::trace::TraceLayer::new_for_http());
    let listener = tokio::net::TcpListener::bind(&state.cfg.bind).await?;
    tracing::info!(
        "autokan listening on http://{} (public URL {})",
        state.cfg.bind,
        state.cfg.public_url
    );
    axum::serve(listener, app).await?;
    Ok(())
}

/// A new break glass password (the account is signed out everywhere): its username and
/// password.
pub async fn reset_breakglass(cfg: &Config) -> anyhow::Result<(String, String)> {
    let db = open_db(cfg).await?;
    auth::reset_breakglass(&db).await
}

/// For container health checks (the image has no shell or curl): whether the server on
/// this machine answers `/healthz`.
pub async fn healthcheck(cfg: &Config) -> bool {
    let port = cfg.bind.rsplit(':').next().unwrap_or("3000");
    reqwest::Client::new()
        .get(format!("http://127.0.0.1:{port}/healthz"))
        .timeout(std::time::Duration::from_secs(5))
        .send()
        .await
        .is_ok_and(|r| r.status().is_success())
}
