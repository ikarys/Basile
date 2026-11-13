# MCP servers in the app (slice 1: database servers and API keys)

**Goal:** a platform admin adds, edits, tests and removes MCP servers from the UI; they are stored
in Postgres and usable by the next model turn without a restart.

**Spec:** `docs/superpowers/specs/2026-11-12-mcp-servers-in-app-design.md`, sections 3, 4 and 7
(admin part). OAuth (section 5) and per-user credentials (section 6) are slice 2.

## Rulings for this slice

- API key only, sent as `Authorization: Bearer <key>`. The custom header name of the spec waits
  until a server needs it.
- The encrypted key is a column of `mcp_server`; the `mcp_credential` table arrives with OAuth.
- Crypto lives in `store` (`secret_box.rs`): it is encryption at rest, the store is its only user.
- `SECRETS_KEY` is optional: without it, servers without a key work, and saving a key answers
  `400 secrets_key_missing`.
- One registry (`connectors::mcp::Registry`): file servers fixed at startup plus database servers
  swapped in on reload. Readers take an `Arc<Vec<McpServer>>` snapshot. Reload after each write
  on this pod, and every 30 s on every pod.

## Global constraints

- `id`: `[a-z0-9-]+`, at most 64 chars, unique across file and database servers.
- `url`: `http://` or `https://`. Only `ManagePlatform` (through `policy::can`) manages servers.
- No API response, log line or audit event carries a key. Responses say `api_key_configured`.
- Ciphertext format: `1u8 || nonce(12) || ciphertext+tag`, associated data = server id.
- New dependency `aes-gcm = "0.11.1"` (checked on crates.io 2026-11-13: RustCrypto/AEADs, 210M
  downloads).

## Tasks

1. **Store.** Model + migration `0013_mcp_server.sql` (`id` varchar 64 PK, `name`, `url`,
   `enabled` bool, `allowed_tools` jsonb null, `api_key` bytea null, `created_by` uuid,
   `created_at`, `updated_at`). Module `mcp_servers.rs`: `list`, `get`, `insert`, `update`,
   `delete` (also deletes `tool_policy` and `mcp_tool` rows of that source). Module
   `secret_box.rs`: `SecretBox::from_base64`, `seal`, `open`. Tests: round trip, tampered,
   wrong key, moved to another id; CRUD; delete cascade.
2. **Registry.** `McpServer::new(id, name, url, token, allowed_tools)`; `Registry { file, db }`
   with `snapshot()`, `set_db()`, `is_file()`. `Precinct.mcp` and `AppState.mcp` become
   `Arc<Registry>`; every reader goes through `snapshot()`. Server `mcp_reload::reload(state)`
   loads, decrypts and swaps; startup + 30 s loop.
3. **API.** `/api/mcp-servers`: `GET` (file and database, `source: "file" | "database"`),
   `POST`, `PUT /{id}` (`api_key` absent = keep, `""` = remove, text = replace), `DELETE /{id}`,
   `POST /api/mcp-servers/test` (unsaved form or saved id, returns tool names). Audit
   `mcp_server.created|updated|deleted`. Tests: policy, validation, id clash with a file server,
   no key in any response, the next toolset sees a new server and loses a deleted one.
4. **UI.** "MCP servers" admin page: list with source badge, add/edit form, password field for
   the key ("configured" / replace / remove), Test, delete with confirmation. French and English.
5. **Docs.** `SECURITY.md` claims with their tests, `config/mcp.example.yaml` and README
   pointer, spec status.
