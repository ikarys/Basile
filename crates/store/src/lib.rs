//! Postgres persistence for basile: users, teams, cases, sessions, audit, usage, jobs.

pub mod alerts;
pub mod audit;
pub mod cases;
pub mod jobs;
pub mod leads;
pub mod llm_setting;
pub mod local_accounts;
pub mod map;
pub mod mcp_oauth;
pub mod mcp_servers;
pub mod models;
pub mod proposals;
pub mod recipes;
pub mod relations;
pub mod secret_box;
pub mod sessions;
pub mod settings;
pub mod source_cache;
pub mod teams;
pub mod tool_policy;
pub mod usage;
pub mod users;

use rango::prelude::*;

pub use rango::{Error, PgPool, Result};
pub use sqlx::PgConnection;

/// Connect to Postgres.
pub async fn connect(url: &str) -> Result<PgPool> {
    connect_postgres(&DatabaseConfig::from_url(url)).await
}

/// Check that the database answers, for readiness probes.
pub async fn ping(pool: &PgPool) -> Result<()> {
    sqlx::query("SELECT 1")
        .execute(pool)
        .await
        .map(|_| ())
        .map_err(|e| Error::Connection(e.to_string()))
}

/// Take a connection from the pool.
pub async fn acquire(pool: &PgPool) -> Result<sqlx::pool::PoolConnection<sqlx::Postgres>> {
    pool.acquire()
        .await
        .map_err(|e| Error::Connection(e.to_string()))
}

/// Start a transaction; pair with [`commit`]. Dropping it uncommitted rolls back.
pub async fn begin(pool: &PgPool) -> Result<RangoTransaction<'static>> {
    pool.begin()
        .await
        .map_err(|e| Error::Connection(e.to_string()))
}

/// Commit a transaction started with [`begin`].
pub async fn commit(tx: RangoTransaction<'static>) -> Result<()> {
    tx.commit().await.map_err(|e| Error::Database {
        code: None,
        message: e.to_string(),
    })
}

/// Map a sqlx error, keeping a unique violation typed so callers can report a taken name
/// instead of a raw database error.
pub(crate) fn db(e: sqlx::Error) -> Error {
    if let Some(violation) = e.as_database_error().filter(|d| d.is_unique_violation()) {
        return Error::UniqueViolation {
            constraint: violation.constraint().map(str::to_owned),
        };
    }
    Error::Database {
        code: e
            .as_database_error()
            .and_then(|d| d.code().map(|c| c.into_owned())),
        message: e.to_string(),
    }
}
