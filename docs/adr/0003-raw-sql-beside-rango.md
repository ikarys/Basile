# Raw SQL beside rango-orm

Status: accepted
Date: 2026-11-10

## Context

rango-orm 0.2 cannot express the audit listing. It cannot express optional filters and keyset pagination. It cannot express usage totals with `GROUP BY actor, tool` and `SUM`.

## Decision

Raw SQL stays in `crates/store`. It guards against SQL injection. SQL text is built only from fixed fragments and `$n` placeholders. Values are bound as parameters.

## Consequences

- Every raw query has a test: `crates/store/tests/store.rs::audit_record_and_list`, `crates/server/tests/api.rs::audit_lists_and_filters_for_admin`, `crates/server/tests/connections.rs::llm_test_records_usage_and_audit`, `crates/store/tests/store.rs::ping_succeeds_on_live_pool`, `crates/store/tests/store.rs::purge_expired_removes_only_expired`, `crates/store/tests/store.rs::login_keeps_locale`.
- Any new raw query must bind values.
- When rango-orm gains the feature, move the query back to rango-orm.
