//! Administration, as JSON: the settings the admin pages show (secrets left out), and
//! saving them. Saves answer `{ "ok": …, "message": … }`.

use crate::actions::admin as act;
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
        .route("/api/v1/admin", get(overview))
        .route("/api/v1/admin/oidc", put(save_oidc))
        .route("/api/v1/admin/ldap", put(save_ldap))
        .route("/api/v1/admin/ldap/test", post(test_ldap))
        .route("/api/v1/admin/saml", put(save_saml))
        .route("/api/v1/admin/roles", post(create_role))
        .route(
            "/api/v1/admin/roles/{id}",
            put(update_role).delete(delete_role),
        )
        .route("/api/v1/admin/mappings", post(create_mapping))
        .route(
            "/api/v1/admin/mappings/{id}",
            axum::routing::delete(delete_mapping),
        )
        .route("/api/v1/admin/users/{id}/disabled", put(set_user_disabled))
        .route("/api/v1/admin/services", post(create_service))
        .route(
            "/api/v1/admin/services/{id}",
            put(update_service).delete(delete_service),
        )
        .route("/api/v1/admin/services/{id}/test", post(test_service))
        .route("/api/v1/admin/agent", put(save_agent))
        .route("/api/v1/admin/password", put(change_password))
        .route("/api/v1/admin/jira", put(save_jira))
        .route(
            "/api/v1/projects/{id}/jira",
            get(project_jira).put(save_project_jira),
        )
}

fn outcome(result: Result<String, String>) -> Json<Value> {
    match result {
        Ok(message) => Json(json!({ "ok": true, "message": message })),
        Err(message) => Json(json!({ "ok": false, "message": message })),
    }
}

async fn overview(State(s): State<AppState>, user: User) -> Res<Json<Value>> {
    Ok(Json(act::overview(&s, &user).await?))
}

async fn save_oidc(
    State(s): State<AppState>,
    user: User,
    Json(f): Json<act::OidcForm>,
) -> Res<Json<Value>> {
    Ok(outcome(act::save_oidc(&s, &user, f).await?))
}

async fn save_ldap(
    State(s): State<AppState>,
    user: User,
    Json(f): Json<act::LdapForm>,
) -> Res<Json<Value>> {
    Ok(outcome(act::save_ldap(&s, &user, f).await?))
}

async fn test_ldap(
    State(s): State<AppState>,
    user: User,
    Json(f): Json<act::LdapTestForm>,
) -> Res<Json<Value>> {
    Ok(outcome(act::test_ldap(&s, &user, f).await?))
}

async fn save_saml(
    State(s): State<AppState>,
    user: User,
    Json(f): Json<act::SamlForm>,
) -> Res<Json<Value>> {
    Ok(outcome(act::save_saml(&s, &user, f).await?))
}

async fn create_role(
    State(s): State<AppState>,
    user: User,
    Json(f): Json<act::RoleForm>,
) -> Res<Json<Value>> {
    Ok(outcome(act::create_role(&s, &user, f).await?))
}

async fn update_role(
    State(s): State<AppState>,
    user: User,
    Path(id): Path<i64>,
    Json(f): Json<act::RoleForm>,
) -> Res<Json<Value>> {
    Ok(outcome(act::update_role(&s, &user, id, f).await?))
}

async fn delete_role(
    State(s): State<AppState>,
    user: User,
    Path(id): Path<i64>,
) -> Res<Json<Value>> {
    Ok(outcome(act::delete_role(&s, &user, id).await?))
}

async fn create_mapping(
    State(s): State<AppState>,
    user: User,
    Json(f): Json<act::MappingForm>,
) -> Res<Json<Value>> {
    Ok(outcome(act::create_mapping(&s, &user, f).await?))
}

async fn delete_mapping(
    State(s): State<AppState>,
    user: User,
    Path(id): Path<i64>,
) -> Res<Json<Value>> {
    Ok(outcome(act::delete_mapping(&s, &user, id).await?))
}

#[derive(Deserialize)]
struct Disabled {
    disabled: bool,
}

async fn set_user_disabled(
    State(s): State<AppState>,
    user: User,
    Path(id): Path<i64>,
    Json(b): Json<Disabled>,
) -> Res<Json<Value>> {
    Ok(outcome(
        act::set_user_disabled(&s, &user, id, b.disabled).await?,
    ))
}

async fn create_service(
    State(s): State<AppState>,
    user: User,
    Json(f): Json<act::ServiceForm>,
) -> Res<Json<Value>> {
    Ok(outcome(act::create_service(&s, &user, f).await?))
}

async fn update_service(
    State(s): State<AppState>,
    user: User,
    Path(id): Path<i64>,
    Json(f): Json<act::ServiceForm>,
) -> Res<Json<Value>> {
    Ok(outcome(act::update_service(&s, &user, id, f).await?))
}

async fn delete_service(
    State(s): State<AppState>,
    user: User,
    Path(id): Path<i64>,
) -> Res<Json<Value>> {
    Ok(outcome(act::delete_service(&s, &user, id).await?))
}

async fn test_service(
    State(s): State<AppState>,
    user: User,
    Path(id): Path<i64>,
) -> Res<Json<Value>> {
    Ok(outcome(act::test_service(&s, &user, id).await?))
}

async fn save_agent(
    State(s): State<AppState>,
    user: User,
    Json(f): Json<act::AgentForm>,
) -> Res<Json<Value>> {
    Ok(outcome(act::save_agent(&s, &user, f).await?))
}

async fn change_password(
    State(s): State<AppState>,
    user: User,
    Json(f): Json<act::PasswordForm>,
) -> Res<Json<Value>> {
    Ok(outcome(act::change_password(&s, &user, f).await?))
}

async fn save_jira(
    State(s): State<AppState>,
    user: User,
    Json(f): Json<act::JiraForm>,
) -> Res<Json<Value>> {
    Ok(outcome(act::save_jira_platform(&s, &user, f).await?))
}

async fn project_jira(
    State(s): State<AppState>,
    user: User,
    Path(id): Path<i64>,
) -> Res<Json<Value>> {
    Ok(Json(act::project_jira(&s, &user, id).await?))
}

async fn save_project_jira(
    State(s): State<AppState>,
    user: User,
    Path(id): Path<i64>,
    Json(f): Json<act::JiraForm>,
) -> Res<Json<Value>> {
    Ok(outcome(act::save_project_jira(&s, &user, id, f).await?))
}
