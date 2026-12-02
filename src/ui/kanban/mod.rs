//! The kanban in mage's window: autokan's teams, projects, boards and cards, drawn
//! natively and driven through its JSON API (crate::kanban), on this machine's own
//! boards or a shared server's. The left bar switches between it and mage.

mod admin;
mod board;
mod card;
mod files;
mod form;
mod org;
pub(crate) mod style;

use super::input::TextInput;
use super::theme;
use autokan::actions::boards::BoardView;
use autokan::actions::org::{ProjectDetail, TeamDetail, TeamSummary};
use gpui::{
    App, Context, Entity, FocusHandle, Focusable, FontWeight, IntoElement, ParentElement, Render,
    SharedString, Styled, WeakEntity, Window, div, prelude::*, px,
};
use serde::de::DeserializeOwned;
use serde_json::Value;

/// What the view shows.
#[derive(Clone, Debug, PartialEq)]
pub enum Page {
    Home,
    Team(i64),
    Project(i64),
    Board(i64),
    BoardSettings(i64),
    Admin,
}

pub struct KanbanView {
    pub(crate) client: Option<crate::kanban::Client>,
    /// Why there's no client (not signed in, the server is down).
    pub(crate) offline: Option<String>,
    pub(crate) page: Page,
    /// A message after an action: (text, is an error).
    pub(crate) notice: Option<(String, bool)>,
    pub(crate) me: Option<Value>,
    pub(crate) home: Option<Vec<TeamSummary>>,
    pub(crate) team: Option<TeamDetail>,
    pub(crate) project: Option<ProjectDetail>,
    pub(crate) board: Option<BoardView>,
    pub(crate) card: Option<card::CardModal>,
    pub(crate) admin: Option<admin::AdminPage>,
    pub(crate) board_settings: Option<board::Settings>,
    /// The one-line inputs pages use ("New team", "New card" per column, ...), by key.
    pub(crate) inputs: std::collections::HashMap<String, Entity<TextInput>>,
    /// The workspace, for Send To Agent (it opens tabs).
    pub(crate) workspace: WeakEntity<super::view::MageView>,
    /// The configured shared server (`kanban_server`), if any.
    pub(crate) server: Option<String>,
    /// Settings forms, by name (see `form`).
    pub(crate) forms: std::collections::HashMap<String, form::Form>,
    /// The agent services (for choosing a project's or column's agent).
    pub(crate) services: Vec<Value>,
    pub(crate) project_jira_editable: bool,
    /// A card asked for before the client was ready, opened once it is.
    pub(crate) pending_card: Option<i64>,
    /// The column whose "Add a card" field is open (0: the new column's).
    pub(crate) adding: Option<i64>,
    /// Attached images, fetched as cards show them.
    pub(crate) previews: files::Previews,
    focus: FocusHandle,
}

impl KanbanView {
    pub fn new(
        workspace: WeakEntity<super::view::MageView>,
        server: Option<String>,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut view = KanbanView {
            client: None,
            offline: None,
            page: Page::Home,
            notice: None,
            me: None,
            home: None,
            team: None,
            project: None,
            board: None,
            card: None,
            admin: None,
            board_settings: None,
            inputs: Default::default(),
            workspace,
            server,
            forms: Default::default(),
            services: Vec::new(),
            project_jira_editable: false,
            pending_card: None,
            adding: None,
            previews: Default::default(),
            focus: cx.focus_handle(),
        };
        view.connect(cx);
        view
    }

    /// Connects (the local boards, or the configured server), then shows the home page.
    pub fn connect(&mut self, cx: &mut Context<Self>) {
        let server = self.server.clone();
        let task =
            crate::runtime::spawn(async move { crate::kanban::connect(server.as_deref()).await });
        cx.spawn(async move |this, cx| {
            let result = task.await.map_err(anyhow::Error::from).and_then(|r| r);
            let _ = this.update(cx, |view, cx| {
                match result {
                    Ok(client) => {
                        view.client = Some(client);
                        view.offline = None;
                        // The page asked for while connecting, Home by default.
                        let page = view.page.clone();
                        view.go(page, cx);
                        if view.page != Page::Home && view.me.is_none() {
                            view.load("/api/v1/me".into(), cx, |view, me: Value, _| {
                                view.me = Some(me)
                            });
                        }
                        if let Some(card) = view.pending_card.take() {
                            view.open_card(card, cx);
                        }
                    }
                    Err(error) => view.offline = Some(format!("{error:#}")),
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Shows `page`, loading what it needs.
    pub fn go(&mut self, page: Page, cx: &mut Context<Self>) {
        self.page = page.clone();
        self.card = None;
        match page {
            Page::Home => self.load("/api/v1/home".into(), cx, |view, home: Value, _| {
                view.me = Some(home["user"].clone());
                view.home = serde_json::from_value(home["teams"].clone()).ok();
            }),
            Page::Team(id) => self.load(format!("/api/v1/teams/{id}"), cx, |view, team, _| {
                view.team = Some(team)
            }),
            Page::Project(id) => {
                self.load(format!("/api/v1/projects/{id}"), cx, |view, project, _| {
                    view.project = Some(project)
                });
                self.load(
                    format!("/api/v1/projects/{id}/jira"),
                    cx,
                    |view, jira: Value, cx| view.set_project_jira(jira, cx),
                );
                self.load(
                    "/api/v1/agent/services".into(),
                    cx,
                    |view, services: Value, _| view.set_services(services),
                );
            }
            Page::Board(id) => self.load(format!("/api/v1/boards/{id}"), cx, |view, board, _| {
                view.board = Some(board)
            }),
            Page::BoardSettings(id) => self.load(
                format!("/api/v1/boards/{id}/settings"),
                cx,
                |view, s: Value, cx| view.set_board_settings(s, cx),
            ),
            Page::Admin => self.load("/api/v1/admin".into(), cx, |view, a: Value, cx| {
                view.set_admin(a, cx)
            }),
        }
        cx.notify();
    }

    /// Reloads what the page shows (after a change).
    pub fn refresh(&mut self, cx: &mut Context<Self>) {
        let card = self.card.as_ref().map(|c| c.detail.id);
        self.go(self.page.clone(), cx);
        if let Some(id) = card {
            self.open_card(id, cx);
        }
    }

    /// GETs `path` and hands the answer to `then`; failures show as a notice.
    pub fn load<T: DeserializeOwned + Send + 'static>(
        &mut self,
        path: String,
        cx: &mut Context<Self>,
        then: impl FnOnce(&mut Self, T, &mut Context<Self>) + 'static,
    ) {
        let Some(client) = self.client.clone() else {
            return;
        };
        let task = crate::runtime::spawn(async move { client.get::<T>(&path).await });
        cx.spawn(async move |this, cx| {
            let result = task.await.map_err(anyhow::Error::from).and_then(|r| r);
            let _ = this.update(cx, |view, cx| {
                match result {
                    Ok(value) => then(view, value, cx),
                    Err(error) => view.notice = Some((format!("{error:#}"), true)),
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Sends a change; on success shows the answer's `message` (if any) and refreshes.
    pub fn act(&mut self, method: &'static str, path: String, body: Value, cx: &mut Context<Self>) {
        self.act_then(method, path, body, cx, |view, _, cx| view.refresh(cx));
    }

    pub fn act_then(
        &mut self,
        method: &'static str,
        path: String,
        body: Value,
        cx: &mut Context<Self>,
        then: impl FnOnce(&mut Self, Value, &mut Context<Self>) + 'static,
    ) {
        let Some(client) = self.client.clone() else {
            return;
        };
        let task =
            crate::runtime::spawn(async move { client.send::<Value>(method, &path, body).await });
        cx.spawn(async move |this, cx| {
            let result = task.await.map_err(anyhow::Error::from).and_then(|r| r);
            let _ = this.update(cx, |view, cx| {
                match result {
                    Ok(answer) => {
                        if let Some(message) = answer["message"].as_str() {
                            view.notice = Some((message.to_owned(), answer["ok"] == false));
                        }
                        then(view, answer, cx);
                    }
                    Err(error) => view.notice = Some((format!("{error:#}"), true)),
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// A one-line input for `key`, made the first time it's asked for.
    pub fn input(
        &mut self,
        key: &str,
        placeholder: &str,
        cx: &mut Context<Self>,
    ) -> Entity<TextInput> {
        if let Some(input) = self.inputs.get(key) {
            return input.clone();
        }
        let input = cx.new(|cx| TextInput::new(false, placeholder.to_owned(), cx));
        self.inputs.insert(key.to_owned(), input.clone());
        input
    }

    /// The text in input `key`, cleared.
    pub fn take_input(&mut self, key: &str, cx: &mut Context<Self>) -> String {
        let Some(input) = self.inputs.get(key).cloned() else {
            return String::new();
        };
        let text = input.read(cx).text().trim().to_owned();
        input.update(cx, |i, cx| i.set_text("", cx));
        text
    }

    fn can_create_teams(&self) -> bool {
        self.me
            .as_ref()
            .is_some_and(|m| m["can_create_teams"] == true)
    }

    fn sees_admin(&self) -> bool {
        self.me
            .as_ref()
            .is_some_and(|m| m["sees_admin"] == true || m["breakglass"] == true)
    }
}

impl Focusable for KanbanView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

/// A small clickable label.
pub(crate) fn link(
    id: impl Into<gpui::ElementId>,
    label: impl Into<SharedString>,
) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .cursor_pointer()
        .text_color(theme::secondary())
        .hover(|d| d.text_color(theme::text()))
        .child(label.into())
}

/// A filled button.
pub(crate) fn button(
    id: impl Into<gpui::ElementId>,
    label: impl Into<SharedString>,
) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .flex_none()
        .px(px(12.))
        .py(px(4.))
        .rounded(px(6.))
        .cursor_pointer()
        .bg(theme::chip())
        .text_color(theme::on_chip())
        .font_weight(FontWeight::BOLD)
        .hover(|d| d.bg(theme::selected_bg()))
        .child(label.into())
}

/// A section heading: small capitals, as on the web pages.
pub(crate) fn heading(text: impl Into<SharedString>) -> gpui::Div {
    style::label(text).pt(px(14.)).pb(px(4.))
}

/// A field box around an input, sharing a row with buttons (it takes the room left).
pub(crate) fn field(input: &Entity<TextInput>) -> gpui::Div {
    div()
        .flex()
        .flex_1()
        .min_w_0()
        .px(px(10.))
        .py(px(5.))
        .rounded(px(6.))
        .bg(theme::prompt_bg())
        .border_1()
        .border_color(theme::raised_max())
        .child(input.clone())
}

/// A field box on a line of its own, in a column: as wide as the column. (A growing
/// field in a scrolling column would grow without end.)
pub(crate) fn field_block(input: &Entity<TextInput>) -> gpui::Div {
    div()
        .flex()
        .w_full()
        .min_w_0()
        .px(px(10.))
        .py(px(6.))
        .rounded(px(6.))
        .bg(theme::prompt_bg())
        .border_1()
        .border_color(theme::raised_max())
        .child(input.clone())
}

impl Render for KanbanView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let mut root = div()
            .track_focus(&self.focus)
            .key_context("Kanban")
            .size_full()
            .flex()
            .flex_col()
            .bg(theme::bg())
            .child(self.render_bar(cx));
        if let Some((text, error)) = self.notice.clone() {
            root = root.child(
                div()
                    .id("kanban-notice")
                    .mx(px(16.))
                    .mt(px(8.))
                    .px(px(12.))
                    .py(px(6.))
                    .bg(theme::raised_high())
                    .border_l_2()
                    .border_color(if error {
                        theme::error()
                    } else {
                        theme::success()
                    })
                    .text_color(theme::text())
                    .cursor_pointer()
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.notice = None;
                        cx.notify();
                    }))
                    .child(text),
            );
        }
        let body: gpui::AnyElement = if let Some(why) = &self.offline {
            self.render_offline(why.clone(), cx).into_any_element()
        } else if self.client.is_none() {
            div()
                .p(px(24.))
                .text_color(theme::muted())
                .child("Opening the kanban…")
                .into_any_element()
        } else {
            match self.page.clone() {
                Page::Home => self.render_home(cx).into_any_element(),
                Page::Team(_) => self.render_team(cx).into_any_element(),
                Page::Project(_) => self.render_project(cx).into_any_element(),
                Page::Board(_) => self.render_board(window, cx).into_any_element(),
                Page::BoardSettings(_) => self.render_board_settings(cx).into_any_element(),
                Page::Admin => self.render_admin(cx).into_any_element(),
            }
        };
        root = root.child(div().flex_1().min_h_0().child(body));
        if self.card.is_some() {
            root = root.child(self.render_card(window, cx));
        }
        root
    }
}

impl KanbanView {
    /// The top bar: where these boards are, the way home, and Admin.
    fn render_bar(&mut self, cx: &mut Context<Self>) -> impl IntoElement {
        let place = match &self.server {
            Some(server) => server
                .trim_start_matches("https://")
                .trim_start_matches("http://")
                .to_owned(),
            None => "this computer".to_owned(),
        };
        let who = self
            .me
            .as_ref()
            .and_then(|m| m["display_name"].as_str().map(str::to_owned))
            .unwrap_or_default();
        let mut bar = div()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(16.))
            .px(px(16.))
            .py(px(8.))
            .bg(theme::raised())
            .border_b_1()
            .border_color(theme::border())
            .shadow(style::shadow())
            .child(
                div()
                    .id("kanban-home")
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(8.))
                    .cursor_pointer()
                    .on_click(cx.listener(|this, _, _, cx| this.go(Page::Home, cx)))
                    .child(gpui::img(icon()).size(px(22.)))
                    .child(
                        div()
                            .text_size(px(16.))
                            .font_weight(FontWeight::BOLD)
                            .text_color(theme::primary())
                            .child("Kanban"),
                    ),
            )
            .child(style::pill(place, theme::raised_high(), theme::muted()))
            .child(div().flex_1());
        if self.sees_admin() {
            bar = bar.child(
                link("kanban-admin", "Admin")
                    .on_click(cx.listener(|this, _, _, cx| this.go(Page::Admin, cx))),
            );
        }
        if !who.is_empty() {
            bar = bar.child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(8.))
                    .child(style::avatar(&who, 26.))
                    .child(
                        div()
                            .text_color(theme::text())
                            .font_weight(FontWeight::BOLD)
                            .child(who),
                    ),
            );
        }
        if self.server.is_some() && self.client.is_some() {
            bar = bar.child(
                link("kanban-sign-out", "Sign out")
                    .on_click(cx.listener(|this, _, _, cx| this.sign_out(cx))),
            );
        }
        bar
    }

    /// Signed out of (or not yet signed in to) the shared server.
    fn render_offline(&mut self, why: String, cx: &mut Context<Self>) -> impl IntoElement {
        let Some(server) = self.server.clone() else {
            return div()
                .p(px(24.))
                .text_color(theme::error())
                .child(format!("The kanban couldn't open: {why}"));
        };
        let user = self.input("signin-user", "Username", cx);
        let password = self.input("signin-password", "Password", cx);
        password.update(cx, |i, cx| {
            if !i.is_masked() {
                i.set_masked(true, cx)
            }
        });
        div()
            .p(px(24.))
            .flex()
            .flex_col()
            .gap(px(10.))
            .max_w(px(520.))
            .child(
                div()
                    .font_weight(FontWeight::BOLD)
                    .text_color(theme::text())
                    .child(format!("Sign in to {server}")),
            )
            .child(div().text_color(theme::muted()).child(why))
            .child(
                button(
                    "signin-browser",
                    "Sign in with single sign-on (opens your browser)",
                )
                .on_click(cx.listener(|this, _, _, cx| this.sign_in_browser(cx))),
            )
            .child(
                div()
                    .pt(px(8.))
                    .text_color(theme::muted())
                    .child("Or with a password (the break glass account, or the directory):"),
            )
            .child(
                div()
                    .flex()
                    .flex_row()
                    .gap(px(8.))
                    .child(field(&user))
                    .child(field(&password)),
            )
            .child(
                div()
                    .flex()
                    .flex_row()
                    .gap(px(8.))
                    .child(
                        button("signin-password-btn", "Sign in")
                            .on_click(cx.listener(|this, _, _, cx| this.sign_in("password", cx))),
                    )
                    .child(
                        button("signin-ldap-btn", "Sign in with the directory (LDAP)")
                            .on_click(cx.listener(|this, _, _, cx| this.sign_in("ldap", cx))),
                    ),
            )
    }

    fn sign_in(&mut self, method: &'static str, cx: &mut Context<Self>) {
        let Some(server) = self.server.clone() else {
            return;
        };
        let user = self.take_input("signin-user", cx);
        let password = self.take_input("signin-password", cx);
        let task = crate::runtime::spawn(async move {
            crate::kanban::sign_in(&server, method, &user, &password).await
        });
        cx.spawn(async move |this, cx| {
            let result = task.await.map_err(anyhow::Error::from).and_then(|r| r);
            let _ = this.update(cx, |view, cx| match result {
                Ok(()) => view.connect(cx),
                Err(error) => {
                    view.offline = Some(format!("{error:#}"));
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn sign_in_browser(&mut self, cx: &mut Context<Self>) {
        let Some(server) = self.server.clone() else {
            return;
        };
        let (open_tx, open_rx) = std::sync::mpsc::channel::<String>();
        let task = crate::runtime::spawn(async move {
            crate::kanban::sign_in_browser(&server, move |url| {
                let _ = open_tx.send(url);
            })
            .await
        });
        // The browser opens from the UI thread.
        cx.spawn(async move |this, cx| {
            if let Ok(url) = cx
                .background_executor()
                .spawn(async move { open_rx.recv() })
                .await
            {
                let _ = cx.update(|cx| cx.open_url(&url));
            }
            let _ = this.update(cx, |view, cx| {
                view.offline = Some("Finish signing in in your browser.".into());
                cx.notify();
            });
            let result = task.await.map_err(anyhow::Error::from).and_then(|r| r);
            let _ = this.update(cx, |view, cx| match result {
                Ok(()) => view.connect(cx),
                Err(error) => {
                    view.offline = Some(format!("{error:#}"));
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn sign_out(&mut self, cx: &mut Context<Self>) {
        let server = self.server.clone().unwrap_or_default();
        if let Some(client) = self.client.take() {
            crate::runtime::spawn(async move {
                let _ = client.act("POST", "/api/v1/logout", Value::Null).await;
            });
        }
        crate::kanban::save_token(&server, "");
        self.offline = Some("Signed out.".into());
        cx.notify();
    }

    /// Teams, their projects and boards.
    fn render_home(&mut self, cx: &mut Context<Self>) -> impl IntoElement {
        let new_team = self.input("new-team", "New team name", cx);
        let who = self
            .me
            .as_ref()
            .and_then(|m| m["display_name"].as_str().map(str::to_owned))
            .unwrap_or_default();
        let mut page = div()
            .id("kanban-home")
            .size_full()
            .overflow_y_scroll()
            .px(px(32.))
            .py(px(24.))
            .flex()
            .flex_col()
            .gap(px(18.));
        // A welcome, and making a team, side by side.
        let mut top = div()
            .flex()
            .flex_row()
            .flex_wrap()
            .items_end()
            .gap(px(16.))
            .child(
                div()
                    .flex_1()
                    .min_w(px(260.))
                    .flex()
                    .flex_col()
                    .gap(px(2.))
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .text_size(px(24.))
                            .font_weight(FontWeight::BOLD)
                            .text_color(theme::text())
                            .child("Welcome back")
                            .when(!who.is_empty(), |d| {
                                d.child(", ")
                                    .child(div().text_color(theme::primary()).child(who.clone()))
                            }),
                    )
                    .child(
                        div()
                            .text_color(theme::muted())
                            .child("Pick a board, or a team or project to manage it."),
                    ),
            );
        if self.can_create_teams() {
            top = top.child(
                div()
                    .flex()
                    .flex_row()
                    .gap(px(8.))
                    .w(px(380.))
                    .child(field(&new_team))
                    .child(button("create-team", "Create team").on_click(cx.listener(
                        |this, _, _, cx| {
                            let name = this.take_input("new-team", cx);
                            if !name.is_empty() {
                                this.act_then(
                                    "POST",
                                    "/api/v1/teams".into(),
                                    serde_json::json!({"name": name}),
                                    cx,
                                    |view, a, cx| {
                                        if let Some(id) = a["id"].as_i64() {
                                            view.go(Page::Team(id), cx);
                                        }
                                    },
                                );
                            }
                        },
                    ))),
            );
        }
        page = page.child(top);
        let Some(teams) = self.home.clone() else {
            return page.child(div().text_color(theme::muted()).child("Loading…"));
        };
        if teams.is_empty() {
            page = page.child(
                div()
                    .text_color(theme::muted())
                    .child(if self.can_create_teams() {
                        "No teams yet. Create one above, then a project in it, then a board."
                    } else {
                        "You aren't on any team yet: ask a team admin to add you."
                    }),
            );
        }
        for team in teams {
            let team_id = team.id;
            let boards: usize = team.projects.iter().map(|p| p.boards.len()).sum();
            let plural =
                |n: usize, word: &str| format!("{n} {word}{}", if n == 1 { "" } else { "s" });
            // The team: a tile with its initials, its name, and what it holds.
            let head = div()
                .id(("team", team.id as usize))
                .flex()
                .flex_row()
                .items_center()
                .gap(px(14.))
                .cursor_pointer()
                .on_click(cx.listener(move |this, _, _, cx| this.go(Page::Team(team_id), cx)))
                .child(
                    div()
                        .size(px(42.))
                        .flex_none()
                        .rounded(px(8.))
                        .bg(theme::selected_bg())
                        .flex()
                        .items_center()
                        .justify_center()
                        .font_weight(FontWeight::BOLD)
                        .text_color(theme::primary())
                        .child(style::initials(&team.name)),
                )
                .child(
                    div().flex().flex_col().child(style::label("Team")).child(
                        div()
                            .text_size(px(18.))
                            .font_weight(FontWeight::BOLD)
                            .text_color(theme::text())
                            .hover(|d| d.text_color(theme::primary()))
                            .child(team.name.clone()),
                    ),
                )
                .child(div().flex_1())
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .gap(px(14.))
                        .text_size(theme::SMALL_SIZE)
                        .text_color(theme::muted())
                        .child(plural(team.projects.len(), "project"))
                        .child(plural(boards, "board")),
                );
            let mut block = style::panel(true).max_w(px(1100.)).child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(14.))
                    .px(px(18.))
                    .py(px(16.))
                    .child(head),
            );
            let mut inner = div().flex().flex_col().gap(px(12.)).px(px(18.)).pb(px(16.));
            if team.projects.is_empty() {
                inner = inner.child(div().text_color(theme::muted()).child("No projects yet."));
            }
            for project in team.projects {
                let project_id = project.id;
                let mut row = div()
                    .flex()
                    .flex_row()
                    .flex_wrap()
                    .items_center()
                    .gap(px(10.))
                    .pt(px(10.))
                    .border_t_1()
                    .border_color(theme::border())
                    .child(
                        div()
                            .min_w(px(170.))
                            .flex()
                            .flex_col()
                            .child(style::label("Project"))
                            .child(
                                link(("project", project.id as usize), project.name.clone())
                                    .font_weight(FontWeight::BOLD)
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.go(Page::Project(project_id), cx)
                                    })),
                            ),
                    );
                for board in project.boards {
                    let board_id = board.id;
                    row =
                        row.child(
                            style::tile()
                                .id(("board-tile", board.id as usize))
                                .gap(px(2.))
                                .min_w(px(170.))
                                .cursor_pointer()
                                .hover(|d| d.border_color(theme::primary()))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.go(Page::Board(board_id), cx)
                                }))
                                .child(div().text_color(theme::text()).child(board.name))
                                .child(
                                    div()
                                        .text_size(theme::SMALL_SIZE)
                                        .text_color(theme::muted())
                                        .child(format!("{} cards", board.cards)),
                                ),
                        );
                }
                inner = inner.child(row);
            }
            block = block.child(inner);
            page = page.child(block);
        }
        page
    }
}

/// Autokan's icon, for the left bar.
pub fn icon() -> std::sync::Arc<gpui::Image> {
    static ICON: std::sync::LazyLock<std::sync::Arc<gpui::Image>> =
        std::sync::LazyLock::new(|| {
            std::sync::Arc::new(gpui::Image::from_bytes(
                gpui::ImageFormat::Svg,
                include_bytes!("../../../crates/autokan/static/favicon.svg").to_vec(),
            ))
        });
    ICON.clone()
}
