---
name: scheduled-job-failed
description: A scheduled job (backup, batch, sync) failed, was killed, or did not finish. Use for "the backup failed", "the batch did not run", or an alert on a stale last success.
---

## Goal

Say which run failed, at which step, and what stopped it.

## Workflow

1. **Bound the run**: find its start and its end in the logs. Compare its duration with earlier runs.
2. **Find what ended it**: read the last lines before the end, then the lines of the scheduler
   (systemd, Kubernetes, orchestrator) at the same second. An exit code alone is not a cause.
3. **Find the slow or failing step**: list the steps of the run with their durations.
4. **Check the next run**: did it succeed, or fail for another reason? Treat it separately.
5. **Check the last success**: say how old the last good result is.

## Conclude

Give the cause with the exact log line and its time, then what each later run did. If a step cannot be
checked, name the missing source.
