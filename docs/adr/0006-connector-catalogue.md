# Connector catalogue

Status: accepted
Date: 2026-11-26

## Context

Operators want Opsgenie, ArgoCD and Azure as sources without writing or running an MCP server for each. Every connector must stay read-only in a way the agent cannot get around.

## Decision

- A catalogue entry is a declaration, not a plugin: a YAML file in `crates/connectors/catalogue/` holding a REST source (GET operations, auth scheme) plus the read-only account the operator must create. It is compiled in with `include_str!`. There is no code loading at runtime, so the read-only guarantee stays the REST source's own: a GET only, no method field, no redirects.
- Enabling an entry reuses `POST /api/mcp-servers`: the web form is pre-filled from `GET /api/catalogue` and the admin adds the URL and the secret. A separate enable route would only repeat the create route's validation, sealing and audit. Once enabled, an entry is an ordinary REST source: same platform ceiling, team layer, cache and audit.
- Azure goes through the ARM REST API with a Reader service principal (OAuth2 client credentials), not through the `az` CLI. The CLI would mean a binary in the image, a shell boundary, and commands where a write is one flag away. With REST, POST-only operations such as `listKeys` or Log Analytics queries are out of reach by construction.
- The REST source gained what these APIs need: path placeholders (one encoded segment each), fixed query pairs the model cannot set (`api-version`), and the `azure` auth scheme.

## Consequences

- A new connector is a YAML file and a test run, not new code, as long as its reads are GETs.
- An API that only offers reads through POST (Log Analytics, Opsgenie's newer search) cannot be in the catalogue.
- The read-only account is the operator's job and cannot be tested; `SECURITY.md` says so.
