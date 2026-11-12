# Precinct Extraction Implementation Plan (migration step 1)

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Move the agent loop out of `crates/server/src/detective/` into a `basile-precinct` core
and two component crates, `basile-investigator` and `basile-discovery`, with no behaviour change,
and make `just lint` fail when a component crate depends on what it must not.

**Architecture:** `precinct` takes everything in `detective/` that touches the store or the
connectors: toolset building, prompt assembly, the lead tool core, the run loop and the job
worker. It reads a `Precinct` handle (pool, LLM, MCP servers, read-only mode, components) instead
of `AppState`. Each component crate owns its system prompt and its `Declaration`. `server` keeps
the HTTP routes (`detective/api.rs`, the human lead actions in `detective/leads.rs`) and wires
the components.

**Tech Stack:** Rust 2024 workspace (Axum 0.8, rango-orm + sqlx, Postgres), `just`, `jq`.

**Spec:** `docs/superpowers/specs/2026-11-12-precinct-components-design.md` (§3 crates, §9 mission
engine, §12 step 1, §13 testing, §14 security claims).

## Global Constraints

- No behaviour change. Prompts, tool names, step kinds, stored budget JSON and job payloads keep
  their shapes byte for byte. The job kind stays `"detective.run"`. The case kinds stay `"ask"`
  and `"discovery"` (DB check `case_kind_check`).
- Existing tests keep every assertion. A test file may only change `use` lines and the handle it
  passes (`&state` → `&state.precinct()`). Moved unit tests keep their names.
- Files move with `git mv`, so history follows them.
- No new external dependency. The new crates take the versions `crates/server/Cargo.toml` already
  pins, and declare `edition.workspace`, `license.workspace` and `[lints] workspace = true`.
- Crate names: `basile-precinct` (`crates/precinct`), `basile-investigator`
  (`crates/investigator`), `basile-discovery` (`crates/discovery`).
- Dependency rule (spec §3): `basile-investigator` and `basile-discovery` depend only on
  `basile-domain`, `basile-forensics` and `basile-precinct` among the workspace crates.
- Step 1 decision, deviating from spec §9: no `Component` trait yet. In step 1, components have no
  code that the engine calls back: the lead and memory tools write to the store, so they stay
  served by `precinct` until the mandate offers scoped writes (step 3). A component is therefore
  data, a `Declaration`. The trait arrives with the first method a component implements.
- Before calling a task done: `just test`, `just lint`, `cargo fmt --all --check`, `just secrets`.
- Commits end with `Assisted-by: <Tool>:<model>`, one per model; never `Co-Authored-By`.

## Review Focus

- A job queued or a run started before the deploy resumes after it: the job kind, the case kinds
  and the step kinds are unchanged (pinned by `kinds_are_stable`, Task 2).
- A component missing from the server wiring would make every run of that kind fail after three
  retries. `every_case_kind_has_a_component` (Task 2) pins the wiring against the DB check list.
- A prompt changed by a single byte breaks the provider's prompt cache and changes behaviour.
  Each move is checked with `git diff -M` and must show the constants unchanged (Task 2).
- `READ_ONLY_MODE` must still shape the toolset snapshotted for a run, not only the admin listing.
  Today that path has no test; `snapshot_toolset_honours_read_only_mode` (Task 1) adds one.
- A forbidden edge added later (a component depending on `basile-store`) must fail `just lint`.
  This is checked by hand once in Task 3, with the result written in the commit body.

---

### Task 1: `basile-precinct` crate with the `Precinct` handle and the toolset

**Files:**
- Create: `crates/precinct/Cargo.toml`, `crates/precinct/src/lib.rs`
- Move: `crates/server/src/detective/mod.rs` → `crates/precinct/src/toolset.rs` (everything except
  the `pub mod` lines, with its unit tests)
- Modify: `Cargo.toml` (workspace members), `crates/server/Cargo.toml`, `crates/server/src/lib.rs`,
  `crates/server/src/tool_toggles.rs` (its `effective_set`, `info` and `closed` move to
  `precinct::toolset`), `crates/server/src/detective/mod.rs` (now only `pub mod` lines),
  `crates/server/src/detective/{api,run}.rs`, `crates/server/src/map_api.rs`
- Test: `crates/server/tests/detective.rs`, `tests/map.rs`, `tests/tool_toggles.rs` (imports and
  handles only, plus one new test)

**Interfaces:**
- Produces, in `basile_precinct`:
  ```rust
  #[derive(Clone)]
  pub struct Precinct {
      pub pool: basile_store::PgPool,
      pub llm: Option<Arc<basile_connectors::llm::Llm>>,
      pub mcp: Arc<Vec<basile_connectors::mcp::McpServer>>,
      pub read_only_mode: bool,
  }
  ```
- `basile_precinct::toolset::{ToolSpec, ToolKit, available_connectors, snapshot_toolset,
  discovery_toolset, memory_tools, with_memory_tools, map_for, effective_set, closed}`. Each
  takes `&Precinct` where it took `&AppState`. `state.config.read_only_mode` becomes
  `p.read_only_mode`.
- In `server`: `impl AppState { pub fn precinct(&self) -> Precinct }`, built from the existing
  `pool`, `llm`, `mcp` and `config.read_only_mode`; the clones are cheap Arcs. `AppState`'s fields
  do not change, so `tests/common` does not change.

- [ ] **Step 1: Write the failing test** in `crates/server/tests/detective.rs`:
  `snapshot_toolset_honours_read_only_mode`. Using the file's fixture, open the source's ceiling
  and the team layer to read, write and destructive, and review a write tool. Then call
  `basile_precinct::toolset::snapshot_toolset(&Precinct { read_only_mode: true, ..fx.state.precinct() }, fx.team, &[fx.source.clone()])`.
  Assert that the write tool's name is absent and a read tool's name is present. With
  `read_only_mode: false`, assert that the write tool is present.
- [ ] **Step 2: Run it and confirm it fails to compile.** Run
  `cargo test -p basile-server --test detective snapshot_toolset_honours_read_only_mode`.
  Expected: an unresolved import for `basile_precinct`.
- [ ] **Step 3: Create the crate and move the toolset.** Create the crate, `git mv` the module, and
  replace `&AppState` with `&Precinct`. Then update the callers in `server` and the three test
  files: `use` lines, and `&state` → `&state.precinct()`.
- [ ] **Step 4: Run** `just test` and `just lint`. Expected: everything passes, including
  `snapshot_keeps_only_allowed_tools`, `descriptions_and_schemas_are_capped` and
  `snapshot_skips_names_that_are_not_function_safe`, now in `crates/precinct/src/toolset.rs`.
- [ ] **Step 5: Commit** `refactor: move toolset building into the precinct crate`.

### Task 2: the run loop, the worker and the two component crates

**Files:**
- Create: `crates/investigator/{Cargo.toml,src/lib.rs}`, `crates/discovery/{Cargo.toml,src/lib.rs}`
- Move: `crates/server/src/detective/{prompt,run,worker}.rs` → `crates/precinct/src/`. Move the
  `SYSTEM` constant from `prompt.rs` to `crates/investigator/src/lib.rs`, and `DISCOVERY_SYSTEM`
  to `crates/discovery/src/lib.rs` under the name `SYSTEM`. `BUDGET_NOTICE` stays in `prompt.rs`.
- Split: `crates/server/src/detective/leads.rs`. The tool half moves to
  `crates/precinct/src/leads.rs`: `is_lead_tool`, `Loaded`, `load`, `snapshot`, `turn_section`,
  `refused`, `clean`, `tool` and the private helpers. The human actions (after the
  `// ---- human actions ----` banner) stay in `server`, which imports `status_of`, `snapshot` and
  `turn_section` from `basile_precinct::leads`; make those `pub`.
- Modify: `crates/precinct/src/lib.rs`, `crates/server/src/{lib,main,map_api}.rs`,
  `crates/server/src/detective/{mod,api}.rs`, the `Cargo.toml` files
- Test: `crates/server/tests/{detective,cases,map,settings}.rs` (imports and handles only)

**Interfaces:**
- Consumes: `Precinct` and `toolset` from Task 1.
- Produces, in `basile_precinct`:
  ```rust
  pub struct Declaration {
      /// The `case.kind` this component runs.
      pub kind: &'static str,
      pub system_prompt: &'static str,
      /// The internal tools a run of this kind is offered.
      pub tool_kit: ToolKit,
  }
  ```
  - A new field `pub components: &'static [Declaration]` on `Precinct`.
  - `impl Precinct { pub fn declaration(&self, kind: &str) -> Option<&'static Declaration> }`.
  - `run::execute(p: &Precinct, run_id: Uuid) -> anyhow::Result<()>`.
  - `worker::{KIND, spawn(p: &Precinct, workers: usize), run_one(p: &Precinct, worker_id: &str)}`.
  - `leads::{is_lead_tool, snapshot, turn_section, tool, status_of}`.
- In `run::execute`, the `if &*case.kind == "discovery"` choice becomes
  `p.declaration(&case.kind).ok_or_else(|| anyhow!("no component for case kind"))?.system_prompt`.
- `basile_investigator::{SYSTEM, DECLARATION}` with `kind: "ask"` and `tool_kit: ToolKit::Ask`.
  `basile_discovery::{SYSTEM, DECLARATION}` with `kind: "discovery"` and
  `tool_kit: ToolKit::Discovery`.
- In `server`: `pub const COMPONENTS: &[Declaration] = &[basile_investigator::DECLARATION, basile_discovery::DECLARATION];`
  in `lib.rs`; `AppState::precinct()` sets `components: COMPONENTS`. `api.rs` uses
  `basile_investigator::DECLARATION.tool_kit` where it used `ToolKit::Ask`. `main.rs` calls
  `basile_precinct::worker::spawn(&state.precinct(), state.config.agent_workers)`.

- [ ] **Step 1: Write the failing tests.**
  - In `crates/precinct/src/worker.rs`, test `kinds_are_stable`: `assert_eq!(KIND, "detective.run")`.
  - In `crates/server/src/lib.rs`, test `every_case_kind_has_a_component`: for each of
    `["ask", "discovery"]`, the list in `case_kind_check`, assert that
    `COMPONENTS.iter().filter(|d| d.kind == kind).count() == 1`.
- [ ] **Step 2: Run** `cargo test -p basile-server every_case_kind_has_a_component`. Expected: a
  compile error, because `COMPONENTS` is undefined.
- [ ] **Step 3: Move the files, create the two crates and wire them** as listed above. Each
  component crate's `Cargo.toml` lists only `basile-precinct` (and `basile-domain` or
  `basile-forensics` if it uses them).
- [ ] **Step 4: Check that the prompts did not change.** Run
  `git diff -M HEAD -- crates/server/src/detective/prompt.rs crates/investigator crates/discovery`.
  The two prompt string bodies must appear as unchanged lines. Only the names, `pub const` lines
  and file locations may differ.
- [ ] **Step 5: Run** `just test` and `just lint`. Expected: everything passes, with the test
  assertions unchanged (`git diff HEAD -- crates/server/tests` shows only `use` lines and
  handles).
- [ ] **Step 6: Commit** `refactor: move the run loop and worker into precinct, prompts into component crates`.

### Task 3: the dependency check in `just lint`, and the docs

**Files:**
- Modify: `justfile`, `SECURITY.md` (7 paths to `crates/server/src/detective/`), `AGENTS.md` (crate
  list), `ARCHITECTURE.md` (crate list and dependency rule)

- [ ] **Step 1: Add the recipe** `deps-check` and call it from `lint`. It reads
  `cargo metadata --no-deps --format-version 1`. For every package named `basile-investigator` or
  `basile-discovery`, it lists the dependency names that start with `basile-` and are not
  `basile-domain`, `basile-forensics` or `basile-precinct`. If any are found, it prints
  `forbidden dependency: <package> -> <dep>` and exits 1. Write it as one `jq -e` filter. When a
  new component crate is added, it joins the package list.
- [ ] **Step 2: Check the recipe by hand.**
  - Add `basile-store = { path = "../store" }` to `crates/investigator/Cargo.toml` and run
    `just deps-check`. Expected: exit 1 and `forbidden dependency: basile-investigator -> basile-store`.
  - Revert the change and run it again. Expected: exit 0.
  - Note both results in the commit body.
- [ ] **Step 3: Update the docs.**
  - `SECURITY.md`: point the moved test paths at their new files (e.g.
    `crates/precinct/src/toolset.rs::snapshot_keeps_only_allowed_tools`). Add the claim "A component
    crate cannot reach the database or a connector: `just deps-check`".
  - `AGENTS.md` and `ARCHITECTURE.md`: add the three crates and the dependency rule in one line
    each.
- [ ] **Step 4: Run** `just test`, `just lint`, `cargo fmt --all --check` and `just secrets`.
  Expected: all pass. Then run `grep -rn "server/src/detective/\(mod\|run\|prompt\|worker\)" SECURITY.md ARCHITECTURE.md AGENTS.md`.
  Expected: no match.
- [ ] **Step 5: Commit** `build: fail lint when a component crate depends on the store or connectors`.
