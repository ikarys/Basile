# Agent instructions

basile is a self-hosted SRE/Ops platform with a Rust workspace and a React web UI deployed on Kubernetes.
`crates/domain` defines roles, group-to-role mapping, and the single authorization policy.
`crates/store` provides Postgres persistence, sessions, audit, AI usage ledger, and a job queue.
`crates/connectors` provides outbound LLM and MCP clients.
`crates/agent` is the agent engine questions run on: one loop where the model calls the source tools until it answers.
`crates/precinct` holds the toolset, the job worker and the previous engine, which alert analysis and discovery still run on.
`crates/investigator`, `crates/discovery` and `crates/analyst` are component crates: a system prompt and a `Declaration` each.
`crates/superintendent` is the platform review component: a system prompt, the brief and the proposal parser, without a run.
A component crate depends only on `domain`, `forensics` and `precinct`; `just deps-check` enforces it.
`crates/server` is the Axum HTTP server.
`web/` is the React SPA.
The design lives in `docs/platform-design.md`.

## Rules of this repository

- All repository text is in English.
- Keep it simple: no trait with a single implementation, no layer without a real boundary.
- Domain logic has no IO; persistence is separate from transport; authorization goes only through `policy::can`.
- Secrets never appear in a ConfigMap, a file, a log line, or an API response.
- Infrastructure credentials are read-only.
- `rango-orm` and `llm-providers-connector` are the default choice; another crate for the same job needs a reason in the commit body or an ADR.
- The shared dev Postgres is used; no per-repo Postgres container.

## Vibecoding Convention (level 3)

This project follows the Vibecoding Convention at level 3; see `VIBECODING.md`.

Before calling a change done, these must pass:
- `just test`
- `just lint` and `cargo fmt --all --check`
- `just secrets`

Rules while editing:
- Every commit with AI-written content ends with the attribution trailer this
  project uses, naming the tool and model, for example `Assisted-by: <Tool>:<model>`.
- Deleting, skipping or weakening a test requires the reason in the commit message.
- A new dependency is checked against the registry (exists under that exact name,
  established, the one the code needs) and taken at the registry's current
  version, not the one you remember; the check is noted in the commit. Existing
  dependencies are not held back without a reason written in `VIBECODING.md`.
- No secret in any file, prompt or config.
- Every input is hostile: arguments, files, environment, network, model output.
  Follow the project's security checklist in `SECURITY.md`; a change that touches
  parsing, SQL or command building, authentication, crypto, credentials or file
  import names the vulnerability class it guards against and its test.
- Signal over noise. A comment states a reason, a constraint or a trap, never
  what the line does. A docstring tells the caller what the signature does
  not. The public API is documented. No TODO, placeholder, commented-out or
  dead code in a delivered change. Documentation proportionate to the
  project: a README says what it is, how to install, how to use, where to go
  next; nothing written to fill space.

Never without a human: merge, release, change the CI, delete data.
