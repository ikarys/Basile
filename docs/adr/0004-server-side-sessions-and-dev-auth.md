# Server-side sessions and dev-auth

Status: accepted
Date: 2026-11-10

## Context

The app needs login state and roles. A JWT cookie cannot be revoked instantly and is larger.

## Decision

Sessions are server-side in Postgres. The cookie holds a random token. Only its SHA-256 hash is stored by `crates/store/src/sessions.rs::hash_token`. Logout deletes the session row. Roles are computed from IdP groups at login and frozen into the session. The `dev-auth` cargo feature adds `/auth/dev-login` for a fixed dev admin without OIDC. `crates/server/src/lib.rs` uses `compile_error!` when `dev-auth` is enabled without `debug_assertions`.

## Consequences

- Session theft: the token is hashed at rest.
- Stale privileges: roles are frozen at login and bounded by `SESSION_TTL_HOURS` or logout.
- Authentication bypass: `dev-auth` fails to compile in a release build.
- Expired sessions are purged hourly.
- The `Dockerfile` does not enable `dev-auth`.
- `just dev` enables it.
- The server logs a warning at startup when it is on.
