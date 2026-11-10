```
date: 2026-11-10
commit: db50765 + uncommitted working tree (step 6)
kind: architecture
tool: Claude Code
model: claude-sonnet-5-5
read_by: ikarys (pending)
scope: whole repository (tests/ ignored for duplication)
verdict: usable with listed gaps
```

# Architecture review 2026-11-10

The layering is real and small. `domain` has no dependencies and no IO, `store` is pure
persistence, and `policy::can` is the only decision point. Login, logout and session audit rows
are written in the same transaction as the action, and a database trigger enforces append-only.
The gaps are mostly documents and unused scaffolding: `ARCHITECTURE.md` is not validated, some
design claims had no code behind them, `store` ships a job queue and a session purge that nothing
calls, and denied authorizations are not audited. Nothing here blocks use.

## Findings

1. **MAJOR: ARCHITECTURE.md is not validated.** The line "Validated by ikarys on <date>"
   (`ARCHITECTURE.md`) still holds a placeholder. Fix: the maintainer reads the file against the
   code and fills the line with the date and commit.
2. **MINOR, DOC-WRONG: the crate table and the store boundary.** The "Depends on" column was
   ambiguous. `server` also uses sqlx directly: `/readyz` runs `SELECT 1` itself
   (`crates/server/src/lib.rs`), and `error.rs` converts `sqlx::Error`. Fix: add
   `store::ping`, re-export the error type, and drop sqlx from server.
3. **MAJOR, DOC-WRONG: the design doc claimed what the code does not do.** It claimed
   Prometheus `/metrics`, "a single Axum extractor, no scattered checks" (in fact each handler
   calls `require`), and a database role without UPDATE/DELETE (in fact a trigger does this).
4. **MINOR: unused store code.** Nothing calls `crates/store/src/jobs.rs`, and nothing calls
   `sessions::purge_expired`, so expired sessions accumulate.
5. **NIT: duplicate actions.** `ViewAudit` and `ManagePlatform` both map to Admin
   (`crates/domain/src/policy.rs`). No change needed; add no `Action` variant before a handler
   needs it.
6. **MAJOR: denied authorizations are not audited.** `CurrentUser::require`
   (`crates/server/src/auth.rs`) returns 403 without an audit event or a log line.
7. **MINOR, DOC-WRONG: `llm.test` writes usage and audit in two transactions.** See
   `crates/server/src/ai.rs` and `crates/server/src/connections.rs`. "Same transaction" holds
   only for auth.
8. **MINOR: `lib.rs` mixes concerns.** It holds the audit endpoint and its DTOs. The limit clamp
   is duplicated in handler and store, and the cursor uses `limit as usize`.
9. **MINOR: audit actions are untyped strings.** They are spread over handlers, so a typo
   silently splits the history.
10. **MINOR: undocumented role freeze.** Roles are frozen into the session at login: removing
    someone from an IdP group takes effect only when their session expires. This is not
    documented.
11. **MINOR: missing ADRs.** There is no ADR for raw SQL beside rango-orm in the audit listing,
    nor for server-side sessions and the `dev-auth` feature.
12. **MINOR: observability gaps.** There are no metrics and no request tracing layer. The LLM
    timeout is hard-coded at 120 s (`crates/server/src/ai.rs`).

## Decisions

| # | Decision | Commit or reason |
|---|---|---|
| 1 | The maintainer validates ARCHITECTURE.md | pending maintainer |
| 2 | sqlx dropped from server; `store::ping` | 5eae073 |
| 3 | Design doc reworded: no `/metrics` claim, "each handler calls `require`" | step 6 commit |
| 4 | Hourly session purge; job queue kept for the P1 agent runs | ee330e1 (purge), job queue by design |
| 5 | No change | by design |
| 6 | Denials audited | d93b532 |
| 7 | One transaction | 5913854 |
| 8 | Audit endpoint moved out of lib.rs; one limit clamp | d393115 |
| 9 | Typed audit actions | d393115 |
| 10 | Role freeze documented (ADR 0004, ARCHITECTURE.md) | commit "Document role freeze, raw SQL and sessions ADRs" |
| 11 | ADRs 0003 and 0004 | commit "Document role freeze, raw SQL and sessions ADRs" |
| 12 | Request tracing (path only), LLM_TIMEOUT_SECS; metrics deferred to P1 | ee330e1, 5913854 |
