# Discovery Relations and Conclusion Confidence Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Discovery learns relations between entities (app, namespace, cluster, job, index, alert rule) from the content of source data, and every lead carries a platform-computed confidence percentage.

**Architecture:** Two pure functions in `forensics` (`cooccur`, `similar`) feed the model's decisions. A new `memory_relate` tool records relations, and the platform recounts each content relation on the cited raw evidence. Relations are stored in a new `entity_relation` table with the alias lifecycle. Confidence is a pure function in `domain::investigation` built on `assess`. Its inputs come from the evidence (`via_unverified`) and from failed tool calls (the `tool_error` steps).

**Tech Stack:** Rust (sqlx/rango, Axum), React SPA, Postgres, `strsim` 0.11.1 (already in `Cargo.lock` through a transitive dependency; checked on crates.io on 2026-11-12: latest stable 0.11.1, 1.2 B downloads).

**Spec:** `docs/superpowers/specs/2026-11-12-discovery-relations-confidence-design.md`

## Global Constraints

- Component crates (`discovery`, `investigator`) depend only on `domain`, `forensics`, `precinct`; `just deps-check` must pass.
- `domain` and `forensics` have no IO.
- Authorization only through `policy::can` (`user.require(&state, Action::ManagePlatform, Scope::Platform)` for map changes, as in `map_api.rs`).
- Every value extracted by `cooccur` passes through `forensics::redact` and is truncated to `memory::SELECTOR_MAX_CHARS`.
- `similar` thresholds: `>= 0.9` candidate, `0.7..0.9` the model decides, `< 0.7` dropped and refused for `signal=name`.
- Confidence range 10–90%. Caps: strong evidence against 40, a live competitor within 1 point 50, a failed enabled source 70, evidence via an unverified map entry 60. Single alert window: 50, wired in step 6, not here.
- Confidence display: rounded to tens (`~60%`), with its reasons, what would raise it, and the label "uncalibrated estimate". A lead with no admitted evidence shows "not estimable".
- Relation lifecycle = alias lifecycle: `proposed` (shown as "unverified") is usable at once. `EVICT_AFTER_MISSES` (3) misses in a row take an entry out of use. A rejected fingerprint is not relearned. A `name`-only relation is never auto-confirmed.
- Migration `0012_relations_confidence.sql` + updated `snapshot.json` via `just makemigrations` after editing `crates/store/src/models.rs`.
- Done means: `just test`, `just lint`, `cargo fmt --all --check`, `just secrets`, `just deps-check` pass.
- Commits end with `Assisted-by: Claude Code:<model>` (never `Co-Authored-By`).

## Review Focus

1. **A model citing evidence from another case in `memory_relate`.** It must be refused like absent evidence; the recount reads only evidence whose `case_id` is the run's case. Test in Task 5.
2. **`cooccur` on a tool result that is not JSON, or JSON embedded in a text field (MCP `content[].text`).** It must return no pairs on plain text and parse embedded JSON through `forensics::embedded_json`. Test in Task 2.
3. **A relation whose endpoint entity is renamed or deleted from the Map page.** The relation must disappear with the entity (`ON DELETE CASCADE`) and never show a dangling line. Test in Task 3.
4. **A selector that is a substring of an unrelated argument (`api` inside `payments-api-prd`).** The unverified marking must reuse `memory::selector_used` (exact token rules), not `contains`. Test in Task 6.
5. **Two live leads tied at 0 net points and no evidence.** Both show "not estimable", never "50%". Test in Task 4.

---

### Task 1: `forensics::similar`

**Files:**
- Create: `crates/forensics/src/similar.rs`
- Modify: `crates/forensics/src/lib.rs` (`mod similar; pub use similar::similar;`), `crates/forensics/Cargo.toml` (`strsim = "0.11.1"`)

**Interfaces:**
- Produces: `pub fn similar(a: &str, b: &str) -> f64` (0.0..=1.0), `pub const SIMILAR_CANDIDATE: f64 = 0.9`, `pub const SIMILAR_MIN: f64 = 0.7`.

- [ ] **Step 1: Write failing tests** in `similar.rs`:
  - `similar("payments-api-prd", "PaymentsApi") >= 0.9`
  - `similar("payments-api", "billing-worker") < 0.7`
  - `similar("prod", "dev") < 0.7`: names made only of dropped words give an empty token list, and two empty token lists score 0.0, not 1.0.
  - symmetry: `similar(a,b) == similar(b,a)` for the pairs above
- [ ] **Step 2: Run** `cargo test -p basile-forensics similar`. Expected: FAIL (unresolved function).
- [ ] **Step 3: Implement.**
  - Lowercase, then split on `- _ . / :` and on lower→upper camel boundaries (taken from the original casing, before lowercasing).
  - Drop `prod prd dev staging k8s svc`.
  - Score = `max(token Jaccard, strsim::jaro_winkler(tokens.concat(), other.concat()))`.
  - Return 0.0 if either side has no tokens.
- [ ] **Step 4: Run** the same command. Expected: PASS.
- [ ] **Step 5: Commit** `feat(forensics): fuzzy name similarity for cross-source linking`. The body notes the strsim registry check.

### Task 2: `forensics::cooccur`

**Files:**
- Create: `crates/forensics/src/cooccur.rs`, `crates/forensics/tests/fixtures/` (anonymised: `elk_hits.json`, `victoria_series.json`, `alert_rules.json`, `mcp_embedded.json`)
- Modify: `crates/forensics/src/lib.rs`

**Interfaces:**
- Produces:
  ```rust
  pub struct Pair { pub a: (Role, String), pub b: (Role, String), pub count: u32 }
  pub enum Role { Cluster, Namespace, App, Job, Container, Instance, Index }
  impl Role { pub const fn as_str(self) -> &'static str }
  pub fn cooccur(raw: &str) -> Vec<Pair>          // sorted by count desc, then a, b; at most 30
  pub fn render_cooccur(pairs: &[Pair]) -> String // "" when empty, else "[co-occurrences]\n" + "cluster=apis-front <-> namespace=payments (42)" lines
  ```

- [ ] **Step 1: Write failing tests:**
  - ELK fixture yields `cluster=apis-front <-> namespace=payments` with the hit count.
  - Victoria fixture yields `job <-> instance` pairs from `metric` label objects.
  - The alert-rules fixture yields `job` pairs from rule labels.
  - The MCP fixture (JSON inside `content[0].text`) gives the same pairs as the unwrapped JSON.
  - Plain text gives `vec![]`.
  - Hostile input:
    - nesting depth 200 gives no panic and `vec![]` beyond depth 32;
    - input over 2 MB is truncated through `forensics::cap` before parsing;
    - a 10 kB value is truncated to `SELECTOR_MAX_CHARS`;
    - a value containing `password=hunter2` comes out redacted.
  - Never more than 30 pairs.
- [ ] **Step 2: Run** `cargo test -p basile-forensics cooccur`. Expected: FAIL.
- [ ] **Step 3: Implement.**
  - The unit is each element of the first array found, breadth-first, after `embedded_json` unwrapping. A top-level object counts as one unit.
  - Inside a unit, flatten keys to dotted paths, then map them with the role table copied verbatim from spec §4:
    - cluster: `cluster`, `kubernetes.cluster.name`, `orchestrator.cluster.name`
    - namespace: `namespace`, `kubernetes.namespace`
    - app: `app`, `service.name`, `app.kubernetes.io/name`, `kubernetes.labels.app`
    - job: `job`, `kubernetes.job.name`, `cronjob`
    - container: `container.name`, `kubernetes.container.name`
    - instance: `instance`, `host.name`
    - index: `_index`, `data_stream.dataset`
  - The match is a dotted-key suffix: `_source.kubernetes.namespace` matches `kubernetes.namespace`.
  - Count each unordered pair of distinct roles once per unit.
- [ ] **Step 4: Run** the same command. Expected: PASS.
- [ ] **Step 5: Commit** `feat(forensics): extract co-occurring identifiers from tool results`.

### Task 3: Store: relations, entity kinds, evidence flag

**Files:**
- Modify: `crates/store/src/models.rs` (entity kind CHECK, new `EntityRelation` model, `Evidence.via_unverified: bool` default false), `crates/store/src/cases.rs` (`NewEvidence.via_unverified`, `failed_sources`), `crates/domain/src/memory.rs` (`EntityKind` gains `Cluster`, `Job`, `Index`, `AlertRule` with `as_str` `cluster|job|index|alert_rule`; new `RelationKind`)
- Create: `crates/store/src/relations.rs`, `crates/store/migrations/0012_relations_confidence.sql` (generated), `crates/store/tests/relations.rs`

**Interfaces:**
- Consumes: `basile_domain::memory::{EVICT_AFTER_MISSES, usable}`.
- Produces in `basile_domain::memory`:
  `pub enum RelationKind { RunsIn, NamedBy, ShipsTo, Targets }` with `as_str`/`parse` (`runs_in|named_by|ships_to|targets`), `pub enum Signal { Content, Name, Human }` with `as_str`/`parse`.
- Produces in `basile_store::relations`:
  ```rust
  pub struct Relation { pub id: i64, pub from_id: i64, pub from_name: String, pub from_kind: String,
      pub kind: String, pub to_id: i64, pub to_name: String, pub to_kind: String,
      pub signal: String, pub support: i64, pub evidence_id: Option<i64>, pub origin: String,
      pub status: String, pub misses_in_a_row: i64, pub last_seen_at: DateTime<Utc> }
  pub struct NewRelation<'a> { pub from: (&'a str, EntityKind), pub kind: RelationKind,
      pub to: (&'a str, EntityKind), pub signal: Signal, pub support: i64,
      pub evidence_id: Option<i64>, pub origin: &'a str }
  pub enum Recorded { Created(i64), Seen(i64), Rejected }
  pub async fn record(conn, r: NewRelation<'_>) -> Result<Recorded>   // creates missing entities
  pub async fn usable(conn) -> Result<Vec<Relation>>                    // status != rejected and memory::usable
  pub async fn list(conn) -> Result<Vec<Relation>>                      // everything, for the Map page
  pub async fn forget(conn, id: i64) -> Result<Forgot>                  // reuses map::Forgot
  pub async fn set_status(conn, id: i64, status: &str) -> Result<bool>
  pub async fn set_kind(conn, id: i64, kind: RelationKind) -> Result<bool> // "correct"
  ```
- Produces in `basile_store::cases`: `pub async fn failed_sources(conn, case_id: Uuid) -> Result<Vec<String>>`: distinct `payload->>'source'` of `tool_error` steps across the case's runs.

- [ ] **Step 1: Write failing tests** in `crates/store/tests/relations.rs`, using the `TEST_DATABASE_URL` pattern of existing store tests:
  - `learned_relation_is_usable_at_once`
  - `three_misses_take_it_out_of_use`
  - `rejected_fingerprint_is_not_relearned`: `record` returns `Rejected`.
  - `seen_again_grows_support_and_resets_misses`: `support` adds up, `misses_in_a_row == 0`, `last_seen_at` moves forward.
  - `name_signal_is_never_auto_confirmed`: after any number of `Seen` the status stays `proposed`.
  - `content_corroborates_name`: a `Name` relation recorded again with `Content` switches `signal` to `content`.
  - `relation_dies_with_its_entity` (Review Focus 3).
  - `evidence_required_unless_human`: an insert with `evidence_id = None` and signal `content` is refused by the DB CHECK.
  - `failed_sources_lists_tool_error_sources`
- [ ] **Step 2: Run** `just test`. Expected: FAIL to compile.
- [ ] **Step 3: Edit models.** Run `just makemigrations` and rename the output to `0012_relations_confidence.sql`. Check that it contains:
  - the widened CHECK;
  - the `entity_relation` table, with UNIQUE `(from_entity_id, kind, to_entity_id)`, both FKs `ON DELETE CASCADE`, and `evidence_id` FK `ON DELETE SET NULL`;
  - `CHECK (signal = 'human' OR evidence_id IS NOT NULL)`;
  - `evidence.via_unverified BOOLEAN NOT NULL DEFAULT false`.
- [ ] **Step 4: Implement** `relations.rs`, mirroring `map.rs` (same `Forgot`, same eviction rule), and `failed_sources`.
- [ ] **Step 5: Run** `just test && just lint`. Expected: PASS (the lint also checks that the models match the migrations).
- [ ] **Step 6: Commit** `feat(store): entity relations with the learned-entry lifecycle`.

### Task 4: Domain: confidence

**Files:**
- Modify: `crates/domain/src/investigation.rs`

**Interfaces:**
- Consumes: `assess`, `Assessment`, `LinkFact`, `LeadFact`.
- Produces:
  ```rust
  // EvidenceFact gains: pub via_unverified: bool
  pub enum CapReason { AgainstStrong, CloseCompetitor, SourceFailed, UnverifiedMap }
  impl CapReason { pub const fn reason(self) -> &'static str; pub const fn raise(self) -> &'static str }
  pub enum Confidence { NotEstimable, Percent { value: u8, caps: Vec<CapReason> } } // value is a multiple of 10
  pub fn confidence(lead_id: i64, a: &Assessment, leads: &[LeadFact], links: &[LinkFact],
                    evidence: &[EvidenceFact], failed_sources: &[String]) -> Confidence
  pub fn render_confidence(c: &Confidence) -> String
  ```
- Copy fixed by the spec:
  - `reason()`: "evidence against the lead", "both leads are shown", "source calls failed", "map entry unverified".
  - `raise()`:
    - AgainstStrong: "explain or refute the evidence against";
    - CloseCompetitor: "find evidence that separates the two leads";
    - SourceFailed: "retry the failed source";
    - UnverifiedMap: "confirm the map link on the Map page".
  - Render:
    - `confidence ~60% (uncalibrated estimate) · capped: map entry unverified · would rise: confirm the map link on the Map page`;
    - `confidence not estimable (no evidence)`.
- Named constants: `CONF_MIN = 10`, `CONF_MAX = 90`, `CONF_PER_POINT = 8`, `CONF_PER_EXTRA_SOURCE = 10`.
  - Base = `CONF_MIN + net*CONF_PER_POINT + (sources-1)*CONF_PER_EXTRA_SOURCE`, clamped, then capped (minimum of the triggered caps), then rounded to the nearest 10.
  - `SourceFailed` triggers when any failed source is not among the lead's supporting sources. The failed source was supposed to answer and did not.

- [ ] **Step 1: Write failing tests:**
  - `no_evidence_is_not_estimable` and `tied_leads_without_evidence_are_not_estimable` (Review Focus 5).
  - `strong_net_two_sources_reaches_ninety_at_most`
  - Each cap gives its value and its reason in `caps`:
    - `strong_against_caps_at_40`
    - `close_competitor_caps_at_50`
    - `failed_source_caps_at_70`
    - `unverified_evidence_caps_at_60`
  - `lowest_cap_wins`
  - `value_is_multiple_of_ten`
  - `render_says_uncalibrated`
- [ ] **Step 2: Run** `cargo test -p basile-domain confidence`. Expected: FAIL.
- [ ] **Step 3: Implement.** Add `via_unverified: false` at every existing `EvidenceFact` construction site.
- [ ] **Step 4: Run** `cargo test -p basile-domain`. Expected: PASS.
- [ ] **Step 5: Commit** `feat(domain): platform-computed lead confidence with caps`.

### Task 5: Precinct: `memory_relate`, fuzzy `memory_search`, `memory_forget relation_id`

**Files:**
- Modify: `crates/precinct/src/toolset.rs` (`memory_tools`: add `memory_relate` to both `ToolKit::Ask` and `ToolKit::Discovery`; `memory_forget` schema gains `relation_id`; add `memory_forget` to Discovery too), `crates/precinct/src/run.rs` (`handle_memory` dispatch, ~line 806)
- Test: the existing precinct test module that covers `handle_memory`

**Interfaces:**
- Consumes:
  - `relations::{record, forget, usable}`, `NewRelation`, `Recorded`;
  - `forensics::{cooccur, similar, SIMILAR_MIN}`;
  - `cases::get_evidence`.
- `memory_relate` arguments:
  `{from:{entity,kind}, relation, to:{entity,kind}, signal:"content"|"name", evidence_id?}`.
  Entity names are checked by `memory::check_entry`, and the kinds parse through `EntityKind::parse`. `named_by` is stored from=job to=app; the tool description says so.
- Rules, in order. Each refusal returns a plain-text answer to the model, never an error:
  1. `content`:
     - the evidence must exist and belong to the run's case. Otherwise: "evidence not found in this case".
     - `cooccur(evidence.raw)` must contain a pair whose values equal both entity names, case-insensitive. Otherwise: "these two names do not appear together in E-<id>".
     - `support` = that pair's count.
  2. `name`: `similar(from, to) >= SIMILAR_MIN`. Otherwise: "names are not similar enough". `support = 0`; `evidence_id` is required (the listing that showed the names).
  3. `Recorded::Rejected`: "a human rejected this relation".
  4. Success: `relation R-<id> recorded (unverified)` or `relation R-<id> seen again (support N)`.
- `memory_search`: when the exact search returns nothing, it returns up to 10 entity names with `similar >= SIMILAR_MIN`, as `<name> (<kind>) [similar name, 0.83]`.

- [ ] **Step 1: Write failing tests:**
  - `relate_content_refused_when_pair_absent`
  - `relate_content_refused_for_other_case_evidence` (Review Focus 1)
  - `relate_content_records_with_counted_support`
  - `relate_name_refused_under_threshold`
  - `relate_rejected_fingerprint_refused`
  - `search_returns_similar_names_when_no_exact_match`
  - `forget_relation_counts_a_miss`
- [ ] **Step 2: Run** `just test`. Expected: FAIL.
- [ ] **Step 3: Implement** the specs and the dispatch arms. `memory_relate` is classified with the memory tools, so it is never an MCP call.
- [ ] **Step 4: Run** `just test`. Expected: PASS.
- [ ] **Step 5: Commit** `feat(precinct): memory_relate with evidence recount and fuzzy memory search`. The body names the vulnerability class (model-fabricated facts) and the recount tests.

### Task 6: Precinct: co-occurrence block, unverified marking, failed source on errors

**Files:**
- Modify: `crates/precinct/src/run.rs` (tool result path after evidence is stored, ~line 580; the two `tool_error` payloads, ~lines 564–577)

**Interfaces:**
- Consumes: `forensics::{cooccur, render_cooccur}`, `relations::usable`, `map::usable`, `memory::selector_used`.
- Produces:
  - `NewEvidence.via_unverified`, set at call time;
  - `tool_error` step payloads gain `"source": spec.source`, which `cases::failed_sources` reads.
- Unverified selector set, computed once per run at start, on enabled sources:
  - selectors of usable aliases with status `proposed`;
  - plus every usable alias selector of an entity on either end of a usable `proposed` relation.

  The marking is true when `selector_used(selector, &arguments)` holds for any selector in the set.
  `ponytail:` both endpoints over-mark slightly (the cap is 60, not a refusal). Narrow it to the "reached" side if real cases show noise.
- Discovery only (`ToolKit::Discovery`): the text returned to the model is `compact` + `"\n\n"` + `render_cooccur(&cooccur(&raw))` when non-empty. Ask runs are unchanged.

- [ ] **Step 1: Write failing tests:**
  - `discovery_result_has_cooccurrence_block`
  - `ask_result_has_no_cooccurrence_block`
  - `evidence_marked_via_unverified_alias`
  - `evidence_not_marked_for_substring` (Review Focus 4)
  - `tool_error_step_records_source`
- [ ] **Step 2: Run** `just test`. Expected: FAIL.
- [ ] **Step 3: Implement.**
- [ ] **Step 4: Run** `just test`. Expected: PASS.
- [ ] **Step 5: Commit** `feat(precinct): co-occurrence hints in Discovery and unverified-map evidence marking`.

### Task 7: Prompts: map tree, confidence in the lead view and in the conclusion

**Files:**
- Modify:
  - `crates/domain/src/memory.rs`: `MapEntity` gains `relations: Vec<MapRelation>`; `render_map` writes one line per entity;
  - `crates/precinct/src/toolset.rs` (`map_for`);
  - `crates/precinct/src/leads.rs` (`Loaded` carries `via_unverified` and `failed_sources`);
  - `crates/domain/src/investigation.rs` (`render_lead` appends `render_confidence`);
  - `crates/precinct/src/run.rs` (the conclusion at ~line 414);
  - `crates/discovery/src/lib.rs` (SYSTEM);
  - `crates/investigator/src/lib.rs` (system prompt).

**Interfaces:**
- `pub struct MapRelation { pub kind: String, pub other: String, pub support: i64, pub confirmed: bool, pub signal: String }`.
- Map line, exact format from spec §5: `app payments — runs_in apis-front/payments [seen 42×] — ships_to logs-apis-* [seen 12×, unverified] — named_by job purge-tmp [similar name, unverified]`.
  - `[similar name, …]` is shown when `signal == "name"`.
  - Relations per entity are capped at 8, sorted by support descending.
  - `MAP_MAX_ENTITIES` still applies.
  - The header adds: "Map entries are hints to try, not facts."
- Conclusion: the stored conclusion is the model text + `"\n\n"` + `render_confidence` of the best live lead (highest net in `Assessment.scores`). Nothing is appended when the case has no leads.
- Prompt copy:
  - Discovery SYSTEM tells the model to:
    - sample content: a few recent documents per index or data stream, series per job with their labels, alert rules with their labels;
    - `memory_search` each new name before recording it;
    - call `memory_relate` citing the evidence that showed the pair.
  - Investigator: replace "The confidence levels are computed by the platform; report them, do not invent them." with "Confidence levels and percentages are computed by the platform; report them as shown, never state a percentage of your own."

- [ ] **Step 1: Write failing tests:**
  - `render_map_tree_line_matches_spec`
  - `render_map_flags_unverified_and_similar_name`
  - `render_lead_includes_confidence`
  - `conclusion_gets_platform_confidence`
  - `map_for_excludes_disabled_sources`: a relation whose entities only have aliases on a disabled source is not rendered (spec §8, relation scope).
  - `prompts_forbid_self_declared_confidence`: the investigator and discovery prompt strings contain "never state a percentage of your own" (spec §8, prompt test).
- [ ] **Step 2: Run** `just test`. Expected: FAIL.
- [ ] **Step 3: Implement.**
- [ ] **Step 4: Run** `just test && just deps-check`. Expected: PASS.
- [ ] **Step 5: Commit** `feat: relation tree in the prompt map and platform confidence in leads and conclusions`.

### Task 8: Server and web: relations on the Map page, confidence in the case UI

**Files:**
- Modify:
  - `crates/server/src/map_api.rs`: `overview` adds `relations` from `relations::list`; new route `PUT /api/map/relations/{id}` with actions `confirm|reject|correct{kind}`, built on the `update_alias` pattern, with audit action `MapRelationUpdated`;
  - `crates/store` `AuditAction` enum;
  - `crates/server/src/detective/api.rs` (~line 468): each lead gains `"confidence": {"value": 60|null, "reasons": [...], "raise": [...]}`;
  - `web/src/Map.tsx`, `web/src/Leads.tsx`, `web/src/api.ts`, `web/src/i18n/*`.
- Test: `crates/server/tests/map.rs`, `crates/server/tests/detective.rs`.

**Interfaces:**
- Consumes: `relations::{list, set_status, set_kind}`, `investigation::{confidence, CapReason}`, `cases::failed_sources`.
- UI:
  - Map: a relations table with from, kind, to, signal, support, evidence link `E-<id>`, and an "unverified" badge; confirm/correct/reject buttons as for aliases.
  - Leads: a badge `~60%` with a tooltip listing the reasons, what would raise it, and "uncalibrated estimate"; "not estimable" when null.

- [ ] **Step 1: Write failing tests:**
  - `map.rs`:
    - `overview_lists_relations`;
    - `relation_update_requires_manage_platform` (403 for a non-admin);
    - `relation_confirm_reject_correct_audited`;
    - `relation_update_unknown_id_404`.
  - `detective.rs`: `lead_carries_confidence_with_reasons`.
- [ ] **Step 2: Run** `just test`. Expected: FAIL.
- [ ] **Step 3: Implement** the API, then the UI. Check with `just web-build` and the existing web test/lint script in `web/package.json`.
- [ ] **Step 4: Run** `just test && just web-build`. Expected: PASS.
- [ ] **Step 5: Commit** `feat: review relations on the Map page and show lead confidence`.

### Task 9: End-to-end test and security claims

**Files:**
- Modify: `crates/server/tests/detective.rs`, using the fake MCP server helpers in `crates/server/tests/common`; `SECURITY.md`

- [ ] **Step 1: Write the end-to-end test** `discovery_learns_relations_then_investigation_shows_capped_confidence`. It uses scripted model replies, the existing pattern of `detective.rs`.
  - A fake ELK MCP returns hits with `kubernetes.cluster.name=apis-front`, `kubernetes.namespace=payments`, `_index=logs-apis-2026.11.12`.
  - The Discovery run calls `memory_relate` for app→namespace (`runs_in`), namespace→cluster (`runs_in`), and cluster→index (`ships_to`).
  - Assert: 3 `proposed` relations.
  - An investigation of the alert "payments latency" queries with the learned selector.
  - Assert: the evidence has `via_unverified = true`, and the lead confidence is `<= 60` with the reason "map entry unverified".
- [ ] **Step 2: Run** `just test`. Expected: PASS. If it fails, fix the producing task's code, not the assertion.
- [ ] **Step 3: Add to `SECURITY.md`** the four claims of spec §8, each pointing to its test:
  - `relate_content_refused_when_pair_absent`, `relate_content_refused_for_other_case_evidence`;
  - `relation_update_requires_manage_platform`, `map_for_excludes_disabled_sources`;
  - the `cooccur` hostile-input tests;
  - `prompts_forbid_self_declared_confidence` plus the `domain` confidence tests.
- [ ] **Step 4: Run** `just test && just lint && cargo fmt --all --check && just secrets && just deps-check`. Expected: all PASS.
- [ ] **Step 5: Commit** `test: end-to-end relations and confidence; document security claims`.
