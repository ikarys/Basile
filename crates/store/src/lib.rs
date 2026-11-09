//! Postgres persistence for alert-sleuth: users, sessions, audit, usage, jobs.

pub mod audit;
pub mod jobs;
pub mod models;
pub mod sessions;
pub mod usage;
pub mod users;

use rango::prelude::*;

pub use rango::{Error, PgPool, Result};

/// Connect to Postgres.
pub async fn connect(url: &str) -> Result<PgPool> {
    connect_postgres(&DatabaseConfig::from_url(url)).await
}
