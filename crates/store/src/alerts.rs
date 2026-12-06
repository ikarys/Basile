//! Alert webhooks and received alerts. Every dynamic value is bound.

use crate::cases::scrub;
use crate::db;
use crate::sessions::{hash_token, random_hex};
use basile_domain::alert::{Alert, RuleStats};
use basile_domain::correlation::{CoFiring, Firing};
use rango::Result;
use serde::Serialize;
use sqlx::PgConnection;
use std::collections::BTreeMap;
use time::OffsetDateTime;
use uuid::Uuid;

/// The team an alert webhook token belongs to, and the admin who created it.
#[derive(Clone, Copy, Debug, sqlx::FromRow)]
pub struct Webhook {
    pub team_id: Uuid,
    pub created_by: Uuid,
}

/// What a team admin sees about the team's webhook; the token is never stored nor shown again.
#[derive(Clone, Debug, Serialize, sqlx::FromRow)]
pub struct WebhookInfo {
    #[serde(with = "time::serde::rfc3339")]
    pub created_at: OffsetDateTime,
    pub created_by_name: String,
}

/// The webhook a bearer token opens, if any.
pub async fn webhook_for_token(conn: &mut PgConnection, token: &str) -> Result<Option<Webhook>> {
    let token_hash = hash_token(token);

    sqlx::query_as::<_, Webhook>(
        "SELECT team_id, created_by FROM alert_webhook WHERE token_hash = $1",
    )
    .bind(token_hash)
    .fetch_optional(conn)
    .await
    .map_err(db)
}

/// The team's webhook, if one was created.
pub async fn webhook_info(conn: &mut PgConnection, team_id: Uuid) -> Result<Option<WebhookInfo>> {
    sqlx::query_as::<_, WebhookInfo>(
        r#"
            SELECT
                w.created_at,
                u.name AS created_by_name
            FROM alert_webhook AS w
            JOIN app_user AS u ON u.id = w.created_by
            WHERE w.team_id = $1
        "#,
    )
    .bind(team_id)
    .fetch_optional(conn)
    .await
    .map_err(db)
}

/// Create or replace the team's webhook token. The previous token stops working at once.
pub async fn rotate_webhook(
    conn: &mut PgConnection,
    team_id: Uuid,
    created_by: Uuid,
) -> Result<String> {
    let token = random_hex(32);
    let token_hash = hash_token(&token);

    sqlx::query(
        r#"
            INSERT INTO alert_webhook (team_id, token_hash, created_by, created_at)
            VALUES ($1, $2, $3, now())
            ON CONFLICT (team_id) DO UPDATE
            SET
                token_hash = EXCLUDED.token_hash,
                created_by = EXCLUDED.created_by,
                created_at = now()
        "#,
    )
    .bind(team_id)
    .bind(token_hash)
    .bind(created_by)
    .execute(conn)
    .await
    .map_err(db)?;

    Ok(token)
}

/// Remove the team's webhook; false when there was none.
pub async fn delete_webhook(conn: &mut PgConnection, team_id: Uuid) -> Result<bool> {
    let result = sqlx::query("DELETE FROM alert_webhook WHERE team_id = $1")
        .bind(team_id)
        .execute(conn)
        .await
        .map_err(db)?;

    Ok(result.rows_affected() > 0)
}

/// Store each alert and return the ids of rows that were newly inserted AND firing.
/// A re-sent alert or a resolved alert is not new.
pub async fn record(conn: &mut PgConnection, team_id: Uuid, alerts: &[Alert]) -> Result<Vec<i64>> {
    let mut ids = Vec::with_capacity(alerts.len());

    for alert in alerts {
        let labels = scrubbed_json(&alert.labels);
        let annotations = scrubbed_json(&alert.annotations);

        let row: (i64, bool) = sqlx::query_as(
            r#"
                INSERT INTO alert (
                    team_id,
                    fingerprint,
                    alertname,
                    status,
                    labels,
                    annotations,
                    starts_at,
                    ends_at,
                    received_at
                )
                VALUES ($1, $2, $3, $4, $5::jsonb, $6::jsonb, $7, $8, now())
                ON CONFLICT (team_id, fingerprint, starts_at) DO UPDATE
                SET
                    status = EXCLUDED.status,
                    ends_at = EXCLUDED.ends_at,
                    labels = EXCLUDED.labels,
                    annotations = EXCLUDED.annotations,
                    received_at = now()
                RETURNING id, (xmax = 0) AS inserted
            "#,
        )
        .bind(team_id)
        .bind(scrub(&alert.fingerprint))
        .bind(scrub(alert.alertname()))
        .bind(scrub(&alert.status))
        .bind(labels)
        .bind(annotations)
        .bind(alert.starts_at)
        .bind(alert.ended_at())
        .fetch_one(&mut *conn)
        .await
        .map_err(db)?;

        if row.1 && alert.firing() {
            ids.push(row.0);
        }
    }

    Ok(ids)
}

/// Attach alerts to the case that analyses them.
pub async fn link_case(conn: &mut PgConnection, ids: &[i64], case_id: Uuid) -> Result<()> {
    sqlx::query("UPDATE alert SET case_id = $2 WHERE id = ANY($1)")
        .bind(ids)
        .bind(case_id)
        .execute(conn)
        .await
        .map_err(db)?;

    Ok(())
}

/// How each named rule behaved since `since`, for the team. Only rules with at least one alert since `since` appear.
pub async fn rule_stats(
    conn: &mut PgConnection,
    team_id: Uuid,
    alertnames: &[String],
    since: OffsetDateTime,
) -> Result<Vec<RuleStats>> {
    let rows = sqlx::query_as::<_, (String, i64, i64, i64, Option<f64>, i64)>(
        "SELECT
            alertname,
            count(*) AS firings,
            count(DISTINCT (starts_at AT TIME ZONE 'UTC')::date) AS days,
            count(*) FILTER (
                WHERE status = 'resolved'
                  AND ends_at IS NOT NULL
                  AND ends_at - starts_at < interval '5 minutes'
            ) AS flapping,
            percentile_cont(0.5) WITHIN GROUP (
                ORDER BY (extract(epoch FROM ends_at - starts_at) / 60)::float8
            ) FILTER (WHERE status = 'resolved' AND ends_at IS NOT NULL) AS median_minutes,
            count(*) FILTER (WHERE status = 'firing') AS firing_now
        FROM alert
        WHERE team_id = $1
          AND alertname = ANY($2)
          AND starts_at >= $3
        GROUP BY alertname
        ORDER BY alertname",
    )
    .bind(team_id)
    .bind(alertnames)
    .bind(since)
    .fetch_all(conn)
    .await
    .map_err(db)?;

    Ok(rows
        .into_iter()
        .map(
            |(alertname, firings, days, flapping, median_minutes, firing_now)| RuleStats {
                alertname,
                firings,
                days,
                flapping,
                median_minutes,
                firing_now,
            },
        )
        .collect())
}

fn scrubbed_json(map: &BTreeMap<String, String>) -> String {
    let mut obj = serde_json::Map::new();

    for (key, value) in map {
        obj.insert(scrub(key), scrub(value).into());
    }

    serde_json::Value::Object(obj).to_string()
}

/// Teams with at least one alert that started since `since`.
pub async fn teams_with_alerts(
    conn: &mut PgConnection,
    since: OffsetDateTime,
) -> Result<Vec<Uuid>> {
    sqlx::query_scalar::<_, Uuid>(
        "SELECT DISTINCT team_id FROM alert WHERE starts_at >= $1 ORDER BY team_id",
    )
    .bind(since)
    .fetch_all(conn)
    .await
    .map_err(db)
}

/// The team's alert starts since `since`, oldest first.
pub async fn firings(
    conn: &mut PgConnection,
    team_id: Uuid,
    since: OffsetDateTime,
) -> Result<Vec<Firing>> {
    let rows: Vec<(String, OffsetDateTime)> = sqlx::query_as(
        "SELECT alertname, starts_at FROM alert WHERE team_id = $1 AND starts_at >= $2 ORDER BY starts_at",
    )
    .bind(team_id)
    .bind(since)
    .fetch_all(conn)
    .await
    .map_err(db)?;
    Ok(rows
        .into_iter()
        .map(|(alertname, starts_at)| Firing {
            alertname,
            starts_at,
        })
        .collect())
}

/// Replace the team's stored co-firing pairs by `pairs`.
///
/// Run it in a transaction so readers never see the team without pairs.
pub async fn replace_co_firing(
    conn: &mut PgConnection,
    team_id: Uuid,
    pairs: &[CoFiring],
    computed_at: OffsetDateTime,
) -> Result<()> {
    sqlx::query("DELETE FROM alert_co_firing WHERE team_id = $1")
        .bind(team_id)
        .execute(&mut *conn)
        .await
        .map_err(db)?;
    if !pairs.is_empty() {
        let leaders: Vec<String> = pairs.iter().map(|pair| pair.leader.clone()).collect();
        let followers: Vec<String> = pairs.iter().map(|pair| pair.follower.clone()).collect();
        let together: Vec<i64> = pairs.iter().map(|pair| pair.together).collect();
        let leader_episodes: Vec<i64> = pairs.iter().map(|pair| pair.leader_episodes).collect();
        let lifts: Vec<f64> = pairs.iter().map(|pair| pair.lift).collect();
        sqlx::query(
            "INSERT INTO alert_co_firing (team_id, leader, follower, together, leader_episodes, lift, computed_at) \
             SELECT $1, l, f, t, e, x, $7 FROM unnest($2::text[], $3::text[], $4::int8[], $5::int8[], $6::float8[]) AS u(l, f, t, e, x)",
        )
        .bind(team_id)
        .bind(leaders)
        .bind(followers)
        .bind(together)
        .bind(leader_episodes)
        .bind(lifts)
        .bind(computed_at)
        .execute(conn)
        .await
        .map_err(db)?;
    }
    Ok(())
}

/// The team's stored pairs that involve one of `alertnames`, strongest first, at most `limit`.
pub async fn co_firing_for(
    conn: &mut PgConnection,
    team_id: Uuid,
    alertnames: &[String],
    limit: i64,
) -> Result<Vec<CoFiring>> {
    let rows: Vec<(String, String, i64, i64, f64)> = sqlx::query_as(
        "SELECT leader, follower, together, leader_episodes, lift FROM alert_co_firing \
         WHERE team_id = $1 AND (leader = ANY($2) OR follower = ANY($2)) \
         ORDER BY lift DESC, leader, follower LIMIT $3",
    )
    .bind(team_id)
    .bind(alertnames.to_vec())
    .bind(limit)
    .fetch_all(conn)
    .await
    .map_err(db)?;
    Ok(rows
        .into_iter()
        .map(
            |(leader, follower, together, leader_episodes, lift)| CoFiring {
                leader,
                follower,
                together,
                leader_episodes,
                lift,
            },
        )
        .collect())
}
