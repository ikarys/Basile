# Own agent loop for questions

Status: accepted
Date: 2026-12-24

## Context

On real sources the investigator found little and concluded without evidence, while a plain coding agent with the same model, question and MCP servers found leads and proof. The engine had grown around cost: a plan written by the model, queries written by code, results summarised to 1,500 characters, and a prompt that also asked for leads, map entries and memory writes. Each layer hid something from the model.

Quality of the answer comes before tokens, and each part has to earn its place by a measured gain.

## Options

- Keep correcting the engine. Every fix had to go through the layers that caused the problem.
- Put HolmesGPT behind Basile. It can use Basile's MCP servers, but it would run as one process per investigation with a temporary token: in server mode its per-user tokens need its vendor's hosted database, and the sources here use personal SSO accounts. It stays the reference to compare with, and the fallback.
- A new, small loop beside the old engine.

## Decision

`crates/agent` is that loop. The model gets the question, the tools of the team's sources and one page of instructions. It calls tools, several at a time, reads the raw results and goes on until it answers. There is no plan step, no query written by code, no summary, no memory, no lead tool.

It keeps what the platform guarantees: read-only tools frozen when the question is asked, secrets redacted before storage and before the model, every result stored as cited evidence, runs that resume from their log.

What people know about a source is written by them, per source, and read at the start of every question. Text proposed by a model is left out until a person confirms it.

Questions run on it. Alert analysis and discovery stay on the engine in `crates/precinct`, which is deleted once they have moved.

## Consequences

- New investigations have no leads and no confidence figure, and they learn nothing for the next one. Each comes back only if it makes answers better in a comparison.
- A run costs more tokens than a summarising engine.
- Two engines live side by side until alert analysis and discovery move.
