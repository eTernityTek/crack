//! Admin panel: single sign-on, roles & group mappings, users, agent services, break glass password.
//! Only the break glass account sees it until a role granting `admin.*` is mapped to a group
//! delivered by one of the sign-in providers.
use super::redirect;
use crate::auth::{User, PERMISSIONS};
use crate::db::get_setting;
use crate::db::query_as;
use crate::error::Res;
use crate::llm::{self, AgentDefaults, Service};
use crate::perm::require;
use crate::views::{page, panel, target_select};
use crate::{ldap, oidc, saml, AppState};
use axum::extract::{Path, Query, State};
use axum::response::Response;
use axum_extra::extract::Form;
use maud::{html, Markup};
use serde::Deserialize;
use std::collections::HashMap;

fn tabs(user: &User) -> Vec<(&'static str, &'static str)> {
    let mut t = Vec::new();
    if user.has("admin.oidc") {
        t.push(("oidc", "Single sign-on"));
    }
    if user.has("admin.rbac") {
        t.push(("rbac", "Roles & groups"));
    }
    if user.has("admin.users") {
        t.push(("users", "Users"));
    }
    if user.has("admin.agent") {
        t.push(("agent", "Agent services"));
    }
    if user.has("admin.jira") {
        t.push(("jira", "Jira"));
    }
    if user.is_breakglass() {
        t.push(("account", "Break glass account"));
    }
    t
}

/// Back to the admin tab with an action's message.
fn said(tab: &str, outcome: Result<String, String>) -> Response {
    match outcome {
        Ok(message) => back(tab, "msg", &message),
        Err(message) => back(tab, "error", &message),
    }
}

fn back(tab: &str, key: &str, msg: &str) -> Response {
    let q: String = url::form_urlencoded::byte_serialize(msg.as_bytes()).collect();
    redirect(format!("/admin?tab={tab}&{key}={q}"))
}

fn field(label: &str, help: &str, input: Markup) -> Markup {
    html! {
        label class="flex flex-col gap-1" {
            span class="text-sm font-medium" { (label) }
            (input)
            @if !help.is_empty() { span class="text-xs opacity-60" { (help) } }
        }
    }
}

pub async fn page_handler(
    State(state): State<AppState>,
    user: User,
    Query(q): Query<HashMap<String, String>>,
) -> Res<Markup> {
    let tabs = tabs(&user);
    require(!tabs.is_empty())?;
    let wanted = q.get("tab").map(String::as_str).unwrap_or("");
    let tab = tabs
        .iter()
        .find(|(k, _)| *k == wanted)
        .unwrap_or(&tabs[0])
        .0;
    let body = match tab {
        "oidc" => sso_tab(&state, q.get("provider").map(String::as_str).unwrap_or("")).await,
        "rbac" => rbac_tab(&state).await?,
        "users" => users_tab(&state).await?,
        "agent" => agent_tab(&state).await?,
        "jira" => super::jira::platform_panel(&state).await,
        _ => account_tab(),
    };
    Ok(page(
        Some(&user),
        "Admin",
        false,
        html! {
            h1 class="text-2xl font-bold" { "Admin" }
            div role="tablist" class="tabs tabs-border" {
                @for (key, label) in &tabs {
                    a role="tab" class={ "tab " (if *key == tab { "tab-active" } else { "" }) } href={ "/admin?tab=" (key) } { (label) }
                }
            }
            @if let Some(m) = q.get("msg") { div role="alert" class="alert alert-success text-sm" { (m) } }
            @if let Some(m) = q.get("error") { div role="alert" class="alert alert-error text-sm" { (m) } }
            (body)
        },
    ))
}

// ---------------------------------------------------------------- Single sign-on

/// One provider at a time: pick it, configure it, enable it. Several may be enabled together.
async fn sso_tab(state: &AppState, selected: &str) -> Markup {
    let oidc_cfg = oidc::load_config(&state.db).await;
    let ldap_cfg = ldap::load_config(&state.db).await;
    let saml_cfg = saml::load_config(&state.db).await;
    // (key, name, summary, enabled, has any settings)
    let providers = [
        (
            "oidc",
            "OpenID Connect",
            "Redirect to an identity provider such as Keycloak, Entra ID, Okta or Google.",
            oidc_cfg.usable(),
            !oidc_cfg.issuer.is_empty(),
        ),
        (
            "ldap",
            "LDAP / Active Directory",
            "Username and password checked against your directory.",
            ldap_cfg.usable(),
            !ldap_cfg.url.is_empty(),
        ),
        (
            "saml",
            "SAML 2.0",
            "Redirect to a SAML identity provider such as ADFS, Shibboleth or Okta.",
            saml_cfg.usable(),
            !saml_cfg.idp_metadata.is_empty(),
        ),
    ];
    html! {
        section class="flex flex-col gap-3" {
            p class="text-sm opacity-70" {
                "Choose a sign-in method to configure. Whichever methods are enabled appear on the sign-in page; groups from any of them feed the same role mappings under Roles & groups."
            }
            div class="grid md:grid-cols-3 gap-3" {
                @for (key, name, summary, enabled, configured) in providers {
                    a href={ "/admin?tab=oidc&provider=" (key) }
                        class={ "lift card bg-base-100 border " (if key == selected { "border-primary ring-2 ring-primary/30" } else { "border-base-300" }) } {
                        div class="card-body p-4 gap-2" {
                            div class="flex items-center gap-2" {
                                span class="font-semibold flex-1" { (name) }
                                @if enabled {
                                    span class="badge badge-sm badge-success" { "Enabled" }
                                } @else if configured {
                                    span class="badge badge-sm badge-warning" { "Disabled" }
                                } @else {
                                    span class="badge badge-sm badge-ghost" { "Not set up" }
                                }
                            }
                            p class="text-sm opacity-70" { (summary) }
                            span class="text-sm text-primary font-medium" { (if key == selected { "Configuring ↓" } else { "Configure →" }) }
                        }
                    }
                }
            }
        }
        @match selected {
            "oidc" => (oidc_tab(state).await),
            "ldap" => (ldap_panel(state).await),
            "saml" => (saml_panel(state).await),
            _ => {},
        }
    }
}

// ---------------------------------------------------------------- OIDC

async fn oidc_tab(state: &AppState) -> Markup {
    let cfg = oidc::load_config(&state.db).await;
    panel(
        "OpenID Connect",
        html! {
            p class="text-sm opacity-70" {
                "Register Autokan with your identity provider as a confidential web client using this redirect URI:"
            }
            code class="bg-base-200 rounded px-2 py-1 text-sm w-fit select-all" { (oidc::redirect_uri(state)) }
            form method="post" action="/admin/oidc" class="grid md:grid-cols-2 gap-4 max-w-3xl" {
                (field("Issuer URL", "Discovery is read from <issuer>/.well-known/openid-configuration.", html! {
                    input class="input w-full" name="issuer" value=(cfg.issuer) placeholder="https://idp.example.com/realms/main";
                }))
                (field("Sign-in button label", "", html! {
                    input class="input w-full" name="button_label" value=(cfg.button_label) placeholder="Sign in with OIDC";
                }))
                (field("Client ID", "", html! { input class="input w-full" name="client_id" value=(cfg.client_id); }))
                (field("Client secret", "Leave blank to keep the stored secret.", html! {
                    input class="input w-full" type="password" name="client_secret" autocomplete="off"
                        placeholder=(if cfg.client_secret.is_empty() { "not set" } else { "••••••••" });
                }))
                (field("Scopes", "Space separated. Add your provider's groups scope if it needs one.", html! {
                    input class="input w-full" name="scopes" value=(cfg.scopes()) ;
                }))
                (field("Groups claim", "Read from the access token (then the ID token, then userinfo). Dotted paths such as realm_access.roles work.", html! {
                    input class="input w-full" name="groups_claim" value=(cfg.groups_claim());
                }))
                (ca_field(&cfg.ca_cert))
                label class="flex items-center gap-3 md:col-span-2" {
                    input type="checkbox" class="toggle toggle-primary" name="enabled" checked[cfg.enabled];
                    span { "Enable OpenID Connect sign-in" }
                }
                div class="md:col-span-2" { button class="btn btn-primary btn-sm" { "Save" } }
            }
            p class="text-xs opacity-60" {
                "Signing in with OIDC only creates an ordinary user. Platform permissions come from the Roles & groups tab; the break glass account keeps working regardless."
            }
        },
    )
}

pub async fn save_oidc(
    State(state): State<AppState>,
    user: User,
    Form(f): Form<crate::actions::admin::OidcForm>,
) -> Res<Response> {
    Ok(said(
        "oidc&provider=oidc",
        crate::actions::admin::save_oidc(&state, &user, f).await?,
    ))
}

/// "Paste your CA" box shared by the identity provider forms.
fn ca_field(value: &str) -> Markup {
    html! {
        div class="md:col-span-2" {
            (field("Custom CA certificate (optional)", "Paste the full PEM certificate (or chain) of the certificate authority that signed the server's TLS certificate. It is trusted in addition to the system's CAs, for this provider only.", html! {
                textarea class="textarea w-full font-mono text-xs" name="ca_cert" rows="4" spellcheck="false"
                    placeholder="-----BEGIN CERTIFICATE-----\n...\n-----END CERTIFICATE-----" { (value) }
            }))
        }
    }
}

// ---------------------------------------------------------------- LDAP

fn scope_select(name: &str, current: &str) -> Markup {
    html! {
        select class="select w-full" name=(name) {
            option value="sub" selected[current == "sub"] { "Whole subtree — the base and everything beneath it" }
            option value="one" selected[current == "one"] { "One level — only entries directly inside the base" }
            option value="base" selected[current == "base"] { "Base only — the base entry itself" }
        }
    }
}

async fn ldap_panel(state: &AppState) -> Markup {
    let cfg = ldap::load_config(&state.db).await;
    panel(
        "LDAP / Active Directory",
        html! {
            p class="text-sm opacity-70" {
                "People sign in with their directory username and password. Autokan binds with the service account, finds the user, checks the password by binding as that user, then reads their groups for the Roles & groups mappings."
            }
            form method="post" action="/admin/ldap" class="grid md:grid-cols-2 gap-4 max-w-3xl" {
                (field("Server URL", "ldaps://host:636 for TLS, or ldap://host:389 (ideally with StartTLS).", html! {
                    input class="input w-full" name="url" value=(cfg.url) placeholder="ldaps://ldap.example.com:636";
                }))
                (field("Sign-in button label", "", html! {
                    input class="input w-full" name="button_label" value=(cfg.button_label) placeholder="Sign in with LDAP";
                }))
                (field("Service account DN", "Leave blank to search anonymously.", html! {
                    input class="input w-full" name="bind_dn" value=(cfg.bind_dn) placeholder="cn=autokan,ou=services,dc=example,dc=com";
                }))
                (field("Service account password", "Leave blank to keep the stored password.", html! {
                    input class="input w-full" type="password" name="bind_password" autocomplete="off"
                        placeholder=(if cfg.bind_password.is_empty() { "not set" } else { "••••••••" });
                }))
                label class="flex items-center gap-3 md:col-span-2" {
                    input type="checkbox" class="checkbox checkbox-sm" name="starttls" checked[cfg.starttls];
                    span class="text-sm" { "Use StartTLS (upgrade an ldap:// connection to TLS before sending any password)" }
                }
                (ca_field(&cfg.ca_cert))

                div class="md:col-span-2 font-semibold border-t border-base-300 pt-3" { "Finding users" }
                (field("User search base(s)", "One DN per line. Use the directory root for the full tree, or one or more OUs to restrict who can sign in.", html! {
                    textarea class="textarea w-full font-mono text-sm" name="user_base" rows="2" placeholder="ou=people,dc=example,dc=com" { (cfg.user_base) }
                }))
                (field("User search depth", "", scope_select("user_scope", &cfg.user_scope)))
                div class="md:col-span-2" {
                    (field("User filter", "{username} is what the person typed. It must match exactly one entry.", html! {
                        input class="input w-full font-mono text-sm" name="user_filter" value=(cfg.user_filter);
                    }))
                }
                div class="md:col-span-2 grid md:grid-cols-3 gap-4" {
                    (field("Username attribute", "", html! { input class="input w-full font-mono text-sm" name="attr_username" value=(cfg.attr_username); }))
                    (field("Display name attribute", "", html! { input class="input w-full font-mono text-sm" name="attr_display" value=(cfg.attr_display); }))
                    (field("Email attribute", "", html! { input class="input w-full font-mono text-sm" name="attr_email" value=(cfg.attr_email); }))
                }

                div class="md:col-span-2 font-semibold border-t border-base-300 pt-3" { "Finding groups" }
                (field("Group search base(s)", "One DN per line. Leave blank to skip groups.", html! {
                    textarea class="textarea w-full font-mono text-sm" name="group_base" rows="2" placeholder="ou=groups,dc=example,dc=com" { (cfg.group_base) }
                }))
                (field("Group search depth", "", scope_select("group_scope", &cfg.group_scope)))
                div class="md:col-span-2" {
                    (field("Group membership filter", "{dn} is the user's DN and {username} their login name.", html! {
                        input class="input w-full font-mono text-sm" name="group_filter" value=(cfg.group_filter);
                    }))
                }
                (field("Group name attribute", "This value is what you map to roles.", html! {
                    input class="input w-full font-mono text-sm" name="attr_group" value=(cfg.attr_group);
                }))
                (field("Nested groups", "Whether membership of a group inside another group counts.", html! {
                    select class="select w-full" name="nested" {
                        option value="off" selected[cfg.nested == "off"] { "Off — direct memberships only" }
                        option value="recursive" selected[cfg.nested == "recursive"] { "Follow parent groups (any LDAP server)" }
                        option value="ad" selected[cfg.nested == "ad"] { "Active Directory in-chain match (one query)" }
                    }
                }))
                label class="flex items-center gap-3 md:col-span-2" {
                    input type="checkbox" class="toggle toggle-primary" name="enabled" checked[cfg.enabled];
                    span { "Enable LDAP sign-in" }
                }
                div class="md:col-span-2" { button class="btn btn-primary btn-sm" { "Save" } }
            }
            form method="post" action="/admin/ldap/test" class="flex flex-wrap items-end gap-2 border-t border-base-300 pt-3" {
                (field("Test the saved settings", "", html! {
                    input class="input input-sm w-56" name="username" placeholder="a directory username" required;
                }))
                input class="input input-sm w-56" type="password" name="password" autocomplete="off" placeholder="password (optional)";
                button class="btn btn-sm" { "Look up" }
                span class="text-xs opacity-60 basis-full" { "Shows the entry and groups the directory returns. With a password it also checks the password. Nobody is signed in." }
            }
        },
    )
}

pub async fn save_ldap(
    State(state): State<AppState>,
    user: User,
    Form(f): Form<crate::actions::admin::LdapForm>,
) -> Res<Response> {
    Ok(said(
        "oidc&provider=ldap",
        crate::actions::admin::save_ldap(&state, &user, f).await?,
    ))
}

pub async fn test_ldap(
    State(state): State<AppState>,
    user: User,
    Form(f): Form<crate::actions::admin::LdapTestForm>,
) -> Res<Response> {
    Ok(said(
        "oidc&provider=ldap",
        crate::actions::admin::test_ldap(&state, &user, f).await?,
    ))
}

// ---------------------------------------------------------------- SAML

async fn saml_panel(state: &AppState) -> Markup {
    let cfg = saml::load_config(&state.db).await;
    panel(
        "SAML 2.0",
        html! {
            @if !saml::AVAILABLE {
                div role="alert" class="alert alert-warning text-sm" {
                    "This build of Autokan was compiled without SAML support. Rebuild with the default features (needs libxml2 and xmlsec1) to use it."
                }
            }
            p class="text-sm opacity-70" { "Register Autokan with your identity provider as a service provider using these values:" }
            div class="grid sm:grid-cols-[auto_1fr] gap-x-3 gap-y-1 text-sm items-center" {
                span class="opacity-70" { "Entity ID" } code class="bg-base-200 rounded px-2 py-1 w-fit select-all" { (saml::entity_id(state, &cfg)) }
                span class="opacity-70" { "ACS URL (HTTP-POST)" } code class="bg-base-200 rounded px-2 py-1 w-fit select-all" { (saml::acs_url(state)) }
                span class="opacity-70" { "SP metadata" } a class="link w-fit" href="/auth/saml/metadata" target="_blank" { (saml::metadata_url(state)) }
            }
            form method="post" action="/admin/saml" class="grid md:grid-cols-2 gap-4 max-w-3xl" {
                (field("IdP metadata URL (optional)", "If set, the metadata is downloaded from here each time you save.", html! {
                    input class="input w-full" name="idp_metadata_url" value=(cfg.idp_metadata_url) placeholder="https://idp.example.com/saml/metadata";
                }))
                (field("Sign-in button label", "", html! {
                    input class="input w-full" name="button_label" value=(cfg.button_label) placeholder="Sign in with SAML";
                }))
                div class="md:col-span-2" {
                    (field("IdP metadata XML", "Paste the identity provider's metadata. Its signing certificate is what responses are verified against, so only paste metadata you obtained from the provider itself.", html! {
                        textarea class="textarea w-full font-mono text-xs" name="idp_metadata" rows="6" spellcheck="false"
                            placeholder="<EntityDescriptor entityID=\"…\" …>" { (cfg.idp_metadata) }
                    }))
                }
                (ca_field(&cfg.ca_cert))
                (field("SP entity ID (optional)", "Defaults to the SP metadata URL above.", html! {
                    input class="input w-full" name="entity_id" value=(cfg.entity_id);
                }))
                (field("Groups attribute", "Assertion attribute holding group names (one value per group).", html! {
                    input class="input w-full font-mono text-sm" name="attr_groups" value=(cfg.groups_attribute());
                }))
                div class="md:col-span-2 grid md:grid-cols-3 gap-4" {
                    (field("Username attribute", "Blank = the NameID.", html! { input class="input w-full font-mono text-sm" name="attr_username" value=(cfg.attr_username); }))
                    (field("Display name attribute", "", html! { input class="input w-full font-mono text-sm" name="attr_display" value=(cfg.attr_display); }))
                    (field("Email attribute", "", html! { input class="input w-full font-mono text-sm" name="attr_email" value=(cfg.attr_email); }))
                }
                label class="flex items-center gap-3 md:col-span-2" {
                    input type="checkbox" class="toggle toggle-primary" name="enabled" checked[cfg.enabled];
                    span { "Enable SAML sign-in" }
                }
                div class="md:col-span-2" { button class="btn btn-primary btn-sm" { "Save" } }
            }
            p class="text-xs opacity-60" {
                "Sign-in is always started from Autokan (IdP-initiated sign-in is refused). Responses or assertions must be signed with RSA or ECDSA and SHA-256 or stronger."
            }
        },
    )
}

pub async fn save_saml(
    State(state): State<AppState>,
    user: User,
    Form(f): Form<crate::actions::admin::SamlForm>,
) -> Res<Response> {
    Ok(said(
        "oidc&provider=saml",
        crate::actions::admin::save_saml(&state, &user, f).await?,
    ))
}

// ---------------------------------------------------------------- RBAC

async fn rbac_tab(state: &AppState) -> Res<Markup> {
    let roles: Vec<(i64, String, String)> =
        query_as("SELECT id, name, permissions FROM roles ORDER BY name")
            .fetch_all(&state.db)
            .await?;
    let mappings: Vec<(i64, String, String)> = query_as(
        "SELECT m.id, m.group_name, r.name FROM group_mappings m JOIN roles r ON r.id = m.role_id ORDER BY m.group_name, r.name",
    )
    .fetch_all(&state.db)
    .await?;
    // Every group any signed-in user arrived with, and which kinds of provider reported it.
    let seen_rows: Vec<(String, String)> =
        query_as("SELECT DISTINCT g.group_name, u.kind FROM user_groups g JOIN users u ON u.id = g.user_id ORDER BY g.group_name, u.kind")
            .fetch_all(&state.db)
            .await?;
    let mut seen: Vec<(String, Vec<&str>)> = Vec::new();
    for (group, kind) in &seen_rows {
        let source = match kind.as_str() {
            "ldap" => "LDAP",
            "saml" => "SAML",
            _ => "OIDC",
        };
        match seen.last_mut() {
            Some((name, sources)) if name == group => sources.push(source),
            _ => seen.push((group.clone(), vec![source])),
        }
    }
    Ok(html! {
        (panel("Roles", html! {
            p class="text-sm opacity-70" {
                "A role is a bundle of platform permissions. Map roles to groups from your identity provider below (OpenID Connect, LDAP or SAML alike); users receive the union of every role their groups map to. Team and project permissions are granted inside each team."
            }
            @for (id, name, perms) in &roles {
                @let granted: Vec<String> = serde_json::from_str(perms).unwrap_or_default();
                div class="border border-base-300 rounded-box p-4 flex flex-col gap-3" {
                    form method="post" action={ "/admin/roles/" (id) } class="flex flex-col gap-3" {
                        input class="input input-sm w-64 font-semibold" name="name" value=(name) required;
                        (perm_checkboxes(&granted))
                        div { button class="btn btn-sm btn-primary" { "Save role" } }
                    }
                    form method="post" action={ "/admin/roles/" (id) "/delete" } data-confirm="Delete this role and its group mappings?" {
                        button class="btn btn-xs btn-ghost text-error" { "Delete role" }
                    }
                }
            }
            form method="post" action="/admin/roles" class="join" {
                input class="input input-sm join-item" name="name" placeholder="New role name" required;
                button class="btn btn-sm btn-primary join-item" { "Create role" }
            }
        }))
        (panel("Group mappings", html! {
            table class="table table-sm max-w-2xl" {
                thead { tr { th { "Group" } th { "Role" } th {} } }
                tbody {
                    @for (id, group, role) in &mappings {
                        tr {
                            td class="font-mono" { (group) }
                            td { (role) }
                            td class="text-right" {
                                form method="post" action={ "/admin/mappings/" (id) "/delete" } {
                                    button class="btn btn-ghost btn-xs text-error" { "Remove" }
                                }
                            }
                        }
                    }
                }
            }
            @if mappings.is_empty() { p class="text-sm opacity-60" { "No groups are mapped yet, so only the break glass account has platform permissions." } }
            @if roles.is_empty() {
                p class="text-sm opacity-60" { "Create a role first." }
            } @else {
                form method="post" action="/admin/mappings" class="flex flex-wrap gap-2 items-center" {
                    input class="input input-sm w-64 font-mono" name="group_name" placeholder="Group name, exactly as the provider sends it" list="seen-groups" required;
                    datalist id="seen-groups" { @for (g, _) in &seen { option value=(g) {} } }
                    select class="select select-sm w-48" name="role_id" {
                        @for (id, name, _) in &roles { option value=(id) { (name) } }
                    }
                    button class="btn btn-sm btn-primary" { "Map group" }
                }
            }
            @if !seen.is_empty() {
                p class="text-xs opacity-60" {
                    "Groups seen in sign-ins so far: "
                    @for (i, (g, sources)) in seen.iter().enumerate() {
                        @if i > 0 { ", " }
                        span class="font-mono" { (g) } " (" (sources.join(", ")) ")"
                    }
                }
            }
            p class="text-xs opacity-60" { "A mapping applies to that group name from every sign-in method. Group membership is refreshed each time a user signs in; role and mapping changes apply immediately." }
        }))
    })
}

fn perm_checkboxes(granted: &[String]) -> Markup {
    html! {
        div class="grid md:grid-cols-2 gap-x-6 gap-y-1" {
            @for (key, help) in PERMISSIONS {
                label class="flex items-start gap-2 text-sm" {
                    input type="checkbox" class="checkbox checkbox-sm mt-0.5" name="perms" value=(key) checked[granted.iter().any(|g| g == key)];
                    span { span class="font-mono" { (key) } span class="opacity-60" { " — " (help) } }
                }
            }
        }
    }
}

pub async fn create_role(
    State(state): State<AppState>,
    user: User,
    Form(f): Form<crate::actions::admin::RoleForm>,
) -> Res<Response> {
    Ok(said(
        "rbac",
        crate::actions::admin::create_role(&state, &user, f).await?,
    ))
}

pub async fn update_role(
    State(state): State<AppState>,
    user: User,
    Path(id): Path<i64>,
    Form(f): Form<crate::actions::admin::RoleForm>,
) -> Res<Response> {
    Ok(said(
        "rbac",
        crate::actions::admin::update_role(&state, &user, id, f).await?,
    ))
}

pub async fn delete_role(
    State(state): State<AppState>,
    user: User,
    Path(id): Path<i64>,
) -> Res<Response> {
    Ok(said(
        "rbac",
        crate::actions::admin::delete_role(&state, &user, id).await?,
    ))
}

pub async fn create_mapping(
    State(state): State<AppState>,
    user: User,
    Form(f): Form<crate::actions::admin::MappingForm>,
) -> Res<Response> {
    Ok(said(
        "rbac",
        crate::actions::admin::create_mapping(&state, &user, f).await?,
    ))
}

pub async fn delete_mapping(
    State(state): State<AppState>,
    user: User,
    Path(id): Path<i64>,
) -> Res<Response> {
    Ok(said(
        "rbac",
        crate::actions::admin::delete_mapping(&state, &user, id).await?,
    ))
}

// ---------------------------------------------------------------- Users

/// A user row: id, kind, username, display name, email, disabled, last sign-in.
type UserRow = (
    i64,
    String,
    String,
    String,
    Option<String>,
    bool,
    Option<String>,
);

async fn users_tab(state: &AppState) -> Res<Markup> {
    let rows: Vec<UserRow> = query_as(
        "SELECT id, kind, username, display_name, email, disabled, last_login FROM users ORDER BY kind, display_name",
    )
    .fetch_all(&state.db)
    .await?;
    let memberships: Vec<(i64, String)> =
        query_as("SELECT user_id, group_name FROM user_groups ORDER BY group_name")
            .fetch_all(&state.db)
            .await?;
    let users: Vec<_> = rows
        .into_iter()
        .map(
            |(id, kind, username, display, email, disabled, last_login)| {
                let groups: Vec<&str> = memberships
                    .iter()
                    .filter(|m| m.0 == id)
                    .map(|m| m.1.as_str())
                    .collect();
                let groups = (!groups.is_empty()).then(|| groups.join(", "));
                (
                    id, kind, username, display, email, disabled, last_login, groups,
                )
            },
        )
        .collect();
    Ok(panel(
        "Users",
        html! {
            div class="overflow-x-auto" {
                table class="table table-sm" {
                    thead { tr { th { "Name" } th { "Username" } th { "Type" } th { "Groups" } th { "Last sign-in (UTC)" } th {} } }
                    tbody {
                        @for (id, kind, username, display, email, disabled, last_login, groups) in &users {
                            tr class=(if *disabled { "opacity-50" } else { "" }) {
                                td { (display) @if let Some(e) = email { div class="text-xs opacity-60" { (e) } } }
                                td class="font-mono" { (username) }
                                td { (match kind.as_str() { "breakglass" => "Break glass", "ldap" => "LDAP", "saml" => "SAML", _ => "OIDC" }) }
                                td class="font-mono text-xs" { (groups.as_deref().unwrap_or("")) }
                                td { (last_login.as_deref().unwrap_or("never")) }
                                td class="text-right" {
                                    @if kind != "breakglass" {
                                        form method="post" action={ "/admin/users/" (id) "/disabled" } {
                                            input type="hidden" name="disabled" value=(if *disabled { "0" } else { "1" });
                                            button class="btn btn-ghost btn-xs" { (if *disabled { "Enable" } else { "Disable" }) }
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }
            p class="text-xs opacity-60" { "Users are created on their first single sign-on. Disabling a user signs them out and blocks further sign-ins." }
        },
    ))
}

#[derive(Deserialize)]
pub struct DisabledForm {
    disabled: String,
}

pub async fn set_user_disabled(
    State(state): State<AppState>,
    user: User,
    Path(id): Path<i64>,
    Form(f): Form<DisabledForm>,
) -> Res<Response> {
    Ok(said(
        "users",
        crate::actions::admin::set_user_disabled(&state, &user, id, f.disabled == "1").await?,
    ))
}

// ---------------------------------------------------------------- Agent services

fn service_form(action: &str, svc: Option<&Service>) -> Markup {
    let kind = svc.map(|s| s.kind.as_str()).unwrap_or("anthropic");
    let models = svc.map(|s| s.model_list().join("\n")).unwrap_or_default();
    html! {
        form method="post" action=(action) class="grid md:grid-cols-2 gap-4" {
            (field("Name", "Shown to project managers when they pick a model.", html! {
                input class="input w-full" name="name" value=[svc.map(|s| s.name.as_str())] placeholder="e.g. Claude" required;
            }))
            (field("Provider", "", html! {
                select class="select w-full" name="kind" {
                    @for (key, label, _) in llm::KINDS { option value=(key) selected[*key == kind] { (label) } }
                }
            }))
            (field("Base URL", "Leave blank for Claude, ChatGPT and Gemini to use the provider's public API. Required for OpenAI-compatible servers (e.g. http://localhost:11434/v1).", html! {
                input class="input w-full" name="base_url" value=[svc.map(|s| s.base_url.as_str())] placeholder="provider default";
            }))
            (field("API key", if svc.is_some() { "Leave blank to keep the stored key." } else { "Optional for self-hosted servers that need none." }, html! {
                input class="input w-full" type="password" name="api_key" autocomplete="off"
                    placeholder=(if svc.is_some_and(|s| !s.api_key.is_empty()) { "••••••••" } else { "not set" });
            }))
            div class="md:col-span-2" {
                (field("Models", "One model id per line, exactly as the provider names it. These are the models projects and columns can choose; the first is the service's default. Save, then use “Test connection” to see the ids your key can use.", html! {
                    textarea class="textarea w-full font-mono text-sm" name="models" rows="4" required
                        placeholder="claude-opus-5-5\nclaude-sonnet-5-5\nclaude-haiku-5-5" { (models) }
                }))
            }
            div class="md:col-span-2 flex flex-wrap items-center gap-4" {
                label class="flex items-center gap-2" {
                    input type="checkbox" class="toggle toggle-primary toggle-sm" name="enabled" checked[svc.is_none_or(|s| s.enabled)];
                    span class="text-sm" { "Enabled" }
                }
                @if svc.is_some() {
                    label class="flex items-center gap-2" {
                        input type="checkbox" class="checkbox checkbox-sm" name="clear_key";
                        span class="text-sm" { "Remove the stored API key" }
                    }
                }
                button class="btn btn-primary btn-sm" { (if svc.is_some() { "Save service" } else { "Add service" }) }
            }
        }
    }
}

async fn agent_tab(state: &AppState) -> Res<Markup> {
    let services = llm::services(&state.db).await?;
    let defaults: AgentDefaults = get_setting(&state.db, "agent").await;
    Ok(html! {
        (panel("Agent services", html! {
            p class="text-sm opacity-70" {
                "The LLM providers the board agents may use. Each project picks its default service and model from this list, and a column can override it for its “Send To Agent” prompt. API keys stay on the server and are never shown again."
            }
            @for s in &services {
                @let models = s.model_list();
                details class="collapse collapse-arrow border border-base-300 bg-base-100" {
                    summary class="collapse-title flex flex-wrap items-center gap-2 font-medium" {
                        (s.name)
                        span class="badge badge-sm badge-soft badge-primary" { (s.kind_label()) }
                        span class="text-xs opacity-60 font-normal" { (models.len()) (if models.len() == 1 { " model" } else { " models" }) }
                        @if !s.enabled { span class="badge badge-sm badge-warning" { "disabled" } }
                    }
                    div class="collapse-content flex flex-col gap-3" {
                        (service_form(&format!("/admin/services/{}", s.id), Some(s)))
                        div class="flex gap-2 border-t border-base-300 pt-3" {
                            form method="post" action={ "/admin/services/" (s.id) "/test" } {
                                button class="btn btn-sm" { "Test connection" }
                            }
                            form method="post" action={ "/admin/services/" (s.id) "/delete" }
                                data-confirm="Delete this service? Projects and columns that use it fall back to their defaults." {
                                button class="btn btn-sm btn-ghost text-error" { "Delete" }
                            }
                        }
                    }
                }
            }
            details class="collapse collapse-arrow border border-dashed border-base-300" open[services.is_empty()] {
                summary class="collapse-title font-medium" { "+ Add a service" }
                div class="collapse-content" { (service_form("/admin/services", None)) }
            }
        }))
        (panel("Platform defaults", html! {
            form method="post" action="/admin/agent" class="flex flex-col gap-4 max-w-3xl" {
                (field("Default service and model", "Used by every project that has not chosen its own.", html! {
                    (target_select("agent_target", &services, &llm::target_value(defaults.service_id, &defaults.model), "— none: projects must choose their own —"))
                }))
                (field("Extra instructions for every board's agent", "", html! {
                    textarea class="textarea w-full text-sm" name="system_prompt" rows="4" { (defaults.system_prompt) }
                }))
                div { button class="btn btn-primary btn-sm" { "Save defaults" } }
            }
        }))
    })
}

pub async fn create_service(
    State(state): State<AppState>,
    user: User,
    Form(f): Form<crate::actions::admin::ServiceForm>,
) -> Res<Response> {
    Ok(said(
        "agent",
        crate::actions::admin::create_service(&state, &user, f).await?,
    ))
}

pub async fn update_service(
    State(state): State<AppState>,
    user: User,
    Path(id): Path<i64>,
    Form(f): Form<crate::actions::admin::ServiceForm>,
) -> Res<Response> {
    Ok(said(
        "agent",
        crate::actions::admin::update_service(&state, &user, id, f).await?,
    ))
}

pub async fn delete_service(
    State(state): State<AppState>,
    user: User,
    Path(id): Path<i64>,
) -> Res<Response> {
    Ok(said(
        "agent",
        crate::actions::admin::delete_service(&state, &user, id).await?,
    ))
}

pub async fn test_service(
    State(state): State<AppState>,
    user: User,
    Path(id): Path<i64>,
) -> Res<Response> {
    Ok(said(
        "agent",
        crate::actions::admin::test_service(&state, &user, id).await?,
    ))
}

pub async fn save_agent(
    State(state): State<AppState>,
    user: User,
    Form(f): Form<crate::actions::admin::AgentForm>,
) -> Res<Response> {
    Ok(said(
        "agent",
        crate::actions::admin::save_agent(&state, &user, f).await?,
    ))
}

// ---------------------------------------------------------------- Break glass account

fn account_tab() -> Markup {
    panel(
        "Break glass password",
        html! {
            p class="text-sm opacity-70" {
                "The break glass account is a local full administrator that works even when single sign-on is down. Keep its password in a vault and use it only for setup and emergencies. If it is ever lost, run "
                code { "mage kanban reset-breakglass" } " on the server."
            }
            form method="post" action="/admin/password" class="flex flex-col gap-3 max-w-sm" {
                input class="input w-full" type="password" name="current" placeholder="Current password" autocomplete="current-password" required;
                input class="input w-full" type="password" name="new" placeholder="New password (at least 12 characters)" autocomplete="new-password" minlength="12" required;
                input class="input w-full" type="password" name="confirm" placeholder="Repeat new password" autocomplete="new-password" required;
                div { button class="btn btn-primary btn-sm" { "Change password" } }
            }
            p class="text-xs opacity-60" { "Changing the password signs the break glass account out everywhere." }
        },
    )
}

pub async fn change_password(
    State(state): State<AppState>,
    user: User,
    Form(f): Form<crate::actions::admin::PasswordForm>,
) -> Res<Response> {
    Ok(
        match crate::actions::admin::change_password(&state, &user, f).await? {
            Ok(_) => redirect("/login?error=Password+changed.+Please+sign+in+again."),
            Err(message) => back("account", "error", &message),
        },
    )
}
