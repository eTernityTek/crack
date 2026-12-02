//! Cards, comments, labels, assignees and Jira, as JSON. Uploads use the web routes
//! (`POST /boards/{id}/uploads`, `GET /uploads/{id}`), which take a bearer token too.

use crate::actions::cards as act;
use crate::auth::User;
use crate::error::Res;
use crate::AppState;
use axum::extract::{Path, State};
use axum::routing::{get, post, put};
use axum::{Json, Router};
use serde::Deserialize;
use serde_json::{json, Value};

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/api/v1/columns/{id}/cards", post(create))
        .route("/api/v1/cards/{id}", get(detail).put(update).delete(remove))
        .route("/api/v1/cards/{id}/move", post(move_card))
        .route(
            "/api/v1/cards/{id}/labels/{lid}",
            put(label_on).delete(label_off),
        )
        .route(
            "/api/v1/cards/{id}/assignees/{uid}",
            put(assignee_on).delete(assignee_off),
        )
        .route("/api/v1/cards/{id}/comments", post(add_comment))
        .route(
            "/api/v1/comments/{id}",
            put(edit_comment).delete(delete_comment),
        )
        .route(
            "/api/v1/cards/{id}/jira",
            get(jira).post(jira_create).delete(jira_unlink),
        )
        .route("/api/v1/cards/{id}/jira/transition", post(jira_transition))
        .route("/api/v1/cards/{id}/jira/resync", post(jira_resync))
}

fn ok() -> Json<Value> {
    Json(json!({}))
}

fn outcome(result: Result<String, String>) -> Json<Value> {
    match result {
        Ok(message) => Json(json!({ "ok": true, "message": message })),
        Err(message) => Json(json!({ "ok": false, "message": message })),
    }
}

#[derive(Deserialize)]
struct NewCard {
    title: String,
    #[serde(default)]
    description: String,
}

async fn create(
    State(s): State<AppState>,
    user: User,
    Path(id): Path<i64>,
    Json(b): Json<NewCard>,
) -> Res<Json<Value>> {
    Ok(Json(
        json!({ "id": act::create(&s, &user, id, &b.title, &b.description).await? }),
    ))
}

async fn detail(
    State(s): State<AppState>,
    user: User,
    Path(id): Path<i64>,
) -> Res<Json<act::CardDetail>> {
    Ok(Json(act::detail(&s, &user, id).await?))
}

#[derive(Deserialize)]
struct Edit {
    title: Option<String>,
    description: Option<String>,
}

async fn update(
    State(s): State<AppState>,
    user: User,
    Path(id): Path<i64>,
    Json(b): Json<Edit>,
) -> Res<Json<Value>> {
    act::update(&s, &user, id, b.title.as_deref(), b.description.as_deref()).await?;
    Ok(ok())
}

async fn remove(State(s): State<AppState>, user: User, Path(id): Path<i64>) -> Res<Json<Value>> {
    act::delete(&s, &user, id).await?;
    Ok(ok())
}

#[derive(Deserialize)]
struct Move {
    column_id: i64,
    /// Where in the column (from the top); the end when left out.
    position: Option<usize>,
}

async fn move_card(
    State(s): State<AppState>,
    user: User,
    Path(id): Path<i64>,
    Json(b): Json<Move>,
) -> Res<Json<Value>> {
    act::move_card(&s, &user, id, b.column_id, b.position).await?;
    Ok(ok())
}

async fn label_on(
    State(s): State<AppState>,
    user: User,
    Path((id, lid)): Path<(i64, i64)>,
) -> Res<Json<Value>> {
    act::set_label(&s, &user, id, lid, Some(true)).await?;
    Ok(ok())
}

async fn label_off(
    State(s): State<AppState>,
    user: User,
    Path((id, lid)): Path<(i64, i64)>,
) -> Res<Json<Value>> {
    act::set_label(&s, &user, id, lid, Some(false)).await?;
    Ok(ok())
}

async fn assignee_on(
    State(s): State<AppState>,
    user: User,
    Path((id, uid)): Path<(i64, i64)>,
) -> Res<Json<Value>> {
    act::set_assignee(&s, &user, id, uid, Some(true)).await?;
    Ok(ok())
}

async fn assignee_off(
    State(s): State<AppState>,
    user: User,
    Path((id, uid)): Path<(i64, i64)>,
) -> Res<Json<Value>> {
    act::set_assignee(&s, &user, id, uid, Some(false)).await?;
    Ok(ok())
}

#[derive(Deserialize)]
struct Body {
    body: String,
}

async fn add_comment(
    State(s): State<AppState>,
    user: User,
    Path(id): Path<i64>,
    Json(b): Json<Body>,
) -> Res<Json<Value>> {
    Ok(Json(
        json!({ "id": act::add_comment(&s, &user, id, &b.body).await? }),
    ))
}

async fn edit_comment(
    State(s): State<AppState>,
    user: User,
    Path(id): Path<i64>,
    Json(b): Json<Body>,
) -> Res<Json<Value>> {
    Ok(Json(
        json!({ "card_id": act::edit_comment(&s, &user, id, &b.body).await? }),
    ))
}

async fn delete_comment(
    State(s): State<AppState>,
    user: User,
    Path(id): Path<i64>,
) -> Res<Json<Value>> {
    Ok(Json(
        json!({ "card_id": act::delete_comment(&s, &user, id).await? }),
    ))
}

async fn jira(
    State(s): State<AppState>,
    user: User,
    Path(id): Path<i64>,
) -> Res<Json<act::JiraPanel>> {
    Ok(Json(act::jira_panel(&s, &user, id).await?))
}

async fn jira_create(
    State(s): State<AppState>,
    user: User,
    Path(id): Path<i64>,
) -> Res<Json<Value>> {
    Ok(outcome(act::jira_create(&s, &user, id).await?))
}

#[derive(Deserialize)]
struct Transition {
    transition: String,
}

async fn jira_transition(
    State(s): State<AppState>,
    user: User,
    Path(id): Path<i64>,
    Json(b): Json<Transition>,
) -> Res<Json<Value>> {
    Ok(outcome(
        act::jira_transition(&s, &user, id, &b.transition).await?,
    ))
}

async fn jira_resync(
    State(s): State<AppState>,
    user: User,
    Path(id): Path<i64>,
) -> Res<Json<Value>> {
    Ok(outcome(act::jira_resync(&s, &user, id).await?))
}

async fn jira_unlink(
    State(s): State<AppState>,
    user: User,
    Path(id): Path<i64>,
) -> Res<Json<Value>> {
    act::jira_unlink(&s, &user, id).await?;
    Ok(ok())
}
