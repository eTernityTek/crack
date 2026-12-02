//! Teams, projects and members, as JSON.

use crate::actions::org as act;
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
        .route("/api/v1/home", get(home))
        .route("/api/v1/teams", post(create_team))
        .route(
            "/api/v1/teams/{id}",
            get(team).put(rename_team).delete(delete_team),
        )
        .route(
            "/api/v1/teams/{id}/members/{uid}",
            put(set_team_member).delete(remove_team_member),
        )
        .route("/api/v1/teams/{id}/projects", post(create_project))
        .route(
            "/api/v1/projects/{id}",
            get(project).put(update_project).delete(delete_project),
        )
        .route("/api/v1/projects/{id}/join", post(join_project))
        .route("/api/v1/projects/{id}/leave", post(leave_project))
        .route(
            "/api/v1/projects/{id}/members/{uid}",
            put(set_project_member).delete(remove_project_member),
        )
        .route("/api/v1/projects/{id}/agent", put(set_project_agent))
        .route("/api/v1/agent/services", get(agent_services))
}

#[derive(Deserialize)]
struct Name {
    name: String,
    #[serde(default)]
    description: String,
}

async fn home(State(s): State<AppState>, user: User) -> Res<Json<Value>> {
    Ok(Json(
        json!({ "user": super::user_json(&user), "teams": act::home(&s.db, &user).await? }),
    ))
}

async fn create_team(
    State(s): State<AppState>,
    user: User,
    Json(b): Json<Name>,
) -> Res<Json<Value>> {
    Ok(Json(
        json!({ "id": act::create_team(&s.db, &user, &b.name).await? }),
    ))
}

async fn team(
    State(s): State<AppState>,
    user: User,
    Path(id): Path<i64>,
) -> Res<Json<act::TeamDetail>> {
    Ok(Json(act::team(&s.db, &user, id).await?))
}

async fn rename_team(
    State(s): State<AppState>,
    user: User,
    Path(id): Path<i64>,
    Json(b): Json<Name>,
) -> Res<Json<Value>> {
    act::rename_team(&s.db, &user, id, &b.name).await?;
    Ok(Json(json!({})))
}

async fn delete_team(
    State(s): State<AppState>,
    user: User,
    Path(id): Path<i64>,
) -> Res<Json<Value>> {
    act::delete_team(&s.db, &user, id).await?;
    Ok(Json(json!({})))
}

#[derive(Deserialize)]
struct Role {
    role: String,
}

async fn set_team_member(
    State(s): State<AppState>,
    user: User,
    Path((id, uid)): Path<(i64, i64)>,
    Json(b): Json<Role>,
) -> Res<Json<Value>> {
    act::set_team_member(&s.db, &user, id, uid, &b.role).await?;
    Ok(Json(json!({})))
}

async fn remove_team_member(
    State(s): State<AppState>,
    user: User,
    Path((id, uid)): Path<(i64, i64)>,
) -> Res<Json<Value>> {
    act::remove_team_member(&s.db, &user, id, uid).await?;
    Ok(Json(json!({})))
}

async fn create_project(
    State(s): State<AppState>,
    user: User,
    Path(id): Path<i64>,
    Json(b): Json<Name>,
) -> Res<Json<Value>> {
    Ok(Json(
        json!({ "id": act::create_project(&s.db, &user, id, &b.name).await? }),
    ))
}

async fn project(
    State(s): State<AppState>,
    user: User,
    Path(id): Path<i64>,
) -> Res<Json<act::ProjectDetail>> {
    Ok(Json(act::project(&s.db, &user, id).await?))
}

async fn update_project(
    State(s): State<AppState>,
    user: User,
    Path(id): Path<i64>,
    Json(b): Json<Name>,
) -> Res<Json<Value>> {
    act::update_project(&s.db, &user, id, &b.name, &b.description).await?;
    Ok(Json(json!({})))
}

async fn delete_project(
    State(s): State<AppState>,
    user: User,
    Path(id): Path<i64>,
) -> Res<Json<Value>> {
    Ok(Json(
        json!({ "team_id": act::delete_project(&s.db, &user, id).await? }),
    ))
}

async fn join_project(
    State(s): State<AppState>,
    user: User,
    Path(id): Path<i64>,
) -> Res<Json<Value>> {
    act::join_project(&s.db, &user, id).await?;
    Ok(Json(json!({})))
}

async fn leave_project(
    State(s): State<AppState>,
    user: User,
    Path(id): Path<i64>,
) -> Res<Json<Value>> {
    act::leave_project(&s.db, &user, id).await?;
    Ok(Json(json!({})))
}

#[derive(Deserialize)]
struct SwitchesBody {
    #[serde(default)]
    manage: bool,
    #[serde(default)]
    create_cards: bool,
    #[serde(default)]
    comment: bool,
    #[serde(default)]
    edit_own: bool,
    #[serde(default)]
    edit_all: bool,
}

async fn set_project_member(
    State(s): State<AppState>,
    user: User,
    Path((id, uid)): Path<(i64, i64)>,
    Json(b): Json<SwitchesBody>,
) -> Res<Json<Value>> {
    let switches = act::Switches {
        manage: b.manage,
        create_cards: b.create_cards,
        comment: b.comment,
        edit_own: b.edit_own,
        edit_all: b.edit_all,
    };
    act::set_project_member(&s.db, &user, id, uid, &switches).await?;
    Ok(Json(json!({})))
}

async fn remove_project_member(
    State(s): State<AppState>,
    user: User,
    Path((id, uid)): Path<(i64, i64)>,
) -> Res<Json<Value>> {
    act::remove_project_member(&s.db, &user, id, uid).await?;
    Ok(Json(json!({})))
}

#[derive(Deserialize)]
struct Target {
    /// `"<service id>|<model>"`, or empty to inherit.
    #[serde(default)]
    target: String,
}

async fn set_project_agent(
    State(s): State<AppState>,
    user: User,
    Path(id): Path<i64>,
    Json(b): Json<Target>,
) -> Res<Json<Value>> {
    act::set_project_agent(&s.db, &user, id, &b.target).await?;
    Ok(Json(json!({})))
}

/// The configured agent services and their models (no keys), for choosing a target.
async fn agent_services(State(s): State<AppState>, _user: User) -> Res<Json<Value>> {
    let services = crate::llm::services(&s.db).await?;
    Ok(Json(json!(services
        .iter()
        .map(|sv| json!({ "id": sv.id, "name": sv.name, "models": sv.model_list(), "enabled": sv.enabled }))
        .collect::<Vec<_>>())))
}
