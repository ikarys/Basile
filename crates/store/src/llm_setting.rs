//! The model connection stored from the UI; callers check the URL and model first.

use rango::prelude::*;
use sqlx::PgConnection;

use crate::db;
pub use crate::models::LlmSetting;
use crate::secret_box::SecretBox;

/// What the sealed API key is bound to: the table holds a single row.
const LABEL: &str = "llm";

/// What a write does to the stored API key.
pub enum KeyChange {
    /// Leave the stored key unchanged.
    Keep,
    /// Remove the stored key.
    Remove,
    /// Replace the stored key with this sealed value.
    Set(Vec<u8>),
}

/// The stored connection, if any.
pub async fn get(conn: &mut PgConnection) -> Result<Option<LlmSetting>> {
    let rows = raw::<_, LlmSetting>(&mut *conn, "SELECT * FROM llm_setting", vec![]).await?;
    Ok(rows.into_iter().next())
}

/// Insert or replace the row. updated_at = now(). `KeyChange::Keep` leaves the key untouched
/// (none on first write).
pub async fn set(
    conn: &mut PgConnection,
    base_url: &str,
    model: &str,
    key: &KeyChange,
) -> Result<()> {
    let (replace, sealed) = match key {
        KeyChange::Keep => (false, None),
        KeyChange::Remove => (true, None),
        KeyChange::Set(bytes) => (true, Some(bytes.as_slice())),
    };
    sqlx::query(
        "INSERT INTO llm_setting (id, base_url, model, api_key, updated_at) \
         VALUES (true, $1, $2, $4, now()) \
         ON CONFLICT (id) DO UPDATE SET base_url = EXCLUDED.base_url, model = EXCLUDED.model, \
             api_key = CASE WHEN $3 THEN EXCLUDED.api_key ELSE llm_setting.api_key END, \
             updated_at = now()",
    )
    .bind(base_url)
    .bind(model)
    .bind(replace)
    .bind(sealed)
    .execute(&mut *conn)
    .await
    .map_err(db)?;
    Ok(())
}

/// Seal the API key for the row.
pub fn seal_key(secrets: &SecretBox, api_key: &str) -> Vec<u8> {
    secrets.seal(LABEL, api_key)
}

/// Open a sealed API key; the error never carries the plaintext.
pub fn open_key(secrets: &SecretBox, sealed: &[u8]) -> Result<String, String> {
    secrets
        .open(LABEL, sealed)
        .map_err(|_| "api key cannot be opened".to_string())
}
