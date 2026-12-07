# Status

Where the work stands, to pick it up on another machine. Updated 2026-12-07.

## Done recently (on `main`)

- Team creation in one form: people, local accounts and sources, all-or-nothing (`c1a29f6`).
- Model connection set from the UI (`/admin/model`):
  - stored in `llm_setting` (migration `0026`), API key sealed with `SECRETS_KEY`, never returned;
  - `GET`/`PUT /api/model`, platform admin only, audited as `model.set`;
  - the client is swapped live and every pod reloads it every 30 s;
  - a platform admin landing on `/` with no model is sent to the page, and other pages show a notice;
  - `LLM_BASE_URL` in the environment still wins (the page is then read-only).
  - Tests: `crates/server/tests/model.rs`. Checked by hand in headless Chromium (redirect, save, failed test message).

- Docker Compose run: `compose.yaml` at the root, `just compose-up` (Postgres, migrations, server built from the checkout, local sign-in). Checked end to end: build, `create-admin`, sign-in, redirect to the model page.
- Map review put forward:
  - the Map nav item shows the count of proposed entries (aliases, relations, notes) of configured sources;
  - a "To review" block at the top of the map page lists them per source; "Review" filters the aliases on that source and status;
  - with one source and "proposed" selected, "Confirm the N shown" confirms exactly the ids on screen that are still proposed (`POST /api/map/aliases/confirm`, 1 to 500 ids, audited once). No blind "confirm all": proposed aliases are already used by agents, so the admin rejects what is wrong first.
  - Tests: `crates/server/tests/map.rs` (`pending_*`, `bulk_confirm_*`). Checked by hand in headless Chromium (count, block, filter, bulk bar), without confirming dev data.

- OAuth for MCP sources ([spec](superpowers/specs/2026-12-07-mcp-oauth-design.md)), not committed yet:
  - a source authenticates with headers or OAuth (migration `0027`); a catalogue entry may say `oauth: true`; a failed Test that meets OAuth metadata offers the switch;
  - **Connect for everyone** on the source card (platform admin) and **Connect my account** in the chat Connectors panel; tokens sealed per (source, owner), refreshed under an advisory lock, `needs_reconnect` on a rejected refresh;
  - a run asked for by a person (`run.requested_by`) uses their token, else the shared one; alert, handover and scheduled runs use the shared one only.
  - Still to do: the real check against the agentgateway Grafana route.

## Next, in order

1. **Enquête reliability**: the paused steps. Judge every change on correct conclusions against a known ground truth first, cost second, measured on real runs.

## Loose ends

- `POST /api/connections/llm-test` answers a generic 500 when the model is unreachable. The page shows it as "saved, but the model did not answer: server problem". A precise reason (connection refused, 401, timeout) would help.
- The "no model" notice is not shown on the chat pages (fixed-height layout); the chat error text points to Configuration > Model instead.
- The team page's add-member form still defaults to the Reader role; the new team form defaults to Operator.
- `SECURITY.md`: six test references are stale and need refreshing.
- The MCP-only connectors spec, section 1, rests on a wrong premise and needs a fix.
- `git stash@{0}` holds an unproven "search cap" prototype for the chat; keep it or drop it.
- Dev database leftovers from manual checks: teams "Demo SRE" and "Demo vide", local account `alice.demo`, one `llm_setting` row (ignored while `.env` sets `LLM_BASE_URL`).
- The local model on :8000 stopped answering; restart it through Hominfer.
