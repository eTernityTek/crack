//! Boards, their columns, labels, settings and GitHub / GitLab sync.

use crate::auth::User;
use crate::db::{query, query_as, Db};
use crate::error::{bad, AppError, Res};
use crate::ops::{self, clean_name};
use crate::perm::{board_access, project_access, require};
use crate::AppState;
use serde::{Deserialize, Serialize};

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct LabelView {
    pub id: i64,
    pub name: String,
    pub color: String,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct PersonView {
    pub id: i64,
    pub username: String,
    pub display_name: String,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct CardView {
    pub id: i64,
    pub column_id: i64,
    pub title: String,
    pub description: String,
    pub created_by: Option<i64>,
    pub author: Option<String>,
    pub created_at: String,
    pub comment_count: i64,
    pub labels: Vec<LabelView>,
    pub assignees: Vec<PersonView>,
    pub jira: Option<String>,
    /// Whether the caller may edit, move and delete it.
    pub editable: bool,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct ColumnView {
    pub id: i64,
    pub name: String,
    pub agent_prompt: String,
    /// `"<service id>|<model>"` overriding the project's agent, or empty.
    pub agent_target: String,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct BoardView {
    pub id: i64,
    pub name: String,
    pub project_id: i64,
    pub project_name: String,
    pub team_id: i64,
    pub team_name: String,
    pub access: super::org::MyAccess,
    pub synced: bool,
    pub columns: Vec<ColumnView>,
    pub cards: Vec<CardView>,
    pub labels: Vec<LabelView>,
    pub members: Vec<PersonView>,
}

fn label(l: &ops::Label) -> LabelView {
    LabelView {
        id: l.id,
        name: l.name.clone(),
        color: l.color.clone(),
    }
}

fn person(p: &ops::Person) -> PersonView {
    PersonView {
        id: p.id,
        username: p.username.clone(),
        display_name: p.display_name.clone(),
    }
}

pub async fn create_board(db: &Db, user: &User, project_id: i64, name: &str) -> Res<i64> {
    require(project_access(db, user, project_id).await?.manage)?;
    ops::create_board(db, project_id, name).await
}

/// Everything a board view shows.
pub async fn board(db: &Db, user: &User, id: i64) -> Res<BoardView> {
    let access = board_access(db, user, id).await?;
    let data = ops::load_board(db, id).await?;
    let synced = crate::sync::link(db, id).await?.is_some_and(|l| l.enabled);
    let (project_name, team_name): (String, String) = query_as(
        "SELECT p.name, t.name FROM projects p JOIN teams t ON t.id = p.team_id WHERE p.id = ?",
    )
    .bind(access.project_id)
    .fetch_one(db)
    .await?;
    let members = ops::project_members(db, access.project_id).await?;
    Ok(BoardView {
        id,
        name: data.board.name.clone(),
        project_id: access.project_id,
        project_name,
        team_id: access.team_id,
        team_name,
        synced,
        columns: data
            .columns
            .iter()
            .map(|c| ColumnView {
                id: c.id,
                name: c.name.clone(),
                agent_prompt: c.agent_prompt.clone(),
                agent_target: c
                    .agent_service_id
                    .map(|s| format!("{s}|{}", c.agent_model))
                    .unwrap_or_default(),
            })
            .collect(),
        cards: data
            .cards
            .iter()
            .map(|c| CardView {
                id: c.id,
                column_id: c.column_id,
                title: c.title.clone(),
                description: c.description.clone(),
                created_by: c.created_by,
                author: c.author.clone(),
                created_at: c.created_at.clone(),
                comment_count: c.comment_count,
                labels: data
                    .card_labels
                    .get(&c.id)
                    .map(|l| l.iter().map(label).collect())
                    .unwrap_or_default(),
                assignees: data
                    .card_assignees
                    .get(&c.id)
                    .map(|p| p.iter().map(person).collect())
                    .unwrap_or_default(),
                jira: data.jira.get(&c.id).cloned(),
                editable: access.can_edit_card(c.created_by, user.id),
            })
            .collect(),
        labels: data.labels.iter().map(label).collect(),
        members: members.iter().map(person).collect(),
        access: super::org::MyAccess::from(&access),
    })
}

pub async fn create_column(state: &AppState, user: &User, board_id: i64, name: &str) -> Res<i64> {
    require(board_access(&state.db, user, board_id).await?.manage)?;
    let id = ops::create_column(&state.db, board_id, name).await?;
    state.sync.poke(board_id);
    Ok(id)
}

pub async fn order_columns(state: &AppState, user: &User, board_id: i64, ids: &[i64]) -> Res<()> {
    require(board_access(&state.db, user, board_id).await?.manage)?;
    ops::set_column_order(&state.db, board_id, ids).await?;
    state.sync.poke(board_id);
    Ok(())
}

pub async fn update_column(
    state: &AppState,
    user: &User,
    id: i64,
    name: &str,
    agent_prompt: &str,
    agent_target: &str,
) -> Res<()> {
    let col = ops::get_column(&state.db, id).await?;
    require(board_access(&state.db, user, col.board_id).await?.manage)?;
    let (service_id, model) = crate::llm::parse_target(&state.db, agent_target).await?;
    query("UPDATE columns SET name = ?, agent_prompt = ?, agent_service_id = ?, agent_model = ? WHERE id = ?")
        .bind(clean_name(name, "Column name")?)
        .bind(agent_prompt.trim())
        .bind(service_id)
        .bind(model)
        .bind(id)
        .execute(&state.db)
        .await?;
    state.sync.poke(col.board_id);
    Ok(())
}

pub async fn delete_column(state: &AppState, user: &User, id: i64) -> Res<()> {
    let col = ops::get_column(&state.db, id).await?;
    require(board_access(&state.db, user, col.board_id).await?.manage)?;
    ops::delete_column(&state.db, id).await?;
    state.sync.poke(col.board_id);
    Ok(())
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct SyncView {
    pub provider: String,
    pub base_url: String,
    pub enabled: bool,
    pub describe: String,
    pub last_sync: Option<String>,
    pub last_error: String,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct BoardSettings {
    pub id: i64,
    pub name: String,
    pub agent_system_prompt: String,
    pub labels: Vec<LabelView>,
    /// The colours a label can have: (id, a name to show).
    pub label_colors: Vec<(String, String)>,
    /// Linking needs a team admin.
    pub can_link: bool,
    pub sync: Option<SyncView>,
    /// The services a board can sync with: (id, name).
    pub sync_providers: Vec<(String, String)>,
}

pub async fn settings(db: &Db, user: &User, id: i64) -> Res<BoardSettings> {
    let access = board_access(db, user, id).await?;
    require(access.manage)?;
    let board = ops::get_board(db, id).await?;
    let labels = ops::labels(db, id).await?;
    let link = crate::sync::link(db, id).await?;
    Ok(BoardSettings {
        id,
        name: board.name,
        agent_system_prompt: board.agent_system_prompt,
        labels: labels.iter().map(label).collect(),
        label_colors: crate::views::LABEL_COLORS
            .iter()
            .map(|(c, _)| {
                let mut name = c.to_string();
                name[..1].make_ascii_uppercase();
                (c.to_string(), name)
            })
            .collect(),
        can_link: access.team_admin,
        sync: link.map(|l| SyncView {
            describe: crate::sync::describe(&l),
            provider: l.provider,
            base_url: l.base_url,
            enabled: l.enabled,
            last_sync: l.last_sync,
            last_error: l.last_error,
        }),
        sync_providers: crate::sync::PROVIDERS
            .iter()
            .map(|p| (p.0.to_string(), p.1.to_string()))
            .collect(),
    })
}

pub async fn save_settings(
    db: &Db,
    user: &User,
    id: i64,
    name: &str,
    agent_system_prompt: &str,
) -> Res<()> {
    let access = board_access(db, user, id).await?;
    require(access.manage)?;
    query("UPDATE boards SET name = ?, agent_system_prompt = ? WHERE id = ?")
        .bind(
            ops::unique_name(
                db,
                ops::Named::Board {
                    project_id: access.project_id,
                },
                name,
                Some(id),
            )
            .await?,
        )
        .bind(agent_system_prompt.trim())
        .bind(id)
        .execute(db)
        .await?;
    Ok(())
}

/// Deletes the board; returns its project.
pub async fn delete_board(db: &Db, user: &User, id: i64) -> Res<i64> {
    let access = board_access(db, user, id).await?;
    require(access.manage)?;
    ops::delete_board(db, id).await?;
    Ok(access.project_id)
}

pub async fn create_label(
    db: &Db,
    user: &User,
    board_id: i64,
    name: &str,
    color: &str,
) -> Res<i64> {
    require(board_access(db, user, board_id).await?.manage)?;
    if !crate::views::LABEL_COLORS.iter().any(|(c, _)| *c == color) {
        return Err(bad("Unknown label colour"));
    }
    Ok(
        query("INSERT INTO labels (board_id, name, color) VALUES (?, ?, ?)")
            .bind(board_id)
            .bind(clean_name(name, "Label name")?)
            .bind(color)
            .insert(db)
            .await?,
    )
}

/// Deletes a label; returns its board.
pub async fn delete_label(db: &Db, user: &User, id: i64) -> Res<i64> {
    let (board_id,): (i64,) = query_as("SELECT board_id FROM labels WHERE id = ?")
        .bind(id)
        .fetch_optional(db)
        .await?
        .ok_or(AppError::NotFound)?;
    require(board_access(db, user, board_id).await?.manage)?;
    ops::delete_label(db, id).await?;
    Ok(board_id)
}

async fn clear_sync(db: &Db, id: i64) -> Res<()> {
    for sql in [
        "DELETE FROM sync_cards WHERE board_id = ?",
        "DELETE FROM sync_columns WHERE board_id = ?",
        "DELETE FROM board_sync WHERE board_id = ?",
    ] {
        query(sql).bind(id).execute(db).await?;
    }
    Ok(())
}

/// Links the board to a GitHub project or GitLab board (`fields` has `provider`,
/// `base_url`, `token` and the service's own target fields) and syncs it once: a message
/// for the person, `Ok` when it went well.
pub async fn link_sync(
    state: &AppState,
    user: &User,
    id: i64,
    fields: &std::collections::HashMap<String, String>,
) -> Res<Result<String, String>> {
    require(board_access(&state.db, user, id).await?.team_admin)?;
    let field = |k: &str| {
        fields
            .get(k)
            .map(|s| s.trim().to_string())
            .unwrap_or_default()
    };
    let (provider, base_url, token) = (
        field("provider"),
        field("base_url").trim_end_matches('/').to_string(),
        field("token"),
    );
    if !crate::sync::PROVIDERS.iter().any(|p| p.0 == provider) {
        return Err(bad("Unknown service"));
    }
    ops::check_base_url(&base_url)?;
    if base_url.is_empty() && !crate::net::INTERNET {
        return Ok(Err(
            "This build doesn't connect to the internet: give your own GitHub Enterprise or GitLab server's address"
                .into(),
        ));
    }
    if token.is_empty() {
        return Ok(Err("An access token is required".into()));
    }
    let target =
        match crate::sync::resolve_target(state, &provider, &base_url, &token, fields).await {
            Ok(t) => t,
            Err(e) => return Ok(Err(e)),
        };
    clear_sync(&state.db, id).await?;
    query("INSERT INTO board_sync (board_id, provider, base_url, token, target, user_id, enabled) VALUES (?, ?, ?, ?, ?, ?, 1)")
        .bind(id)
        .bind(&provider)
        .bind(&base_url)
        .bind(&token)
        .bind(&target)
        .bind(user.id)
        .execute(&state.db)
        .await?;
    tracing::warn!("board {id} linked to {provider} by {}", user.username);
    Ok(match crate::sync::sync_board(state, id).await {
        Ok(s) => Ok(format!("Linked. {}", s.describe())),
        Err(e) => Err(format!("Linked, but the first sync failed: {e}")),
    })
}

pub async fn sync_now(state: &AppState, user: &User, id: i64) -> Res<Result<String, String>> {
    require(board_access(&state.db, user, id).await?.manage)?;
    Ok(match crate::sync::sync_board(state, id).await {
        Ok(s) => Ok(s.describe()),
        Err(e) => Err(format!("Sync failed: {e}")),
    })
}

pub async fn unlink_sync(db: &Db, user: &User, id: i64) -> Res<()> {
    require(board_access(db, user, id).await?.team_admin)?;
    clear_sync(db, id).await
}
