# HolmesGPT trial

Does HolmesGPT find the cause, with evidence, on a question Basile failed, using the same model and the
same sources? Run on the simulator here, then on the real sources at work.

## At work

1. Install: `pipx install holmesgpt` (Python 3.10 to 3.13), or their Docker image.
2. Copy `work.yaml` to `~/.holmes/config.yaml` and replace every `<...>`. Keep the `-mcp` suffix of the
   server names. Use read-only accounts.
3. Set the model and the keys, in fish (PowerShell: `$env:NAME = "value"`):

   ```fish
   set -x OPENAI_API_BASE "https://<gateway>/v1"
   set -x OPENAI_API_KEY "<key>"
   set -x VM_MCP_TOKEN "<token>"
   set -x ELK_MCP_TOKEN "<token>"
   set -x AZURE_MCP_TOKEN "<token>"
   # only if the model's context window is not 200,000 tokens
   set -x OVERRIDE_MAX_CONTENT_SIZE 128000
   ```

4. Check that every source is loaded before judging an answer. The log must show
   `✅ Toolset victoriametrics-mcp`, `✅ Toolset elk-mcp` and `✅ Toolset azure-mcp`:

   ```fish
   holmes ask "List the names of your tools, by server. Call nothing." --model="openai/<model>" --no-interactive --bash-always-deny --refresh-toolsets
   ```

5. Ask the question Basile failed, word for word:

   ```fish
   holmes ask "<question>" --model="openai/<model>" --no-interactive --bash-always-deny --refresh-toolsets --json-output-file=run-a.json
   ```

6. Ask it again with your knowledge: one page of `is-overview.md` and one or two real runbooks in
   `skills/<name>/SKILL.md`, on the model of `skills/example`:

   ```fish
   holmes ask "<question>" --model="openai/<model>" --no-interactive --bash-always-deny --refresh-toolsets --file=is-overview.md --json-output-file=run-b.json
   ```

Always keep both options:

- `--bash-always-deny`: during the trial the model tried to list environment variables, where the keys are.
- `--refresh-toolsets`: without it HolmesGPT 0.50.0 crashes on the second run with the same config
  (`'dict' object has no attribute 'builtin_allowlist'`).

HolmesGPT downloads a model catalogue from `raw.githubusercontent.com` at startup. Its telemetry is off by
default.

The filled files and the answers stay at work.

## Basile's new agent, on the same question

On this branch a question runs on a new, small loop (`crates/agent`): the model calls the sources directly,
several at a time, and reads what they return.

1. Deploy this branch on a test instance, migrations included (`0028` is new). In the settings page, reset
   the values you changed before: a stored value wins over the defaults.
2. Set **Model context window** to the real window of your model, in tokens (128,000 by default). Set
   `LLM_MAX_TOKENS` if the model accepts less than 16,384 output tokens.
3. On the **Sources** page, check that the read tools of each source are enabled. A tool whose gateway drops
   the `readOnlyHint` annotation is classed as a write tool, and the agent never sees it.
4. On the **Map** page, under **Instructions per source**, write a few lines for each source: index and
   label names, tenants, environments, traps. Only confirmed instructions are read.
5. Ask the question that failed, word for word, with the same sources enabled.
6. If it fails, note where: a tool missing from its calls, an error it could not get past, a result it
   misread, or a conclusion drawn too early or too late.

## Score

One line per question and per tool (Basile, opencode, HolmesGPT without and with knowledge):

| Correct cause | Claims backed by a real log, metric or resource | Invented claims | Useful lead if no cause | Would you use it on call? |
|---|---|---|---|---|
| yes / partly / no | all / some / none | number | yes / no | yes / no |

## On the simulator

`ask.sh` runs one investigation and keeps its output in `out/`, which is not committed; `grade.py` applies
the answer keys of `dev/sim`.

Results on 2026-12-24, `kopia-timeout` with bad labels and 200 unrelated services (`--dirt 2 --scale 4`),
local model `glimmer`: HolmesGPT without runbook scored 9/9 in 2 runs out of 2. Basile, same data and model:
chat 0 and 1/10, full analysis 10/10 twice. Do not read Basile's full analysis score as a real-life result:
it was tuned on this scenario and has recipes for these two sources, and at work it found nothing relevant.

The new agent against HolmesGPT, same data and model, all graded by `grade.py` (maximum 9):

| Scenario | Agent | Scores | Source calls | Seconds |
|---|---|---|---|---|
| `kopia-timeout` | Basile | 9, 9, 9 | 68, 34, 33 | 447, 222, 68 |
| `kopia-timeout` | HolmesGPT, two runs without and two with a runbook | 9, 9, 9, 9 | 32, 36, 44, 27 | not compared |
| `immich-disk-full` | Basile | 9, 7, 9 | 43, 59, 55 | 47, 66, 66 |
| `immich-disk-full` | HolmesGPT | 7, 9, 7 | 46, 54, 45 | 67, 67, 56 |

- Every run found the cause. A 7 on `immich-disk-full` means the answer does not name the library scan that
  started as the disk began to fill: both agents miss it at times.
- `sim.py` gave the second `kopia-timeout` run 5/10: it wants the word "systemd" in the summary or root cause
  section, where `grade.py` reads the whole answer. The answer does give the 6 h timeout during the Proton copy.
- One Basile answer on `immich-disk-full` says there is no disk metric, when the volume metrics exist: it had
  searched for "disk" and "filesystem" only.
- The previous engine scored 3/10 in 2 runs out of 2 on `kopia-timeout`, without being told of the two log tenants.

Two simulated scenarios and few runs: the new agent is level with HolmesGPT here, which says nothing yet about
real sources.
