# alert-sleuth

A shared platform of tools for SRE and ops teams. Each tool exists to cut time spent on run work: incident troubleshooting, alert noise, Jira RUN tickets, and finding the right runbook.

Status: rewrite in progress (Rust). The previous Python prototype is in the git history before this branch.

## Planned tools

| Tool | What it saves time on |
|---|---|
| Incidents | Troubleshooting: report with cited evidence, remediation, prevention, confidence level |
| Alert hygiene | Finding which alerts are useful, noisy, mistuned, or should be turned off |
| Jira RUN tickets | Sorting tickets and pre-analysing the important ones, posted as a Jira comment |
| Knowledge assistant | Answers from Confluence runbooks and TAD, with links to the source |

Tools developed in other repositories can be listed in the portal as external tools.

## Platform principles

- Runs as a container on Kubernetes, SSO login required, every action audited.
- Read-only on infrastructure, enforced by credentials. The only write is an opt-in, audited Jira comment.
- Models and MCP servers are reached through an OpenAI-compatible gateway (LiteLLM today), switchable by configuration.

## Development

```sh
just dev    # run the server on http://127.0.0.1:8080
just test
just lint
```
