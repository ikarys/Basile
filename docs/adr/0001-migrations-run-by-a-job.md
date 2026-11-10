# Migrations run by a job

Status: accepted
Date: 2026-11-10

## Context

rango-orm has no library API to apply migrations; only its CLI does. Running migrations from every replica at startup races.

## Decision

Ship the `rango` CLI and `crates/store/migrations` in the image. A Helm pre-install/pre-upgrade Job runs `rango migrate` (Argo CD maps Helm hooks to PreSync). The server never migrates, and `/readyz` fails until the database is reachable.

## Consequences

- One migration run per release.
- The image is a few MB bigger.
- A failed migration blocks the release before new pods start.
- Local dev runs `just migrate`.
