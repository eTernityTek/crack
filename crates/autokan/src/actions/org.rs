//! Teams, projects and their members: each action checks the caller's access, then
//! changes the database. The web pages and the JSON API both go through these.

use crate::auth::User;
use crate::db::{query, query_as, Db};
use crate::error::{bad, AppError, Res};
use crate::ops::{unique_name, Named};
use crate::perm::{project_access, require, team_access};
use serde::{Deserialize, Serialize};

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct BoardSummary {
    pub id: i64,
    pub name: String,
    pub cards: i64,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct ProjectSummary {
    pub id: i64,
    pub name: String,
    pub description: String,
    pub boards: Vec<BoardSummary>,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct TeamSummary {
    pub id: i64,
    pub name: String,
    pub projects: Vec<ProjectSummary>,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct Person {
    pub id: i64,
    pub username: String,
    pub display_name: String,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct TeamMember {
    pub id: i64,
    pub username: String,
    pub display_name: String,
    /// `admin` or `member`.
    pub role: String,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct TeamDetail {
    pub id: i64,
    pub name: String,
    pub admin: bool,
    pub projects: Vec<ProjectSummary>,
    pub members: Vec<TeamMember>,
    /// People who could be added (when the caller administers the team).
    pub candidates: Vec<Person>,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
pub struct Switches {
    pub manage: bool,
    pub create_cards: bool,
    pub comment: bool,
    pub edit_own: bool,
    pub edit_all: bool,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct ProjectMember {
    pub id: i64,
    pub username: String,
    pub display_name: String,
    pub switches: Switches,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct MyAccess {
    pub team_admin: bool,
    pub member: bool,
    pub manage: bool,
    pub create_cards: bool,
    pub comment: bool,
    pub edit_own: bool,
    pub edit_all: bool,
}

impl From<&crate::perm::Access> for MyAccess {
    fn from(a: &crate::perm::Access) -> Self {
        MyAccess {
            team_admin: a.team_admin,
            member: a.member,
            manage: a.manage,
            create_cards: a.create_cards,
            comment: a.comment,
            edit_own: a.edit_own,
            edit_all: a.edit_all,
        }
    }
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct ProjectDetail {
    pub id: i64,
    pub name: String,
    pub description: String,
    pub team_id: i64,
    pub team_name: String,
    pub access: MyAccess,
    pub boards: Vec<BoardSummary>,
    pub members: Vec<ProjectMember>,
    pub candidates: Vec<Person>,
    /// The project's agent default: `"<service id>|<model>"`, or empty to inherit.
    pub agent_target: String,
}

/// The teams the user can see (all of them with `teams.manage`), with their projects and
/// boards.
pub async fn home(db: &Db, user: &User) -> Res<Vec<TeamSummary>> {
    let teams: Vec<(i64, String)> = if user.has("teams.manage") {
        query_as("SELECT id, name FROM teams ORDER BY name")
            .fetch_all(db)
            .await?
    } else {
        query_as("SELECT t.id, t.name FROM teams t JOIN team_members m ON m.team_id = t.id WHERE m.user_id = ? ORDER BY t.name")
            .bind(user.id)
            .fetch_all(db)
            .await?
    };
    let mut out = Vec::new();
    for (id, name) in teams {
        out.push(TeamSummary {
            id,
            name,
            projects: team_projects(db, id).await?,
        });
    }
    Ok(out)
}

async fn team_projects(db: &Db, team_id: i64) -> Res<Vec<ProjectSummary>> {
    let projects: Vec<(i64, String, String)> =
        query_as("SELECT id, name, description FROM projects WHERE team_id = ? ORDER BY name")
            .bind(team_id)
            .fetch_all(db)
            .await?;
    let boards: Vec<(i64, i64, String, i64)> = query_as(
        "SELECT b.id, b.project_id, b.name, (SELECT COUNT(*) FROM cards c WHERE c.board_id = b.id) FROM boards b \
         JOIN projects p ON p.id = b.project_id WHERE p.team_id = ? ORDER BY b.name",
    )
    .bind(team_id)
    .fetch_all(db)
    .await?;
    Ok(projects
        .into_iter()
        .map(|(id, name, description)| ProjectSummary {
            id,
            name,
            description,
            boards: boards
                .iter()
                .filter(|b| b.1 == id)
                .map(|b| BoardSummary {
                    id: b.0,
                    name: b.2.clone(),
                    cards: b.3,
                })
                .collect(),
        })
        .collect())
}

pub async fn create_team(db: &Db, user: &User, name: &str) -> Res<i64> {
    require(user.has("teams.create"))?;
    let id = query("INSERT INTO teams (name, created_at) VALUES (?, ?)")
        .bind(unique_name(db, Named::Team, name, None).await?)
        .bind(crate::db::now())
        .insert(db)
        .await?;
    // A creator who cannot already manage every team becomes this team's first admin.
    if !user.has("teams.manage") {
        query("INSERT INTO team_members (team_id, user_id, role) VALUES (?, ?, 'admin')")
            .bind(id)
            .bind(user.id)
            .execute(db)
            .await?;
    }
    Ok(id)
}

pub async fn team(db: &Db, user: &User, id: i64) -> Res<TeamDetail> {
    let access = team_access(db, user, id).await?;
    let (name,): (String,) = query_as("SELECT name FROM teams WHERE id = ?")
        .bind(id)
        .fetch_one(db)
        .await?;
    let members: Vec<(i64, String, String, String)> = query_as(
        "SELECT u.id, u.username, u.display_name, m.role FROM team_members m JOIN users u ON u.id = m.user_id WHERE m.team_id = ? ORDER BY u.display_name",
    )
    .bind(id)
    .fetch_all(db)
    .await?;
    let candidates: Vec<(i64, String, String)> = if access.admin {
        query_as(
            "SELECT id, username, display_name FROM users WHERE kind != 'breakglass' AND disabled = 0 \
             AND id NOT IN (SELECT user_id FROM team_members WHERE team_id = ?) ORDER BY display_name",
        )
        .bind(id)
        .fetch_all(db)
        .await?
    } else {
        Vec::new()
    };
    Ok(TeamDetail {
        id,
        name,
        admin: access.admin,
        projects: team_projects(db, id).await?,
        members: members
            .into_iter()
            .map(|(id, username, display_name, role)| TeamMember {
                id,
                username,
                display_name,
                role,
            })
            .collect(),
        candidates: candidates
            .into_iter()
            .map(|(id, username, display_name)| Person {
                id,
                username,
                display_name,
            })
            .collect(),
    })
}

pub async fn rename_team(db: &Db, user: &User, id: i64, name: &str) -> Res<()> {
    require(team_access(db, user, id).await?.admin)?;
    query("UPDATE teams SET name = ? WHERE id = ?")
        .bind(unique_name(db, Named::Team, name, Some(id)).await?)
        .bind(id)
        .execute(db)
        .await?;
    Ok(())
}

pub async fn delete_team(db: &Db, user: &User, id: i64) -> Res<()> {
    require(team_access(db, user, id).await?.admin)?;
    crate::ops::delete_team(db, id).await
}

pub async fn set_team_member(db: &Db, user: &User, id: i64, member: i64, role: &str) -> Res<()> {
    require(team_access(db, user, id).await?.admin)?;
    if role != "admin" && role != "member" {
        return Err(bad("Unknown team role"));
    }
    // Update-or-insert without vendor upsert syntax.
    let existing: Option<(i64,)> =
        query_as("SELECT user_id FROM team_members WHERE team_id = ? AND user_id = ?")
            .bind(id)
            .bind(member)
            .fetch_optional(db)
            .await?;
    if existing.is_some() {
        query("UPDATE team_members SET role = ? WHERE team_id = ? AND user_id = ?")
            .bind(role)
            .bind(id)
            .bind(member)
            .execute(db)
            .await?;
    } else {
        query("INSERT INTO team_members (team_id, user_id, role) VALUES (?, ?, ?)")
            .bind(id)
            .bind(member)
            .bind(role)
            .execute(db)
            .await?;
    }
    Ok(())
}

pub async fn remove_team_member(db: &Db, user: &User, id: i64, member: i64) -> Res<()> {
    require(team_access(db, user, id).await?.admin)?;
    query("DELETE FROM project_members WHERE user_id = ? AND project_id IN (SELECT id FROM projects WHERE team_id = ?)")
        .bind(member)
        .bind(id)
        .execute(db)
        .await?;
    query("DELETE FROM team_members WHERE team_id = ? AND user_id = ?")
        .bind(id)
        .bind(member)
        .execute(db)
        .await?;
    Ok(())
}

pub async fn create_project(db: &Db, user: &User, team_id: i64, name: &str) -> Res<i64> {
    require(team_access(db, user, team_id).await?.admin)?;
    Ok(
        query("INSERT INTO projects (team_id, name, created_at) VALUES (?, ?, ?)")
            .bind(team_id)
            .bind(unique_name(db, Named::Project { team_id }, name, None).await?)
            .bind(crate::db::now())
            .insert(db)
            .await?,
    )
}

pub async fn project(db: &Db, user: &User, id: i64) -> Res<ProjectDetail> {
    let access = project_access(db, user, id).await?;
    let (agent_service_id, agent_model): (Option<i64>, String) =
        query_as("SELECT agent_service_id, agent_model FROM projects WHERE id = ?")
            .bind(id)
            .fetch_one(db)
            .await?;
    let (name, description, team_name): (String, String, String) =
        query_as("SELECT p.name, p.description, t.name FROM projects p JOIN teams t ON t.id = p.team_id WHERE p.id = ?")
            .bind(id)
            .fetch_one(db)
            .await?;
    let boards: Vec<(i64, String, i64)> = query_as(
        "SELECT b.id, b.name, (SELECT COUNT(*) FROM cards c WHERE c.board_id = b.id) FROM boards b WHERE b.project_id = ? ORDER BY b.name",
    )
    .bind(id)
    .fetch_all(db)
    .await?;
    type MemberRow = (i64, String, String, bool, bool, bool, bool, bool);
    let members: Vec<MemberRow> = query_as(
        "SELECT u.id, u.username, u.display_name, pm.can_manage, pm.can_create_cards, pm.can_comment, pm.can_edit_own, pm.can_edit_all \
         FROM project_members pm JOIN users u ON u.id = pm.user_id WHERE pm.project_id = ? ORDER BY u.display_name",
    )
    .bind(id)
    .fetch_all(db)
    .await?;
    let candidates: Vec<(i64, String, String)> = if access.team_admin {
        query_as(
            "SELECT u.id, u.username, u.display_name FROM team_members tm JOIN users u ON u.id = tm.user_id \
             WHERE tm.team_id = ? AND u.id NOT IN (SELECT user_id FROM project_members WHERE project_id = ?) ORDER BY u.display_name",
        )
        .bind(access.team_id)
        .bind(id)
        .fetch_all(db)
        .await?
    } else {
        Vec::new()
    };
    Ok(ProjectDetail {
        id,
        name,
        description,
        team_id: access.team_id,
        team_name,
        access: MyAccess::from(&access),
        boards: boards
            .into_iter()
            .map(|(id, name, cards)| BoardSummary { id, name, cards })
            .collect(),
        members: members
            .into_iter()
            .map(
                |(
                    id,
                    username,
                    display_name,
                    manage,
                    create_cards,
                    comment,
                    edit_own,
                    edit_all,
                )| ProjectMember {
                    id,
                    username,
                    display_name,
                    switches: Switches {
                        manage,
                        create_cards,
                        comment,
                        edit_own,
                        edit_all,
                    },
                },
            )
            .collect(),
        candidates: candidates
            .into_iter()
            .map(|(id, username, display_name)| Person {
                id,
                username,
                display_name,
            })
            .collect(),
        agent_target: agent_service_id
            .map(|s| format!("{s}|{agent_model}"))
            .unwrap_or_default(),
    })
}

pub async fn update_project(
    db: &Db,
    user: &User,
    id: i64,
    name: &str,
    description: &str,
) -> Res<()> {
    let access = project_access(db, user, id).await?;
    require(access.team_admin)?;
    query("UPDATE projects SET name = ?, description = ? WHERE id = ?")
        .bind(
            unique_name(
                db,
                Named::Project {
                    team_id: access.team_id,
                },
                name,
                Some(id),
            )
            .await?,
        )
        .bind(description.trim())
        .bind(id)
        .execute(db)
        .await?;
    Ok(())
}

/// Deletes the project; returns its team.
pub async fn delete_project(db: &Db, user: &User, id: i64) -> Res<i64> {
    let access = project_access(db, user, id).await?;
    require(access.team_admin)?;
    crate::ops::delete_project(db, id).await?;
    Ok(access.team_id)
}

pub async fn join_project(db: &Db, user: &User, id: i64) -> Res<()> {
    // project_access already guarantees the user is on the team (or administers it).
    project_access(db, user, id).await?;
    let joined: Option<(i64,)> =
        query_as("SELECT user_id FROM project_members WHERE project_id = ? AND user_id = ?")
            .bind(id)
            .bind(user.id)
            .fetch_optional(db)
            .await?;
    if joined.is_none() {
        query("INSERT INTO project_members (project_id, user_id) VALUES (?, ?)")
            .bind(id)
            .bind(user.id)
            .execute(db)
            .await?;
    }
    Ok(())
}

pub async fn leave_project(db: &Db, user: &User, id: i64) -> Res<()> {
    project_access(db, user, id).await?;
    query("DELETE FROM project_members WHERE project_id = ? AND user_id = ?")
        .bind(id)
        .bind(user.id)
        .execute(db)
        .await?;
    Ok(())
}

pub async fn set_project_member(
    db: &Db,
    user: &User,
    id: i64,
    member: i64,
    switches: &Switches,
) -> Res<()> {
    let access = project_access(db, user, id).await?;
    require(access.team_admin)?;
    let on_team: Option<(i64,)> =
        query_as("SELECT 1 FROM team_members WHERE team_id = ? AND user_id = ?")
            .bind(access.team_id)
            .bind(member)
            .fetch_optional(db)
            .await?;
    if on_team.is_none() {
        return Err(AppError::Bad(
            "That user is not a member of this team".into(),
        ));
    }
    let existing: Option<(i64,)> =
        query_as("SELECT user_id FROM project_members WHERE project_id = ? AND user_id = ?")
            .bind(id)
            .bind(member)
            .fetch_optional(db)
            .await?;
    let sql = if existing.is_some() {
        "UPDATE project_members SET can_manage = ?, can_create_cards = ?, can_comment = ?, can_edit_own = ?, can_edit_all = ? \
         WHERE project_id = ? AND user_id = ?"
    } else {
        "INSERT INTO project_members (can_manage, can_create_cards, can_comment, can_edit_own, can_edit_all, project_id, user_id) \
         VALUES (?, ?, ?, ?, ?, ?, ?)"
    };
    query(sql)
        .bind(switches.manage)
        .bind(switches.create_cards)
        .bind(switches.comment)
        .bind(switches.edit_own)
        .bind(switches.edit_all)
        .bind(id)
        .bind(member)
        .execute(db)
        .await?;
    Ok(())
}

pub async fn remove_project_member(db: &Db, user: &User, id: i64, member: i64) -> Res<()> {
    require(project_access(db, user, id).await?.team_admin)?;
    query("DELETE FROM project_members WHERE project_id = ? AND user_id = ?")
        .bind(id)
        .bind(member)
        .execute(db)
        .await?;
    Ok(())
}

/// The project's agent default: `"<service id>|<model>"`, or empty to inherit.
pub async fn set_project_agent(db: &Db, user: &User, id: i64, target: &str) -> Res<()> {
    require(project_access(db, user, id).await?.manage)?;
    let (service_id, model) = crate::llm::parse_target(db, target).await?;
    query("UPDATE projects SET agent_service_id = ?, agent_model = ? WHERE id = ?")
        .bind(service_id)
        .bind(model)
        .bind(id)
        .execute(db)
        .await?;
    Ok(())
}
