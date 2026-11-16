use std::collections::BTreeMap;

use basile_domain::{Access, Membership, TeamRole};
use rango::prelude::*;
use sqlx::{Connection, PgConnection};
use uuid::Uuid;

use crate::db;
pub use crate::models::Team;

fn role(raw: &str) -> Result<TeamRole> {
    TeamRole::parse(raw)
        .ok_or_else(|| Error::abort(format!("unknown team role in database: {raw}")))
}

/// Create a team; the name is unique.
pub async fn create(conn: &mut PgConnection, name: &str) -> Result<Team> {
    let rows = raw::<_, Team>(
        conn,
        "INSERT INTO team (id, name, created_at) VALUES ($1, $2, now()) RETURNING *",
        vec![
            SqlValue::Uuid(Uuid::new_v4()),
            SqlValue::Text(name.to_string()),
        ],
    )
    .await?;
    rows.into_iter()
        .next()
        .ok_or_else(|| Error::abort("team insert returned no row"))
}

/// All teams, by name.
pub async fn list(conn: &mut PgConnection) -> Result<Vec<Team>> {
    raw::<_, Team>(conn, "SELECT * FROM team ORDER BY name", vec![]).await
}

/// Per team: direct members, IdP groups, and sources granted (a team-scoped tool policy).
pub async fn counts(conn: &mut PgConnection) -> Result<BTreeMap<Uuid, (i64, i64, i64)>> {
    let rows = sqlx::query_as::<_, (Uuid, i64, i64, i64)>(
        "SELECT t.id, \
           (SELECT count(*) FROM team_member m WHERE m.team_id = t.id), \
           (SELECT count(*) FROM team_group g WHERE g.team_id = t.id), \
           (SELECT count(*) FROM tool_policy p WHERE p.team_id = t.id) \
         FROM team t",
    )
    .fetch_all(conn)
    .await
    .map_err(db)?;
    Ok(rows
        .into_iter()
        .map(|(id, members, groups, sources)| (id, (members, groups, sources)))
        .collect())
}

/// Whether a team with this id exists.
pub async fn exists(conn: &mut PgConnection, id: Uuid) -> Result<bool> {
    sqlx::query_scalar::<_, bool>("SELECT EXISTS (SELECT 1 FROM team WHERE id = $1)")
        .bind(id)
        .fetch_one(conn)
        .await
        .map_err(crate::db)
}

/// Delete a team; its groups, members and tool policies go with it.
pub async fn delete(conn: &mut PgConnection, id: Uuid) -> Result<()> {
    raw_execute(
        conn,
        "DELETE FROM team WHERE id = $1",
        vec![SqlValue::Uuid(id)],
    )
    .await?;
    Ok(())
}

/// Replace the IdP-group-to-role mapping of a team, atomically.
pub async fn set_groups(
    conn: &mut PgConnection,
    team_id: Uuid,
    groups: &[(String, TeamRole)],
) -> Result<()> {
    let mut tx = conn.begin().await.map_err(db)?;
    sqlx::query("DELETE FROM team_group WHERE team_id = $1")
        .bind(team_id)
        .execute(&mut *tx)
        .await
        .map_err(db)?;
    for (group, r) in groups {
        sqlx::query(
            "INSERT INTO team_group (team_id, idp_group, role) VALUES ($1, $2, $3) \
             ON CONFLICT (team_id, idp_group) DO UPDATE SET role = EXCLUDED.role",
        )
        .bind(team_id)
        .bind(group)
        .bind(r.as_str())
        .execute(&mut *tx)
        .await
        .map_err(db)?;
    }
    tx.commit().await.map_err(db)
}

/// The IdP-group-to-role mapping of a team, by group name.
pub async fn groups(conn: &mut PgConnection, team_id: Uuid) -> Result<Vec<(String, TeamRole)>> {
    sqlx::query_as::<_, (String, String)>(
        "SELECT idp_group, role FROM team_group WHERE team_id = $1 ORDER BY idp_group",
    )
    .bind(team_id)
    .fetch_all(&mut *conn)
    .await
    .map_err(db)?
    .into_iter()
    .map(|(g, r)| Ok((g, role(&r)?)))
    .collect()
}

/// Replace the direct members of a team, atomically.
pub async fn set_members(
    conn: &mut PgConnection,
    team_id: Uuid,
    members: &[(Uuid, TeamRole)],
) -> Result<()> {
    let mut tx = conn.begin().await.map_err(db)?;
    sqlx::query("DELETE FROM team_member WHERE team_id = $1")
        .bind(team_id)
        .execute(&mut *tx)
        .await
        .map_err(db)?;
    for (user_id, r) in members {
        sqlx::query(
            "INSERT INTO team_member (team_id, user_id, role) VALUES ($1, $2, $3) \
             ON CONFLICT (team_id, user_id) DO UPDATE SET role = EXCLUDED.role",
        )
        .bind(team_id)
        .bind(user_id)
        .bind(r.as_str())
        .execute(&mut *tx)
        .await
        .map_err(db)?;
    }
    tx.commit().await.map_err(db)
}

/// The direct members of a team.
pub async fn members(conn: &mut PgConnection, team_id: Uuid) -> Result<Vec<(Uuid, TeamRole)>> {
    sqlx::query_as::<_, (Uuid, String)>(
        "SELECT user_id, role FROM team_member WHERE team_id = $1 ORDER BY user_id",
    )
    .bind(team_id)
    .fetch_all(&mut *conn)
    .await
    .map_err(db)?
    .into_iter()
    .map(|(u, r)| Ok((u, role(&r)?)))
    .collect()
}

/// Resolve what a user may do: the union of the teams mapped from their IdP
/// groups and their direct memberships, keeping the highest role per team.
pub async fn access_for(
    conn: &mut PgConnection,
    user_id: Uuid,
    groups: &[String],
    platform_admin: bool,
) -> Result<Access> {
    let rows = sqlx::query_as::<_, (Uuid, String)>(
        "SELECT team_id, role FROM team_group WHERE idp_group = ANY($1) \
         UNION ALL SELECT team_id, role FROM team_member WHERE user_id = $2",
    )
    .bind(groups)
    .bind(user_id)
    .fetch_all(&mut *conn)
    .await
    .map_err(db)?;

    let mut best: BTreeMap<Uuid, TeamRole> = BTreeMap::new();
    for (team_id, raw_role) in rows {
        let r = role(&raw_role)?;
        best.entry(team_id)
            .and_modify(|cur| *cur = (*cur).max(r))
            .or_insert(r);
    }
    Ok(Access {
        platform_admin,
        memberships: best
            .into_iter()
            .map(|(team_id, role)| Membership { team_id, role })
            .collect(),
    })
}
