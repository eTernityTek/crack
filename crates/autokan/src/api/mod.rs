//! The JSON API, for native clients: mage's window talks to a shared server through
//! it, and to its own local boards the same way (in process, signed in as the break glass
//! account). Requests carry a session token as `Authorization: Bearer`; the same
//! permission checks and operations as the web pages apply.

mod admin;
mod boards;
mod cards;
mod org;

use crate::auth::{self, User};
use crate::error::{bad, Res};
use crate::{ldap, oidc, saml, AppState};
use axum::extract::{Query, State};
use axum::http::HeaderMap;
use axum::response::{IntoResponse, Redirect, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use axum_extra::extract::cookie::{Cookie, CookieJar};
use maud::html;
use serde::Deserialize;
use serde_json::{json, Value};

/// How long a native client's session lasts (it's renewed by signing in again).
const NATIVE_HOURS: i64 = 24 * 30;
const NATIVE_COOKIE: &str = "autokan_native";

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/api/v1/auth/methods", get(methods))
        .route("/api/v1/login", post(login))
        .route("/api/v1/logout", post(logout))
        .route("/api/v1/me", get(me))
        .route("/api/v1/auth/native", get(native_page).post(native_confirm))
        .merge(admin::router())
        .merge(org::router())
        .merge(boards::router())
        .merge(cards::router())
}

/// A session for the break glass account, for mage's own window on this machine.
pub async fn local_session(state: &AppState) -> anyhow::Result<String> {
    let (id,): (i64,) = crate::db::query_as("SELECT id FROM users WHERE kind = 'breakglass'")
        .fetch_optional(&state.db)
        .await?
        .ok_or_else(|| anyhow::anyhow!("there is no break glass account"))?;
    auth::new_session(state, id, NATIVE_HOURS).await
}

/// Which ways of signing in this server offers.
async fn methods(State(state): State<AppState>) -> Json<Value> {
    Json(json!({
        "password": true,
        "ldap": ldap::load_config(&state.db).await.usable(),
        "oidc": oidc::load_config(&state.db).await.usable(),
        "saml": saml::load_config(&state.db).await.usable(),
        "public_url": state.cfg.public_url,
    }))
}

#[derive(Deserialize)]
struct LoginBody {
    /// `password` (the break glass account) or `ldap`.
    method: String,
    username: String,
    password: String,
}

async fn login(State(state): State<AppState>, Json(body): Json<LoginBody>) -> Res<Response> {
    let signed_in = match body.method.as_str() {
        "password" => auth::password_sign_in(&state, &body.username, &body.password).await?,
        "ldap" => auth::ldap_sign_in(&state, &body.username, &body.password).await?,
        other => return Err(bad(format!("no sign-in method {other:?}"))),
    };
    match signed_in {
        Ok(user_id) => {
            let token = auth::new_session(&state, user_id, NATIVE_HOURS).await?;
            Ok(Json(json!({ "token": token })).into_response())
        }
        Err(message) => Ok((axum::http::StatusCode::UNAUTHORIZED, message).into_response()),
    }
}

async fn logout(State(state): State<AppState>, headers: HeaderMap) -> Res<Json<Value>> {
    if let Some(token) = auth::bearer(&headers) {
        auth::end_session(&state.db, &token).await?;
    }
    Ok(Json(json!({})))
}

pub(crate) fn user_json(user: &User) -> Value {
    let mut perms: Vec<&String> = user.perms.iter().collect();
    perms.sort();
    json!({
        "id": user.id,
        "kind": user.kind,
        "username": user.username,
        "display_name": user.display_name,
        "permissions": perms,
        "breakglass": user.is_breakglass(),
        "sees_admin": user.sees_admin(),
        "can_create_teams": user.has("teams.create"),
    })
}

async fn me(user: User) -> Json<Value> {
    Json(user_json(&user))
}

#[derive(Deserialize)]
struct NativeQuery {
    port: u16,
    state: String,
}

impl NativeQuery {
    fn check(&self) -> Res<()> {
        if self.port < 1024
            || self.state.is_empty()
            || self.state.len() > 64
            || !self.state.chars().all(|c| c.is_ascii_alphanumeric())
        {
            return Err(bad("this sign-in link isn't valid"));
        }
        Ok(())
    }
}

/// Single sign-on for mage's window: mage opens this in a browser, the person signs in
/// the usual way (OIDC, SAML, LDAP or password), confirms, and mage gets a session on
/// its localhost callback.
async fn native_page(
    State(state): State<AppState>,
    jar: CookieJar,
    user: Option<User>,
    Query(q): Query<NativeQuery>,
) -> Res<Response> {
    q.check()?;
    let Some(user) = user else {
        // Signed out: sign in first, then come back here (see `resume_native`).
        let cookie = state.cookie(NATIVE_COOKIE, format!("{}:{}", q.port, q.state), 600);
        return Ok((jar.add(cookie), Redirect::to("/login")).into_response());
    };
    let body = html! {
        div class="max-w-md mx-auto mt-16 card bg-base-200 shadow" {
            div class="card-body gap-4" {
                h1 class="card-title" { "Sign in mage on this computer?" }
                p { "mage is asking to use your boards as " b { (user.display_name) } ". Only continue if you just started signing in from mage." }
                form method="post" action={ "/api/v1/auth/native?port=" (q.port) "&state=" (q.state) } class="flex gap-2" {
                    button class="btn btn-primary" { "Sign in mage" }
                    a class="btn" href="/" { "Cancel" }
                }
            }
        }
    };
    Ok(crate::views::page(Some(&user), "Sign in mage", false, body).into_response())
}

async fn native_confirm(
    State(state): State<AppState>,
    user: User,
    Query(q): Query<NativeQuery>,
) -> Res<Response> {
    q.check()?;
    let token = auth::new_session(&state, user.id, NATIVE_HOURS).await?;
    Ok(Redirect::to(&format!(
        "http://127.0.0.1:{}/callback?token={token}&state={}",
        q.port, q.state
    ))
    .into_response())
}

/// After signing in on the web: back to a pending mage sign-in, if one was started.
pub fn resume_native(jar: &CookieJar) -> Option<(CookieJar, Redirect)> {
    let pending = jar.get(NATIVE_COOKIE)?.value().to_owned();
    let (port, state) = pending.split_once(':')?;
    let jar = jar.clone().remove(Cookie::build(NATIVE_COOKIE).path("/"));
    Some((
        jar,
        Redirect::to(&format!("/api/v1/auth/native?port={port}&state={state}")),
    ))
}
