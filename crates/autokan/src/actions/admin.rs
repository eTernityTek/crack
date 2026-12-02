//! Administration: single sign-on (OIDC, LDAP, SAML), roles and group mappings, users,
//! agent services and defaults, the break glass password, and Jira connections. Saving
//! settings answers with a message for the person: `Ok` when it went as asked, `Err` when
//! it was saved but left switched off (or refused), with why.
//!
//! The input types are the web forms' fields; the JSON API takes the same names (a
//! checkbox is on when its field is present, e.g. `"enabled": "on"`).

use crate::auth::{self, User, PERMISSIONS};
use crate::db::{get_setting, query, query_as, set_setting};
use crate::error::{bad, AppError, Res};
use crate::jira::{self, Client, Settings};
use crate::llm::{self, AgentDefaults};
use crate::ops::{check_base_url, clean_name};
use crate::perm::{project_access, require};
use crate::{ldap, oidc, saml, AppState};
use serde::Deserialize;
use serde_json::{json, Value};

type Said = Res<Result<String, String>>;

fn said(ok: impl Into<String>) -> Said {
    Ok(Ok(ok.into()))
}

fn refused(why: impl Into<String>) -> Said {
    Ok(Err(why.into()))
}

// ---------------------------------------------------------------- OIDC

#[derive(Deserialize, Default)]
pub struct OidcForm {
    pub issuer: String,
    pub client_id: String,
    #[serde(default)]
    pub client_secret: String,
    #[serde(default)]
    pub scopes: String,
    #[serde(default)]
    pub groups_claim: String,
    #[serde(default)]
    pub button_label: String,
    #[serde(default)]
    pub ca_cert: String,
    pub enabled: Option<String>,
}

pub async fn save_oidc(state: &AppState, user: &User, f: OidcForm) -> Said {
    require(user.has("admin.oidc"))?;
    let old = oidc::load_config(&state.db).await;
    let mut cfg = oidc::OidcConfig {
        enabled: f.enabled.is_some(),
        issuer: f.issuer.trim().trim_end_matches('/').to_string(),
        client_id: f.client_id.trim().to_string(),
        client_secret: if f.client_secret.is_empty() {
            old.client_secret
        } else {
            f.client_secret
        },
        scopes: f.scopes.trim().to_string(),
        groups_claim: f.groups_claim.trim().to_string(),
        button_label: f.button_label.trim().to_string(),
        ca_cert: f.ca_cert.trim().to_string(),
    };
    let mut problem = crate::tls::parse_ca(&cfg.ca_cert).err();
    if problem.is_none() && cfg.enabled {
        if cfg.issuer.is_empty() || cfg.client_id.is_empty() {
            problem = Some("Issuer URL and client ID are required".to_string());
        } else if let Err(e) = crate::net::check(&cfg.issuer) {
            problem = Some(e);
        } else if !cfg.scopes().split_whitespace().any(|s| s == "openid") {
            problem = Some("Scopes must include 'openid'".to_string());
        } else {
            let http = crate::tls::http_client(&state.http, &cfg.ca_cert);
            let found = match &http {
                Ok(http) => oidc::discover(http, &cfg.issuer).await.map(|_| ()),
                Err(e) => Err(e.clone()),
            };
            problem = found.err();
        }
    }
    if problem.is_some() {
        cfg.enabled = false;
    }
    set_setting(&state.db, "oidc", &cfg).await?;
    tracing::warn!(
        "OIDC configuration changed by {} (enabled: {})",
        user.username,
        cfg.enabled
    );
    match problem {
        Some(p) => refused(format!(
            "OpenID Connect settings saved, but it was left disabled: {p}"
        )),
        None if cfg.enabled => {
            said("OpenID Connect settings saved. Discovery succeeded and it is enabled.")
        }
        None => said("OpenID Connect settings saved. OpenID Connect sign-in is disabled."),
    }
}

// ---------------------------------------------------------------- LDAP

#[derive(Deserialize, Default)]
pub struct LdapForm {
    pub url: String,
    #[serde(default)]
    pub button_label: String,
    #[serde(default)]
    pub bind_dn: String,
    #[serde(default)]
    pub bind_password: String,
    pub starttls: Option<String>,
    #[serde(default)]
    pub ca_cert: String,
    #[serde(default)]
    pub user_base: String,
    #[serde(default)]
    pub user_scope: String,
    #[serde(default)]
    pub user_filter: String,
    #[serde(default)]
    pub attr_username: String,
    #[serde(default)]
    pub attr_display: String,
    #[serde(default)]
    pub attr_email: String,
    #[serde(default)]
    pub group_base: String,
    #[serde(default)]
    pub group_scope: String,
    #[serde(default)]
    pub group_filter: String,
    #[serde(default)]
    pub attr_group: String,
    #[serde(default)]
    pub nested: String,
    pub enabled: Option<String>,
}

pub async fn save_ldap(state: &AppState, user: &User, f: LdapForm) -> Said {
    require(user.has("admin.oidc"))?;
    let old = ldap::load_config(&state.db).await;
    let defaults = ldap::LdapConfig::default();
    let or = |value: &str, fallback: &str| {
        if value.trim().is_empty() {
            fallback.to_string()
        } else {
            value.trim().to_string()
        }
    };
    let one_of = |value: &str, allowed: &[&str], fallback: &str| {
        if allowed.contains(&value) {
            value.to_string()
        } else {
            fallback.to_string()
        }
    };
    let url = f.url.trim().to_string();
    // The stored password only ever goes to the server it was entered for.
    let moved = url != old.url;
    let mut cfg = ldap::LdapConfig {
        enabled: f.enabled.is_some(),
        starttls: f.starttls.is_some(),
        ca_cert: f.ca_cert.trim().to_string(),
        bind_dn: f.bind_dn.trim().to_string(),
        bind_password: if !f.bind_password.is_empty() {
            f.bind_password.clone()
        } else if moved {
            String::new()
        } else {
            old.bind_password.clone()
        },
        user_base: f.user_base.trim().to_string(),
        user_scope: one_of(&f.user_scope, &["sub", "one", "base"], "sub"),
        user_filter: or(&f.user_filter, &defaults.user_filter),
        attr_username: or(&f.attr_username, &defaults.attr_username),
        attr_display: or(&f.attr_display, &defaults.attr_display),
        attr_email: or(&f.attr_email, &defaults.attr_email),
        group_base: f.group_base.trim().to_string(),
        group_scope: one_of(&f.group_scope, &["sub", "one", "base"], "sub"),
        group_filter: or(&f.group_filter, &defaults.group_filter),
        attr_group: or(&f.attr_group, &defaults.attr_group),
        nested: one_of(&f.nested, &["off", "recursive", "ad"], "recursive"),
        button_label: f.button_label.trim().to_string(),
        url,
    };
    let mut problem = crate::tls::parse_ca(&cfg.ca_cert).err();
    if problem.is_none() && cfg.enabled {
        if !(cfg.url.starts_with("ldap://") || cfg.url.starts_with("ldaps://")) {
            problem = Some("The server URL must start with ldap:// or ldaps://".into());
        } else if cfg.user_base.is_empty() {
            problem = Some("At least one user search base is required".into());
        } else if !cfg.user_filter.contains("{username}") {
            problem = Some("The user filter must contain {username}".into());
        } else if moved && f.bind_password.is_empty() && !old.bind_password.is_empty() {
            problem = Some(
                "The server URL changed, so the service account password must be entered again"
                    .into(),
            );
        }
    }
    if problem.is_some() {
        cfg.enabled = false;
    }
    set_setting(&state.db, "ldap", &cfg).await?;
    tracing::warn!(
        "LDAP configuration changed by {} (enabled: {})",
        user.username,
        cfg.enabled
    );
    match problem {
        Some(p) => refused(format!(
            "LDAP settings saved, but LDAP sign-in was left disabled: {p}"
        )),
        None if cfg.enabled => {
            said("LDAP settings saved and enabled. Use “Look up” below the form to check them.")
        }
        None => said("LDAP settings saved. LDAP sign-in is disabled."),
    }
}

#[derive(Deserialize, Default)]
pub struct LdapTestForm {
    pub username: String,
    #[serde(default)]
    pub password: String,
}

/// Looks a user up (and checks their password, if given) without signing anyone in.
pub async fn test_ldap(state: &AppState, user: &User, f: LdapTestForm) -> Said {
    require(user.has("admin.oidc"))?;
    let cfg = ldap::load_config(&state.db).await;
    let password = (!f.password.is_empty()).then_some(f.password.as_str());
    match ldap::authenticate(&cfg, &f.username, password).await {
        Ok(u) => said(format!(
            "Found {} — username “{}”, name “{}”, email {}. {}Groups ({}): {}",
            u.dn,
            u.username,
            u.display_name,
            u.email.as_deref().unwrap_or("none"),
            if password.is_some() {
                "Password accepted. "
            } else {
                ""
            },
            u.groups.len(),
            if u.groups.is_empty() {
                "none".to_string()
            } else {
                u.groups.join(", ")
            }
        )),
        Err(ldap::LdapError::Invalid) if password.is_some() => {
            refused("No matching user, or the password was rejected.")
        }
        Err(ldap::LdapError::Invalid) => {
            refused("No entry matched that username under the configured search bases.")
        }
        Err(ldap::LdapError::Unavailable(e)) => refused(format!("LDAP test failed: {e}")),
    }
}

// ---------------------------------------------------------------- SAML

#[derive(Deserialize, Default)]
pub struct SamlForm {
    #[serde(default)]
    pub idp_metadata: String,
    #[serde(default)]
    pub idp_metadata_url: String,
    #[serde(default)]
    pub ca_cert: String,
    #[serde(default)]
    pub entity_id: String,
    #[serde(default)]
    pub attr_username: String,
    #[serde(default)]
    pub attr_display: String,
    #[serde(default)]
    pub attr_email: String,
    #[serde(default)]
    pub attr_groups: String,
    #[serde(default)]
    pub button_label: String,
    pub enabled: Option<String>,
}

pub async fn save_saml(state: &AppState, user: &User, f: SamlForm) -> Said {
    require(user.has("admin.oidc"))?;
    let mut cfg = saml::SamlConfig {
        enabled: f.enabled.is_some(),
        idp_metadata: f.idp_metadata.trim().to_string(),
        idp_metadata_url: f.idp_metadata_url.trim().to_string(),
        ca_cert: f.ca_cert.trim().to_string(),
        entity_id: f.entity_id.trim().to_string(),
        attr_username: f.attr_username.trim().to_string(),
        attr_display: f.attr_display.trim().to_string(),
        attr_email: f.attr_email.trim().to_string(),
        attr_groups: f.attr_groups.trim().to_string(),
        button_label: f.button_label.trim().to_string(),
    };
    let mut problem = crate::tls::parse_ca(&cfg.ca_cert).err();
    if problem.is_none() && !cfg.idp_metadata_url.is_empty() {
        // Fetch over TLS only: the metadata carries the certificate every response is checked against.
        let fetched = async {
            if !cfg.idp_metadata_url.starts_with("https://") {
                return Err(
                    "The IdP metadata URL must use https:// (or paste the XML instead)".to_string(),
                );
            }
            crate::net::check(&cfg.idp_metadata_url)?;
            let http = crate::tls::http_client(&state.http, &cfg.ca_cert)?;
            let resp = http
                .get(&cfg.idp_metadata_url)
                .timeout(std::time::Duration::from_secs(20))
                .send()
                .await
                .map_err(|e| format!("Could not download the IdP metadata: {e}"))?;
            if !resp.status().is_success() {
                return Err(format!("The IdP metadata URL returned {}", resp.status()));
            }
            resp.text()
                .await
                .map_err(|e| format!("Could not read the IdP metadata: {e}"))
        }
        .await;
        match fetched {
            Ok(xml) => cfg.idp_metadata = xml.trim().to_string(),
            Err(e) => problem = Some(e),
        }
    }
    if problem.is_none() && cfg.enabled {
        if cfg.idp_metadata.is_empty() {
            problem = Some("IdP metadata is required".into());
        } else {
            problem = saml::validate(state, &cfg).err();
        }
    }
    if problem.is_some() {
        cfg.enabled = false;
    }
    set_setting(&state.db, "saml", &cfg).await?;
    tracing::warn!(
        "SAML configuration changed by {} (enabled: {})",
        user.username,
        cfg.enabled
    );
    match problem {
        Some(p) => refused(format!(
            "SAML settings saved, but SAML sign-in was left disabled: {p}"
        )),
        None if cfg.enabled => said("SAML settings saved and enabled."),
        None => said("SAML settings saved. SAML sign-in is disabled."),
    }
}

// ---------------------------------------------------------------- roles and groups

#[derive(Deserialize, Default)]
pub struct RoleForm {
    pub name: String,
    #[serde(default)]
    pub perms: Vec<String>,
}

pub async fn create_role(state: &AppState, user: &User, f: RoleForm) -> Said {
    require(user.has("admin.rbac"))?;
    let name = clean_name(&f.name, "Role name")?;
    match query("INSERT INTO roles (name) VALUES (?)")
        .bind(&name)
        .execute(&state.db)
        .await
    {
        Ok(_) => said("Role created. Tick its permissions and save."),
        Err(_) => refused("A role with that name already exists"),
    }
}

pub async fn update_role(state: &AppState, user: &User, id: i64, f: RoleForm) -> Said {
    require(user.has("admin.rbac"))?;
    let perms: Vec<&String> = f
        .perms
        .iter()
        .filter(|p| PERMISSIONS.iter().any(|(k, _)| k == p))
        .collect();
    // Only full platform admins may hand out platform.admin, so admin.rbac alone is not a path to it
    // by ticking the box. (admin.rbac holders can still grant every other permission.)
    if perms.iter().any(|p| *p == "platform.admin") && !user.has("platform.admin") {
        return Err(AppError::Forbidden);
    }
    let r = query("UPDATE roles SET name = ?, permissions = ? WHERE id = ?")
        .bind(clean_name(&f.name, "Role name")?)
        .bind(serde_json::to_string(&perms)?)
        .bind(id)
        .execute(&state.db)
        .await;
    match r {
        Ok(_) => said("Role saved."),
        Err(_) => refused("A role with that name already exists"),
    }
}

pub async fn delete_role(state: &AppState, user: &User, id: i64) -> Said {
    require(user.has("admin.rbac"))?;
    query("DELETE FROM group_mappings WHERE role_id = ?")
        .bind(id)
        .execute(&state.db)
        .await?;
    query("DELETE FROM roles WHERE id = ?")
        .bind(id)
        .execute(&state.db)
        .await?;
    said("Role deleted.")
}

#[derive(Deserialize, Default)]
pub struct MappingForm {
    pub group_name: String,
    pub role_id: i64,
}

pub async fn create_mapping(state: &AppState, user: &User, f: MappingForm) -> Said {
    require(user.has("admin.rbac"))?;
    let group = f.group_name.trim();
    if group.is_empty() {
        return Err(bad("Group name cannot be empty"));
    }
    let (perms,): (String,) = query_as("SELECT permissions FROM roles WHERE id = ?")
        .bind(f.role_id)
        .fetch_optional(&state.db)
        .await?
        .ok_or(AppError::NotFound)?;
    if perms.contains("\"platform.admin\"") && !user.has("platform.admin") {
        return Err(AppError::Forbidden);
    }
    let mapped: Option<(i64,)> =
        query_as("SELECT id FROM group_mappings WHERE group_name = ? AND role_id = ?")
            .bind(group)
            .bind(f.role_id)
            .fetch_optional(&state.db)
            .await?;
    if mapped.is_none() {
        query("INSERT INTO group_mappings (group_name, role_id) VALUES (?, ?)")
            .bind(group)
            .bind(f.role_id)
            .execute(&state.db)
            .await?;
    }
    tracing::warn!(
        "group '{group}' mapped to role {} by {}",
        f.role_id,
        user.username
    );
    said("Group mapped.")
}

pub async fn delete_mapping(state: &AppState, user: &User, id: i64) -> Said {
    require(user.has("admin.rbac"))?;
    query("DELETE FROM group_mappings WHERE id = ?")
        .bind(id)
        .execute(&state.db)
        .await?;
    said("Mapping removed.")
}

// ---------------------------------------------------------------- users

pub async fn set_user_disabled(state: &AppState, user: &User, id: i64, disabled: bool) -> Said {
    require(user.has("admin.users"))?;
    query("UPDATE users SET disabled = ? WHERE id = ? AND kind != 'breakglass'")
        .bind(disabled)
        .bind(id)
        .execute(&state.db)
        .await?;
    if disabled {
        query("DELETE FROM sessions WHERE user_id = ? AND user_id IN (SELECT id FROM users WHERE kind != 'breakglass')")
            .bind(id)
            .execute(&state.db)
            .await?;
    }
    said(if disabled {
        "User disabled."
    } else {
        "User enabled."
    })
}

// ---------------------------------------------------------------- agent services

#[derive(Deserialize, Default)]
pub struct ServiceForm {
    pub name: String,
    pub kind: String,
    #[serde(default)]
    pub base_url: String,
    #[serde(default)]
    pub api_key: String,
    /// One model id a line.
    #[serde(default)]
    pub models: String,
    pub enabled: Option<String>,
    pub clear_key: Option<String>,
}

/// Validated (name, kind, base_url, models JSON) from a service form.
fn service_fields(f: &ServiceForm) -> Res<(String, String, String, String)> {
    let name = clean_name(&f.name, "Service name")?;
    if !llm::KINDS.iter().any(|k| k.0 == f.kind) {
        return Err(bad("Unknown provider"));
    }
    let base_url = f.base_url.trim().trim_end_matches('/').to_string();
    check_base_url(&base_url)?;
    // Left empty, the address is the provider's public one.
    let public = llm::KINDS
        .iter()
        .find(|k| k.0 == f.kind)
        .map_or("", |k| k.2);
    if base_url.is_empty() {
        crate::net::check(public).map_err(|_| {
            bad("This build doesn't connect to the internet: give the address of a model server on this network")
        })?;
    }
    if f.kind == "compatible" && base_url.is_empty() {
        return Err(bad("An OpenAI-compatible service needs a base URL"));
    }
    let mut models: Vec<String> = Vec::new();
    for m in f.models.lines().map(str::trim).filter(|m| !m.is_empty()) {
        if m.contains('|') {
            return Err(bad("Model ids cannot contain '|'"));
        }
        if !models.iter().any(|x| x == m) {
            models.push(m.to_string());
        }
    }
    if models.is_empty() {
        return Err(bad("List at least one model"));
    }
    Ok((
        name,
        f.kind.clone(),
        base_url,
        serde_json::to_string(&models)?,
    ))
}

pub async fn create_service(state: &AppState, user: &User, f: ServiceForm) -> Said {
    require(user.has("admin.agent"))?;
    let (name, kind, base_url, models) = service_fields(&f)?;
    let r = query("INSERT INTO llm_services (name, kind, base_url, api_key, models, enabled) VALUES (?, ?, ?, ?, ?, ?)")
        .bind(&name)
        .bind(&kind)
        .bind(&base_url)
        .bind(f.api_key.trim())
        .bind(&models)
        .bind(f.enabled.is_some())
        .execute(&state.db)
        .await;
    tracing::warn!(
        "agent service '{name}' ({kind}) created by {}",
        user.username
    );
    match r {
        Ok(_) => said("Service added. Use “Test connection” to check the key."),
        Err(_) => refused("A service with that name already exists"),
    }
}

pub async fn update_service(state: &AppState, user: &User, id: i64, f: ServiceForm) -> Said {
    require(user.has("admin.agent"))?;
    let old = llm::service(&state.db, id)
        .await?
        .ok_or(AppError::NotFound)?;
    let (name, kind, base_url, models) = service_fields(&f)?;
    // A stored key is only ever sent to the endpoint it was entered for: changing where the
    // service points requires entering the key again.
    let moved = base_url != old.base_url || kind != old.kind;
    let api_key = if !f.api_key.trim().is_empty() {
        f.api_key.trim().to_string()
    } else if f.clear_key.is_some() || moved {
        String::new()
    } else {
        old.api_key.clone()
    };
    let dropped_key = moved && f.api_key.trim().is_empty() && !old.api_key.is_empty();
    let r = query("UPDATE llm_services SET name = ?, kind = ?, base_url = ?, api_key = ?, models = ?, enabled = ? WHERE id = ?")
        .bind(&name)
        .bind(&kind)
        .bind(&base_url)
        .bind(&api_key)
        .bind(&models)
        .bind(f.enabled.is_some())
        .bind(id)
        .execute(&state.db)
        .await;
    match r {
        Ok(_) if dropped_key => refused(
            "Saved, but the stored API key was removed because the provider or base URL changed. Enter the key again.",
        ),
        Ok(_) => said("Service saved."),
        Err(_) => refused("A service with that name already exists"),
    }
}

pub async fn delete_service(state: &AppState, user: &User, id: i64) -> Said {
    require(user.has("admin.agent"))?;
    for sql in [
        "UPDATE projects SET agent_service_id = NULL, agent_model = '' WHERE agent_service_id = ?",
        "UPDATE columns SET agent_service_id = NULL, agent_model = '' WHERE agent_service_id = ?",
        "DELETE FROM llm_services WHERE id = ?",
    ] {
        query(sql).bind(id).execute(&state.db).await?;
    }
    let mut defaults: AgentDefaults = get_setting(&state.db, "agent").await;
    if defaults.service_id == Some(id) {
        defaults.service_id = None;
        defaults.model.clear();
        set_setting(&state.db, "agent", &defaults).await?;
    }
    said("Service deleted.")
}

pub async fn test_service(state: &AppState, user: &User, id: i64) -> Said {
    require(user.has("admin.agent"))?;
    let svc = llm::service(&state.db, id)
        .await?
        .ok_or(AppError::NotFound)?;
    match llm::list_models(&state.http, &svc).await {
        Ok(ids) => {
            let configured = svc.model_list();
            let missing: Vec<&String> = configured.iter().filter(|m| !ids.contains(m)).collect();
            let shown: Vec<&str> = ids.iter().take(60).map(String::as_str).collect();
            let mut msg = format!(
                "{} is reachable. {} models available: {}{}",
                svc.name,
                ids.len(),
                shown.join(", "),
                if ids.len() > 60 { ", …" } else { "" }
            );
            if missing.is_empty() {
                said(msg)
            } else {
                msg.push_str(&format!(
                    " — but these configured models were not in that list: {}",
                    missing
                        .iter()
                        .map(|m| m.as_str())
                        .collect::<Vec<_>>()
                        .join(", ")
                ));
                refused(msg)
            }
        }
        Err(e) => refused(format!("Connection test failed: {e}")),
    }
}

#[derive(Deserialize, Default)]
pub struct AgentForm {
    #[serde(default)]
    pub agent_target: String,
    #[serde(default)]
    pub system_prompt: String,
}

pub async fn save_agent(state: &AppState, user: &User, f: AgentForm) -> Said {
    require(user.has("admin.agent"))?;
    let (service_id, model) = llm::parse_target(&state.db, &f.agent_target).await?;
    let defaults = AgentDefaults {
        service_id,
        model,
        system_prompt: f.system_prompt.trim().to_string(),
    };
    set_setting(&state.db, "agent", &defaults).await?;
    said("Defaults saved.")
}

// ---------------------------------------------------------------- the break glass password

#[derive(Deserialize, Default)]
pub struct PasswordForm {
    pub current: String,
    pub new: String,
    pub confirm: String,
}

/// Changes the break glass password (and signs it out everywhere).
pub async fn change_password(state: &AppState, user: &User, f: PasswordForm) -> Said {
    require(user.is_breakglass())?;
    let (hash,): (Option<String>,) = query_as("SELECT password_hash FROM users WHERE id = ?")
        .bind(user.id)
        .fetch_one(&state.db)
        .await?;
    if !auth::verify_password(&f.current, hash.as_deref().unwrap_or("")) {
        return refused("Current password is incorrect");
    }
    if f.new.chars().count() < 12 {
        return refused("New password must be at least 12 characters");
    }
    if f.new != f.confirm {
        return refused("New passwords do not match");
    }
    auth::set_password(&state.db, user.id, &f.new).await?;
    said("Password changed. Please sign in again.")
}

// ---------------------------------------------------------------- Jira connections

#[derive(Deserialize, Default)]
pub struct JiraForm {
    /// A project's: `platform` (the organisation's connection) or `own`.
    #[serde(default)]
    pub source: String,
    #[serde(default)]
    pub base_url: String,
    /// `basic` (email or username + token or password) or `bearer` (personal access token).
    #[serde(default)]
    pub auth: String,
    #[serde(default)]
    pub username: String,
    #[serde(default)]
    pub token: String,
    #[serde(default)]
    pub project_key: String,
    #[serde(default)]
    pub issue_type: String,
    #[serde(default)]
    pub ca_cert: String,
    pub enabled: Option<String>,
}

/// Validated connection fields from either form. A stored secret is only ever sent to the address
/// it was entered for, so changing the address clears it unless a new one is given.
struct Connection {
    base_url: String,
    auth: String,
    username: String,
    token: String,
    ca_cert: String,
}

fn connection(f: &JiraForm, old_url: &str, old_token: &str) -> Res<(Connection, Option<String>)> {
    let base_url = f.base_url.trim().trim_end_matches('/').to_string();
    check_base_url(&base_url)?;
    let moved = base_url != old_url;
    let token = if !f.token.is_empty() {
        f.token.clone()
    } else if moved {
        String::new()
    } else {
        old_token.to_string()
    };
    let auth = if f.auth == "bearer" {
        "bearer"
    } else {
        "basic"
    }
    .to_string();
    let username = f.username.trim().to_string();
    let ca_cert = f.ca_cert.trim().to_string();
    let problem = if let Err(e) = crate::tls::parse_ca(&ca_cert) {
        Some(e)
    } else if base_url.is_empty() {
        Some("The Jira address is required".to_string())
    } else if token.is_empty() {
        Some(if moved && !old_token.is_empty() {
            "The address changed, so the token must be entered again".to_string()
        } else {
            "A token or password is required".to_string()
        })
    } else if auth == "basic" && username.is_empty() {
        Some("An email or username is required for this sign-in method".to_string())
    } else {
        None
    };
    Ok((
        Connection {
            base_url,
            auth,
            username,
            token,
            ca_cert,
        },
        problem,
    ))
}

/// The organisation's Jira connection.
pub async fn save_jira_platform(state: &AppState, user: &User, f: JiraForm) -> Said {
    require(user.has("admin.jira"))?;
    let old = jira::platform(&state.db).await;
    let (c, problem) = connection(&f, &old.base_url, &old.token)?;
    let mut p = jira::Platform {
        enabled: f.enabled.is_some(),
        base_url: c.base_url,
        auth: c.auth,
        username: c.username,
        token: c.token,
        ca_cert: c.ca_cert,
    };
    let mut outcome: Result<String, String> =
        Ok("Saved. The organization's Jira connection is switched off.".into());
    if p.enabled {
        outcome = match problem {
            Some(e) => Err(e),
            None => match Client::new(state, &Settings::default().with_platform(&p)) {
                Ok(client) => client.check_account().await.map(|who| {
                    format!("Saved. {who} Team admins can now use it for their projects.")
                }),
                Err(e) => Err(e),
            },
        };
    }
    if outcome.is_err() {
        p.enabled = false;
    }
    set_setting(&state.db, "jira", &p).await?;
    tracing::warn!(
        "organization Jira connection changed by {} (enabled: {})",
        user.username,
        p.enabled
    );
    Ok(outcome.map_err(|e| format!("Saved, but the connection was left switched off: {e}")))
}

/// A project's Jira settings (team admins only: they store credentials or spend the
/// organisation's).
pub async fn save_project_jira(state: &AppState, user: &User, id: i64, f: JiraForm) -> Said {
    require(project_access(&state.db, user, id).await?.team_admin)?;
    let old = jira::stored_settings(&state.db, id)
        .await?
        .unwrap_or_default();
    let platform = jira::platform(&state.db).await;
    let use_platform = f.source == "platform";
    let project_key = f.project_key.trim().to_uppercase();
    let issue_type = if f.issue_type.trim().is_empty() {
        "Task".to_string()
    } else {
        f.issue_type.trim().to_string()
    };
    let enabled = f.enabled.is_some();
    let (mut cfg, mut problem) = if use_platform {
        // The project's own connection fields are kept as they were, in case it switches back.
        let cfg = Settings {
            project_id: id,
            project_key,
            issue_type,
            enabled,
            source: "platform".into(),
            ..old.clone()
        };
        (
            cfg,
            (!platform.usable())
                .then(|| "The organization's Jira connection is not available".to_string()),
        )
    } else {
        let (c, problem) = connection(&f, &old.base_url, &old.token)?;
        let cfg = Settings {
            project_id: id,
            base_url: c.base_url,
            auth: c.auth,
            username: c.username,
            token: c.token,
            ca_cert: c.ca_cert,
            project_key,
            issue_type,
            enabled,
            source: "own".into(),
        };
        (cfg, problem)
    };
    if problem.is_none() && cfg.project_key.is_empty() {
        problem = Some("The Jira project key is required".into());
    }
    let mut outcome: Result<String, String> =
        Ok("Jira settings saved. Jira is disabled for this project.".into());
    if cfg.enabled {
        outcome = match problem {
            Some(e) => Err(e),
            None => {
                let effective = if use_platform {
                    cfg.clone().with_platform(&platform)
                } else {
                    cfg.clone()
                };
                match Client::new(state, &effective) {
                    Ok(client) => client
                        .check()
                        .await
                        .map(|who| format!("Jira settings saved. {who}")),
                    Err(e) => Err(e),
                }
            }
        };
    }
    if outcome.is_err() {
        cfg.enabled = false;
    }
    query("DELETE FROM jira_settings WHERE project_id = ?")
        .bind(id)
        .execute(&state.db)
        .await?;
    query("INSERT INTO jira_settings (project_id, base_url, auth, username, token, project_key, issue_type, ca_cert, enabled, source) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?)")
        .bind(id)
        .bind(&cfg.base_url)
        .bind(if cfg.auth.is_empty() { "basic" } else { cfg.auth.as_str() })
        .bind(&cfg.username)
        .bind(&cfg.token)
        .bind(&cfg.project_key)
        .bind(&cfg.issue_type)
        .bind(&cfg.ca_cert)
        .bind(cfg.enabled)
        .bind(&cfg.source)
        .execute(&state.db)
        .await?;
    tracing::warn!(
        "Jira settings of project {id} changed by {} (source: {}, enabled: {})",
        user.username,
        cfg.source,
        cfg.enabled
    );
    Ok(outcome.map_err(|e| format!("Jira settings saved, but Jira was left disabled: {e}")))
}

/// A project's Jira settings for its page (the token left out).
pub async fn project_jira(state: &AppState, user: &User, id: i64) -> Res<Value> {
    let access = project_access(&state.db, user, id).await?;
    let stored = jira::stored_settings(&state.db, id)
        .await?
        .unwrap_or_default();
    let platform = jira::platform(&state.db).await;
    Ok(json!({
        "can_edit": access.team_admin,
        "platform_available": platform.usable(),
        "source": if stored.source.is_empty() { "own" } else { stored.source.as_str() },
        "base_url": stored.base_url,
        "auth": stored.auth,
        "username": stored.username,
        "has_token": !stored.token.is_empty(),
        "project_key": stored.project_key,
        "issue_type": stored.issue_type,
        "ca_cert": stored.ca_cert,
        "enabled": stored.enabled,
    }))
}

// ---------------------------------------------------------------- what the admin pages show

/// Everything the admin pages show that the user may see, a section per permission,
/// with secrets left out (`has_…` says whether one is stored).
pub async fn overview(state: &AppState, user: &User) -> Res<Value> {
    require(user.sees_admin() || user.is_breakglass())?;
    let db = &state.db;
    let mut out = json!({ "breakglass": user.is_breakglass() });
    if user.has("admin.oidc") {
        let o = oidc::load_config(db).await;
        let l = ldap::load_config(db).await;
        let s = saml::load_config(db).await;
        out["oidc"] = json!({
            "enabled": o.enabled, "issuer": o.issuer, "client_id": o.client_id,
            "has_client_secret": !o.client_secret.is_empty(), "scopes": o.scopes, "groups_claim": o.groups_claim,
            "button_label": o.button_label, "ca_cert": o.ca_cert, "redirect_uri": oidc::redirect_uri(state),
        });
        out["ldap"] = json!({
            "enabled": l.enabled, "url": l.url, "button_label": l.button_label, "bind_dn": l.bind_dn,
            "has_bind_password": !l.bind_password.is_empty(), "starttls": l.starttls, "ca_cert": l.ca_cert,
            "user_base": l.user_base, "user_scope": l.user_scope, "user_filter": l.user_filter,
            "attr_username": l.attr_username, "attr_display": l.attr_display, "attr_email": l.attr_email,
            "group_base": l.group_base, "group_scope": l.group_scope, "group_filter": l.group_filter,
            "attr_group": l.attr_group, "nested": l.nested,
        });
        out["saml"] = json!({
            "enabled": s.enabled, "idp_metadata": s.idp_metadata, "idp_metadata_url": s.idp_metadata_url,
            "ca_cert": s.ca_cert, "entity_id": saml::entity_id(state, &s), "attr_username": s.attr_username,
            "attr_display": s.attr_display, "attr_email": s.attr_email, "attr_groups": s.attr_groups,
            "button_label": s.button_label, "acs_url": saml::acs_url(state), "metadata_url": saml::metadata_url(state),
            "available": cfg!(feature = "saml"),
        });
    }
    if user.has("admin.rbac") {
        let roles: Vec<(i64, String, String)> =
            query_as("SELECT id, name, permissions FROM roles ORDER BY name")
                .fetch_all(db)
                .await?;
        let mappings: Vec<(i64, String, i64)> =
            query_as("SELECT id, group_name, role_id FROM group_mappings ORDER BY group_name")
                .fetch_all(db)
                .await?;
        out["rbac"] = json!({
            "permissions": PERMISSIONS.iter().map(|(k, d)| json!({"id": k, "description": d})).collect::<Vec<_>>(),
            "roles": roles.iter().map(|(id, name, p)| json!({"id": id, "name": name,
                "permissions": serde_json::from_str::<Vec<String>>(p).unwrap_or_default()})).collect::<Vec<_>>(),
            "mappings": mappings.iter().map(|(id, g, r)| json!({"id": id, "group_name": g, "role_id": r})).collect::<Vec<_>>(),
        });
    }
    if user.has("admin.users") {
        type UserRow = (
            i64,
            String,
            String,
            String,
            Option<String>,
            bool,
            Option<String>,
        );
        let rows: Vec<UserRow> = query_as(
            "SELECT id, kind, username, display_name, email, disabled, last_login FROM users ORDER BY kind, display_name",
        )
        .fetch_all(db)
        .await?;
        let groups: Vec<(i64, String)> =
            query_as("SELECT user_id, group_name FROM user_groups ORDER BY group_name")
                .fetch_all(db)
                .await?;
        out["users"] = json!(rows
            .iter()
            .map(|(id, kind, username, name, email, disabled, last)| json!({
                "id": id, "kind": kind, "username": username, "display_name": name, "email": email,
                "disabled": disabled, "last_login": last,
                "groups": groups.iter().filter(|g| g.0 == *id).map(|g| &g.1).collect::<Vec<_>>(),
            }))
            .collect::<Vec<_>>());
    }
    if user.has("admin.agent") {
        let services = llm::services(db).await?;
        let defaults: AgentDefaults = get_setting(db, "agent").await;
        out["agent"] = json!({
            "kinds": llm::KINDS.iter().map(|k| json!({"id": k.0, "name": k.1})).collect::<Vec<_>>(),
            "services": services.iter().map(|s| json!({"id": s.id, "name": s.name, "kind": s.kind, "base_url": s.base_url,
                "has_api_key": !s.api_key.is_empty(), "models": s.model_list(), "enabled": s.enabled})).collect::<Vec<_>>(),
            "target": defaults.service_id.map(|s| format!("{s}|{}", defaults.model)).unwrap_or_default(),
            "system_prompt": defaults.system_prompt,
        });
    }
    if user.has("admin.jira") {
        let p = jira::platform(db).await;
        out["jira"] = json!({
            "enabled": p.enabled, "base_url": p.base_url, "auth": p.auth, "username": p.username,
            "has_token": !p.token.is_empty(), "ca_cert": p.ca_cert,
        });
    }
    Ok(out)
}
