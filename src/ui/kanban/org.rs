//! Team and project pages: members and their roles or switches, projects and boards,
//! the project's agent default and its Jira connection.

use super::form::{self, Spec};
use super::{KanbanView, Page, button, field, heading, link};
use crate::ui::theme;
use gpui::{
    Context, FontWeight, IntoElement, ParentElement, SharedString, Styled, div, prelude::*, px,
};
use serde_json::{Value, json};

const JIRA: &[Spec] = &[
    form::check("enabled", "Jira is on for this project", ""),
    form::text(
        "project_key",
        "Jira project key",
        "Issues made from cards go to this project, e.g. ABC.",
    ),
    form::text("issue_type", "Issue type", "Task unless you say otherwise."),
    form::text(
        "base_url",
        "Jira address (own connection)",
        "Cloud: https://your-site.atlassian.net. Self-hosted: the address you open, including any path.",
    ),
    form::text(
        "username",
        "Email or username (own connection)",
        "Not needed with a personal access token.",
    ),
    form::secret(
        "token",
        "API token, personal access token or password (own connection)",
        "",
    ),
    form::multiline(
        "ca_cert",
        "Custom CA certificate (own connection)",
        "For a self-hosted Jira with a private certificate authority.",
    ),
];

/// The five project switches, as the API names them, with what they let people do.
const SWITCHES: &[(&str, &str)] = &[
    ("manage", "Manage"),
    ("create_cards", "Create cards"),
    ("comment", "Comment"),
    ("edit_own", "Edit own cards"),
    ("edit_all", "Edit all cards"),
];

impl KanbanView {
    pub(crate) fn set_project_jira(&mut self, jira: Value, cx: &mut Context<Self>) {
        let mut specs = vec![form::choice(
            "source",
            "Connection",
            "",
            &if jira["platform_available"] == true {
                vec![
                    ("platform", "The organization's Jira"),
                    ("own", "A connection just for this project"),
                ]
            } else {
                vec![("own", "A connection just for this project")]
            },
        )];
        specs.push(form::choice(
            "auth",
            "Sign-in method (own connection)",
            "",
            &[
                ("basic", "Email + API token, or username + password"),
                ("bearer", "Personal access token"),
            ],
        ));
        specs.extend_from_slice(JIRA);
        self.set_form("project-jira", &specs, &jira, cx);
        self.project_jira_editable = jira["can_edit"] == true;
    }

    pub(crate) fn set_services(&mut self, services: Value) {
        self.services = services.as_array().cloned().unwrap_or_default();
    }

    /// "Inherit" plus every service's models, as agent targets.
    fn agent_targets(&self) -> Vec<(String, String)> {
        let mut out = vec![(
            String::new(),
            "Inherit (the organisation's default)".to_owned(),
        )];
        for service in &self.services {
            for model in service["models"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
            {
                out.push((
                    format!("{}|{model}", service["id"]),
                    format!("{} · {model}", service["name"].as_str().unwrap_or("")),
                ));
            }
        }
        out
    }

    pub(crate) fn render_team(&mut self, cx: &mut Context<Self>) -> gpui::AnyElement {
        let Some(team) = self.team.clone() else {
            return div()
                .p(px(20.))
                .text_color(theme::muted())
                .child("Loading…")
                .into_any_element();
        };
        let id = team.id;
        let mut page = div()
            .id("team-page")
            .size_full()
            .overflow_y_scroll()
            .p(px(20.))
            .flex()
            .flex_col()
            .gap(px(6.))
            .child(
                div()
                    .text_size(px(18.))
                    .font_weight(FontWeight::BOLD)
                    .text_color(theme::text())
                    .child(team.name.clone()),
            );
        page = page.child(heading("Projects"));
        for project in &team.projects {
            let pid = project.id;
            page = page.child(
                link(
                    ("team-project", project.id as usize),
                    format!("{} · {} boards", project.name, project.boards.len()),
                )
                .on_click(cx.listener(move |this, _, _, cx| this.go(Page::Project(pid), cx))),
            );
        }
        if team.projects.is_empty() {
            page = page.child(div().text_color(theme::muted()).child("No projects yet."));
        }
        if team.admin {
            let new_project = self.input("new-project", "New project name", cx);
            page = page.child(
                div()
                    .flex()
                    .flex_row()
                    .gap(px(8.))
                    .max_w(px(520.))
                    .child(field(&new_project))
                    .child(
                        button("create-project", "Create project").on_click(cx.listener(
                            move |this, _, _, cx| {
                                let name = this.take_input("new-project", cx);
                                if !name.is_empty() {
                                    this.act_then(
                                        "POST",
                                        format!("/api/v1/teams/{id}/projects"),
                                        json!({"name": name}),
                                        cx,
                                        |view, a, cx| {
                                            if let Some(pid) = a["id"].as_i64() {
                                                view.go(Page::Project(pid), cx);
                                            }
                                        },
                                    );
                                }
                            },
                        )),
                    ),
            );
        }
        page = page.child(heading("Members"));
        for member in &team.members {
            let uid = member.id;
            let admin = member.role == "admin";
            let mut row = div()
                .flex()
                .flex_row()
                .gap(px(10.))
                .child(
                    div()
                        .min_w(px(220.))
                        .text_color(theme::text())
                        .child(format!("{} ({})", member.display_name, member.username)),
                )
                .child(
                    div()
                        .text_color(if admin {
                            theme::primary()
                        } else {
                            theme::muted()
                        })
                        .child(member.role.clone()),
                );
            if team.admin {
                row = row
                    .child(
                        link(
                            ("member-role", uid as usize),
                            if admin { "make member" } else { "make admin" },
                        )
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.act(
                                "PUT",
                                format!("/api/v1/teams/{id}/members/{uid}"),
                                json!({"role": if admin { "member" } else { "admin" }}),
                                cx,
                            )
                        })),
                    )
                    .child(
                        link(("member-remove", uid as usize), "remove")
                            .text_color(theme::error())
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.act(
                                    "DELETE",
                                    format!("/api/v1/teams/{id}/members/{uid}"),
                                    json!({}),
                                    cx,
                                )
                            })),
                    );
            }
            page = page.child(row);
        }
        if team.members.is_empty() {
            page = page.child(
                div()
                    .text_color(theme::muted())
                    .child("Nobody has joined this team yet."),
            );
        }
        if team.admin && !team.candidates.is_empty() {
            page = page.child(heading("Add someone"));
            let mut people = div().flex().flex_row().flex_wrap().gap(px(6.));
            for person in &team.candidates {
                let uid = person.id;
                people = people.child(
                    button(
                        ("team-add", uid as usize),
                        format!("+ {}", person.display_name),
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.act(
                            "PUT",
                            format!("/api/v1/teams/{id}/members/{uid}"),
                            json!({"role": "member"}),
                            cx,
                        )
                    })),
                );
            }
            page = page.child(people);
        }
        if team.admin {
            let rename = self.input("rename-team", "New name", cx);
            page = page.child(heading("Team")).child(
                div()
                    .flex()
                    .flex_row()
                    .gap(px(8.))
                    .max_w(px(620.))
                    .child(field(&rename))
                    .child(button("rename-team-btn", "Rename").on_click(cx.listener(
                        move |this, _, _, cx| {
                            let name = this.take_input("rename-team", cx);
                            if !name.is_empty() {
                                this.act(
                                    "PUT",
                                    format!("/api/v1/teams/{id}"),
                                    json!({"name": name}),
                                    cx,
                                );
                            }
                        },
                    )))
                    .child(
                        link("delete-team", "Delete the team")
                            .text_color(theme::error())
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.act_then(
                                    "DELETE",
                                    format!("/api/v1/teams/{id}"),
                                    json!({}),
                                    cx,
                                    |view, _, cx| view.go(Page::Home, cx),
                                );
                            })),
                    ),
            );
        }
        page.into_any_element()
    }

    pub(crate) fn render_project(&mut self, cx: &mut Context<Self>) -> gpui::AnyElement {
        let Some(project) = self.project.clone() else {
            return div()
                .p(px(20.))
                .text_color(theme::muted())
                .child("Loading…")
                .into_any_element();
        };
        let (id, team_id) = (project.id, project.team_id);
        let access = project.access.clone();
        let mut page = div()
            .id("project-page")
            .size_full()
            .overflow_y_scroll()
            .p(px(20.))
            .flex()
            .flex_col()
            .gap(px(6.))
            .child(
                link("crumb-team", project.team_name.clone())
                    .on_click(cx.listener(move |this, _, _, cx| this.go(Page::Team(team_id), cx))),
            )
            .child(
                div()
                    .text_size(px(18.))
                    .font_weight(FontWeight::BOLD)
                    .text_color(theme::text())
                    .child(project.name.clone()),
            );
        if !project.description.is_empty() {
            page = page.child(
                div()
                    .text_color(theme::text_soft())
                    .child(project.description.clone()),
            );
        }
        page = page.child(
            div()
                .flex()
                .flex_row()
                .gap(px(10.))
                .child(if access.member {
                    link("leave-project", "Leave the project").on_click(cx.listener(
                        move |this, _, _, cx| {
                            this.act(
                                "POST",
                                format!("/api/v1/projects/{id}/leave"),
                                json!({}),
                                cx,
                            )
                        },
                    ))
                } else {
                    link("join-project", "Join the project").on_click(cx.listener(
                        move |this, _, _, cx| {
                            this.act("POST", format!("/api/v1/projects/{id}/join"), json!({}), cx)
                        },
                    ))
                }),
        );
        page = page.child(heading("Boards"));
        let mut boards = div().flex().flex_row().flex_wrap().gap(px(8.));
        for board in &project.boards {
            let bid = board.id;
            boards = boards.child(
                div()
                    .id(("project-board", board.id as usize))
                    .px(px(12.))
                    .py(px(8.))
                    .bg(theme::raised_high())
                    .border_l_2()
                    .border_color(theme::primary())
                    .cursor_pointer()
                    .hover(|d| d.bg(theme::selected_bg()))
                    .on_click(cx.listener(move |this, _, _, cx| this.go(Page::Board(bid), cx)))
                    .child(div().text_color(theme::text()).child(board.name.clone()))
                    .child(
                        div()
                            .text_size(theme::SMALL_SIZE)
                            .text_color(theme::muted())
                            .child(format!("{} cards", board.cards)),
                    ),
            );
        }
        page = page.child(boards);
        if access.manage {
            let new_board = self.input("new-board", "New board name", cx);
            page = page.child(
                div()
                    .flex()
                    .flex_row()
                    .gap(px(8.))
                    .max_w(px(520.))
                    .child(field(&new_board))
                    .child(button("create-board", "Create board").on_click(cx.listener(
                        move |this, _, _, cx| {
                            let name = this.take_input("new-board", cx);
                            if !name.is_empty() {
                                this.act_then(
                                    "POST",
                                    format!("/api/v1/projects/{id}/boards"),
                                    json!({"name": name}),
                                    cx,
                                    |view, a, cx| {
                                        if let Some(bid) = a["id"].as_i64() {
                                            view.go(Page::Board(bid), cx);
                                        }
                                    },
                                );
                            }
                        },
                    ))),
            );
        }
        page = page.child(heading("Members"));
        for member in &project.members {
            let uid = member.id;
            let switches = serde_json::to_value(&member.switches).unwrap_or_default();
            let mut row = div()
                .flex()
                .flex_row()
                .flex_wrap()
                .items_center()
                .gap(px(8.))
                .child(
                    div()
                        .min_w(px(200.))
                        .text_color(theme::text())
                        .child(member.display_name.clone()),
                );
            for (key, label) in SWITCHES {
                let on = switches[*key] == true;
                let mut chip = div()
                    .id(SharedString::from(format!("switch-{uid}-{key}")))
                    .px(px(6.))
                    .py(px(2.))
                    .text_size(theme::SMALL_SIZE)
                    .bg(if on {
                        theme::selected_bg()
                    } else {
                        theme::raised_high()
                    })
                    .text_color(if on { theme::text() } else { theme::muted() })
                    .child(*label);
                if access.team_admin {
                    let mut next = switches.clone();
                    next[*key] = json!(!on);
                    chip = chip
                        .cursor_pointer()
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.act(
                                "PUT",
                                format!("/api/v1/projects/{id}/members/{uid}"),
                                next.clone(),
                                cx,
                            )
                        }));
                }
                row = row.child(chip);
            }
            if access.team_admin {
                row = row.child(
                    link(("project-remove", uid as usize), "remove")
                        .text_color(theme::error())
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.act(
                                "DELETE",
                                format!("/api/v1/projects/{id}/members/{uid}"),
                                json!({}),
                                cx,
                            )
                        })),
                );
            }
            page = page.child(row);
        }
        if access.team_admin && !project.candidates.is_empty() {
            let mut people = div().flex().flex_row().flex_wrap().gap(px(6.));
            for person in &project.candidates {
                let uid = person.id;
                let joined = json!({"create_cards": true, "comment": true, "edit_own": true});
                people = people.child(
                    button(
                        ("project-add", uid as usize),
                        format!("+ {}", person.display_name),
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.act(
                            "PUT",
                            format!("/api/v1/projects/{id}/members/{uid}"),
                            joined.clone(),
                            cx,
                        )
                    })),
                );
            }
            page = page
                .child(div().text_color(theme::muted()).child("Add from the team:"))
                .child(people);
        }
        if access.manage {
            page = page.child(heading("Agent")).child(div().text_color(theme::muted()).child(
                "The model the board agent (on the web) uses for this project. In mage, Send To Agent runs mage's own model.",
            ));
            let mut targets = div().flex().flex_row().flex_wrap().gap(px(6.));
            for (n, (target, label)) in self.agent_targets().into_iter().enumerate() {
                let on = target == project.agent_target;
                targets = targets.child(
                    div()
                        .id(("agent-target", n))
                        .px(px(8.))
                        .py(px(3.))
                        .cursor_pointer()
                        .bg(if on {
                            theme::selected_bg()
                        } else {
                            theme::raised_high()
                        })
                        .text_color(if on { theme::text() } else { theme::muted() })
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.act(
                                "PUT",
                                format!("/api/v1/projects/{id}/agent"),
                                json!({"target": target}),
                                cx,
                            )
                        }))
                        .child(label),
                );
            }
            page = page.child(targets);
        }
        page = page.child(heading("Jira"));
        if self.project_jira_editable {
            page = page.child(self.render_form(
                "project-jira",
                "Save Jira settings",
                "PUT",
                format!("/api/v1/projects/{id}/jira"),
                cx,
            ));
        } else {
            page = page.child(
                div()
                    .text_color(theme::muted())
                    .child("A team admin sets up Jira for this project."),
            );
        }
        if access.team_admin {
            let rename = self.input("rename-project", "New name", cx);
            page = page.child(heading("Project")).child(
                div()
                    .flex()
                    .flex_row()
                    .gap(px(8.))
                    .max_w(px(620.))
                    .child(field(&rename))
                    .child(
                        button("rename-project-btn", "Rename").on_click(cx.listener({
                            let description = project.description.clone();
                            move |this, _, _, cx| {
                                let name = this.take_input("rename-project", cx);
                                if !name.is_empty() {
                                    this.act(
                                        "PUT",
                                        format!("/api/v1/projects/{id}"),
                                        json!({"name": name, "description": description}),
                                        cx,
                                    );
                                }
                            }
                        })),
                    )
                    .child(
                        link("delete-project", "Delete the project")
                            .text_color(theme::error())
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.act_then(
                                    "DELETE",
                                    format!("/api/v1/projects/{id}"),
                                    json!({}),
                                    cx,
                                    move |view, _, cx| view.go(Page::Team(team_id), cx),
                                );
                            })),
                    ),
            );
        }
        page.into_any_element()
    }
}
