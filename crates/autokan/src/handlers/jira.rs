//! Jira: the project's connection settings, and the per-card panel (create issue, status, moves).
use super::redirect;
use crate::auth::User;
use crate::db::query_as;
use crate::error::Res;
use crate::jira::{self, Client, Settings};
use crate::ops;
use crate::perm::board_access;
use crate::views::panel;
use crate::AppState;
use axum::extract::{Path, State};
use axum::response::{IntoResponse, Response};
use axum_extra::extract::Form;
use maud::{html, Markup};
use serde::Deserialize;

// ---------------------------------------------------------------- connection settings

/// The connection fields shared by the organization-wide form and a project's own connection.
fn connection_fields(
    base_url: &str,
    auth: &str,
    username: &str,
    has_token: bool,
    ca_cert: &str,
) -> Markup {
    html! {
        label class="flex flex-col gap-1" {
            span class="text-sm font-medium" { "Jira address" }
            input class="input w-full" name="base_url" value=(base_url) placeholder="https://your-site.atlassian.net";
            span class="text-xs opacity-60" { "Cloud: https://your-site.atlassian.net. Self-hosted: the address you open in the browser, including any path such as /jira." }
        }
        label class="flex flex-col gap-1" {
            span class="text-sm font-medium" { "Sign-in method" }
            select class="select w-full" name="auth" {
                option value="basic" selected[auth != "bearer"] { "Email + API token (Jira Cloud), or username + password" }
                option value="bearer" selected[auth == "bearer"] { "Personal access token (self-hosted Jira)" }
            }
        }
        label class="flex flex-col gap-1" {
            span class="text-sm font-medium" { "Email or username" }
            input class="input w-full" name="username" value=(username) placeholder="not needed with a personal access token" autocomplete="off";
        }
        label class="flex flex-col gap-1" {
            span class="text-sm font-medium" { "API token, personal access token or password" }
            input class="input w-full" type="password" name="token" autocomplete="off"
                placeholder=(if has_token { "•••••••• (leave blank to keep)" } else { "not set" });
        }
        label class="flex flex-col gap-1 md:col-span-2" {
            span class="text-sm font-medium" { "Custom CA certificate (optional)" }
            textarea class="textarea w-full font-mono text-xs" name="ca_cert" rows="3" spellcheck="false"
                placeholder="-----BEGIN CERTIFICATE-----  (for a self-hosted Jira with a private certificate authority)" { (ca_cert) }
        }
    }
}

// ---- organization-wide connection (admin panel)

pub async fn platform_panel(state: &AppState) -> Markup {
    let p = jira::platform(&state.db).await;
    let (using,): (i64,) =
        query_as("SELECT COUNT(*) FROM jira_settings WHERE source = 'platform' AND enabled = 1")
            .fetch_one(&state.db)
            .await
            .unwrap_or((0,));
    panel(
        "Organization Jira",
        html! {
            p class="text-sm opacity-70" {
                "One Jira connection for the whole organization. Team admins can then switch Jira on for a project by choosing this connection and naming the Jira project their issues go to, without handling credentials. A project can still configure its own connection instead."
            }
            p class="text-sm" {
                @if using == 1 { "1 project uses this connection." } @else { (using) " projects use this connection." }
            }
            form method="post" action="/admin/jira" class="grid md:grid-cols-2 gap-4 max-w-3xl" {
                (connection_fields(&p.base_url, &p.auth, &p.username, !p.token.is_empty(), &p.ca_cert))
                label class="flex items-center gap-3 md:col-span-2" {
                    input type="checkbox" class="toggle toggle-primary" name="enabled" checked[p.enabled];
                    span { "Make this connection available to projects" }
                }
                div class="md:col-span-2" { button class="btn btn-primary btn-sm" { "Save and test" } }
            }
            p class="text-xs opacity-60" {
                "The account needs permission to create and edit issues, comment, attach files and move issues in every Jira project that teams will use. Turning the connection off pauses Jira for the projects that use it."
            }
        },
    )
}

pub async fn save_platform(
    State(state): State<AppState>,
    user: User,
    Form(f): Form<crate::actions::admin::JiraForm>,
) -> Res<Response> {
    let (key, message) = match crate::actions::admin::save_jira_platform(&state, &user, f).await? {
        Ok(m) => ("msg", m),
        Err(e) => ("error", e),
    };
    let q: String = url::form_urlencoded::byte_serialize(message.as_bytes()).collect();
    Ok(redirect(format!("/admin?tab=jira&{key}={q}")))
}

// ---- per-project settings

/// The Jira panel on the project page. Only team admins can change it: it either stores
/// credentials or spends the organization's.
pub async fn settings_panel(state: &AppState, project_id: i64, team_admin: bool) -> Res<Markup> {
    let stored = jira::stored_settings(&state.db, project_id)
        .await?
        .unwrap_or_default();
    let platform = jira::platform(&state.db).await;
    let effective = jira::settings(&state.db, project_id)
        .await?
        .unwrap_or_default();
    // Offer the organization's connection when it exists; keep showing it for a project already on it.
    let offer_platform = platform.usable() || stored.uses_platform();
    let on_platform =
        stored.uses_platform() || (offer_platform && stored.base_url.is_empty() && !stored.enabled);
    let base = format!("/projects/{project_id}/jira");
    Ok(panel(
        "Jira",
        html! {
            @if !team_admin {
                p class="text-sm opacity-70" {
                    @if effective.usable() {
                        "Cards in this project can create issues in the Jira project " b { (effective.project_key) } " at " (effective.base_url) "."
                    } @else {
                        "Jira is not connected. A team admin can connect it."
                    }
                }
            } @else {
                p class="text-sm opacity-70" {
                    "Connect this project to Jira so that a card can create a Jira issue. The issue links back to the card and receives the card's title, description, comments and attached files; its status can be changed from the card."
                }
                @if stored.uses_platform() && !platform.usable() {
                    div role="alert" class="alert alert-warning text-sm" {
                        "This project uses the organization's Jira connection, which is currently switched off, so Jira is paused here."
                    }
                }
                form method="post" action=(base) class="grid md:grid-cols-2 gap-4 max-w-3xl" {
                    @if offer_platform {
                        label class="flex flex-col gap-1 md:col-span-2" {
                            span class="text-sm font-medium" { "Connection" }
                            select class="select w-full" name="source" data-show-for {
                                option value="platform" selected[on_platform] {
                                    "The organization's Jira"
                                    @if !platform.base_url.is_empty() { " (" (platform.base_url) ")" }
                                }
                                option value="own" selected[!on_platform] { "A connection just for this project" }
                            }
                            span class="text-xs opacity-60" { "The organization's connection is managed by the platform admins; you only choose the Jira project below." }
                        }
                    } @else {
                        input type="hidden" name="source" value="own";
                    }
                    label class="flex flex-col gap-1" {
                        span class="text-sm font-medium" { "Jira project key" }
                        input class="input w-full font-mono" name="project_key" value=(stored.project_key) placeholder="ABC";
                        span class="text-xs opacity-60" { "Issues created from this project's cards go here." }
                    }
                    label class="flex flex-col gap-1" {
                        span class="text-sm font-medium" { "Issue type" }
                        input class="input w-full" name="issue_type" value=(if stored.issue_type.is_empty() { "Task" } else { stored.issue_type.as_str() });
                    }
                    // Only for the project's own connection (hidden while the organization's is chosen).
                    div class={ "md:col-span-2 " (if offer_platform && on_platform { "hidden" } else { "" }) } data-provider="own" {
                        div class="grid md:grid-cols-2 gap-4" {
                            (connection_fields(&stored.base_url, &stored.auth, &stored.username, !stored.token.is_empty(), &stored.ca_cert))
                        }
                    }
                    label class="flex items-center gap-3 md:col-span-2" {
                        input type="checkbox" class="toggle toggle-primary" name="enabled" checked[stored.enabled];
                        span { "Enable Jira for this project" }
                    }
                    div class="md:col-span-2" { button class="btn btn-primary btn-sm" { "Save and test" } }
                }
            }
        },
    ))
}

fn project_back(project_id: i64, key: &str, message: &str) -> Response {
    let q: String = url::form_urlencoded::byte_serialize(message.as_bytes()).collect();
    redirect(format!("/projects/{project_id}?jira_{key}={q}#jira"))
}

pub async fn save_settings(
    State(state): State<AppState>,
    user: User,
    Path(id): Path<i64>,
    Form(f): Form<crate::actions::admin::JiraForm>,
) -> Res<Response> {
    Ok(
        match crate::actions::admin::save_project_jira(&state, &user, id, f).await? {
            Ok(m) => project_back(id, "msg", &m),
            Err(e) => project_back(id, "error", &e),
        },
    )
}

// ---------------------------------------------------------------- per-card panel

struct Ctx {
    can_edit: bool,
    cfg: Option<Settings>,
}

async fn ctx(state: &AppState, user: &User, card_id: i64) -> Res<Ctx> {
    let card = ops::get_card(&state.db, card_id).await?;
    let access = board_access(&state.db, user, card.board_id).await?;
    let cfg = jira::settings(&state.db, access.project_id)
        .await?
        .filter(Settings::usable);
    Ok(Ctx {
        can_edit: access.can_edit_card(card.created_by, user.id),
        cfg,
    })
}

/// Loaded into the card modal after it opens, so a slow Jira never delays the card itself.
async fn render(
    state: &AppState,
    user: &User,
    card_id: i64,
    notice: Option<Result<String, String>>,
) -> Res<Markup> {
    let c = ctx(state, user, card_id).await?;
    let Some(cfg) = c.cfg else {
        return Ok(html! {});
    };
    let link = jira::link(&state.db, card_id).await?;
    let base = format!("/cards/{card_id}/jira");
    let heading = "text-xs font-semibold uppercase tracking-wide opacity-60";
    let live = match &link {
        Some(l) => match Client::new(state, &cfg) {
            Ok(client) => {
                let status = client.status(&l.issue_key).await;
                let moves = if c.can_edit {
                    client.transitions(&l.issue_key).await.unwrap_or_default()
                } else {
                    Vec::new()
                };
                Some((status, moves))
            }
            Err(e) => Some((Err(e), Vec::new())),
        },
        None => None,
    };
    Ok(html! {
        section class="flex flex-col gap-2" {
            div class=(heading) { "Jira" }
            @match &notice {
                Some(Ok(m)) => div role="alert" class="alert alert-success text-sm py-2" { (m) },
                Some(Err(m)) => div role="alert" class="alert alert-error text-sm py-2" { (m) },
                None => {},
            }
            @match (&link, &live) {
                (Some(l), Some((status, moves))) => {
                    div class="flex flex-wrap items-center gap-2" {
                        a class="link link-primary font-mono font-semibold" href=(cfg.browse_url(&l.issue_key)) target="_blank" rel="noopener" { (l.issue_key) " ↗" }
                        @match status {
                            Ok(s) => span class="badge badge-soft badge-primary" { (s) },
                            Err(e) => span class="text-xs text-error" { (e) },
                        }
                        @if c.can_edit {
                            div class="flex-1" {}
                            button class="btn btn-ghost btn-xs" type="button" hx-post={ (base) "/resync" } hx-target="#jira-panel" title="Send the card's current content to Jira again" { "Resend" }
                            button class="btn btn-ghost btn-xs" type="button" hx-post={ (base) "/unlink" } hx-target="#jira-panel"
                                hx-confirm="Stop updating this Jira issue from the card? The issue itself is kept." { "Unlink" }
                        }
                    }
                    @if !moves.is_empty() {
                        div class="flex flex-wrap items-center gap-1" {
                            span class="text-xs opacity-60 mr-1" { "Move to:" }
                            @for t in moves {
                                form hx-post={ (base) "/transition" } hx-target="#jira-panel" {
                                    input type="hidden" name="transition" value=(t.id);
                                    button class="btn btn-xs btn-outline" title=(if t.to.is_empty() { t.name.clone() } else { format!("{} → {}", t.name, t.to) }) {
                                        (if t.to.is_empty() { t.name.as_str() } else { t.to.as_str() })
                                    }
                                }
                            }
                        }
                    }
                    @if !l.last_error.is_empty() {
                        div role="alert" class="alert alert-warning text-sm py-2" { "The last update to Jira failed: " (l.last_error) }
                    }
                    p class="text-xs opacity-60" {
                        "The title, description, comments and attached files of this card are sent to the issue as they change."
                        @if let Some(at) = &l.synced_at { " Last sent " (crate::views::timestamp(at)) "." }
                    }
                }
                _ => {
                    @if c.can_edit {
                        div class="flex items-center gap-3" {
                            button class="btn btn-sm btn-outline btn-primary" type="button" hx-post={ (base) "/create" } hx-target="#jira-panel" hx-disabled-elt="this" {
                                "Create Jira issue"
                            }
                            span class="text-xs opacity-60" { "In project " span class="font-mono" { (cfg.project_key) } " as a " (cfg.issue_type) ", linked back to this card." }
                        }
                    } @else {
                        p class="text-sm opacity-60" { "No Jira issue has been created from this card." }
                    }
                }
            }
        }
    })
}

pub async fn panel_fragment(
    State(state): State<AppState>,
    user: User,
    Path(id): Path<i64>,
) -> Res<Markup> {
    render(&state, &user, id, None).await
}

pub async fn create(
    State(state): State<AppState>,
    user: User,
    Path(id): Path<i64>,
) -> Res<Response> {
    let notice = crate::actions::cards::jira_create(&state, &user, id).await?;
    // The board refresh puts the issue key on the card's tile.
    Ok((
        super::REFRESH,
        render(&state, &user, id, Some(notice)).await?,
    )
        .into_response())
}

#[derive(Deserialize)]
pub struct TransitionForm {
    transition: String,
}

pub async fn transition(
    State(state): State<AppState>,
    user: User,
    Path(id): Path<i64>,
    Form(f): Form<TransitionForm>,
) -> Res<Markup> {
    let outcome = crate::actions::cards::jira_transition(&state, &user, id, &f.transition).await?;
    render(&state, &user, id, Some(outcome)).await
}

pub async fn resync(State(state): State<AppState>, user: User, Path(id): Path<i64>) -> Res<Markup> {
    let outcome = crate::actions::cards::jira_resync(&state, &user, id).await?;
    render(&state, &user, id, Some(outcome)).await
}

pub async fn unlink(
    State(state): State<AppState>,
    user: User,
    Path(id): Path<i64>,
) -> Res<Response> {
    crate::actions::cards::jira_unlink(&state, &user, id).await?;
    let notice = Some(Ok("Unlinked. The Jira issue was left as it is.".to_string()));
    Ok((super::REFRESH, render(&state, &user, id, notice).await?).into_response())
}
