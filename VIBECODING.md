---
version: "0.1.1"
level: copilot
processes:
  design: pair
  implementation: copilot
  testing: copilot
  documentation: copilot
  review: hint
  deployment: none
convention:
  version: "0.1"
  level: 3
  adopted_at: db50765b
  status: active
  tools:
    - "Claude Code:claude-opus-5-5"
    - "Claude Code:claude-sonnet-5-5"
    - "local:qwen3.8-27b"
  attribution_trailers: [Assisted-by, Co-Authored-By]
  maintainers: [ikarys]
  review: "single maintainer reads every diff before it reaches main; changes reach main by pull request and CI must pass"
  security_response: "the maintainer acknowledges it within 7 days"
  licence: MIT OR Apache-2.0
  freshness: { max_outdated: 8 }
  coverage: { threshold: 80, kind: line, tool: cargo-llvm-cov }
  maintainability: { tool: "jscpd (duplication), clippy (complexity)", duplication_max: 3, complexity_max: 25, function_max: 120, file_max: 700, markers_max: 0 }
  evidence:
    coverage: audit/evidence/coverage.txt
    audit: audit/evidence/audit.json
    maintainability: audit/evidence/jscpd-report.json
  audit_dir: audit
  audit_cadence: minor
  blind_test: required
  check_interval: 6m
  agent_permissions: "Claude Code runs in the maintainer's WSL session under its permission prompts (no auto-approved writes outside the repository); the local model only returns text, which Claude Code reviews before writing it; CI runs with contents: read except the convention job, which may commit audit/status.json and audit/evidence"
  commands:
    test: "just test"
    coverage: "cargo llvm-cov --workspace --summary-only"
    lint: "just lint"
    format: "cargo fmt --all --check"
    audit: "cargo audit --json"
    static_analysis: "just lint"
    secrets: "gitleaks git --no-banner --redact ."
    maintainability: "npx -y jscpd@4 crates web/src --ignore \"**/migrations/**\" --silent --reporters json --output audit/evidence"
---

# Vibecoding declaration

This project follows the [Vibecoding Convention](https://github.com/ikarys/vibecoding-convention)
version 0.1 at level 3. The security claims and their tests are in [SECURITY.md](SECURITY.md),
the architecture in [ARCHITECTURE.md](ARCHITECTURE.md), the audit reports in [audit/](audit/README.md).

## AI assistance

Most of alert-sleuth's code and text is AI-written. The maintainer frames each change, reads it
and decides. Claude Code (Opus) frames, reviews and fixes; a local model (qwen3.8-27b) writes
bulk code from Claude Code's briefs; Claude Code (Sonnet) writes code the local model could not.
AI-written commits carry an `Assisted-by: <tool>:<model>` trailer.

## Review

Single maintainer. Every diff is read before it reaches `main`, by pull request; `just lint` and
`just test` must pass first, locally and in CI.

## Provenance and licence

alert-sleuth is licensed under MIT or Apache-2.0, at your option. Parts of it are written by AI assistants and may
not be protected by copyright in some jurisdictions; the maintainer accepts this. To the
maintainer's knowledge, no verbatim reproduction of licence-incompatible code was included.
Safeguards used: the maintainer reads every diff; `cargo deny check licenses` runs in CI against
the allowlist in `deny.toml`.

## Status

Active, early (platform rewrite, phase P0). Vulnerabilities are reported privately on GitHub and
acknowledged within 7 days ([SECURITY.md](SECURITY.md)).

## Exceptions

- D3: commits before adoption (`db50765b` and earlier) carry `Co-Authored-By` for Claude only;
  code the local model wrote in them is not attributed by trailer. From adoption on, every
  AI-written commit names each tool and model with `Assisted-by`. Declared 2026-11-10.
- T4: no browser end-to-end test yet. The user journeys (login, roles, audit, connections) are
  covered server-side by the HTTP tests in `crates/server/tests/`; the UI only renders what the
  server computes. Browser tests come with the first tool (P1). Declared 2026-11-10.
- T8: complexity is enforced, not recorded: clippy's `cognitive_complexity` lint at the declared
  threshold fails the lint step. No public API documentation lint: the crates are not published.
  Declared 2026-11-10.
- A3: the blind usability test is not run yet. The user-facing product (the agent tools) starts
  in P1; the first blind test runs on the first tool, before the first release. Declared 2026-11-10.
