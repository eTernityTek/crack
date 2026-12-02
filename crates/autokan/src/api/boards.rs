//! Boards, columns, labels, settings and sync, as JSON.

use crate::actions::boards as act;
use crate::auth::User;
use crate::error::Res;
use crate::AppState;
use axum::extract::{Path, State};
use axum::routing::{delete, get, post, put};
use axum::{Json, Router};
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::HashMap;

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/api/v1/projects/{id}/boards", post(create_board))
        .route("/api/v1/boards/{id}", get(board).delete(delete_board))
        .route(
            "/api/v1/boards/{id}/settings",
            get(settings).put(save_settings),
        )
        .route("/api/v1/boards/{id}/columns", post(create_column))
        .route("/api/v1/boards/{id}/columns/order", put(order_columns))
        .route(
            "/api/v1/columns/{id}",
            put(update_column).delete(delete_column),
        )
        .route("/api/v1/boards/{id}/labels", post(create_label))
        .route("/api/v1/labels/{id}", delete(delete_label))
        .route(
            "/api/v1/boards/{id}/sync",
            post(link_sync).delete(unlink_sync),
        )
        .route("/api/v1/boards/{id}/sync/now", post(sync_now))
}

#[derive(Deserialize)]
struct Name {
    name: String,
}

/// A message for the person: `{ "ok": true|false, "message": … }`.
fn outcome(result: Result<String, String>) -> Json<Value> {
    match result {
        Ok(message) => Json(json!({ "ok": true, "message": message })),
        Err(message) => Json(json!({ "ok": false, "message": message })),
    }
}

async fn create_board(
    State(s): State<AppState>,
    user: User,
    Path(id): Path<i64>,
    Json(b): Json<Name>,
) -> Res<Json<Value>> {
    Ok(Json(
        json!({ "id": act::create_board(&s.db, &user, id, &b.name).await? }),
    ))
}

async fn board(
    State(s): State<AppState>,
    user: User,
    Path(id): Path<i64>,
) -> Res<Json<act::BoardView>> {
    Ok(Json(act::board(&s.db, &user, id).await?))
}

async fn delete_board(
    State(s): State<AppState>,
    user: User,
    Path(id): Path<i64>,
) -> Res<Json<Value>> {
    Ok(Json(
        json!({ "project_id": act::delete_board(&s.db, &user, id).await? }),
    ))
}

async fn settings(
    State(s): State<AppState>,
    user: User,
    Path(id): Path<i64>,
) -> Res<Json<act::BoardSettings>> {
    Ok(Json(act::settings(&s.db, &user, id).await?))
}

#[derive(Deserialize)]
struct SettingsBody {
    name: String,
    #[serde(default)]
    agent_system_prompt: String,
}

async fn save_settings(
    State(s): State<AppState>,
    user: User,
    Path(id): Path<i64>,
    Json(b): Json<SettingsBody>,
) -> Res<Json<Value>> {
    act::save_settings(&s.db, &user, id, &b.name, &b.agent_system_prompt).await?;
    Ok(Json(json!({})))
}

async fn create_column(
    State(s): State<AppState>,
    user: User,
    Path(id): Path<i64>,
    Json(b): Json<Name>,
) -> Res<Json<Value>> {
    Ok(Json(
        json!({ "id": act::create_column(&s, &user, id, &b.name).await? }),
    ))
}

#[derive(Deserialize)]
struct Order {
    ids: Vec<i64>,
}

async fn order_columns(
    State(s): State<AppState>,
    user: User,
    Path(id): Path<i64>,
    Json(b): Json<Order>,
) -> Res<Json<Value>> {
    act::order_columns(&s, &user, id, &b.ids).await?;
    Ok(Json(json!({})))
}

#[derive(Deserialize)]
struct ColumnBody {
    name: String,
    #[serde(default)]
    agent_prompt: String,
    #[serde(default)]
    agent_target: String,
}

async fn update_column(
    State(s): State<AppState>,
    user: User,
    Path(id): Path<i64>,
    Json(b): Json<ColumnBody>,
) -> Res<Json<Value>> {
    act::update_column(&s, &user, id, &b.name, &b.agent_prompt, &b.agent_target).await?;
    Ok(Json(json!({})))
}

async fn delete_column(
    State(s): State<AppState>,
    user: User,
    Path(id): Path<i64>,
) -> Res<Json<Value>> {
    act::delete_column(&s, &user, id).await?;
    Ok(Json(json!({})))
}

#[derive(Deserialize)]
struct LabelBody {
    name: String,
    color: String,
}

async fn create_label(
    State(s): State<AppState>,
    user: User,
    Path(id): Path<i64>,
    Json(b): Json<LabelBody>,
) -> Res<Json<Value>> {
    Ok(Json(
        json!({ "id": act::create_label(&s.db, &user, id, &b.name, &b.color).await? }),
    ))
}

async fn delete_label(
    State(s): State<AppState>,
    user: User,
    Path(id): Path<i64>,
) -> Res<Json<Value>> {
    Ok(Json(
        json!({ "board_id": act::delete_label(&s.db, &user, id).await? }),
    ))
}

async fn link_sync(
    State(s): State<AppState>,
    user: User,
    Path(id): Path<i64>,
    Json(fields): Json<HashMap<String, String>>,
) -> Res<Json<Value>> {
    Ok(outcome(act::link_sync(&s, &user, id, &fields).await?))
}

async fn sync_now(State(s): State<AppState>, user: User, Path(id): Path<i64>) -> Res<Json<Value>> {
    Ok(outcome(act::sync_now(&s, &user, id).await?))
}

async fn unlink_sync(
    State(s): State<AppState>,
    user: User,
    Path(id): Path<i64>,
) -> Res<Json<Value>> {
    act::unlink_sync(&s.db, &user, id).await?;
    Ok(Json(
        json!({ "ok": true, "message": "Unlinked. Nothing was deleted on either side." }),
    ))
}
