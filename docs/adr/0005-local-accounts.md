# Local accounts

Status: accepted
Date: 2026-11-10

## Context

Some deployments have no OIDC provider, and every deployment needs a way in before the IdP groups are mapped. Passwords are a brute-force and enumeration target.

## Decision

- Passwords are hashed with argon2id from the RustCrypto `argon2` crate (0.6.0): maintained, pure Rust, no C build. The `create-admin` command reads the password with `rpassword` (7.5.4) so it never appears in arguments or shell history. Both names and current versions were checked on crates.io when they were added.
- There is no email: an admin gets a one-time set-password link when creating or resetting an account and hands it over. This avoids an SMTP dependency and its secrets. The link is a bearer secret, stored hashed, valid for 7 days and used once.
- The login throttle (5 failures per username, 20 per client address, per 15 minutes) is kept in Postgres, not in memory. An in-memory counter is per replica, so N replicas would allow N times the guesses and a restart would reset it. Postgres is already the shared state. The attempt is admitted in a transaction so parallel guesses cannot outrun the limit.
- Unknown users and accounts without a password cost one argon2 verification against a dummy hash and return the same error as a wrong password.

## Consequences

- Each failed login is a row write; rows older than the window are inert.
- The per-address limit depends on `CLIENT_IP_HEADER` being set correctly behind a proxy; see `SECURITY.md`.
- Tests are listed in `SECURITY.md`.
