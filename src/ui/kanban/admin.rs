//! Administration: single sign-on (OIDC, LDAP, SAML), roles and group mappings, users,
//! agent services and defaults, the organisation's Jira, and the break glass password.

use super::form::{self, Spec};
use super::{KanbanView, button, field, heading, link};
use crate::ui::theme;
use gpui::{
    Context, FontWeight, IntoElement, ParentElement, SharedString, Styled, div, prelude::*, px,
};
use serde_json::{Value, json};

#[derive(Clone, Copy, PartialEq)]
pub enum Tab {
    SignIn,
    Roles,
    Users,
    Agent,
    Jira,
    Account,
}

pub struct AdminPage {
    pub tab: Tab,
    pub data: Value,
    /// Which sign-in method's form shows.
    pub provider: &'static str,
    /// The role a new group mapping gets.
    pub mapping_role: Option<i64>,
}

const OIDC: &[Spec] = &[
    form::check("enabled", "OpenID Connect sign-in is on", ""),
    form::text(
        "issuer",
        "Issuer URL",
        "e.g. https://login.example.com/realms/main",
    ),
    form::text("client_id", "Client ID", ""),
    form::secret("client_secret", "Client secret", ""),
    form::text(
        "scopes",
        "Scopes",
        "Space separated; must include openid. Default: openid profile email groups.",
    ),
    form::text(
        "groups_claim",
        "Groups claim",
        "The claim that lists the user's groups (default groups).",
    ),
    form::text("button_label", "Sign-in button label", ""),
    form::multiline(
        "ca_cert",
        "Custom CA certificate",
        "PEM, for a provider with a private certificate authority.",
    ),
];

const LDAP: &[Spec] = &[
    form::check("enabled", "LDAP sign-in is on", ""),
    form::text("url", "Server URL", "ldap://… or ldaps://…"),
    form::check("starttls", "Use StartTLS", ""),
    form::text("bind_dn", "Service account DN", ""),
    form::secret("bind_password", "Service account password", ""),
    form::multiline("user_base", "User search bases", "One base DN a line."),
    form::text("user_scope", "User search depth (sub, one, base)", ""),
    form::text("user_filter", "User filter", "Must contain {username}."),
    form::text("attr_username", "Username attribute", ""),
    form::text("attr_display", "Display name attribute", ""),
    form::text("attr_email", "Email attribute", ""),
    form::multiline("group_base", "Group search bases", "One base DN a line."),
    form::text("group_scope", "Group search depth (sub, one, base)", ""),
    form::text("group_filter", "Group filter", ""),
    form::text("attr_group", "Group name attribute", ""),
    form::text("nested", "Nested groups (off, recursive, ad)", ""),
    form::text("button_label", "Sign-in label", ""),
    form::multiline("ca_cert", "Custom CA certificate", ""),
];

const SAML: &[Spec] = &[
    form::check("enabled", "SAML sign-in is on", ""),
    form::text(
        "idp_metadata_url",
        "IdP metadata URL",
        "https only; or paste the XML below.",
    ),
    form::multiline("idp_metadata", "IdP metadata XML", ""),
    form::text(
        "entity_id",
        "This service's entity ID",
        "Leave as is unless your IdP needs another.",
    ),
    form::text("attr_username", "Username attribute", ""),
    form::text("attr_display", "Display name attribute", ""),
    form::text("attr_email", "Email attribute", ""),
    form::text("attr_groups", "Groups attribute", ""),
    form::text("button_label", "Sign-in button label", ""),
    form::multiline(
        "ca_cert",
        "Custom CA certificate (for the metadata URL)",
        "",
    ),
];

const JIRA: &[Spec] = &[
    form::check("enabled", "The organisation's Jira connection is on", ""),
    form::text(
        "base_url",
        "Jira address",
        "Cloud: https://your-site.atlassian.net",
    ),
    form::text(
        "username",
        "Email or username",
        "Not needed with a personal access token.",
    ),
    form::secret("token", "API token, personal access token or password", ""),
    form::multiline("ca_cert", "Custom CA certificate", ""),
];

const PASSWORD: &[Spec] = &[
    form::secret("current", "Current password", ""),
    form::secret("new", "New password", "At least 12 characters."),
    form::secret("confirm", "New password again", ""),
];

fn service_specs(kinds: &[(&str, &str)]) -> Vec<Spec> {
    vec![
        form::text("name", "Name", ""),
        form::choice("kind", "Provider", "", kinds),
        form::text("base_url", "Base URL", "Empty for the provider's own."),
        form::secret("api_key", "API key", ""),
        form::multiline("models", "Models", "One model id a line."),
        form::check("enabled", "Offered to boards", ""),
    ]
}

impl KanbanView {
    pub(crate) fn set_admin(&mut self, data: Value, cx: &mut Context<Self>) {
        let tab = self
            .admin
            .as_ref()
            .map(|a| a.tab)
            .unwrap_or(if data.get("oidc").is_some() {
                Tab::SignIn
            } else if data.get("rbac").is_some() {
                Tab::Roles
            } else if data.get("users").is_some() {
                Tab::Users
            } else if data.get("agent").is_some() {
                Tab::Agent
            } else {
                Tab::Account
            });
        let provider = self.admin.as_ref().map(|a| a.provider).unwrap_or("oidc");
        if data.get("oidc").is_some() {
            self.set_form("admin-oidc", OIDC, &data["oidc"], cx);
            self.set_form("admin-ldap", LDAP, &data["ldap"], cx);
            self.set_form(
                "admin-ldap-test",
                &[
                    form::text("username", "Look up a username", ""),
                    form::secret("password", "Their password (optional: checks it)", ""),
                ],
                &json!({}),
                cx,
            );
            self.set_form("admin-saml", SAML, &data["saml"], cx);
        }
        if let Some(agent) = data.get("agent") {
            let kinds: Vec<(String, String)> = agent["kinds"]
                .as_array()
                .into_iter()
                .flatten()
                .map(|k| {
                    (
                        k["id"].as_str().unwrap_or("").to_owned(),
                        k["name"].as_str().unwrap_or("").to_owned(),
                    )
                })
                .collect();
            let kinds: Vec<(&str, &str)> = kinds
                .iter()
                .map(|(a, b)| (a.as_str(), b.as_str()))
                .collect();
            let specs = service_specs(&kinds);
            for service in agent["services"].as_array().into_iter().flatten() {
                self.set_form(
                    &format!("admin-service-{}", service["id"]),
                    &specs,
                    service,
                    cx,
                );
            }
            self.set_form("admin-service-new", &specs, &json!({"enabled": true}), cx);
            let mut targets = vec![("".to_owned(), "None".to_owned())];
            for service in agent["services"].as_array().into_iter().flatten() {
                for model in service["models"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(Value::as_str)
                {
                    targets.push((
                        format!("{}|{model}", service["id"]),
                        format!("{} · {model}", service["name"].as_str().unwrap_or("")),
                    ));
                }
            }
            let targets: Vec<(&str, &str)> = targets
                .iter()
                .map(|(a, b)| (a.as_str(), b.as_str()))
                .collect();
            let defaults = [
                form::choice(
                    "agent_target",
                    "The default model for board agents",
                    "",
                    &targets,
                ),
                form::multiline(
                    "system_prompt",
                    "Extra instructions for every board's agent",
                    "",
                ),
            ];
            self.set_form(
                "admin-agent",
                &defaults,
                &json!({"agent_target": agent["target"], "system_prompt": agent["system_prompt"]}),
                cx,
            );
        }
        if let Some(jira) = data.get("jira") {
            let mut specs = vec![form::choice(
                "auth",
                "Sign-in method",
                "",
                &[
                    ("basic", "Email + API token, or username + password"),
                    ("bearer", "Personal access token"),
                ],
            )];
            specs.extend_from_slice(JIRA);
            self.set_form("admin-jira", &specs, jira, cx);
        }
        if data["breakglass"] == true {
            self.set_form("admin-password", PASSWORD, &json!({}), cx);
        }
        let mapping_role = self.admin.as_ref().and_then(|a| a.mapping_role);
        self.admin = Some(AdminPage {
            tab,
            data,
            provider,
            mapping_role,
        });
    }

    pub(crate) fn render_admin(&mut self, cx: &mut Context<Self>) -> impl IntoElement {
        let Some(admin) = self.admin.as_ref() else {
            return div()
                .p(px(20.))
                .text_color(theme::muted())
                .child("Loading…");
        };
        let (tab, data) = (admin.tab, admin.data.clone());
        let mut tabs = div().flex().flex_row().gap(px(6.)).px(px(20.)).pt(px(12.));
        for (t, label, key) in [
            (Tab::SignIn, "Single sign-on", "oidc"),
            (Tab::Roles, "Roles & groups", "rbac"),
            (Tab::Users, "Users", "users"),
            (Tab::Agent, "Agent services", "agent"),
            (Tab::Jira, "Jira", "jira"),
            (Tab::Account, "Break glass password", "breakglass"),
        ] {
            let shown = if key == "breakglass" {
                data["breakglass"] == true
            } else {
                data.get(key).is_some()
            };
            if !shown {
                continue;
            }
            tabs = tabs.child(
                div()
                    .id(SharedString::from(format!("admin-tab-{key}")))
                    .px(px(10.))
                    .py(px(4.))
                    .cursor_pointer()
                    .bg(if t == tab {
                        theme::selected_bg()
                    } else {
                        theme::raised()
                    })
                    .text_color(if t == tab {
                        theme::text()
                    } else {
                        theme::muted()
                    })
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if let Some(a) = this.admin.as_mut() {
                            a.tab = t;
                        }
                        cx.notify();
                    }))
                    .child(label),
            );
        }
        let body = match tab {
            Tab::SignIn => self.render_sign_in(&data, cx),
            Tab::Roles => self.render_roles(&data["rbac"], cx),
            Tab::Users => self.render_users(&data["users"], cx),
            Tab::Agent => self.render_services(&data["agent"], cx),
            Tab::Jira => div().flex().flex_col().gap(px(6.)).child(div().text_color(theme::muted()).child(
                "One Jira connection for the whole organisation: team admins can then switch Jira on for a project without handling credentials.",
            )).child(self.render_form("admin-jira", "Save", "PUT", "/api/v1/admin/jira".into(), cx)),
            Tab::Account => div().flex().flex_col().gap(px(6.)).child(div().text_color(theme::muted()).child(
                "The break glass account works even when single sign-on is down. Keep its password in a vault. Lost it? Run `mage kanban reset-breakglass` on the server.",
            )).child(self.render_form("admin-password", "Change password", "PUT", "/api/v1/admin/password".into(), cx)),
        };
        div().size_full().flex().flex_col().child(tabs).child(
            div()
                .id("admin-body")
                .flex_1()
                .min_h_0()
                .overflow_y_scroll()
                .p(px(20.))
                .child(body),
        )
    }

    fn render_sign_in(&mut self, data: &Value, cx: &mut Context<Self>) -> gpui::Div {
        let provider = self.admin.as_ref().map(|a| a.provider).unwrap_or("oidc");
        let mut pick = div().flex().flex_row().gap(px(6.));
        for (key, label) in [
            ("oidc", "OpenID Connect"),
            ("ldap", "LDAP / Active Directory"),
            ("saml", "SAML 2.0"),
        ] {
            let on = key == provider;
            pick = pick.child(
                div()
                    .id(SharedString::from(format!("provider-{key}")))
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
                        if let Some(a) = this.admin.as_mut() {
                            a.provider = key;
                        }
                        cx.notify();
                    }))
                    .child(format!(
                        "{label}{}",
                        if data[key]["enabled"] == true {
                            " ●"
                        } else {
                            ""
                        }
                    )),
            );
        }
        let mut body = div().flex().flex_col().gap(px(8.)).child(pick);
        match provider {
            "oidc" => {
                body = body
                    .child(div().text_color(theme::muted()).child(format!(
                        "Register this server with your identity provider as a confidential web client, with the redirect URI {}",
                        data["oidc"]["redirect_uri"].as_str().unwrap_or("")
                    )))
                    .child(self.render_form("admin-oidc", "Save", "PUT", "/api/v1/admin/oidc".into(), cx));
            }
            "ldap" => {
                body = body
                    .child(self.render_form("admin-ldap", "Save", "PUT", "/api/v1/admin/ldap".into(), cx))
                    .child(heading("Look up"))
                    .child(div().text_color(theme::muted()).child("Shows the entry and groups the directory returns for a username, without signing anyone in."))
                    .child(self.render_form("admin-ldap-test", "Look up", "POST", "/api/v1/admin/ldap/test".into(), cx));
            }
            _ => {
                if data["saml"]["available"] == false {
                    body = body.child(div().text_color(theme::warning()).child(
                        "This build of mage has no SAML (it's built without `kanban-saml`).",
                    ));
                }
                body = body
                    .child(div().text_color(theme::muted()).child(format!(
                        "Register this server with your IdP: entity ID {}, ACS URL {}, or its metadata at {}",
                        data["saml"]["entity_id"].as_str().unwrap_or(""),
                        data["saml"]["acs_url"].as_str().unwrap_or(""),
                        data["saml"]["metadata_url"].as_str().unwrap_or("")
                    )))
                    .child(self.render_form("admin-saml", "Save", "PUT", "/api/v1/admin/saml".into(), cx));
            }
        }
        body
    }

    fn render_roles(&mut self, rbac: &Value, cx: &mut Context<Self>) -> gpui::Div {
        let permissions: Vec<(String, String)> = rbac["permissions"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|p| {
                (
                    p["id"].as_str().unwrap_or("").to_owned(),
                    p["description"].as_str().unwrap_or("").to_owned(),
                )
            })
            .collect();
        let mut body = div().flex().flex_col().gap(px(8.)).child(div().text_color(theme::muted()).child(
            "A role is a bundle of permissions; mapping a group from the identity provider to it gives everyone in that group those permissions.",
        ));
        let roles = rbac["roles"].as_array().cloned().unwrap_or_default();
        for role in &roles {
            let id = role["id"].as_i64().unwrap_or(0);
            let name = role["name"].as_str().unwrap_or("").to_owned();
            let granted: Vec<String> = role["permissions"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|p| p.as_str().map(str::to_owned))
                .collect();
            let mut chips = div().flex().flex_row().flex_wrap().gap(px(4.));
            for (perm, description) in &permissions {
                let on = granted.contains(perm);
                let mut next: Vec<String> =
                    granted.iter().filter(|g| *g != perm).cloned().collect();
                if !on {
                    next.push(perm.clone());
                }
                let role_name = name.clone();
                chips = chips.child(
                    div()
                        .id(SharedString::from(format!("role-{id}-{perm}")))
                        .px(px(6.))
                        .py(px(2.))
                        .cursor_pointer()
                        .text_size(theme::SMALL_SIZE)
                        .bg(if on {
                            theme::selected_bg()
                        } else {
                            theme::raised_high()
                        })
                        .text_color(if on { theme::text() } else { theme::muted() })
                        .tooltip({
                            let tip: SharedString = description.clone().into();
                            move |_, cx| cx.new(|_| Tip(tip.clone())).into()
                        })
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.act(
                                "PUT",
                                format!("/api/v1/admin/roles/{id}"),
                                json!({"name": role_name, "perms": next}),
                                cx,
                            )
                        }))
                        .child(perm.clone()),
                );
            }
            body = body.child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(4.))
                    .p(px(10.))
                    .bg(theme::raised())
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .gap(px(10.))
                            .child(
                                div()
                                    .font_weight(FontWeight::BOLD)
                                    .text_color(theme::text())
                                    .child(name.clone()),
                            )
                            .child(
                                link(("role-delete", id as usize), "delete")
                                    .text_color(theme::error())
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.act(
                                            "DELETE",
                                            format!("/api/v1/admin/roles/{id}"),
                                            json!({}),
                                            cx,
                                        )
                                    })),
                            ),
                    )
                    .child(chips),
            );
        }
        let new_role = self.input("new-role", "New role name", cx);
        body = body.child(
            div()
                .flex()
                .flex_row()
                .gap(px(8.))
                .max_w(px(520.))
                .child(field(&new_role))
                .child(button("create-role", "Create role").on_click(cx.listener(
                    |this, _, _, cx| {
                        let name = this.take_input("new-role", cx);
                        if !name.is_empty() {
                            this.act(
                                "POST",
                                "/api/v1/admin/roles".into(),
                                json!({"name": name}),
                                cx,
                            );
                        }
                    },
                ))),
        );
        body = body.child(heading("Group mappings"));
        let role_name = |id: i64| {
            roles
                .iter()
                .find(|r| r["id"] == id)
                .and_then(|r| r["name"].as_str())
                .unwrap_or("?")
                .to_owned()
        };
        for mapping in rbac["mappings"].as_array().into_iter().flatten() {
            let id = mapping["id"].as_i64().unwrap_or(0);
            body = body.child(
                div()
                    .flex()
                    .flex_row()
                    .gap(px(10.))
                    .child(div().text_color(theme::text()).child(format!(
                        "{} → {}",
                        mapping["group_name"].as_str().unwrap_or(""),
                        role_name(mapping["role_id"].as_i64().unwrap_or(0))
                    )))
                    .child(
                        link(("mapping-delete", id as usize), "remove")
                            .text_color(theme::error())
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.act(
                                    "DELETE",
                                    format!("/api/v1/admin/mappings/{id}"),
                                    json!({}),
                                    cx,
                                )
                            })),
                    ),
            );
        }
        if !roles.is_empty() {
            let chosen = self
                .admin
                .as_ref()
                .and_then(|a| a.mapping_role)
                .or_else(|| roles.first().and_then(|r| r["id"].as_i64()));
            let group = self.input(
                "new-mapping",
                "Group name (as the identity provider sends it)",
                cx,
            );
            let mut pick = div().flex().flex_row().flex_wrap().gap(px(4.));
            for role in &roles {
                let rid = role["id"].as_i64().unwrap_or(0);
                let on = Some(rid) == chosen;
                pick = pick.child(
                    div()
                        .id(("mapping-role", rid as usize))
                        .px(px(6.))
                        .py(px(2.))
                        .cursor_pointer()
                        .bg(if on {
                            theme::selected_bg()
                        } else {
                            theme::raised_high()
                        })
                        .text_color(if on { theme::text() } else { theme::muted() })
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if let Some(a) = this.admin.as_mut() {
                                a.mapping_role = Some(rid);
                            }
                            cx.notify();
                        }))
                        .child(role["name"].as_str().unwrap_or("").to_owned()),
                );
            }
            body = body.child(pick).child(
                div()
                    .flex()
                    .flex_row()
                    .gap(px(8.))
                    .max_w(px(620.))
                    .child(field(&group))
                    .child(button("create-mapping", "Map group").on_click(cx.listener(
                        move |this, _, _, cx| {
                            let name = this.take_input("new-mapping", cx);
                            if let (false, Some(role)) = (name.is_empty(), chosen) {
                                this.act(
                                    "POST",
                                    "/api/v1/admin/mappings".into(),
                                    json!({"group_name": name, "role_id": role}),
                                    cx,
                                );
                            }
                        },
                    ))),
            );
        }
        body
    }

    fn render_users(&mut self, users: &Value, cx: &mut Context<Self>) -> gpui::Div {
        let mut body = div().flex().flex_col().gap(px(4.)).child(div().text_color(theme::muted()).child(
            "People appear here after their first sign-in. Disabling someone signs them out and blocks further sign-ins.",
        ));
        for user in users.as_array().into_iter().flatten() {
            let id = user["id"].as_i64().unwrap_or(0);
            let disabled = user["disabled"] == true;
            let breakglass = user["kind"] == "breakglass";
            let groups: Vec<&str> = user["groups"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .collect();
            let mut row = div()
                .flex()
                .flex_row()
                .flex_wrap()
                .gap(px(10.))
                .child(
                    div()
                        .min_w(px(220.))
                        .text_color(if disabled {
                            theme::muted()
                        } else {
                            theme::text()
                        })
                        .child(format!(
                            "{} ({})",
                            user["display_name"].as_str().unwrap_or(""),
                            user["username"].as_str().unwrap_or("")
                        )),
                )
                .child(
                    div()
                        .min_w(px(80.))
                        .text_color(theme::muted())
                        .child(user["kind"].as_str().unwrap_or("").to_owned()),
                )
                .child(
                    div()
                        .min_w(px(160.))
                        .text_color(theme::muted())
                        .child(user["last_login"].as_str().unwrap_or("never").to_owned()),
                )
                .child(div().text_color(theme::muted()).child(groups.join(", ")));
            if !breakglass {
                row = row.child(
                    link(
                        ("user-toggle", id as usize),
                        if disabled { "enable" } else { "disable" },
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.act(
                            "PUT",
                            format!("/api/v1/admin/users/{id}/disabled"),
                            json!({"disabled": !disabled}),
                            cx,
                        )
                    })),
                );
            }
            body = body.child(row);
        }
        body
    }

    fn render_services(&mut self, agent: &Value, cx: &mut Context<Self>) -> gpui::Div {
        let mut body = div().flex().flex_col().gap(px(8.)).child(div().text_color(theme::muted()).child(
            "The model services board agents on the web can use. In mage, Send To Agent uses mage's own models.",
        ));
        for service in agent["services"].as_array().cloned().unwrap_or_default() {
            let id = service["id"].as_i64().unwrap_or(0);
            body = body.child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(4.))
                    .p(px(10.))
                    .bg(theme::raised())
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .gap(px(10.))
                            .child(
                                div()
                                    .font_weight(FontWeight::BOLD)
                                    .text_color(theme::text())
                                    .child(service["name"].as_str().unwrap_or("").to_owned()),
                            )
                            .child(
                                link(("service-test", id as usize), "Test connection").on_click(
                                    cx.listener(move |this, _, _, cx| {
                                        this.act(
                                            "POST",
                                            format!("/api/v1/admin/services/{id}/test"),
                                            json!({}),
                                            cx,
                                        )
                                    }),
                                ),
                            )
                            .child(
                                link(("service-delete", id as usize), "delete")
                                    .text_color(theme::error())
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.act(
                                            "DELETE",
                                            format!("/api/v1/admin/services/{id}"),
                                            json!({}),
                                            cx,
                                        )
                                    })),
                            ),
                    )
                    .child(self.render_form(
                        &format!("admin-service-{id}"),
                        "Save service",
                        "PUT",
                        format!("/api/v1/admin/services/{id}"),
                        cx,
                    )),
            );
        }
        body.child(heading("Add a service"))
            .child(self.render_form(
                "admin-service-new",
                "Add service",
                "POST",
                "/api/v1/admin/services".into(),
                cx,
            ))
            .child(heading("Defaults"))
            .child(self.render_form(
                "admin-agent",
                "Save defaults",
                "PUT",
                "/api/v1/admin/agent".into(),
                cx,
            ))
    }
}

/// A tooltip's text.
struct Tip(SharedString);

impl Render for Tip {
    fn render(&mut self, _: &mut gpui::Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .px(px(8.))
            .py(px(4.))
            .bg(theme::raised_high())
            .border_1()
            .border_color(theme::border())
            .text_size(theme::SMALL_SIZE)
            .text_color(theme::text())
            .child(self.0.clone())
    }
}
