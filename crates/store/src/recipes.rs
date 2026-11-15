//! Stored Limier recipes: overrides of the built-ins and custom recipes. Callers pass YAML
//! already accepted by `basile_precinct::recipe::Recipe::parse`; the store does not validate.

use rango::Result;
use sqlx::PgConnection;
use uuid::Uuid;

use crate::db;

/// One stored row; `yaml` is `None` for a built-in kept on its embedded text.
#[derive(Clone, Debug, sqlx::FromRow)]
pub struct StoredRecipe {
    pub id: String,
    pub yaml: Option<String>,
    pub enabled: bool,
}

/// Every stored row, ordered by id.
pub async fn list(conn: &mut PgConnection) -> Result<Vec<StoredRecipe>> {
    sqlx::query_as("SELECT id, yaml, enabled FROM limier_recipe ORDER BY id")
        .fetch_all(conn)
        .await
        .map_err(db)
}

/// Insert a new row. Returns `false` when the id already exists.
pub async fn insert(
    conn: &mut PgConnection,
    id: &str,
    yaml: Option<&str>,
    enabled: bool,
    by: Uuid,
) -> Result<bool> {
    let done = sqlx::query(
        "INSERT INTO limier_recipe (id, yaml, enabled, updated_by) VALUES ($1, $2, $3, $4) \
         ON CONFLICT (id) DO NOTHING",
    )
    .bind(id)
    .bind(yaml)
    .bind(enabled)
    .bind(by)
    .execute(conn)
    .await
    .map_err(db)?;
    Ok(done.rows_affected() == 1)
}

/// Insert or replace the row of `id`, last write wins.
pub async fn save(
    conn: &mut PgConnection,
    id: &str,
    yaml: Option<&str>,
    enabled: bool,
    by: Uuid,
) -> Result<()> {
    sqlx::query(
        "INSERT INTO limier_recipe (id, yaml, enabled, updated_by) VALUES ($1, $2, $3, $4) \
         ON CONFLICT (id) DO UPDATE SET yaml = EXCLUDED.yaml, enabled = EXCLUDED.enabled, \
         updated_by = EXCLUDED.updated_by, updated_at = now()",
    )
    .bind(id)
    .bind(yaml)
    .bind(enabled)
    .bind(by)
    .execute(conn)
    .await
    .map_err(db)?;
    Ok(())
}

/// Replace the row of `id`. Returns `false` when there was none.
pub async fn update(
    conn: &mut PgConnection,
    id: &str,
    yaml: &str,
    enabled: bool,
    by: Uuid,
) -> Result<bool> {
    let done = sqlx::query(
        "UPDATE limier_recipe SET yaml = $2, enabled = $3, updated_by = $4, updated_at = now() \
         WHERE id = $1",
    )
    .bind(id)
    .bind(yaml)
    .bind(enabled)
    .bind(by)
    .execute(conn)
    .await
    .map_err(db)?;
    Ok(done.rows_affected() == 1)
}

/// Delete the row of `id`. Returns `false` when there was none.
pub async fn delete(conn: &mut PgConnection, id: &str) -> Result<bool> {
    let done = sqlx::query("DELETE FROM limier_recipe WHERE id = $1")
        .bind(id)
        .execute(conn)
        .await
        .map_err(db)?;
    Ok(done.rows_affected() == 1)
}
