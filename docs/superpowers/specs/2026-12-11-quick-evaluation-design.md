# Quick evaluation: from nothing to a first investigation

Status: brainstorm in progress. The decisions of §3 are taken; the approach of §4 is proposed and not
yet approved; no design section has been presented. Nothing here is built.

## 1. Context

Simplifying the installation and configuration of basile is split in four subjects, each with its
own spec, in this order of priority:

1. **Quick evaluation** (this document): someone finds basile on GitHub and wants to see it work on
   their machine within minutes.
2. **First setup after install**: basile runs, the admin connects a model and sources and reaches a
   first investigation without reading the documentation.
3. **Enterprise install on Kubernetes**: secret, OIDC, ingress, migrations, with as few manual steps
   and traps as possible.
4. **Smaller configuration surface**: fewer variables, one source of truth, defaults that suffice.

## 2. What an evaluator goes through today

1. Clone the repository and install `just`.
2. `just compose-up`: the image is compiled from the sources. No image is published: there is no
   release workflow and no tag, although the Helm chart already points at `ghcr.io/ikarys/basile`.
3. `just compose-admin admin`: the password is typed twice on the command line.
4. Sign in and connect a model.
5. Land on an empty basile: no source, no data, nothing to investigate.

Step 5 is the real gap. The demo material exists (`just sim-up`, `dev/sim` with the scenarios
`kopia-timeout` and `immich-disk-full`, each with a planted incident and an answer key) but it is a
development tool and nothing links it to this path.

Other facts read in the repository:

- `dev/sim/sim.py` seeds VictoriaMetrics and VictoriaLogs with the standard library only, so the seed
  fits in a small container.
- `dev/sim/mcp.yaml` declares the two MCP servers of the scenarios (and a fake Opsgenie).
- Before an investigation the simulator does three things through the API, signed in with the dev
  login: it creates a team, allows read on each source (global policy, then team policy, after
  listing the tools to fill the catalogue), and opens the case with the question. An evaluator
  would have to do all three by hand.
- The dev login sits behind the `dev-auth` cargo feature and is absent from a release image. This
  stays as it is.
- `basile create-admin <username>` is the only way to create the first platform admin.
- The scenario questions are written in French; a public demo needs them in English.

## 3. Decisions taken

| question | decision |
|---|---|
| What the evaluator sees | A real investigation of a demo incident, run with their own model. One command starts basile and the demo sources with the incident planted; the only thing asked is the model (URL and key, in the UI). Without a model nothing is shown: a recorded investigation was considered and left out. |
| Where the image comes from | A published image on `ghcr.io/ikarys/basile`, so the demo needs neither a clone nor `just`. This needs a release workflow and a first release: both are done by the maintainer, the spec describes them and does not touch the CI. |
| First sign-in | A one-time setup link. While no admin exists the server logs a single-use URL (`/setup?token=...`) that opens a page creating the first admin in the browser; the demo prints it at the end of start-up. The token is random and single-use, and the route is absent once an admin exists. It also replaces `kubectl exec ... create-admin` for subjects 2 and 3. Fixed credentials were refused. |
| How the incident reaches the evaluator | A suggested question on the chat's first screen ("Immich returns HTTP 500 since this morning, why?"); one click opens the case and starts the investigation. An incoming demo alert is a possible second iteration. |

## 4. Approach proposed, to confirm

**Recommended: the first setup does what is needed, and the demo is only files.**

- The `/setup` page creates the first admin and their first team, of which they are a member. Every
  install needs it: today a new admin cannot investigate anything without a team.
- The sources file (`MCP_FILE`) gains two optional things: a source can be declared readable from
  the start, and the file can carry suggested questions with their sources.
- The demo is then a compose file (published image, Postgres, VictoriaMetrics, VictoriaLogs, their
  two MCP servers, a seed container) and a demo sources file. No demo mode in the server.

Considered and not recommended:

- A `DEMO=true` mode in the server: product code that serves only the demo, one more variable, and
  a switch that must never stay on in production.
- A provisioning container that calls the API like `sim.py`: it needs a way to sign in without a
  human, so either an admin API token that does not exist or a default credential.

## 5. Open points

- How the tool policy gets its default today (`crates/server/src/tool_toggles.rs`), and whether
  "readable from the start, declared in the file" fits without weakening it. Read is the limit:
  never write or destructive.
- Where suggested questions live and when the chat shows them (the team must have the sources).
- How the seed container knows the sources are ready, and what the evaluator sees while it runs.
- The time from the command to the first screen, to measure once an image exists.
- Security claims and tests for the setup link (token entropy, single use, expiry, absence of the
  route once an admin exists, behaviour with several replicas).

## 6. Next steps

1. Confirm or change the approach of §4.
2. Read the tool policy code and settle the first open point.
3. Present the design section by section, then complete this document and have it reviewed.
4. Implementation plan.
