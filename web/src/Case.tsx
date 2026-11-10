import { Fragment, useCallback, useEffect, useRef, useState } from "react";
import {
  HttpError,
  cancelCase,
  fetchCase,
  fetchEvidence,
  type CaseDetail,
  type EvidenceView,
  type Me,
  type RunView,
  type StepView,
} from "./api";
import { useI18n } from "./i18n";

const TERMINAL = ["succeeded", "failed", "cancelled", "budget_exhausted"];
const STATUS_TONE: Record<string, string> = {
  queued: "border-rule text-drift",
  running: "border-signal/60 text-signal",
  succeeded: "border-up/60 text-up",
  failed: "border-down/60 text-down",
  cancelled: "border-rule text-drift",
  budget_exhausted: "border-down/60 text-down",
};
const CARD = "rounded-xl border border-rule bg-deck/40 p-5";
const PRE = "mt-2 max-h-96 overflow-auto whitespace-pre-wrap break-words rounded-md border border-rule bg-harbor p-3 text-[13px] text-fog";

export function StatusBadge({ status }: { status: string }) {
  const { t } = useI18n();
  const known = Object.hasOwn(t.caseView.statuses, status);
  return (
    <span
      className={`inline-block rounded-full border px-2 py-0.5 text-xs ${STATUS_TONE[status] ?? "border-rule text-drift"}`}
    >
      {known ? t.caseView.statuses[status as keyof typeof t.caseView.statuses] : t.caseView.anotherStatus}
    </span>
  );
}

/**
 * Plain text where `[E-n]` becomes an anchor link. The text is split, never turned into HTML, and
 * only a pure digit run becomes a link target.
 */
function Conclusion({ text, unsupported }: { text: string; unsupported: number[] }) {
  const { t } = useI18n();
  return (
    <p className="whitespace-pre-wrap break-words text-sm leading-relaxed">
      {text.split(/(\[E-\d+\])/).map((part, index) => {
        const n = /^\[E-(\d+)\]$/.exec(part)?.[1];
        if (n === undefined || !Number.isSafeInteger(Number(n))) {
          return <Fragment key={index}>{part}</Fragment>;
        }
        return unsupported.includes(Number(n)) ? (
          <s key={index} title={t.caseView.unsupported} className="text-drift">
            {part}
          </s>
        ) : (
          <a key={index} href={`#evidence-${Number(n)}`} className="text-signal hover:underline">
            {part}
          </a>
        );
      })}
    </p>
  );
}

function BudgetBar({ run }: { run: RunView }) {
  const { t, formatNumber } = useI18n();
  const { used, budget } = run;
  const pairs = [
    [used.steps, budget.max_steps],
    [used.tool_calls, budget.max_tool_calls],
    [used.tokens, budget.max_tokens],
    [used.seconds, budget.max_seconds],
  ] as const;
  const pair = (u: number, max: number) => `${formatNumber(u)} / ${formatNumber(max)}`;
  // The run stops at whichever limit is hit first, so the bar shows the fullest one.
  const ratio = Math.min(1, Math.max(...pairs.map(([u, max]) => (max > 0 ? u / max : 0))));
  return (
    <div className="min-w-48">
      <div className="flex items-center justify-between text-[13px] text-drift">
        <span>{t.caseView.budget}</span>
        <span>{formatNumber(Math.round(ratio * 100))} %</span>
      </div>
      <div
        role="progressbar"
        aria-valuemin={0}
        aria-valuemax={100}
        aria-valuenow={Math.round(ratio * 100)}
        aria-label={t.caseView.budget}
        className="mt-1 h-1.5 overflow-hidden rounded-full bg-rule"
      >
        <div className={`h-full ${ratio >= 0.9 ? "bg-down" : "bg-signal"}`} style={{ width: `${ratio * 100}%` }} />
      </div>
      <p className="mt-1 text-[13px] text-drift">
        {t.caseView.budgetDetail(
          pair(used.steps, budget.max_steps),
          pair(used.tool_calls, budget.max_tool_calls),
          pair(used.tokens, budget.max_tokens),
          pair(used.seconds, budget.max_seconds),
        )}
      </p>
    </div>
  );
}

function StepRow({ step }: { step: StepView }) {
  const { t, formatNumber } = useI18n();
  const c = t.caseView;
  const name = step.name ?? "";
  const evidenceLink =
    step.evidence_id === undefined ? null : (
      <a href={`#evidence-${step.evidence_id}`} className="ml-2 text-signal hover:underline">
        E-{step.evidence_id}
      </a>
    );
  let body: React.ReactNode;
  switch (step.kind) {
    case "question":
    case "notice":
    case "conclusion":
      body = step.text;
      break;
    case "assistant":
      body = (
        <>
          {step.content}
          {step.tool_calls?.map((call, i) => (
            <span key={i} className="mt-1 block text-drift">
              {c.toolCalled(call.name)} <code className="break-all">{JSON.stringify(call.arguments)}</code>
            </span>
          ))}
        </>
      );
      break;
    case "tool_result":
      body = (
        <>
          {c.toolResult(name)}, {c.chars(formatNumber(step.raw_chars ?? 0))}
          {step.truncated ? ` (${c.truncated})` : ""}
          {evidenceLink}
        </>
      );
      break;
    case "repeat":
      body = (
        <>
          {c.repeat(name)}
          {evidenceLink}
        </>
      );
      break;
    case "rejected":
      body = c.rejected(name, step.reason ?? "");
      break;
    case "tool_error":
      body = c.toolError(name, step.message ?? "");
      break;
    default:
      body = null;
  }
  const kind = Object.hasOwn(c.kinds, step.kind) ? c.kinds[step.kind as keyof typeof c.kinds] : step.kind;
  return (
    <li className="border-t border-rule py-2 first:border-t-0">
      <span className="text-[13px] text-drift">{kind}</span>
      <div className="whitespace-pre-wrap break-words text-sm">{body}</div>
    </li>
  );
}

function Evidence({ item }: { item: EvidenceView }) {
  const { t, formatNumber, formatDate, errorMessage } = useI18n();
  const [raw, setRaw] = useState<string | null>(null);
  const [open, setOpen] = useState(false);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);

  const toggle = async () => {
    if (open) return setOpen(false);
    setOpen(true);
    if (raw !== null) return;
    setBusy(true);
    setError(null);
    try {
      setRaw((await fetchEvidence(item.id)).raw);
    } catch (failure) {
      setError(errorMessage(failure));
      setOpen(false);
    } finally {
      setBusy(false);
    }
  };

  return (
    <li id={`evidence-${item.id}`} className="scroll-mt-4 border-t border-rule py-3 first:border-t-0">
      <div className="flex flex-wrap items-center gap-x-3 gap-y-1">
        <span className="text-sm font-medium">E-{item.id}</span>
        <span className="text-[13px] text-drift">
          {item.source} · {item.tool} · {formatDate(item.collected_at)} ·{" "}
          {t.caseView.chars(formatNumber(item.raw_chars))}
          {item.truncated ? ` (${t.caseView.truncated})` : ""}
        </span>
        <button
          type="button"
          onClick={toggle}
          aria-expanded={open}
          disabled={busy}
          className="rounded-md border border-rule px-2 py-0.5 text-[13px] text-fog hover:bg-deck disabled:opacity-50"
        >
          {busy ? t.caseView.loadingRaw : open ? t.caseView.hideRaw : t.caseView.viewRaw}
        </button>
      </div>
      <details className="mt-1">
        <summary className="cursor-pointer truncate text-[13px] text-drift">
          {Array.from(item.compact.replace(/\s+/g, " ")).slice(0, 100).join("")}
        </summary>
        <pre className={PRE}>{item.compact}</pre>
      </details>
      {open && raw !== null && <pre className={PRE}>{raw}</pre>}
      {error && <p role="alert" className="mt-2 text-[13px] text-down">{error}</p>}
    </li>
  );
}

const mergeSteps = (current: StepView[], incoming: StepView[]) => {
  const bySeq = new Map(current.map((s) => [s.seq, s]));
  for (const step of incoming) bySeq.set(step.seq, step);
  return [...bySeq.values()].sort((a, b) => a.seq - b.seq);
};

export default function Case({ me, id }: { me: Me; id: string }) {
  const { t, errorMessage } = useI18n();
  const [detail, setDetail] = useState<CaseDetail | null>(null);
  const [steps, setSteps] = useState<StepView[]>([]);
  const [error, setError] = useState<string | null>(null);
  const [cancelling, setCancelling] = useState(false);
  const [live, setLive] = useState(false);
  // Only the newest fetch may land; a slow older one must not undo the `end` refetch.
  const latest = useRef(0);
  const knownEvidence = useRef(new Set<number>());

  const apply = useCallback((next: CaseDetail) => {
    knownEvidence.current = new Set(next.evidence.map((e) => e.id));
    setDetail(next);
    setSteps((current) => mergeSteps(current, next.steps));
    return next;
  }, []);

  useEffect(() => {
    const controller = new AbortController();
    let source: EventSource | null = null;
    setDetail(null);
    setSteps([]);
    setError(null);
    setLive(false);

    const load = () => {
      const ticket = ++latest.current;
      return fetchCase(id, controller.signal).then(
        (next) => {
          if (ticket === latest.current) apply(next);
          return next;
        },
        (failure) => {
          if (!controller.signal.aborted) setError(errorMessage(failure));
          return null;
        },
      );
    };
    const finish = () => void load();
    // Ids already asked for, so a replayed burst of tool results costs one refetch per new row.
    const requested = new Set<number>();

    load().then(
      (first) => {
        if (!first) return;
        if (TERMINAL.includes(first.run.status)) return;
        setLive(true);
        // The browser reconnects by itself and resends Last-Event-ID; merging by seq absorbs replays.
        source = new EventSource(`/api/cases/${encodeURIComponent(id)}/events`);
        source.onmessage = (event) => {
          try {
            const step = JSON.parse(event.data) as StepView;
            setSteps((current) => mergeSteps(current, [step]));
            // Evidence rows appear with their tool_result; the list must have them for the links.
            const row = step.evidence_id;
            if (step.kind === "tool_result" && row !== undefined && !knownEvidence.current.has(row) && !requested.has(row)) {
              requested.add(row);
              finish();
            }
          } catch {
            // A frame that is not a step view is ignored; the final refetch is authoritative.
          }
        };
        source.addEventListener("end", () => {
          source?.close();
          setLive(false);
          finish();
        });
        // Transient errors reconnect natively; CLOSED means the browser gave up (401, 403, 404).
        source.onerror = () => {
          if (source?.readyState === EventSource.CLOSED) {
            setLive(false);
            setError(t.caseView.streamLost);
          }
        };
      },
    );

    return () => {
      controller.abort();
      source?.close();
    };
    // errorMessage changes with the locale only; reopening the stream then would be noise.
  }, [id, apply]);

  const cancel = async () => {
    setCancelling(true);
    try {
      await cancelCase(me.csrf_token, id);
    } catch (failure) {
      // 409 means the run ended on its own; the stream's end event refreshes the page either way.
      if (!(failure instanceof HttpError && failure.status === 409)) setError(errorMessage(failure));
    } finally {
      setCancelling(false);
    }
  };

  if (error && !detail) {
    return (
      <p role="alert" className="rounded-md border border-down/40 bg-down/10 px-3 py-2 text-[13px] text-fog">
        {t.caseView.loadError} {error}
      </p>
    );
  }
  if (!detail) return <p className="text-sm text-drift">{t.nav.loading}</p>;

  const { run } = detail;
  const canCancel =
    live &&
    (run.status === "running" || run.status === "queued") &&
    me.memberships.some((m) => m.team_id === detail.case.team_id && m.role !== "viewer");

  return (
    <div className="space-y-5">
      <section className={CARD}>
        <div className="flex flex-wrap items-start justify-between gap-4">
          <div className="min-w-0 flex-1">
            <h1 className="text-[13px] uppercase tracking-wide text-drift">{t.caseView.question}</h1>
            <p className="mt-1 whitespace-pre-wrap break-words text-base">{detail.case.question}</p>
          </div>
          <div className="flex flex-col items-end gap-3">
            <StatusBadge status={run.status} />
            {canCancel && (
              <button
                type="button"
                onClick={cancel}
                disabled={cancelling}
                className="rounded-md border border-rule px-3 py-1.5 text-[13px] text-fog hover:bg-deck disabled:opacity-50"
              >
                {cancelling ? t.caseView.cancelling : t.caseView.cancel}
              </button>
            )}
          </div>
        </div>
        <div className="mt-4">
          <BudgetBar run={run} />
        </div>
        {error && (
          <p role="alert" className="mt-3 rounded-md border border-down/40 bg-down/10 px-3 py-2 text-[13px] text-fog">
            {error}
          </p>
        )}
      </section>

      {run.conclusion !== null && (
        <section className={CARD}>
          <h2 className="font-display text-lg">{t.caseView.conclusion}</h2>
          <div className="mt-2">
            <Conclusion text={run.conclusion} unsupported={run.unsupported_citations ?? []} />
          </div>
        </section>
      )}

      <section className={CARD}>
        <h2 className="font-display text-lg">{t.caseView.steps}</h2>
        {steps.length === 0 ? (
          <p className="mt-2 text-sm text-drift">{t.caseView.noSteps}</p>
        ) : (
          <ol className="mt-2" aria-live="polite">
            {steps.map((step) => (
              <StepRow key={step.seq} step={step} />
            ))}
          </ol>
        )}
      </section>

      <section className={CARD}>
        <h2 className="font-display text-lg">{t.caseView.evidence}</h2>
        {detail.evidence.length === 0 ? (
          <p className="mt-2 text-sm text-drift">{t.caseView.noEvidence}</p>
        ) : (
          <ul className="mt-2">
            {detail.evidence.map((item) => (
              <Evidence key={item.id} item={item} />
            ))}
          </ul>
        )}
      </section>
    </div>
  );
}
