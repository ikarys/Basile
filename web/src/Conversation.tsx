import { useCallback, useEffect, useRef, useState, type FormEvent, type ReactNode } from "react";
import {
  HttpError,
  askableTeams,
  cancelCase,
  fetchCase,
  fetchConnectors,
  fetchEvidence,
  followUp,
  openCase,
  type CaseDetail,
  type Connector,
  type EvidenceView,
  type Me,
  type RunView,
  type StepView,
} from "./api";
import { Answer } from "./Answer";
import { CaseBar, EvidenceAdmission, LeadsPanel } from "./Leads";
import { useI18n } from "./i18n";
import type { Messages } from "./i18n/en";
import { RailSection, SideRail } from "./SideRail";

const MAX_CHARS = 4000;
const TERMINAL = ["succeeded", "failed", "cancelled", "budget_exhausted"];

// Below Tailwind's lg breakpoint the panel overlays the composer, so it must not open by itself.
function initialTab(id: string | null): string | null {
  return id === null && window.matchMedia("(min-width: 64rem)").matches ? "connectors" : null;
}
const STATUS_TONE: Record<string, string> = {
  queued: "border-rule text-drift",
  running: "border-signal/60 text-signal",
  succeeded: "border-up/60 text-up",
  failed: "border-down/60 text-down",
  cancelled: "border-rule text-drift",
  budget_exhausted: "border-down/60 text-down",
};
const ALERT = "rounded-md border border-down/40 bg-down/10 px-3 py-2 text-[13px] text-fog";
const PRE =
  "mt-2 max-h-96 overflow-auto whitespace-pre-wrap break-words rounded-md border border-rule bg-harbor p-3 text-[13px] text-fog";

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

const mergeSteps = (current: StepView[], incoming: StepView[]) => {
  const bySeq = new Map(current.map((s) => [s.seq, s]));
  for (const step of incoming) bySeq.set(step.seq, step);
  return [...bySeq.values()].sort((a, b) => a.seq - b.seq);
};

const questionStep = (steps: StepView[]) => steps.find((s) => s.kind === "question");
const RESULT_KINDS = ["tool_result", "repeat", "rejected", "tool_error", "memory"];

/** One short phrase for a memory step, read from the JSON text the model got back. */
function memorySummary(step: StepView, c: Messages["caseView"]): string {
  let data: Record<string, unknown>;
  try {
    data = JSON.parse(step.text ?? "") as Record<string, unknown>;
  } catch {
    return c.memoryDone;
  }
  const { stored, refused, aliases, notes } = data;
  const reasons = (Array.isArray(refused) ? refused : []).map((r) => String((r as { reason?: unknown }).reason ?? ""));
  if (typeof refused === "string") return c.memoryRefused(refused);
  if (step.name === "memory_propose" && typeof stored === "number") {
    return reasons.length > 0 ? `${c.memoryStored(stored)}, ${c.memoryRefused(reasons.join("; "))}` : c.memoryStored(stored);
  }
  if (stored !== undefined) return c.memoryRemembered;
  if (data.rejected !== undefined) return c.memoryForgotten;
  if (data.missed !== undefined) return c.memoryMissed;
  if (Array.isArray(aliases) && Array.isArray(notes)) return c.memoryResults(aliases.length + notes.length);
  return c.memoryDone;
}

function Icon({ children }: { children: ReactNode }) {
  return (
    <svg width="18" height="18" viewBox="0 0 16 16" fill="none" aria-hidden="true" stroke="currentColor" strokeWidth="1.25" strokeLinecap="round" strokeLinejoin="round">
      {children}
    </svg>
  );
}
const PlugIcon = () => (
  <Icon>
    <path d="M6 2v3M10 2v3M4 5h8v2.5a4 4 0 0 1-8 0V5ZM8 11.5V14" />
  </Icon>
);
const SourcesIcon = () => (
  <Icon>
    <path d="M3 3.5h7l3 3v6H3v-9ZM10 3.5v3h3" />
  </Icon>
);
const LeadsIcon = () => (
  <Icon>
    <path d="M2.5 8h4M6.5 8l3-4.5h4M6.5 8l3 4.5h4M13.5 3.5l-1.5-1M13.5 12.5l-1.5 1" />
  </Icon>
);
const TimelineIcon = () => (
  <Icon>
    <path d="M5 3v10M5 4h7M5 8h5M5 12h6" />
  </Icon>
);

/** The answer of a finished turn as a standalone Markdown report, citations numbered like on screen. */
function downloadReport(question: string, run: RunView, evidence: EvidenceView[], c: Messages["caseView"]) {
  const number = (id: number) => evidence.findIndex((e) => e.id === id) + 1;
  const body = (run.conclusion ?? "").replace(/\[E-(\d+)\]/g, (_, raw: string) => `[${number(Number(raw)) || `E-${raw}`}]`);
  const sources = evidence.map(
    (e, i) => `${i + 1}. ${e.source} · ${e.tool} · ${e.collected_at} · \`${JSON.stringify(e.arguments)}\``,
  );
  const text = [`# ${question}`, "", `${run.created_at}`, "", body, "", `## ${c.sources}`, "", ...sources, ""].join("\n");
  const link = document.createElement("a");
  link.href = URL.createObjectURL(new Blob([text], { type: "text/markdown" }));
  link.download = `basile-report-${run.id.slice(0, 8)}.md`;
  link.click();
  setTimeout(() => URL.revokeObjectURL(link.href), 0);
}

/** One tool call of a turn with what became of it, matched through the shared call id. */
function CallLine({ call, result }: { call: { name: string; arguments: unknown }; result: StepView | undefined }) {
  const { t, formatNumber } = useI18n();
  const c = t.caseView;
  let outcome: string = c.outcomePending;
  if (result?.kind === "tool_result") outcome = c.outcomeResult(formatNumber(result.raw_chars ?? 0));
  else if (result?.kind === "repeat") outcome = c.outcomeRepeat;
  else if (result?.kind === "rejected") outcome = c.outcomeRejected(result.reason ?? "");
  else if (result?.kind === "tool_error") outcome = c.outcomeError(result.message ?? "");
  else if (result?.kind === "memory") outcome = memorySummary(result, c);
  return (
    <li className="py-1 text-[13px]">
      <span className="font-medium text-fog">{call.name}</span>{" "}
      <code className="break-all text-drift">{JSON.stringify(call.arguments)}</code>
      <span className="block text-drift">{outcome}</span>
    </li>
  );
}

function Turn({
  run,
  steps,
  evidence,
  onCite,
}: {
  run: RunView;
  steps: StepView[];
  evidence: EvidenceView[];
  onCite: (evidenceId: number) => void;
}) {
  const { t, formatNumber } = useI18n();
  const c = t.caseView;
  const running = !TERMINAL.includes(run.status);
  const calls = steps.flatMap((s) => (s.kind === "assistant" ? (s.tool_calls ?? []) : []));
  const results = new Map(
    steps.filter((s) => RESULT_KINDS.includes(s.kind) && s.call_id !== undefined).map((s) => [s.call_id, s]),
  );
  const pending = calls.filter((call) => !results.has(call.id));
  // `used.seconds` is the budget clock, read before each model call, so it misses the final answer.
  const lastStep = steps.length > 0 ? steps[steps.length - 1].created_at : run.created_at;
  const seconds = Math.max(0, Math.round((Date.parse(lastStep) - Date.parse(run.created_at)) / 1000));
  const sourceNumber = (id: number) => {
    const index = evidence.findIndex((e) => e.id === id);
    return index < 0 ? undefined : index + 1;
  };
  const turnEnd = run.status === "budget_exhausted"
    ? c.budgetHit(c.budgetLimits[budgetLimit(run)])
    : Object.hasOwn(c.turnEnded, run.status)
      ? c.turnEnded[run.status as keyof typeof c.turnEnded]
      : null;

  return (
    <div className="space-y-4">
      <div className="ml-auto max-w-[85%] whitespace-pre-wrap break-words rounded-xl border border-rule bg-deck-2 px-4 py-3 text-sm">
        {questionStep(steps)?.text}
      </div>
      <div className="max-w-[95%] rounded-xl border border-rule bg-deck/40 px-4 py-3">
        {running ? (
          <p role="status" className="text-sm text-drift">
            {pending.length > 0 ? c.querying(pending[pending.length - 1].name) : c.thinking}
          </p>
        ) : (
          <>
            {run.conclusion !== null && (
              <Answer
                text={run.conclusion}
                sourceNumber={sourceNumber}
                unsupported={run.unsupported_citations ?? []}
                onCite={onCite}
              />
            )}
            {run.conclusion !== null && (
              <button
                type="button"
                onClick={() => downloadReport(questionStep(steps)?.text ?? "", run, evidence, c)}
                className="mt-3 rounded-md border border-rule px-3 py-1 text-[13px] text-fog hover:bg-deck"
              >
                {c.downloadReport}
              </button>
            )}
            {turnEnd !== null && (
              <p className="mt-2 flex items-center gap-2 text-sm text-drift">
                <StatusBadge status={run.status} />
                {turnEnd}
              </p>
            )}
          </>
        )}
        <details className="mt-3 border-t border-rule pt-2">
          <summary className="cursor-pointer text-[13px] text-drift">
            {c.turnSummary(
              c.toolCalls(calls.length),
              formatNumber(seconds),
              formatNumber(run.used.tokens, { notation: "compact", maximumFractionDigits: 1 }),
            )}
          </summary>
          {calls.length === 0 ? (
            <p className="mt-1 text-[13px] text-drift">{c.noCalls}</p>
          ) : (
            <ul className="mt-1">
              {calls.map((call) => (
                <CallLine key={call.id} call={call} result={results.get(call.id)} />
              ))}
            </ul>
          )}
        </details>
      </div>
    </div>
  );
}

function Source({
  item,
  number,
  admission,
}: {
  item: EvidenceView;
  number: number;
  admission: ReactNode;
}) {
  const { t, formatNumber, errorMessage } = useI18n();
  const [raw, setRaw] = useState<string | null>(null);
  const [open, setOpen] = useState(false);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const rejected = item.admission === "rejected";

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
    <li id={`source-${item.id}`} className="scroll-mt-2 border-t border-rule py-2 first:border-t-0">
      <div className="flex flex-wrap items-center gap-x-2 gap-y-1 text-[13px]">
        <span className="rounded bg-signal/15 px-1 text-xs font-semibold text-signal">{number}</span>
        <span className="font-medium">{item.source}</span>
        <span className="text-drift">{item.tool}</span>
        {rejected && <span className="text-down">{t.leads.rejectedBadge}</span>}
      </div>
      <div className={rejected ? "line-through opacity-60" : undefined}>
        <code className="mt-1 block break-all text-[13px] text-drift">{JSON.stringify(item.arguments)}</code>
        <p className="mt-1 line-clamp-3 whitespace-pre-wrap break-words text-[13px] text-fog">{item.compact}</p>
      </div>
      <p className="mt-1 text-[13px] text-drift">
        {t.caseView.chars(formatNumber(item.raw_chars))}
        {item.truncated ? ` (${t.caseView.truncated})` : ""}
      </p>
      <button
        type="button"
        onClick={toggle}
        aria-expanded={open}
        disabled={busy}
        className="mt-1 rounded-md border border-rule px-2 py-0.5 text-[13px] text-fog hover:bg-deck-2 disabled:opacity-50"
      >
        {busy ? t.caseView.loadingRaw : open ? t.caseView.hideRaw : t.caseView.viewRaw}
      </button>
      {admission}
      {open && raw !== null && <pre className={PRE}>{raw}</pre>}
      {error && (
        <p role="alert" className="mt-2 text-[13px] text-down">
          {error}
        </p>
      )}
    </li>
  );
}

function SourcesPanel({
  runs,
  steps,
  evidence,
  admission,
}: {
  runs: RunView[];
  steps: Record<string, StepView[]>;
  evidence: EvidenceView[];
  admission: (item: EvidenceView) => ReactNode;
}) {
  const { t } = useI18n();
  if (evidence.length === 0) return <p className="text-sm text-drift">{t.caseView.noSources}</p>;
  return (
    <div>
      {runs.map((run) => {
        const items = evidence.filter((e) => e.run_id === run.id);
        if (items.length === 0) return null;
        const question = Array.from(questionStep(steps[run.id] ?? run.steps)?.text ?? "")
          .slice(0, 80)
          .join("");
        return (
          <RailSection key={run.id} title={question} count={items.length} defaultOpen>
            <ul>
              {items.map((item) => (
                <Source key={item.id} item={item} number={evidence.indexOf(item) + 1} admission={admission(item)} />
              ))}
            </ul>
          </RailSection>
        );
      })}
    </div>
  );
}

type TimelineEntry = { key: string; at: string; label: string };

function timelineOf(
  runs: RunView[],
  steps: Record<string, StepView[]>,
  connectorNames: (ids: string[]) => string,
  c: ReturnType<typeof useI18n>["t"]["caseView"],
): TimelineEntry[] {
  return runs.flatMap((run) => {
    const own = steps[run.id] ?? run.steps;
    const entries: TimelineEntry[] = own.flatMap((step): TimelineEntry[] => {
      const key = `${run.id}-${step.seq}`;
      const entry = (label: string, suffix = ""): TimelineEntry => ({ key: key + suffix, at: step.created_at, label });
      switch (step.kind) {
        case "question":
          return [
            entry(
              step.connectors && step.connectors.length > 0
                ? c.askedWith(connectorNames(step.connectors))
                : c.askedWithout,
            ),
          ];
        case "assistant":
          return (step.tool_calls ?? []).map((call) => entry(c.called(call.name), `-${call.id}`));
        case "rejected":
          return [entry(c.rejected(step.name ?? ""))];
        case "tool_error":
          return [entry(c.failed(step.name ?? ""))];
        case "memory":
          return [entry(`${step.name ?? ""}: ${memorySummary(step, c)}`)];
        case "conclusion":
          return [entry(c.answered)];
        default:
          return [];
      }
    });
    const ending =
      run.status === "cancelled" ? c.endedCancelled
      : run.status === "failed" ? c.endedFailed
      : run.status === "budget_exhausted" ? c.endedBudget
      : null;
    if (ending !== null && own.length > 0) {
      entries.push({ key: `${run.id}-end`, at: own[own.length - 1].created_at, label: ending });
    }
    return entries;
  });
}

/** The first budget dimension the run reached; tool calls when none shows (the final answer is not counted). */
function budgetLimit(run: RunView): "tool_calls" | "tokens" | "seconds" {
  const { used, budget } = run;
  if (used.tool_calls >= budget.max_tool_calls) return "tool_calls";
  if (used.tokens >= budget.max_tokens) return "tokens";
  if (used.seconds >= budget.max_seconds) return "seconds";
  return "tool_calls";
}

function ConnectorsPanel({
  available,
  selected,
  removed,
  onToggle,
  disabled,
  manageHref,
  onNavigate,
}: {
  available: Connector[] | null;
  selected: string[];
  removed: string[];
  onToggle: (id: string) => void;
  disabled: boolean;
  manageHref: string | null;
  onNavigate: (path: string) => void;
}) {
  const { t } = useI18n();
  if (available === null) return <p className="text-sm text-drift">{t.nav.loading}</p>;
  const notice =
    removed.length > 0 ? (
      <p role="status" className="mb-3 text-[13px] text-signal">
        {t.caseView.connectorsRemoved(removed.join(", "))}
      </p>
    ) : null;
  if (available.length === 0) {
    return (
      <div className="space-y-2 text-sm text-drift">
        {notice}
        <p>{t.caseView.noConnectors}</p>
        {manageHref !== null && (
          <a
            href={manageHref}
            onClick={(event) => {
              event.preventDefault();
              onNavigate(manageHref);
            }}
            className="text-signal hover:underline"
          >
            {t.caseView.manageConnectors}
          </a>
        )}
      </div>
    );
  }
  return (
    <div>
      {notice}
      <p className="mb-3 text-[13px] text-drift">{t.caseView.connectorsHint}</p>
      <ul className="space-y-1">
        {available.map((connector) => {
          const on = selected.includes(connector.id);
          return (
            <li key={connector.id}>
              <label className="flex cursor-pointer items-center justify-between gap-3 rounded-md px-2 py-2 text-sm hover:bg-deck-2">
                <span className="break-all">{connector.name}</span>
                <input
                  type="checkbox"
                  role="switch"
                  checked={on}
                  disabled={disabled}
                  onChange={() => onToggle(connector.id)}
                  className="h-4 w-4 accent-signal"
                />
              </label>
            </li>
          );
        })}
      </ul>
    </div>
  );
}

export default function Conversation({
  me,
  id,
  onOpen,
}: {
  me: Me;
  id: string | null;
  onOpen: (path: string) => void;
}) {
  const { t, formatNumber, formatDate, errorMessage } = useI18n();
  const teams = askableTeams(me);
  const [pickedTeam, setPickedTeam] = useState(teams[0]?.team_id ?? "");
  const [detail, setDetail] = useState<CaseDetail | null>(null);
  const [steps, setSteps] = useState<Record<string, StepView[]>>({});
  const [available, setAvailable] = useState<Connector[] | null>(null);
  const [selected, setSelected] = useState<string[]>([]);
  const [removed, setRemoved] = useState<string[]>([]);
  const [question, setQuestion] = useState("");
  const [busy, setBusy] = useState(false);
  const [cancelling, setCancelling] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [tab, setTab] = useState<string | null>(initialTab(id));
  const [focusSource, setFocusSource] = useState<number | null>(null);
  // Only the newest fetch may land; a slow older one must not undo the `end` refetch.
  const latest = useRef(0);
  const knownEvidence = useRef(new Set<number>());
  const thread = useRef<HTMLDivElement>(null);

  const teamId = detail?.case.team_id ?? pickedTeam;
  const runs = detail?.runs ?? [];
  const latestRun = runs.length > 0 ? runs[runs.length - 1] : null;
  const streamRun = latestRun !== null && !TERMINAL.includes(latestRun.status) ? latestRun.id : null;
  const discovery = detail?.case.kind === "discovery";
  const canAsk = !discovery && teams.some((m) => m.team_id === teamId);
  const evidence = detail?.evidence ?? [];
  const closed = detail !== null && detail.case.status !== "open";

  const refresh = useCallback(() => {
    if (id === null) return Promise.resolve(null);
    const ticket = ++latest.current;
    return fetchCase(id).then(
      (next) => {
        if (ticket !== latest.current) return null;
        knownEvidence.current = new Set(next.evidence.map((e) => e.id));
        setDetail(next);
        setSteps((current) =>
          Object.fromEntries(next.runs.map((run) => [run.id, mergeSteps(current[run.id] ?? [], run.steps)])),
        );
        return next;
      },
      (failure) => {
        if (ticket === latest.current) setError(errorMessage(failure));
        return null;
      },
    );
    // errorMessage changes with the locale only; refetching then would be noise.
  }, [id]);

  useEffect(() => {
    latest.current++;
    knownEvidence.current = new Set();
    setDetail(null);
    setSteps({});
    setError(null);
    setSelected([]);
    setRemoved([]);
    setTab(initialTab(id));
    void refresh().then((first) => {
      const last = first?.runs[first.runs.length - 1];
      if (last) setSelected(questionStep(last.steps)?.connectors ?? []);
    });
  }, [id, refresh]);

  // A new question starts with every source the team has; a follow-up keeps the previous choice.
  useEffect(() => {
    if (id === null && available !== null) setSelected(available.map((a) => a.id));
  }, [id, available]);

  useEffect(() => {
    if (streamRun === null || id === null) return;
    // Ids already asked for, so a replayed burst of tool results costs one refetch per new row.
    const requested = new Set<number>();
    // The browser reconnects by itself and resends Last-Event-ID; merging by seq absorbs replays.
    const source = new EventSource(
      `/api/cases/${encodeURIComponent(id)}/events?run=${encodeURIComponent(streamRun)}`,
    );
    source.onmessage = (event) => {
      try {
        const step = JSON.parse(event.data) as StepView;
        setSteps((current) => ({ ...current, [streamRun]: mergeSteps(current[streamRun] ?? [], [step]) }));
        const row = step.evidence_id;
        if (step.kind === "tool_result" && row !== undefined && !knownEvidence.current.has(row) && !requested.has(row)) {
          requested.add(row);
          void refresh();
        }
      } catch {
        // A frame that is not a step view is ignored; the final refetch is authoritative.
      }
    };
    source.addEventListener("end", () => {
      source.close();
      void refresh();
    });
    // Transient errors reconnect natively; CLOSED means the browser gave up (401, 403, 404).
    source.onerror = () => {
      if (source.readyState === EventSource.CLOSED) setError(t.caseView.streamLost);
    };
    return () => source.close();
    // t changes with the locale only; reopening the stream then would be noise.
  }, [id, streamRun, refresh]);

  useEffect(() => {
    if (!canAsk) return setAvailable([]);
    const controller = new AbortController();
    setAvailable(null);
    fetchConnectors(teamId, controller.signal).then(setAvailable, (failure) => {
      if (controller.signal.aborted) return;
      setAvailable([]);
      setError(errorMessage(failure));
    });
    return () => controller.abort();
  }, [teamId, canAsk]);

  // A chosen connector the team no longer has is turned off visibly, never dropped at submit.
  useEffect(() => {
    if (available === null) return;
    const gone = selected.filter((s) => !available.some((a) => a.id === s));
    if (gone.length === 0) return;
    setSelected((current) => current.filter((s) => !gone.includes(s)));
    setRemoved((current) => [...new Set([...current, ...gone])]);
  }, [available, selected]);

  useEffect(() => {
    if (focusSource === null || tab !== "sources") return;
    const target = document.getElementById(`source-${focusSource}`);
    target?.closest("details")?.setAttribute("open", "");
    target?.scrollIntoView({ block: "nearest" });
    setFocusSource(null);
  }, [focusSource, tab]);

  const progress = latestRun === null ? 0 : (steps[latestRun.id]?.length ?? 0);
  useEffect(() => {
    thread.current?.scrollTo({ top: thread.current.scrollHeight });
  }, [runs.length, progress, latestRun?.status]);

  // Same unit as the server's limit: characters, not UTF-16 units.
  const length = Array.from(question.trim()).length;
  const valid = length >= 1 && length <= MAX_CHARS && canAsk && streamRun === null && available !== null && !closed;

  const submit = async (event?: FormEvent) => {
    event?.preventDefault();
    if (!valid || busy) return;
    setBusy(true);
    setError(null);
    const connectors = [...selected].sort();
    try {
      if (id === null) {
        const opened = await openCase(me.csrf_token, teamId, question.trim(), connectors);
        setQuestion("");
        onOpen(`/cases/${encodeURIComponent(opened.id)}`);
      } else {
        await followUp(me.csrf_token, id, question.trim(), connectors);
        setQuestion("");
        await refresh();
      }
    } catch (failure) {
      setError(errorMessage(failure));
      if (failure instanceof HttpError && failure.status === 409) void refresh();
    } finally {
      setBusy(false);
    }
  };

  const cancel = async () => {
    if (id === null) return;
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

  const connectorNames = (ids: string[]) =>
    ids.map((connector) => available?.find((a) => a.id === connector)?.name ?? connector).join(", ");
  const cite = (evidenceId: number) => {
    setTab("sources");
    setFocusSource(evidenceId);
  };
  const manageHref =
    me.platform_admin || me.memberships.some((m) => m.team_id === teamId && m.role === "team_admin")
      ? "/mcp-tools"
      : null;

  if (id === null && teams.length === 0) {
    return (
      <div className="m-8 h-fit rounded-xl border border-rule bg-deck/40 p-6 text-sm text-drift">
        {t.ask.viewerOnly}
      </div>
    );
  }
  if (id !== null && detail === null) {
    return error ? (
      <p role="alert" className={`m-8 h-fit ${ALERT}`}>
        {t.caseView.loadError} {error}
      </p>
    ) : (
      <p className="m-8 text-sm text-drift">{t.nav.loading}</p>
    );
  }

  const timeline = timelineOf(runs, steps, connectorNames, t.caseView);
  const tabs = [
    ...(discovery
      ? []
      : [
    {
      id: "connectors",
      label: t.caseView.connectors,
      icon: <PlugIcon />,
      badge: selected.length,
      content: (
        <ConnectorsPanel
          available={available}
          selected={selected}
          removed={removed}
          disabled={streamRun !== null}
          onToggle={(connector) =>
            setSelected((current) =>
              current.includes(connector) ? current.filter((s) => s !== connector) : [...current, connector],
            )
          }
          manageHref={manageHref}
          onNavigate={onOpen}
        />
      ),
    },
    ]),
    {
      id: "sources",
      label: t.caseView.sources,
      icon: <SourcesIcon />,
      badge: evidence.length,
      content: (
        <SourcesPanel
          runs={runs}
          steps={steps}
          evidence={evidence}
          admission={(item) =>
            detail !== null && detail.rights.act && !closed ? (
              <EvidenceAdmission csrf={me.csrf_token} caseId={detail.case.id} item={item} onChanged={refresh} />
            ) : null
          }
        />
      ),
    },
    ...(discovery || detail === null
      ? []
      : [
          {
            id: "leads",
            label: t.leads.title,
            icon: <LeadsIcon />,
            badge: detail.leads.length,
            content: <LeadsPanel detail={detail} csrf={me.csrf_token} onChanged={refresh} onCite={cite} />,
          },
        ]),
    {
      id: "timeline",
      label: t.caseView.timeline,
      icon: <TimelineIcon />,
      content:
        timeline.length === 0 ? (
          <p className="text-sm text-drift">{t.caseView.noTimeline}</p>
        ) : (
          <ol className="ml-1.5 border-l border-rule">
            {timeline.map((entry) => (
              <li key={entry.key} className="relative pb-3 pl-5 text-[13px] last:pb-0">
                <span
                  aria-hidden="true"
                  className="absolute -left-[5px] top-1.5 h-2.5 w-2.5 rounded-full border-2 border-harbor bg-signal"
                />
                <time className="block text-xs text-drift">
                  {formatDate(entry.at, { hour: "2-digit", minute: "2-digit", second: "2-digit" })}
                </time>
                {entry.label}
              </li>
            ))}
          </ol>
        ),
    },
  ];

  return (
    <SideRail tabs={tabs} open={tab} onOpenChange={setTab}>
      <div className="flex h-full min-h-0 flex-col">
        {detail !== null && !discovery && (
          <CaseBar detail={detail} csrf={me.csrf_token} onChanged={refresh} />
        )}
        <div ref={thread} className="min-h-0 flex-1 overflow-y-auto px-6 py-6">
          <div className="mx-auto max-w-3xl space-y-6">
            {runs.length === 0 && (
              <div>
                <h1 className="font-display text-2xl">{t.ask.title}</h1>
                <p className="mt-1 max-w-2xl text-sm text-drift">{t.ask.description}</p>
              </div>
            )}
            {runs.map((run) => (
              <Turn
                key={run.id}
                run={run}
                steps={steps[run.id] ?? run.steps}
                evidence={evidence}
                onCite={cite}
              />
            ))}
          </div>
        </div>
        {discovery && (
          <p className="border-t border-rule px-6 py-4 text-center text-[13px] text-drift">{t.caseView.discoveryNotice}</p>
        )}
        {canAsk && (
          <form onSubmit={submit} className="border-t border-rule px-6 py-4">
            <div className="mx-auto max-w-3xl">
              {id === null && teams.length > 1 && (
                <label className="mb-3 block text-[13px] text-drift">
                  {t.ask.team}
                  <select
                    value={pickedTeam}
                    onChange={(e) => setPickedTeam(e.target.value)}
                    className="mt-1 block h-9 rounded-md border border-rule bg-harbor px-2 text-sm text-fog focus:border-signal"
                  >
                    {teams.map((team) => (
                      <option key={team.team_id} value={team.team_id}>
                        {team.team_name}
                      </option>
                    ))}
                  </select>
                </label>
              )}
              <label className="sr-only" htmlFor="question">
                {id === null ? t.ask.question : t.ask.followUp}
              </label>
              <textarea
                id="question"
                value={question}
                onChange={(e) => setQuestion(e.target.value)}
                onKeyDown={(e) => {
                  if (e.key === "Enter" && !e.shiftKey && !e.nativeEvent.isComposing) {
                    e.preventDefault();
                    void submit();
                  }
                }}
                placeholder={t.ask.placeholder}
                disabled={closed}
                rows={3}
                aria-describedby="question-count"
                className="w-full rounded-md border border-rule bg-harbor px-3 py-2 text-sm text-fog focus:border-signal"
              />
              {closed && <p className="mt-2 text-[13px] text-drift">{t.leads.closedNotice}</p>}
              <div className="mt-2 flex items-center justify-between gap-3">
                <span id="question-count" className={`text-[13px] ${length > MAX_CHARS ? "text-down" : "text-drift"}`}>
                  {t.ask.counter(formatNumber(length), formatNumber(MAX_CHARS))}
                </span>
                {streamRun !== null ? (
                  <button
                    type="button"
                    onClick={cancel}
                    disabled={cancelling}
                    className="rounded-md border border-rule px-4 py-1.5 text-sm text-fog hover:bg-deck disabled:opacity-50"
                  >
                    {cancelling ? t.ask.stopping : t.ask.stop}
                  </button>
                ) : (
                  <button
                    type="submit"
                    disabled={!valid || busy}
                    className="rounded-md bg-signal px-4 py-1.5 text-sm font-medium text-harbor hover:brightness-110 disabled:opacity-50"
                  >
                    {busy ? t.ask.sending : t.ask.send}
                  </button>
                )}
              </div>
              {error && (
                <p role="alert" className={`mt-3 ${ALERT}`}>
                  {error}
                </p>
              )}
            </div>
          </form>
        )}
      </div>
    </SideRail>
  );
}
