use rango::prelude::*;
use sqlx::PgConnection;
use uuid::Uuid;

use crate::models::AppUser;

/// Upsert a user on OIDC login.
pub async fn upsert_on_login(
    conn: &mut PgConnection,
    subject: &str,
    email: Option<&str>,
    name: &str,
) -> Result<AppUser> {
    let id = Uuid::new_v4();
    let email_value = match email {
        Some(email) => SqlValue::Text(email.to_string()),
        None => SqlValue::NullText,
    };

    let rows = raw::<_, AppUser>(
        conn,
        "INSERT INTO app_user (id, subject, email, name, created_at, last_login_at) \
         VALUES ($1, $2, $3, $4, now(), now()) \
         ON CONFLICT (subject) DO UPDATE SET \
         email = EXCLUDED.email, \
         name = EXCLUDED.name, \
         last_login_at = now() \
         RETURNING *",
        vec![
            SqlValue::Uuid(id),
            SqlValue::Text(subject.to_string()),
            email_value,
            SqlValue::Text(name.to_string()),
        ],
    )
    .await?;

    let row = rows
        .into_iter()
        .next()
        .ok_or_else(|| Error::abort("upsert_on_login returned no row"))?;
    Ok(row)
}

/// Set or clear the user's locale preference; the caller validates the tag.
pub async fn set_locale(conn: &mut PgConnection, id: Uuid, locale: Option<&str>) -> Result<()> {
    let value = match locale {
        Some(locale) => SqlValue::Text(locale.to_string()),
        None => SqlValue::NullText,
    };
    raw_execute(
        conn,
        "UPDATE app_user SET locale = $2 WHERE id = $1",
        vec![SqlValue::Uuid(id), value],
    )
    .await?;
    Ok(())
}

/// Get a user by id.
pub async fn get(conn: &mut PgConnection, id: uuid::Uuid) -> Result<Option<AppUser>> {
    rango::get::<_, AppUser>(conn, &SqlValue::Uuid(id)).await
}
