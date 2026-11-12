# Relations in Discovery and conclusion confidence

Date: 2026-11-12
Status: draft
Parent: docs/superpowers/specs/2026-11-12-precinct-components-design.md (migration step 3)

## 1. Purpose

Basile needs a relation map because app names are often absent from labels and tags, while apps run on shared clusters such as `apis-front`, jobs carry app names, ELK indices and data streams are named differently from apps, AKS clusters ship to different indices depending on config, and Alertmanager alerts are vague about instance and app.

The map links app, job, cluster, namespace, index, and alert rule from data content, so an investigation of a vague alert can find the right index, job, and cluster.

Every conclusion carries a platform-computed confidence percentage, so the user knows how much to double-check; a 10% estimate is not the same as an 80% estimate.

Success criterion for the POC:

- On a vague alert, the Investigator reaches the right index, job, and cluster through the map.
- The Investigator shows a confidence with reasons.

## 2. Existing state

| item | current state |
|---|---|
| `entity.name` | unique |
| `entity.kind` | service, namespace, app, team, host, database, other |
| `entity_alias.selector` | exact per source |
| `entity_alias.origin` | discovered, learned, manual |
| `entity_alias.status` | proposed, confirmed, rejected |
| `entity_alias.counters` | `hits`, `misses_in_a_row`, `last_used_at`, `evidence_id` |
| `source_note` | notes attached to a source |
| `memory_search` | Discovery and Investigator |
| `memory_propose` | Discovery |
| `memory_remember` | Investigator |
| `memory_forget` | Investigator |
| Discovery | system prompt only |
| lead confidence | `domain::investigation::assess`; computed; never stored |

`proposed` means learned and not checked by a human. Lead confidence uses net points and independent sources.

## 3. Data model

The `store` crate owns the migration, which widens the `entity.kind` CHECK to add `cluster`, `job`, `index`, and `alert_rule`; Azure resources use `other` for now. The new table is `entity_relation`.

| column | rule |
|---|---|
| `id` | primary key |
| `from_entity_id`, `kind`, `to_entity_id` | unique on the triple |
| foreign keys | `entity` with `ON DELETE CASCADE` |
| `kind` | `runs_in`, `named_by`, `ships_to`, `targets` |
| `signal` | `content`, `name`, `human` |
| `support` | `BIGINT`; times the pair was seen together in samples |
| `evidence_id` | nullable foreign key to `evidence` with `ON DELETE SET NULL` |
| `evidence_id` | required unless `signal = human` |
| `origin` | `discovered`, `learned`, `manual` |
| `status` | `proposed`, `confirmed`, `rejected` |
| `hits`, `misses_in_a_row`, `last_used_at`, `last_seen_at`, `created_at`, `updated_at` | lifecycle counters and timestamps |

Relation kinds:

| kind | direction | meaning |
|---|---|---|
| `runs_in` | app to namespace, namespace to cluster | runtime placement |
| `named_by` | job to app | the job carries the app name |
| `ships_to` | cluster or app to index | where logs are shipped |
| `targets` | alert rule to job or instance entity | what the alert targets |

Lifecycle:

- Same lifecycle as aliases; usable at once and flagged as not checked.
- `proposed` is the stored value for a learned entry not yet checked by a human; UI and prompts say "unverified", same as aliases.
- Three misses in a row take it out of use, and a rejected fingerprint is not learned again.
- A confirmed entry only takes misses.
- A relation whose only signal is `name` is never confirmed automatically; it stays unverified until a human confirms it or content corroborates it, and corroboration switches `signal` to `content`.
- Several `ships_to` relations may coexist; `last_seen_at` tells which is still seen.
- No `valid_from` or `valid_to`; `last_seen_at` is enough, and history columns are added when reasoning over history is needed.

## 4. Forensics

`forensics` is pure text and JSON processing with no IO.

`cooccur(json) -> pairs`:

- Input is raw JSON from an MCP tool result, and it can contain log documents, series, and alert rules.
- Embedded JSON in strings uses existing `embedded_json`.
- Unit is one record, where one record is one array element, and two values relate only within the same record.
- Keys are flattened to dotted paths, paths are mapped to roles by a fixed table, and unknown keys are ignored.
- The table is extended when real data shows a missing name.

| role | keys |
|---|---|
| `cluster` | `cluster`, `kubernetes.cluster.name`, `orchestrator.cluster.name` |
| `namespace` | `namespace`, `kubernetes.namespace` |
| `app` | `app`, `service.name`, `app.kubernetes.io/name`, `kubernetes.labels.app` |
| `job` | `job`, `kubernetes.job.name`, `cronjob` |
| `container` | `container.name`, `kubernetes.container.name` |
| `instance` | `instance`, `host.name` |
| `index` | `_index`, `data_stream.dataset` |

Output:

- Pairs are `(role=value, role=value, count)`, sorted by count and capped at 30.
- Values pass through `redact` and are truncated.
- Hostile input has depth and size capped, and values are never instructions.

`similar(a, b) -> score 0..1`:

- Normalise by lowercasing, split on `-`, `_`, `.`, `/`, and `:`, and drop a fixed list of environment tokens: `prod`, `prd`, `dev`, `staging`, `k8s`, `svc`.
- Score is `max(token Jaccard, Jaro-Winkler on the tokens joined without separator)`, so `PaymentsApi` and `payments-api-prd` both become `paymentsapi`, with thresholds as named constants.
- `>= 0.9` is a candidate name link, `0.7..0.9` is shown to the model, which decides, and `< 0.7` is dropped.
- Jaro-Winkler comes from the `strsim` crate, is checked on crates.io when added, and is noted in the commit.

Key property:

- When the model records a content relation, the platform reruns `cooccur` on the raw cited evidence, refuses if the pair is absent, and takes support from that recount, so the model cannot invent a "seen in the data" link.

## 5. Usage

Discovery prompt:

- It instructs the model to sample content, not only list names.
- It asks for a few recent documents per index or data stream.
- It asks for series per job with their labels.
- It asks for alert rules with their labels.

After each source tool result in a Discovery run:

- `precinct` appends a `[co-occurrences]` block computed by `cooccur` on the raw evidence, for example `cluster=apis-front <-> namespace=payments (42)`.

New tool `memory_relate`:

- Available in Discovery and Investigator kits.
- Arguments include `from {entity, kind}`, `relation`, `to {entity, kind}`, `signal content|name`, and `evidence_id`.
- `content` triggers a recount on the cited evidence, while `name` is refused under `similar` 0.7 and a rejected fingerprint is refused.
- Missing entities are created.
- Seen again in content grows `support`, refreshes `last_seen_at`, and resets the miss streak.
- Every refusal is a plain message to the model.

`memory_search`:

- It returns similar names when no exact match exists, with score `>= 0.7` and marked "similar name".
- The Discovery prompt asks to search each new name before recording it, and the same mechanism serves the Investigator when no alias matches.

`memory_forget`:

- It takes `relation_id` or `alias_id`, and each call is a miss.

Hits:

- Hits are not counted for relations in this step; a relation is strengthened by content seen again, not by guessed usage.

Prompt map:

- It is a tree per entity, includes only enabled sources, and has a capped number of lines.
- Unverified entries are flagged.
- Example line: `app payments — runs_in apis-front/payments [seen 42×] — ships_to logs-apis-* [seen 12×, unverified] — named_by job purge-tmp [similar name, unverified]`.
- The prompt says map entries are hints to try, not facts.

UI Map page:

- It shows relations with signal, support, evidence, and unverified badge.
- A human confirms, corrects, or rejects them like aliases.
- Authorization goes through `policy::can`.

## 6. Conclusion confidence

The confidence function is pure, lives in `domain::investigation` next to `assess`, is computed, and is never stored. The model never chooses the number, and the prompt forbids inventing one.

Base:

- It uses the lead's net points and the number of independent sources supporting it.
- It is between 10% and 90%, and never 100%.

Caps:

| condition | cap | reason shown |
|---|---|---|
| strong evidence against | 40% | evidence against the lead |
| a live competing lead within 1 point | 50% | both leads are shown |
| an enabled source whose calls failed | 70% | source calls failed |
| evidence obtained through an unverified map entry | 60% | map entry unverified |
| a single observed alert window | 50% | only one alert window observed |

Unverified map entry marking:

- `precinct` marks evidence at call time when arguments contain the selector of an unconfirmed alias or an entity reached through an unconfirmed relation.
- A new boolean column is added to `evidence`.

Single alert window:

- It is wired in step 6 with the Analyst.

No evidence:

- A lead without evidence shows "not estimable".

Display:

- It is rounded to tens, for example `~60%`, and shows reasons.
- It shows what would raise it, for example confirm a map link or check other alert windows.
- It uses the label "uncalibrated estimate".
- It appears in the conclusion, the lead view of the prompt, and the case UI.

Weights:

- Weights are named constants, set by hand; calibration against case outcomes comes later.

## 7. Testing

Tests:

- `forensics::cooccur` on anonymised JSON: ELK document, Victoria series, Alertmanager rule, embedded JSON; and on hostile input: depth, size, huge values.
- `forensics::similar`: `payments-api-prd` vs `PaymentsApi` is `>= 0.9`, and unrelated names are `< 0.7`.
- `store` relation lifecycle: learned and usable; three misses take it out of use; rejected fingerprint is not relearned; seen again resets misses; name signal is never auto-confirmed.
- `precinct::memory_relate` content is refused when the pair is absent from cited evidence.
- `precinct::memory_search` returns similar suggestions.
- `precinct` appends the `[co-occurrences]` block in Discovery.
- `precinct` marks evidence as obtained through an unverified map entry.
- `domain` confidence table covers each cap and "not estimable".
- `server` end to end: Discovery against fake MCP servers learns app to cluster to index; an investigation of a vague alert uses the relation; it shows a capped confidence with the unverified reason.

## 8. Security claims

Claims for `SECURITY.md`:

| claim | test |
|---|---|
| A content link cannot be invented by the model | `memory_relate` recount test |
| A learned relation grants no access and points only inside sources the team already has | relation scope and `policy::can` tests |
| Extracted values pass through `redact` and are capped | `forensics` tests |
| The confidence is computed by the platform, not the model | `domain` test plus prompt test |

## 9. Out of scope

| item | reason | where it goes |
|---|---|---|
| time correlations | needs the relation map to know where to look | Limier, step 7 |
| label and tag suggestions | needs the approval queue; Discovery already sees map gaps | step 5 |
| confidence calibration | needs cases with known causes | after the simulator |
| `pgvector` | name linking works with tokens and Jaro-Winkler, deterministic and testable | maybe later for Archives search |