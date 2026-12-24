use std::collections::BTreeMap;

use basile_domain::tools::{Layer, Switches, ToolCategory};
use rango::prelude::*;
use sqlx::{Connection, PgConnection};
use uuid::Uuid;

use crate::db;

/// One discovered MCP tool with its review state.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ToolRow {
    pub source_id: String,
    pub name: String,
    /// Category derived from the server's annotations.
    pub hint_category: ToolCategory,
    /// Category an administrator chose over the hint.
    pub category_override: Option<ToolCategory>,
    pub reviewed: bool,
    /// False once the server stops listing the tool.
    pub listed: bool,
}

impl ToolRow {
    /// The category that applies: the override when set, else the hint.
    pub fn category(&self) -> ToolCategory {
        self.category_override.unwrap_or(self.hint_category)
    }
}

type RawTool = (String, String, String, Option<String>, bool, bool);

fn category(raw: &str) -> Result<ToolCategory> {
    ToolCategory::parse(raw)
        .ok_or_else(|| Error::abort(format!("unknown tool category in database: {raw}")))
}

fn tool_row((source_id, name, hint, over, reviewed, listed): RawTool) -> Result<ToolRow> {
    Ok(ToolRow {
        source_id,
        name,
        hint_category: category(&hint)?,
        category_override: over.as_deref().map(category).transpose()?,
        reviewed,
        listed,
    })
}

/// Record the tools a source currently lists. New tools start unreviewed;
/// known ones keep their review state and override; absent ones are marked
/// unlisted rather than deleted so a returning tool keeps its review.
pub async fn sync_catalog(
    conn: &mut PgConnection,
    source_id: &str,
    tools: &[(String, ToolCategory)],
) -> Result<Vec<ToolRow>> {
    let mut tx = conn.begin().await.map_err(db)?;
    let names: Vec<&str> = tools.iter().map(|(n, _)| n.as_str()).collect();
    sqlx::query("UPDATE mcp_tool SET listed = false WHERE source_id = $1 AND NOT (name = ANY($2))")
        .bind(source_id)
        .bind(&names)
        .execute(&mut *tx)
        .await
        .map_err(db)?;
    for (name, hint) in tools {
        sqlx::query(
            "INSERT INTO mcp_tool (source_id, name, hint_category, first_seen) \
             VALUES ($1, $2, $3, now()) \
             ON CONFLICT (source_id, name) DO UPDATE SET \
             reviewed = mcp_tool.reviewed AND mcp_tool.hint_category = EXCLUDED.hint_category, \
             hint_category = EXCLUDED.hint_category, listed = true",
        )
        .bind(source_id)
        .bind(name)
        .bind(hint.as_str())
        .execute(&mut *tx)
        .await
        .map_err(db)?;
    }
    tx.commit().await.map_err(db)?;
    catalog(conn, source_id).await
}

/// Every tool ever seen on a source, by name.
pub async fn catalog(conn: &mut PgConnection, source_id: &str) -> Result<Vec<ToolRow>> {
    sqlx::query_as::<_, RawTool>(
        "SELECT source_id, name, hint_category, category_override, reviewed, listed \
         FROM mcp_tool WHERE source_id = $1 ORDER BY name",
    )
    .bind(source_id)
    .fetch_all(&mut *conn)
    .await
    .map_err(db)?
    .into_iter()
    .map(tool_row)
    .collect()
}

/// Set the category override and review flag of one tool.
pub async fn set_tool(
    conn: &mut PgConnection,
    source_id: &str,
    name: &str,
    category_override: Option<ToolCategory>,
    reviewed: bool,
) -> Result<()> {
    sqlx::query(
        "UPDATE mcp_tool SET category_override = $3, reviewed = $4 \
         WHERE source_id = $1 AND name = $2",
    )
    .bind(source_id)
    .bind(name)
    .bind(category_override.map(ToolCategory::as_str))
    .bind(reviewed)
    .execute(&mut *conn)
    .await
    .map_err(db)?;
    Ok(())
}

/// The rules of one scope for a source: a team, or the platform ceiling when
/// `team_id` is `None`. `None` result means the source is not shared there.
pub async fn layer(
    conn: &mut PgConnection,
    team_id: Option<Uuid>,
    source_id: &str,
) -> Result<Option<Layer>> {
    let row = sqlx::query_as::<_, (bool, bool, bool, serde_json::Value)>(
        "SELECT read, write, destructive, overrides FROM tool_policy \
         WHERE team_id IS NOT DISTINCT FROM $1 AND source_id = $2",
    )
    .bind(team_id)
    .bind(source_id)
    .fetch_optional(&mut *conn)
    .await
    .map_err(db)?;
    row.map(|(read, write, destructive, overrides)| {
        let overrides: BTreeMap<String, bool> = serde_json::from_value(overrides)
            .map_err(|e| Error::abort(format!("invalid tool overrides in database: {e}")))?;
        Ok(Layer {
            switches: Switches {
                read,
                write,
                destructive,
            },
            overrides,
        })
    })
    .transpose()
}

/// The teams a source is shared with.
pub async fn teams_sharing(conn: &mut PgConnection, source_id: &str) -> Result<Vec<Uuid>> {
    sqlx::query_scalar(
        "SELECT team_id FROM tool_policy WHERE source_id = $1 AND team_id IS NOT NULL ORDER BY team_id",
    )
    .bind(source_id)
    .fetch_all(&mut *conn)
    .await
    .map_err(db)
}

/// Create or replace the rules of one scope for a source.
pub async fn set_layer(
    conn: &mut PgConnection,
    team_id: Option<Uuid>,
    source_id: &str,
    layer: &Layer,
) -> Result<()> {
    let overrides = serde_json::to_value(&layer.overrides)
        .map_err(|e| Error::abort(format!("cannot encode tool overrides: {e}")))?;
    sqlx::query(
        "INSERT INTO tool_policy (id, team_id, source_id, read, write, destructive, overrides) \
         VALUES ($1, $2, $3, $4, $5, $6, $7) \
         ON CONFLICT (coalesce(team_id, '00000000-0000-0000-0000-000000000000'), source_id) \
         DO UPDATE SET read = EXCLUDED.read, write = EXCLUDED.write, \
         destructive = EXCLUDED.destructive, overrides = EXCLUDED.overrides",
    )
    .bind(Uuid::new_v4())
    .bind(team_id)
    .bind(source_id)
    .bind(layer.switches.read)
    .bind(layer.switches.write)
    .bind(layer.switches.destructive)
    .bind(overrides)
    .execute(&mut *conn)
    .await
    .map_err(db)?;
    Ok(())
}

/// Stop sharing a source with a team.
pub async fn delete_layer(conn: &mut PgConnection, team_id: Uuid, source_id: &str) -> Result<()> {
    sqlx::query("DELETE FROM tool_policy WHERE team_id = $1 AND source_id = $2")
        .bind(team_id)
        .bind(source_id)
        .execute(&mut *conn)
        .await
        .map_err(db)?;
    Ok(())
}

/// Teams a source is shared with.
pub async fn teams_for_source(conn: &mut PgConnection, source_id: &str) -> Result<Vec<Uuid>> {
    sqlx::query_scalar(
        "SELECT team_id FROM tool_policy WHERE source_id = $1 AND team_id IS NOT NULL \
         ORDER BY team_id",
    )
    .bind(source_id)
    .fetch_all(&mut *conn)
    .await
    .map_err(db)
}
