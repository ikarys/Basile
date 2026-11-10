# Accounts, Teams and Tool Toggles Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Sub-project 1 of the brain spec. It adds:
- local accounts next to OIDC;
- teams with per-team roles;
- the scoped policy `can(user, action, scope)`;
- MCP tool toggles (platform ceiling ∩ team);
- the admin screens for all of these under a Platform navigation section.

**Architecture:**
- **domain** gains the pure parts:
  - team roles and the user's access;
  - the scoped policy;
  - tool categories and the effective toolset.
- **store** gains tables and functions for:
  - teams, group mappings and memberships;
  - local credentials;
  - login failures;
  - the MCP tool catalog and tool policies.
- **server** replaces the global `Role` with an `Access` frozen in the session at login, and adds:
  - local login;
  - the `create-admin` CLI;
  - the admin APIs.
- **web** adds:
  - the local sign-in form and the set-password page;
  - the Teams, Accounts and MCP tools pages;
  - a Platform navigation section.

**Tech Stack:**
- Rust: axum 0.8, rango-orm 0.2 raw SQL, rmcp 3.9, argon2 0.6 (new), rpassword 7.5 (new).
- Web: React 19, Tailwind 4, typed i18n.

**Spec:** `docs/superpowers/specs/2026-11-10-brain-design.md`, §12, §16 and §17. Rows used from §17:
- broken access control;
- credential stuffing and brute force.

## Global Constraints

- Authorization goes only through `policy::can`. It is a pure function, tested by an exhaustive role × action × scope table. Every denial is audited.
- Passwords:
  - hashed with argon2id (crate `argon2`, default params, PHC string);
  - minimum length 12 characters, counted as `chars()`;
  - maximum length 256 (a DoS guard on the hash);
  - no composition rules.
- The first admin is created by `alert-sleuth create-admin <username>`. The password is read from the TTY twice, never from an argument, an env var or a file.
- An unknown user and a wrong password take the same time and return the same error code, `invalid_credentials`.
- Login failures are throttled per account (5 in 15 min) and per source address (20 in 15 min). Both are audited. A throttled attempt returns 429 `too_many_attempts`, and the password is not checked.
- New accounts get a one-time set-password link:
  - the token is 32 random bytes, hex encoded, stored sha256-hashed;
  - it is single use and expires after 24 h.
- The platform-admin IdP groups come from env (`PLATFORM_ADMIN_GROUPS`, GitOps). They are never editable in the UI.
- Account sources are set in env: `AUTH_SOURCES` = `oidc`, `local` or `oidc,local` (default `oidc`).
- Memberships are frozen into the session at login.
- `dev-auth` stays debug-only.
- Tool category:
  - `readOnlyHint == Some(true)` → read;
  - `destructiveHint == Some(true)` → destructive;
  - anything else → write.
  - An admin can override a tool's category.
- `effective = ceiling ∩ team ∩ playbook`, reduced to read when `READ_ONLY_MODE=true`.
- A tool newly listed by a source is handled as follows:
  - annotated read: it follows its category's switch;
  - anything else: it stays off until an admin marks it reviewed, and it shows as "new".
- New dependencies `argon2` 0.6.0 and `rpassword` 7.5.4 were checked on crates.io on 2026-11-10 (both established, exact names). The commit that adds them says so.
- Commits end with:
  - `Assisted-by: Claude Code:claude-opus-5-5`;
  - `Assisted-by: local:qwen3.8-27b` when qwen wrote code;
  - `Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>`.
- Gates before each commit:
  - `just test`;
  - `just lint`;
  - `cargo fmt --all --check`;
  - `just secrets`;
  - `cd web && npm run typecheck`.

## Review Focus

1. **A user in team A calls team B's endpoints with B's id.** Expect 403 plus an audit row, never B's data. Owner: Task 5's test `team_admin_cannot_touch_other_team`.
2. **The source address behind an ingress.** The per-IP throttle must not key on the ingress IP, or one attacker locks everyone out. `CLIENT_IP_HEADER` (rightmost value) is used when set, and the peer address otherwise. Owner: Task 4's test `throttle_keys_on_client_ip_header`.
3. **An OIDC subject that starts with `local:`.** It must not log in as a local user: the login is refused. Owner: Task 3's test `oidc_subject_with_local_prefix_is_refused`.
4. **A 10 MB password, or a CJK password.** The oversized one is rejected before hashing. A 12-character CJK password is accepted. Owner: Task 1's test `password_length_counts_chars`.
5. **A tool removed from, then re-added to, an MCP server.** It keeps its reviewed state and its overrides, and does not come back as "new". Owner: Task 6's test `relisted_tool_keeps_review`.

Accepted exception, for the maintainer to confirm: the set-password link is shown once in the API response to the platform admin who created the account. It is a single-use, 24 h bootstrap credential, not an infrastructure secret, and the app has no mail delivery. SECURITY.md documents this exception.

---

### Task 1: Domain: access, scoped policy, tool categories, effective toolset

**Files:**
- Modify: `crates/domain/src/lib.rs`: remove `Role`, `RoleMapping` and `Principal.roles`; add the access types.
- Modify: `crates/domain/src/policy.rs`
- Create: `crates/domain/src/tools.rs`
- Create: `crates/domain/src/password.rs`: the length rule only (pure).

**Interfaces:**
- Produces:
  - `TeamRole { Viewer, Operator, TeamAdmin }`, ordered, with `as_str`/`parse` over `"viewer" | "operator" | "team_admin"`.
  - `Membership { team_id: Uuid, role: TeamRole }`, serde.
  - `Access { platform_admin: bool, memberships: Vec<Membership> }`, serde. Also `Access::is_empty(&self) -> bool`, which is true when the user is not an admin and has no membership.
  - `Principal { subject, name, email, access: Access }`.
  - `Scope { Platform, Team(Uuid) }`.
  - `Action { ViewPortal, RunTool, ViewTeam, ManageTeamTools, ViewAudit, ManagePlatform }`.
  - `policy::can(&Principal, Action, Scope) -> bool`.
  - `tools::ToolCategory { Read, Write, Destructive }`, with `as_str`/`parse`.
  - `tools::category(read_only: Option<bool>, destructive: Option<bool>) -> ToolCategory`.
  - `tools::Switches { read: bool, write: bool, destructive: bool }`, with `Switches::allows(ToolCategory) -> bool`.
  - `tools::Layer { switches: Switches, overrides: BTreeMap<String, bool> }`, with `Layer::allows(&self, name: &str, cat: ToolCategory) -> bool`. An override wins over the switch.
  - `tools::ToolInfo { name: String, category: ToolCategory, reviewed: bool }`.
  - `tools::effective(tool: &ToolInfo, ceiling: &Layer, team: Option<&Layer>, playbook: Option<&[ToolCategory]>, read_only_mode: bool) -> bool`. A `None` team means the source is not shared with the team, so the result is false.
  - `password::check_length(&str) -> Result<(), PasswordError>`, where `PasswordError { TooShort, TooLong }` (12..=256 chars).
- `uuid` and `serde` become domain dependencies. Both are already in the workspace lock; this is not a new crate.

- [ ] **Step 1: Write failing tests**
  - `policy_table`: one exhaustive loop over:
    - {no access, viewer, operator, team_admin of team A, platform_admin};
    - × every `Action`;
    - × {Platform, Team(A), Team(B)}.
    - Expected results:
      - platform_admin is always true;
      - ViewPortal on Platform is true for any membership;
      - ViewTeam on Team(A) needs viewer or above;
      - RunTool needs operator or above;
      - ManageTeamTools needs team_admin;
      - ViewAudit and ManagePlatform are false for everyone who is not platform_admin;
      - every Team(B) row is false for team A members;
      - no access is false everywhere.
  - `category_from_hints`:
    - (Some(true), _) → Read;
    - (None, Some(true)) → Destructive;
    - (Some(false), Some(true)) → Destructive;
    - (None, None) → Write;
    - (Some(false), Some(false)) → Write.
  - `effective_cases`, each case one assert:
    - a ceiling read-off wins over a team read-on;
    - a team override can turn off a tool the ceiling allows, but cannot turn on a tool the ceiling denies;
    - a playbook needing only Read excludes Write tools;
    - `read_only_mode` excludes Write and Destructive;
    - an unreviewed Write tool with no ceiling override is false even when write is on;
    - an unreviewed Write tool with a ceiling override of `true` is true (the admin decided);
    - an unreviewed Read tool follows the read switch;
    - a `None` team is false.
  - `password_length_counts_chars`:
    - `"日本語のパスワードです12"` (12 chars) is Ok;
    - 11 ASCII chars is TooShort;
    - 257 chars is TooLong.
- [ ] **Step 2:** `cargo test -p alert-sleuth-domain`. Expected: compile failure on the missing items.
- [ ] **Step 3: Implement.** Put the reviewed rule in `effective`: `tool.reviewed || tool.category == Read || ceiling.overrides.contains_key(&tool.name)`.
- [ ] **Step 4:** `cargo test -p alert-sleuth-domain`. Expected: PASS. The server does not compile yet; Task 3 fixes it. Commit with only the domain tests green, and state that in the message.
- [ ] **Step 5: Commit.** Message: `Add team access, scoped policy and effective toolset to the domain`.

### Task 2: Store: teams, local credentials, login failures, tool catalog

**Files:**
- Create: `crates/store/migrations/0004_teams_accounts_tools.sql`, hand-written. Update `snapshot.json` through `just makemigrations`, then check that the generated file is empty or merged into it.
- Modify: `crates/store/src/models.rs`: `Session.roles` → `Session.access: FieldJson`. The migration drops `roles`, adds `access jsonb NOT NULL` and deletes existing session rows, so users log in again. Commit message: "sessions are ephemeral; all users re-login once".
- Create: `crates/store/src/teams.rs`, `crates/store/src/local_accounts.rs`, `crates/store/src/tool_policy.rs`
- Test: inline `#[cfg(test)]`, or `crates/store/tests/`, following the existing store test pattern against `TEST_DATABASE_URL`.

**Tables:**
- `team (id uuid pk, name varchar(80) unique not null, created_at)`.
- `team_group (team_id fk cascade, idp_group varchar(255), role varchar(16), pk(team_id, idp_group))`.
- `team_member (team_id fk cascade, user_id fk cascade, role varchar(16), pk(team_id, user_id))`.
- `local_credential`:
  - `user_id pk fk cascade`;
  - `username varchar(64) unique not null`;
  - `password_hash text null`;
  - `set_token_hash char(64) null unique`;
  - `set_token_expires_at timestamptz null`.
- `login_failure (key varchar(300), failed_at timestamptz, index(key, failed_at))`.
- `mcp_tool`:
  - `source_id varchar(64)`, `name varchar(255)`, pk(source_id, name);
  - `hint_category varchar(16)`;
  - `category_override varchar(16) null`;
  - `reviewed bool not null default false`;
  - `listed bool not null default true`;
  - `first_seen timestamptz`.
- `tool_policy`:
  - `id uuid pk`;
  - `team_id uuid null fk cascade`, where null means the platform ceiling;
  - `source_id varchar(64)`;
  - `read bool`, `write bool`, `destructive bool`;
  - `overrides jsonb not null default '{}'`;
  - unique index on `(coalesce(team_id, '00000000-0000-0000-0000-000000000000'), source_id)`.

**Interfaces:**
- Produces in `teams`:
  - `create(conn, name) -> Team`;
  - `list(conn) -> Vec<Team>`;
  - `delete(conn, id)`;
  - `set_groups(conn, team_id, &[(String, TeamRole)])`, which replaces the list in one transaction;
  - `groups(conn, team_id)`;
  - `set_members(conn, team_id, &[(Uuid, TeamRole)])`;
  - `members(conn, team_id)`;
  - `access_for(conn, user_id, groups: &[String], platform_admin: bool) -> Access`, which unions group mappings and direct memberships and keeps the highest role per team.
- Produces in `local_accounts`:
  - `create(conn, username, name, email, platform_admin: bool) -> (AppUser, String /*set token*/)`. It creates `app_user` with subject `local:<username>`.
  - `reset_link(conn, user_id) -> String`.
  - `credential(conn, username) -> Option<(Uuid, Option<String> /*hash*/, bool /*platform_admin*/)>`.
  - `consume_set_token(conn, token, new_hash) -> Option<Uuid>`. A single UPDATE … WHERE the hash matches and the token has not expired; it nulls the token and returns the user id.
  - `record_failure(conn, key)`.
  - `recent_failures(conn, key, since) -> i64`.
  - `clear_failures(conn, key)`.
  - `list(conn) -> Vec<LocalUser>`.
- Produces in `tool_policy`:
  - `sync_catalog(conn, source_id, &[(String, ToolCategory)]) -> Vec<ToolRow>`. Upsert; tools missing from the list get `listed=false`; review state and override are kept.
  - `catalog(conn, source_id) -> Vec<ToolRow>`.
  - `set_tool(conn, source_id, name, category_override: Option<ToolCategory>, reviewed: bool)`.
  - `layer(conn, team_id: Option<Uuid>, source_id) -> Option<Layer>`.
  - `set_layer(conn, team_id: Option<Uuid>, source_id, &Layer)`.
  - `delete_layer(conn, team_id, source_id)`, which unshares the source with the team.
  - `teams_for_source(conn, source_id) -> Vec<Uuid>`.
- Consumes: `TeamRole`, `Access`, `Layer`, `ToolCategory` from Task 1.

- [ ] **Step 1: Write failing tests:**
  - `access_for_unions_groups_and_members`: group → A viewer, direct A operator, group → B viewer gives A operator and B viewer.
  - `set_token_is_single_use_and_expires`:
    - the second consume returns None;
    - a token with `expires_at` in the past returns None.
  - `set_token_stored_hashed`: the stored hash is not equal to the token.
  - `recent_failures_counts_window`.
  - `relisted_tool_keeps_review`: sync [x], mark it reviewed with an override, sync [], then sync [x]. The row has `reviewed=true`, `listed=true` and the override kept.
  - `ceiling_and_team_layers_are_distinct`.
- [ ] **Step 2:** `just test`. Expected: the store tests fail.
- [ ] **Step 3: Implement** with `raw`/`raw_execute` and `SqlValue`, following `users.rs`. Hash set tokens with the existing `sessions::hash_token` and generate them with `random_hex`.
- [ ] **Step 4:** `TEST_DATABASE_URL=… cargo test -p alert-sleuth-store`. Expected: PASS.
- [ ] **Step 5: Commit.** Message: `Store teams, local credentials, login failures and tool policies`.

### Task 3: Server: Access in the session, OIDC login through team mappings

**Files:**
- Modify: `crates/server/src/config.rs`:
  - drop `role_mapping`, `ROLE_*_GROUPS` and `DEFAULT_ROLE`;
  - add `platform_admin_groups: Vec<String>` (`PLATFORM_ADMIN_GROUPS`), `auth_sources` (`AUTH_SOURCES`), `client_ip_header: Option<String>` (`CLIENT_IP_HEADER`) and `read_only_mode: bool` (`READ_ONLY_MODE`).
- Modify: `crates/server/src/auth.rs`:
  - `CurrentUser.principal.access` comes from the session JSON;
  - `require(state, action, scope)`;
  - the callback computes `Access` with `teams::access_for`;
  - an empty access gives 403 plus an audit row, as today;
  - a subject starting with `local:` is refused (audited, 403);
  - dev-login gets `platform_admin: true`.
- Modify: `crates/server/src/lib.rs`: `MeResponse.roles` → `MeResponse { platform_admin, memberships: [{team_id, team_name, role}] }`.
- Modify: `crates/server/src/tools.rs`:
  - `required_role` takes `viewer | operator | team_admin`;
  - a card shows when the user holds that role in any team, or is platform_admin.
  - Per-team cards are left out on purpose; they come with sub-project 2, where cases carry a team.
  - Update `config/tools.example.yaml`, which uses `admin` today, so it maps to `team_admin`.
- Modify: `crates/server/src/connections.rs`, `crates/server/src/audit_api.rs`: `Scope::Platform`.
- Modify: `deploy/helm/alert-sleuth/templates/_helpers.tpl`, `values.yaml`, `docs/platform-design.md` (the env var names).
- Test: `crates/server/tests/common`, which grows a helper `login_with(access: Access)`. Update the existing tests.

**Interfaces:**
- Consumes: Tasks 1–2.
- Produces:
  - `CurrentUser::require(&self, state, Action, Scope) -> Result<(), ApiError>`;
  - `Config.auth_sources: AuthSources { oidc: bool, local: bool }`;
  - `Config.read_only_mode`;
  - test helper `common::login_with(app, Access) -> TestSession`.

- [ ] **Step 1: Write failing tests:**
  - `oidc_login_maps_groups_to_teams`, using the existing OIDC stub with groups `["sre"]` and the mapping sre → A operator. `/api/me` shows A operator.
  - `oidc_platform_admin_group`: `PLATFORM_ADMIN_GROUPS=ops-admins` gives `platform_admin: true`.
  - `oidc_subject_with_local_prefix_is_refused`: 403, plus an audit row with outcome Denied.
  - `auth_sources_parsing`, a unit test in `config.rs`:
    - `"local"` → local only;
    - `"oidc,local"` → both;
    - `"ldap"` → error.
  - Existing tests are adapted. Role-based ones become access-based; no assertion is weakened.
- [ ] **Step 2:** `just test`. Expected: the new tests fail.
- [ ] **Step 3: Implement.** In `main.rs`, the "OIDC_ISSUER_URL is required" bail applies only when `auth_sources.oidc` is set.
- [ ] **Step 4:** `just test && just lint`. Expected: PASS.
- [ ] **Step 5: Commit.** Message: `Freeze team access in the session and map IdP groups to teams`. The body lists the renamed env vars as a breaking config change.

### Task 4: Server: local accounts (CLI, login, throttling, set-password)

**Files:**
- Modify: `crates/server/Cargo.toml`: add `argon2 = "0.6.0"` and `rpassword = "7.5.4"`.
- Create: `crates/server/src/local_auth.rs`, which holds:
  - the routes;
  - the hashing helpers (`hash_password`, `verify_password` with the dummy hash);
  - the throttle.
- Modify: `crates/server/src/main.rs`: when `args[1] == "create-admin"`, run `create_admin(username)` and exit. Serve with `into_make_service_with_connect_info::<SocketAddr>()`.
- Modify: `crates/server/src/lib.rs`:
  - mount `/auth/local/login` and `/auth/local/set-password`;
  - add a public `GET /auth/sources` returning `{oidc, local}`.
- Modify: `crates/store/src/audit.rs`: add `AuditAction::LocalAccountCreate` (`"account.create"`) and `PasswordSet` (`"account.password_set"`).
- Test: `crates/server/tests/local_auth.rs`

**Behaviour:**
- `POST /auth/local/login {username, password}` works as follows:
  - It needs no session and no CSRF; SameSite=Lax plus a JSON body is enough. The handler checks the request's `Content-Type: application/json`.
  - The client IP is the rightmost value of `CLIENT_IP_HEADER` when that is configured, and the peer address otherwise.
  - The throttle keys are `user:<lowercased username>` and `ip:<addr>`. When either is over its limit, the response is 429 `too_many_attempts` with an audit `AuthLogin` Denied, and the password is not verified.
  - When the user is unknown or has no password, the handler verifies against a `LazyLock` dummy hash, then returns 401 `invalid_credentials`.
  - On success it clears the user key, then calls `teams::access_for(user_id, &[], is_admin)` and `start_session` (shared with OIDC). An empty access gives 403, the same as OIDC.
  - Platform admin for a local user is stored as `local_credential.platform_admin bool`, a Task 2 column added here through the same migration if not yet merged; otherwise in a new migration 0005.
- `POST /auth/local/set-password {token, password}` works as follows:
  - it applies `password::check_length`;
  - on a valid token it consumes the token and returns 204;
  - otherwise it returns 400 `invalid_token`;
  - it is audited.
- `create-admin <username>`:
  - it reads the password twice with `rpassword::prompt_password`, checks the length, and checks that the two entries match;
  - it creates the account with `platform_admin=true` and prints only "created";
  - an existing username is an error.

- [ ] **Step 1: Write failing tests:**
  - `local_login_happy_path`: the account is created through store plus `hash_password`; the login sets the cookie, and `/api/me` works.
  - `unknown_user_and_wrong_password_same_error`: both give 401 with the same JSON body.
  - `stored_hash_is_argon2id`: the hash starts with `$argon2id$`.
  - `throttle_after_five_failures`: the 6th attempt with the correct password gets 429, and the audit has a Denied row.
  - `throttle_keys_on_client_ip_header`:
    - with `CLIENT_IP_HEADER=x-forwarded-for`, 20 failures from `1.1.1.1` on varied usernames do not throttle a login from `2.2.2.2`;
    - the 21st attempt from `1.1.1.1` does get 429.
  - `set_password_rejects_short_and_reused_token`.
  - `auth_sources_endpoint_is_public`.
- [ ] **Step 2:** `just test`. Expected: the new tests fail.
- [ ] **Step 3: Implement.** Run the argon2 work in `tokio::task::spawn_blocking`.
- [ ] **Step 4:** `just test && just lint`. Expected: PASS.
- [ ] **Step 5: Commit.** Message: `Add local accounts with argon2id, throttled login and one-time set-password links`.
  - The body names the classes guarded: credential stuffing, brute force and user enumeration.
  - The body includes the crates.io check for `argon2` and `rpassword`.

### Task 5: Server: teams and accounts admin API

**Files:**
- Create: `crates/server/src/admin.rs`
- Modify: `crates/store/src/audit.rs`: add `TeamCreate`, `TeamDelete`, `TeamGroupsSet`, `TeamMembersSet` and `AccountResetLink`.
- Test: `crates/server/tests/admin.rs`

**Routes:** CSRF on every non-GET route; every change is audited.

| Route | Scope |
|---|---|
| `GET /api/teams` | Platform admin sees all; others see their own teams |
| `POST /api/teams {name}` | ManagePlatform |
| `DELETE /api/teams/{id}` | ManagePlatform |
| `GET`/`PUT /api/teams/{id}/groups [{group, role}]` | ManagePlatform |
| `GET`/`PUT /api/teams/{id}/members [{user_id, role}]` | ManagePlatform |
| `GET /api/accounts` | ManagePlatform |
| `POST /api/accounts {username, name, email}` → `{id, set_password_url}` | ManagePlatform |
| `POST /api/accounts/{id}/reset-link` → `{set_password_url}` | ManagePlatform |

- The set-password URL is `{public_url}/set-password#token=<hex>`. The fragment keeps the token out of server and proxy logs.
- Input bounds, rejected with 400 `invalid_input`:
  - team name 1–80 chars after trim;
  - username `^[a-z0-9._-]{2,64}$`;
  - role parsed with `TeamRole::parse`.

- [ ] **Step 1: Write failing tests:**
  - `teams_crud_as_platform_admin`.
  - `operator_cannot_create_team`: 403 plus an audit row.
  - `team_admin_cannot_touch_other_team`: the team admin of A gets 403 on `GET /api/teams/{B}/members`; the audit has a Denied row.
  - `create_account_returns_link_once`:
    - the link contains `#token=`;
    - `GET /api/accounts` does not contain the token;
    - the token works on set-password.
  - `invalid_username_rejected`.
  - `every_api_route_requires_session`: extend the existing 401 loop with the new routes.
- [ ] **Step 2–4:** red, implement, then `just test && just lint` green.
- [ ] **Step 5: Commit.** Message: `Add the teams and accounts admin API`.

### Task 6: Server: MCP tool catalog and toggles API

**Files:**
- Modify: `crates/connectors/src/mcp.rs`: `McpTool` gains `read_only_hint: Option<bool>` and `destructive_hint: Option<bool>`, taken from rmcp `Tool.annotations`.
- Create: `crates/server/src/tool_toggles.rs`
- Modify: `crates/store/src/audit.rs`: add `ToolPolicySet` and `ToolReviewed`.
- Test: `crates/server/tests/tool_toggles.rs`. The test MCP server is the existing test stub if there is one; otherwise a store-level sync plus the API.

**Routes:**

| Route | Behaviour | Scope |
|---|---|---|
| `GET /api/mcp/{source}/tools?team=<id>` | Calls `list_tools`, then `sync_catalog`, then returns `[{name, description, category, hint_category, reviewed, listed, new: !reviewed && category != Read, ceiling_on, team_on?, effective?}]` | ManagePlatform without `team`; ManageTeamTools on Team(id) with it |
| `PUT /api/mcp/{source}/policy {team_id?, switches, overrides}` | Without `team_id`: sets the ceiling. With `team_id`: the team layer, where an override or switch that the ceiling denies is rejected with 400 `exceeds_ceiling`. `null` body fields mean "unshare" (delete the layer) | ManagePlatform without `team_id`; ManageTeamTools on Team(team_id) with it |
| `PUT /api/mcp/{source}/tools/{name} {category_override?, reviewed}` | Sets the tool's category override and review state | ManagePlatform |
| `GET /api/mcp/sources` | Returns `[{id, name, enabled}]` | ManagePlatform, or any team admin |

- An unknown `{source}` returns 404 `not_found`.
- Tool names come from a hostile server: names over 255 bytes are dropped at sync, with a warning log that includes the source id only.
- A pure helper `effective_set(catalog, ceiling, team, playbook, read_only) -> Vec<String>` lives in `tool_toggles.rs`, built on `domain::tools::effective`. Sub-project 2 consumes it.

- [ ] **Step 1: Write failing tests:**
  - `category_override_wins`.
  - `new_write_tool_is_off_and_flagged`.
  - `team_layer_cannot_exceed_ceiling`: 400 `exceeds_ceiling`.
  - `read_only_mode_hides_write_tools`.
  - `team_admin_cannot_edit_other_team_policy`: 403 plus an audit row.
  - `unshared_source_gives_team_no_tools`.
- [ ] **Step 2–4:** red, implement, then `just test && just lint` green.
- [ ] **Step 5: Commit.** Message: `Add the MCP tool catalog and platform/team tool toggles`.

### Task 7: Web: sign-in, set-password, Platform navigation, admin pages

**Files:**
- Modify: `web/src/SignIn.tsx`: read `GET /auth/sources`; show the SSO button and/or a username/password form. On 401 or 429, show the localized error codes.
- Create: `web/src/SetPassword.tsx`:
  - it reads the token from `location.hash`, then clears it with `history.replaceState`;
  - it has two fields and a client-side length check that mirrors 12..=256.
- Create: `web/src/Teams.tsx`:
  - the team list and a create form;
  - per team: the group mapping rows (group, role select) and the members (local accounts, role select).
  - An Accounts panel lets you create an account and shows the link once, with a copy button and the note "shown once".
- Create: `web/src/McpTools.tsx`:
  - a source select and a team select ("Platform ceiling" or a team);
  - three category switches;
  - the tool table: name, category with an override select, a "new" badge, an on/off override toggle and a Reviewed button.
- Modify: `web/src/App.tsx`:
  - the navigation gets an "Everyone" group (Tools) and a "Platform" group (Audit log, Connections, MCP tools, Teams);
  - the Platform group is shown when `me.platform_admin`. MCP tools is also shown to team admins;
  - routes `/teams`, `/mcp-tools` and `/set-password`; the last one renders without a session.
- Modify: `web/src/api.ts`: types for `Me` (platform_admin, memberships), teams, accounts and tools.
- Modify: `web/src/i18n/en.ts`, `fr.ts`: every new string, in both languages; typecheck enforces completeness.

- [ ] **Step 1:** `cd web && npm run typecheck && npm run build`. Expected: PASS after the changes. There is no browser e2e in this sub-project: the T4 exception stays until the Ask screen (sub-project 2), as §19 says.
- [ ] **Step 2: Manual check with Playwright MCP against the user's running `just dev`.** Do not start a second one. Check:
  - local login;
  - create a team;
  - create an account and open its link;
  - set a password;
  - log in as that account;
  - toggle a Grafana tool.
  - Take a screenshot of each page at 1280 px wide and at 390 px wide.
- [ ] **Step 3: Commit.** Message: `Add local sign-in, set-password, Teams and MCP tools pages under a Platform section`.

### Task 8: Docs and security claims

**Files:**
- Modify: `SECURITY.md`. Each row names its test:
  - a broken access control row: scoped policy table, cross-team 403, 401 loop;
  - a credential stuffing / brute force / user enumeration row: throttle, argon2id and same-error tests;
  - the set-password link exception;
  - the `CLIENT_IP_HEADER` trust note: set it only behind a proxy that overwrites the header.
- Create: `docs/adr/0004-local-accounts.md`. It explains:
  - why argon2 (RustCrypto) and rpassword;
  - the link instead of email;
  - the throttle in Postgres instead of in memory, which holds across replicas.
- Modify: `README.md` configuration table: `AUTH_SOURCES`, `PLATFORM_ADMIN_GROUPS`, `CLIENT_IP_HEADER`, `READ_ONLY_MODE`; `create-admin` usage, e.g. `kubectl exec -it … -- alert-sleuth create-admin alice`.
- Modify: `ARCHITECTURE.md`: the domain owns access and toolset rules.

- [ ] **Step 1:** check every SECURITY.md test name: `grep -rn "<name>" crates` finds each one.
- [ ] **Step 2:** run all gates. Expected: all green.
- [ ] **Step 3: Commit.** Message: `Document local accounts, team policy and tool toggles`.
