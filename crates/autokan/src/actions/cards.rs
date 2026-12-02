//! Cards, their comments, labels, assignees and Jira issue.

use super::boards::{LabelView, PersonView};
use crate::auth::User;
use crate::db::{query, query_as};
use crate::error::{bad, AppError, Res};
use crate::jira::{self, Client};
use crate::ops::{self, Card};
use crate::perm::{board_access, require, Access};
use crate::AppState;
use serde::{Deserialize, Serialize};

async fn ctx(state: &AppState, user: &User, card_id: i64) -> Res<(Card, Access)> {
    let card = ops::get_card(&state.db, card_id).await?;
    let access = board_access(&state.db, user, card.board_id).await?;
    Ok((card, access))
}

async fn editable(state: &AppState, user: &User, card_id: i64) -> Res<(Card, Access)> {
    let (card, access) = ctx(state, user, card_id).await?;
    require(access.can_edit_card(card.created_by, user.id))?;
    Ok((card, access))
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct CommentView {
    pub id: i64,
    pub author_id: Option<i64>,
    pub author: Option<String>,
    pub body: String,
    pub created_at: String,
    pub edited_at: Option<String>,
    /// The caller wrote it (and may edit it).
    pub mine: bool,
    pub can_delete: bool,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct CardDetail {
    pub id: i64,
    pub board_id: i64,
    pub column_id: i64,
    pub column_name: String,
    pub title: String,
    pub description: String,
    pub author: Option<String>,
    pub created_at: String,
    pub can_edit: bool,
    pub can_comment: bool,
    pub labels: Vec<LabelView>,
    pub all_labels: Vec<LabelView>,
    pub assignees: Vec<PersonView>,
    pub members: Vec<PersonView>,
    pub comments: Vec<CommentView>,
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

pub async fn create(
    state: &AppState,
    user: &User,
    column_id: i64,
    title: &str,
    description: &str,
) -> Res<i64> {
    let column = ops::get_column(&state.db, column_id).await?;
    require(
        board_access(&state.db, user, column.board_id)
            .await?
            .create_cards,
    )?;
    let id = ops::create_card(&state.db, &column, user.id, title, description).await?;
    state.sync.poke(column.board_id);
    Ok(id)
}

pub async fn detail(state: &AppState, user: &User, card_id: i64) -> Res<CardDetail> {
    let (card, access) = ctx(state, user, card_id).await?;
    let db = &state.db;
    let column = ops::get_column(db, card.column_id).await?;
    type CommentRow = (
        i64,
        Option<i64>,
        String,
        String,
        Option<String>,
        Option<String>,
    );
    let comments: Vec<CommentRow> = query_as(
        "SELECT m.id, m.user_id, m.body, m.created_at, m.updated_at, u.display_name FROM comments m \
         LEFT JOIN users u ON u.id = m.user_id WHERE m.card_id = ? ORDER BY m.id",
    )
    .bind(card.id)
    .fetch_all(db)
    .await?;
    Ok(CardDetail {
        id: card.id,
        board_id: card.board_id,
        column_id: card.column_id,
        column_name: column.name,
        can_edit: access.can_edit_card(card.created_by, user.id),
        can_comment: access.comment,
        labels: ops::card_labels(db, card.id)
            .await?
            .iter()
            .map(label)
            .collect(),
        all_labels: ops::labels(db, card.board_id)
            .await?
            .iter()
            .map(label)
            .collect(),
        assignees: ops::card_assignees(db, card.id)
            .await?
            .iter()
            .map(person)
            .collect(),
        members: ops::project_members(db, access.project_id)
            .await?
            .iter()
            .map(person)
            .collect(),
        comments: comments
            .into_iter()
            .map(|(id, author_id, body, created_at, edited_at, author)| {
                let mine = author_id == Some(user.id);
                CommentView {
                    id,
                    author_id,
                    author,
                    body,
                    created_at,
                    edited_at,
                    mine,
                    can_delete: access.manage || (mine && access.participant()),
                }
            })
            .collect(),
        title: card.title,
        description: card.description,
        author: card.author,
        created_at: card.created_at,
    })
}

pub async fn update(
    state: &AppState,
    user: &User,
    id: i64,
    title: Option<&str>,
    description: Option<&str>,
) -> Res<()> {
    let (card, _) = editable(state, user, id).await?;
    ops::update_card(&state.db, id, title, description).await?;
    state.sync.poke(card.board_id);
    jira::push_soon(state, id);
    Ok(())
}

pub async fn move_card(
    state: &AppState,
    user: &User,
    id: i64,
    column_id: i64,
    position: Option<usize>,
) -> Res<()> {
    let (card, _) = editable(state, user, id).await?;
    ops::move_card(&state.db, &card, column_id, position).await?;
    state.sync.poke(card.board_id);
    Ok(())
}

pub async fn delete(state: &AppState, user: &User, id: i64) -> Res<()> {
    let (card, _) = editable(state, user, id).await?;
    ops::delete_card(&state.db, id).await?;
    state.sync.poke(card.board_id);
    Ok(())
}

/// Puts the label on (`Some(true)`), off, or toggles it (`None`).
pub async fn set_label(
    state: &AppState,
    user: &User,
    id: i64,
    label_id: i64,
    on: Option<bool>,
) -> Res<()> {
    let (card, _) = editable(state, user, id).await?;
    ops::set_card_label(&state.db, &card, label_id, on).await
}

pub async fn set_assignee(
    state: &AppState,
    user: &User,
    id: i64,
    member: i64,
    on: Option<bool>,
) -> Res<()> {
    let (card, access) = editable(state, user, id).await?;
    ops::set_card_assignee(&state.db, &card, access.project_id, member, on).await
}

pub async fn add_comment(state: &AppState, user: &User, card_id: i64, body: &str) -> Res<i64> {
    let (card, access) = ctx(state, user, card_id).await?;
    require(access.comment)?;
    let id = ops::add_comment(&state.db, card.id, user.id, body).await?;
    jira::push_soon(state, card.id);
    Ok(id)
}

/// The comment's card and author.
async fn comment_ctx(state: &AppState, comment_id: i64) -> Res<(i64, Option<i64>)> {
    query_as("SELECT card_id, user_id FROM comments WHERE id = ?")
        .bind(comment_id)
        .fetch_optional(&state.db)
        .await?
        .ok_or(AppError::NotFound)
}

/// Edits a comment; returns its card.
pub async fn edit_comment(state: &AppState, user: &User, id: i64, body: &str) -> Res<i64> {
    let (card_id, author) = comment_ctx(state, id).await?;
    let (_, access) = ctx(state, user, card_id).await?;
    require(author == Some(user.id) && access.comment)?;
    if body.trim().is_empty() {
        return Err(bad("Comment cannot be empty"));
    }
    query("UPDATE comments SET body = ?, updated_at = ? WHERE id = ?")
        .bind(body)
        .bind(crate::db::now())
        .bind(id)
        .execute(&state.db)
        .await?;
    jira::push_soon(state, card_id);
    Ok(card_id)
}

/// Deletes a comment; returns its card.
pub async fn delete_comment(state: &AppState, user: &User, id: i64) -> Res<i64> {
    let (card_id, author) = comment_ctx(state, id).await?;
    let (_, access) = ctx(state, user, card_id).await?;
    require(access.manage || (author == Some(user.id) && access.participant()))?;
    query("DELETE FROM comments WHERE id = ?")
        .bind(id)
        .execute(&state.db)
        .await?;
    jira::push_soon(state, card_id);
    Ok(card_id)
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct JiraMove {
    pub id: String,
    pub name: String,
    pub to: String,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct JiraPanel {
    /// Jira is set up for the card's project.
    pub enabled: bool,
    pub can_edit: bool,
    pub project_key: String,
    pub issue_type: String,
    pub issue_key: Option<String>,
    pub browse_url: Option<String>,
    /// The issue's status, or why it couldn't be read.
    pub status: Option<Result<String, String>>,
    pub moves: Vec<JiraMove>,
    pub last_error: String,
    pub synced_at: Option<String>,
}

/// The card's Jira issue, read live from Jira.
pub async fn jira_panel(state: &AppState, user: &User, card_id: i64) -> Res<JiraPanel> {
    let (card, access) = ctx(state, user, card_id).await?;
    let can_edit = access.can_edit_card(card.created_by, user.id);
    let cfg = jira::settings(&state.db, access.project_id)
        .await?
        .filter(jira::Settings::usable);
    let Some(cfg) = cfg else {
        return Ok(JiraPanel {
            enabled: false,
            can_edit,
            project_key: String::new(),
            issue_type: String::new(),
            issue_key: None,
            browse_url: None,
            status: None,
            moves: Vec::new(),
            last_error: String::new(),
            synced_at: None,
        });
    };
    let link = jira::link(&state.db, card_id).await?;
    let (status, moves) = match &link {
        Some(l) => match Client::new(state, &cfg) {
            Ok(client) => {
                let status = client.status(&l.issue_key).await;
                let moves = if can_edit {
                    client.transitions(&l.issue_key).await.unwrap_or_default()
                } else {
                    Vec::new()
                };
                (Some(status), moves)
            }
            Err(e) => (Some(Err(e)), Vec::new()),
        },
        None => (None, Vec::new()),
    };
    Ok(JiraPanel {
        enabled: true,
        can_edit,
        project_key: cfg.project_key.clone(),
        issue_type: cfg.issue_type.clone(),
        browse_url: link.as_ref().map(|l| cfg.browse_url(&l.issue_key)),
        issue_key: link.as_ref().map(|l| l.issue_key.clone()),
        last_error: link
            .as_ref()
            .map(|l| l.last_error.clone())
            .unwrap_or_default(),
        synced_at: link.as_ref().and_then(|l| l.synced_at.clone()),
        status,
        moves: moves
            .into_iter()
            .map(|t| JiraMove {
                id: t.id,
                name: t.name,
                to: t.to,
            })
            .collect(),
    })
}

async fn jira_editable(state: &AppState, user: &User, card_id: i64) -> Res<jira::Settings> {
    let (card, access) = editable(state, user, card_id).await?;
    let _ = card;
    jira::settings(&state.db, access.project_id)
        .await?
        .filter(jira::Settings::usable)
        .ok_or_else(|| bad("Jira is not set up for this project"))
}

/// Makes the card's Jira issue: its key, or why it failed.
pub async fn jira_create(
    state: &AppState,
    user: &User,
    card_id: i64,
) -> Res<Result<String, String>> {
    jira_editable(state, user, card_id).await?;
    Ok(jira::create(state, card_id)
        .await
        .map(|key| format!("Created {key}.")))
}

pub async fn jira_transition(
    state: &AppState,
    user: &User,
    card_id: i64,
    transition: &str,
) -> Res<Result<String, String>> {
    let cfg = jira_editable(state, user, card_id).await?;
    let link = jira::link(&state.db, card_id)
        .await?
        .ok_or(AppError::NotFound)?;
    Ok(match Client::new(state, &cfg) {
        Ok(client) => client
            .transition(&link.issue_key, transition)
            .await
            .map(|_| "Moved.".to_string()),
        Err(e) => Err(e),
    })
}

/// Sends everything to Jira again.
pub async fn jira_resync(
    state: &AppState,
    user: &User,
    card_id: i64,
) -> Res<Result<String, String>> {
    jira_editable(state, user, card_id).await?;
    // Forget what was sent so everything goes out again.
    query("UPDATE jira_links SET pushed_summary = '', pushed_description = '' WHERE card_id = ?")
        .bind(card_id)
        .execute(&state.db)
        .await?;
    query("UPDATE jira_comments SET pushed_body = '' WHERE card_id = ?")
        .bind(card_id)
        .execute(&state.db)
        .await?;
    jira::push(state, card_id).await;
    let error = jira::link(&state.db, card_id)
        .await?
        .map(|l| l.last_error)
        .unwrap_or_default();
    Ok(if error.is_empty() {
        Ok("Sent to Jira.".into())
    } else {
        Err(error)
    })
}

pub async fn jira_unlink(state: &AppState, user: &User, card_id: i64) -> Res<()> {
    editable(state, user, card_id).await?;
    for sql in [
        "DELETE FROM jira_links WHERE card_id = ?",
        "DELETE FROM jira_comments WHERE card_id = ?",
        "DELETE FROM jira_files WHERE card_id = ?",
    ] {
        query(sql).bind(card_id).execute(&state.db).await?;
    }
    Ok(())
}
