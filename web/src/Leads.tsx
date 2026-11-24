import { useEffect, useRef, useState, type FormEvent } from "react";
import {
  addLead,
  dismissLead,
  fetchProposals,
  rejectEvidence,
  restoreEvidence,
  setCaseStatus,
  type CaseDetail,
  type CaseStatus,
  type EvidenceView,
  type LeadView,
} from "./api";
import { useI18n } from "./i18n";
import { RailSection } from "./SideRail";

const TITLE_MAX = 200;
const REASON_MAX = 500;
const LEVEL_TONE: Record<string, string> = {
  hypothesis: "border-rule text-drift",
  low: "border-rule text-fog",
  medium: "border-signal/60 text-signal",
  high: "border-up/60 text-up",
};
const STATUS_TONE: Record<string, string> = {
  open: "border-rule text-drift",
  supported: "border-up/60 text-up",
  refuted: "border-down/60 text-down",
  dismissed: "border-rule text-drift",
  solved: "border-up/60 text-up",
  unsolved: "border-down/60 text-down",
  cold: "border-rule text-drift",
  archived: "border-rule text-drift",
};
const BUTTON = "rounded-md border border-rule px-2 py-0.5 text-[13px] text-fog hover:bg-deck-2 disabled:opacity-50";
const INPUT = "w-full rounded-md border border-rule bg-harbor px-2 py-1 text-[13px] text-fog focus:border-signal";
const ALERT = "text-[13px] text-down";

const Badge = ({ tone, title, children }: { tone: string; title?: string; children: string }) => (
  <span title={title} className={`inline-block rounded-full border px-2 py-0.5 text-xs ${tone}`}>{children}</span>
);

/** Runs a mutation, then refreshes the case; a failure shows as a translated message. */
function useAction(onChanged: () => Promise<unknown>) {
  const { errorMessage } = useI18n();
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const run = async (action: () => Promise<unknown>) => {
    setBusy(true);
    setError(null);
    try {
      await action();
      await onChanged();
      return true;
    } catch (failure) {
      setError(errorMessage(failure));
      return false;
    } finally {
      setBusy(false);
    }
  };
  return { busy, error, run };
}

function ReasonForm({
  busy,
  onSubmit,
  onCancel,
}: {
  busy: boolean;
  onSubmit: (reason: string) => void;
  onCancel: () => void;
}) {
  const { t } = useI18n();
  const [reason, setReason] = useState("");
  const submit = (event: FormEvent) => {
    event.preventDefault();
    if (reason.trim() !== "") onSubmit(reason.trim());
  };
  return (
    <form onSubmit={submit} className="mt-2 space-y-2">
      <label className="block text-[13px] text-drift">
        {t.leads.reason}
        <input
          value={reason}
          onChange={(e) => setReason(e.target.value)}
          maxLength={REASON_MAX}
          autoFocus
          className={`mt-1 ${INPUT}`}
        />
      </label>
      <div className="flex gap-2">
        <button type="submit" disabled={busy || reason.trim() === ""} className={BUTTON}>
          {busy ? t.leads.working : t.leads.confirm}
        </button>
        <button type="button" onClick={onCancel} className={BUTTON}>
          {t.leads.cancel}
        </button>
      </div>
    </form>
  );
}

/** Reject or restore control of one evidence row; the caller shows it only to users who may act. */
export function EvidenceAdmission({
  csrf,
  caseId,
  item,
  onChanged,
}: {
  csrf: string;
  caseId: string;
  item: EvidenceView;
  onChanged: () => Promise<unknown>;
}) {
  const { t } = useI18n();
  const { busy, error, run } = useAction(onChanged);
  const [asking, setAsking] = useState(false);
  return (
    <div className="mt-1">
      {item.admission === "rejected" ? (
        <button type="button" disabled={busy} onClick={() => void run(() => restoreEvidence(csrf, caseId, item.id))} className={BUTTON}>
          {t.leads.restore}
        </button>
      ) : asking ? (
        <ReasonForm
          busy={busy}
          onCancel={() => setAsking(false)}
          onSubmit={(reason) =>
            void run(() => rejectEvidence(csrf, caseId, item.id, reason)).then((ok) => ok && setAsking(false))
          }
        />
      ) : (
        <button type="button" onClick={() => setAsking(true)} className={BUTTON}>
          {t.leads.reject}
        </button>
      )}
      {error && (
        <p role="alert" className={`mt-1 ${ALERT}`}>
          {error}
        </p>
      )}
    </div>
  );
}

function Lead({
  lead,
  detail,
  csrf,
  onChanged,
  onCite,
}: {
  lead: LeadView;
  detail: CaseDetail;
  csrf: string;
  onChanged: () => Promise<unknown>;
  onCite: (evidenceId: number) => void;
}) {
  const { t } = useI18n();
  const l = t.leads;
  const { busy, error, run } = useAction(onChanged);
  const [asking, setAsking] = useState(false);
  const [retaining, setRetaining] = useState(false);
  const canRetain = detail.rights.close && detail.case.status === "open" && lead.status !== "refuted" && lead.status !== "dismissed";
  const canDismiss = detail.rights.act && detail.case.status === "open" && lead.status !== "dismissed";
  const forCount = lead.links.filter((k) => k.stance === "for").length;
  const againstCount = lead.links.length - forCount;
  const number = (id: number) => detail.evidence.findIndex((e) => e.id === id) + 1;
  const confidenceLines = [
    ...(lead.confidence.reasons.length > 0
      ? [`${l.confidenceCapped} ${lead.confidence.reasons.join(", ")}`]
      : []),
    ...(lead.confidence.raise.length > 0
      ? [`${l.confidenceWouldRise} ${lead.confidence.raise.join("; ")}`]
      : []),
    l.confidenceUncalibrated,
  ];
  return (
    <details className="border-t border-rule py-2 first:border-t-0">
      <summary className="cursor-pointer list-none text-[13px]">
        <span className="font-medium text-fog">{lead.title}</span>
        <span className="mt-1 flex flex-wrap items-center gap-1">
          <Badge tone={STATUS_TONE[lead.status]}>{l.statuses[lead.status]}</Badge>
          {lead.level !== null && <Badge tone={LEVEL_TONE[lead.level]}>{l.levels[lead.level]}</Badge>}
          <Badge
            tone="border-rule text-drift"
            title={confidenceLines.join("\n")}
          >
            {typeof lead.confidence.value === "number" ? `~${lead.confidence.value}%` : l.confidenceNotEstimable}
          </Badge>
          {lead.origin === "human" && lead.status === "open" && <Badge tone="border-rule text-drift">{l.humanLead}</Badge>}
          <span className="text-drift">{l.forAgainst(forCount, againstCount)}</span>
        </span>
      </summary>
      <div className="mt-2 space-y-1 text-[13px]">
        <p className="text-drift">{l.origins[lead.origin]}</p>
        {lead.status === "dismissed" && lead.reason !== null && (
          <p className="break-words text-drift">{l.dismissedBecause(lead.reason)}</p>
        )}
        {lead.links.length === 0 ? (
          <p className="text-drift">{l.noLinks}</p>
        ) : (
          <ul>
            {lead.links.map((link) => (
              <li key={link.evidence_id} className="flex items-center gap-2">
                <button
                  type="button"
                  onClick={() => onCite(link.evidence_id)}
                  className="rounded bg-signal/15 px-1 text-xs font-semibold text-signal hover:bg-signal/25"
                >
                  E-{number(link.evidence_id)}
                </button>
                <span className="text-drift">
                  {l.stances[link.stance]}, {l.strengths[link.strength]}
                </span>
              </li>
            ))}
          </ul>
        )}
        {canRetain && (
          <button type="button" onClick={() => setRetaining(true)} className={`mr-2 ${BUTTON}`}>
            {l.retain}
          </button>
        )}
        {retaining && (
          <CloseDialog detail={detail} csrf={csrf} onChanged={onChanged} onDismiss={() => setRetaining(false)} lead={lead.id} />
        )}
        {canDismiss &&
          (asking ? (
            <ReasonForm
              busy={busy}
              onCancel={() => setAsking(false)}
              onSubmit={(reason) =>
                void run(() => dismissLead(csrf, detail.case.id, lead.id, reason)).then((ok) => ok && setAsking(false))
              }
            />
          ) : (
            <button type="button" onClick={() => setAsking(true)} className={BUTTON}>
              {l.dismiss}
            </button>
          ))}
        {error && (
          <p role="alert" className={ALERT}>
            {error}
          </p>
        )}
      </div>
    </details>
  );
}

export function LeadsPanel({
  detail,
  csrf,
  onChanged,
  onCite,
}: {
  detail: CaseDetail;
  csrf: string;
  onChanged: () => Promise<unknown>;
  onCite: (evidenceId: number) => void;
}) {
  const { t } = useI18n();
  const l = t.leads;
  const { busy, error, run } = useAction(onChanged);
  const [title, setTitle] = useState("");
  const canAdd = detail.rights.act && detail.case.status === "open";
  const add = async (event: FormEvent) => {
    event.preventDefault();
    if (title.trim() === "") return;
    if (await run(() => addLead(csrf, detail.case.id, title.trim()))) setTitle("");
  };
  return (
    <div>
      {detail.ambiguous !== null && (
        <p role="status" className="mb-3 rounded-md border border-signal/40 bg-signal/10 px-3 py-2 text-[13px] text-fog">
          {l.ambiguous}
        </p>
      )}
      {detail.leads.length === 0 ? (
        <p className="text-sm text-drift">{l.empty}</p>
      ) : (
        <RailSection title={l.title} count={detail.leads.length} defaultOpen>
          {detail.leads.map((lead) => (
            <Lead key={lead.id} lead={lead} detail={detail} csrf={csrf} onChanged={onChanged} onCite={onCite} />
          ))}
        </RailSection>
      )}
      {canAdd && (
        <form onSubmit={add} className="mt-4 space-y-2">
          <label className="block text-[13px] text-drift">
            {l.addLabel}
            <input
              value={title}
              onChange={(e) => setTitle(e.target.value)}
              maxLength={TITLE_MAX}
              placeholder={l.addPlaceholder}
              className={`mt-1 ${INPUT}`}
            />
          </label>
          <button type="submit" disabled={busy || title.trim() === ""} className={BUTTON}>
            {busy ? l.working : l.add}
          </button>
          {error && (
            <p role="alert" className={ALERT}>
              {error}
            </p>
          )}
        </form>
      )}
    </div>
  );
}

export function CaseStatusBadge({ status }: { status: string }) {
  const { t } = useI18n();
  const known = Object.hasOwn(t.leads.caseStatuses, status);
  return (
    <Badge tone={STATUS_TONE[status] ?? "border-rule text-drift"}>
      {known ? t.leads.caseStatuses[status as keyof typeof t.leads.caseStatuses] : t.caseView.anotherStatus}
    </Badge>
  );
}

type Outcome = Exclude<CaseStatus, "open" | "archived">;
const OUTCOMES: Outcome[] = ["solved", "unsolved", "cold"];

function CloseDialog({
  detail,
  csrf,
  onChanged,
  onDismiss,
  lead,
}: {
  detail: CaseDetail;
  csrf: string;
  onChanged: () => Promise<unknown>;
  onDismiss: () => void;
  lead?: number;
}) {
  const { t } = useI18n();
  const l = t.leads;
  const { busy, error, run } = useAction(onChanged);
  const dialog = useRef<HTMLDialogElement>(null);
  const [outcome, setOutcome] = useState<Outcome>("solved");
  const [retained, setRetained] = useState(lead === undefined ? "" : String(lead));
  const live = detail.leads.filter((lead) => lead.status !== "refuted" && lead.status !== "dismissed");
  const needsLead = outcome === "solved";
  useEffect(() => dialog.current?.showModal(), []);
  const submit = async (event: FormEvent) => {
    event.preventDefault();
    const lead = outcome !== "cold" && retained !== "" ? Number(retained) : undefined;
    if (await run(() => setCaseStatus(csrf, detail.case.id, outcome, lead))) onDismiss();
  };
  return (
    <dialog
      ref={dialog}
      onClose={onDismiss}
      aria-labelledby="close-case-title"
      className="m-auto w-96 max-w-[calc(100%-2rem)] rounded-xl border border-rule bg-deck p-6 text-fog backdrop:bg-black/60"
    >
      <form onSubmit={submit} className="space-y-4">
        <h2 id="close-case-title" className="font-display text-base font-semibold">
          {l.closeTitle}
        </h2>
        <fieldset className="space-y-1">
          <legend className="mb-1 text-[13px] text-drift">{l.outcome}</legend>
          {OUTCOMES.map((value) => (
            <label key={value} className="flex items-center gap-2 text-sm">
              <input
                type="radio"
                name="outcome"
                checked={outcome === value}
                onChange={() => setOutcome(value)}
                className="accent-signal"
              />
              {l.caseStatuses[value]}
            </label>
          ))}
          <p className="pt-1 text-[13px] text-drift">{l.outcomeHelp[outcome]}</p>
        </fieldset>
        {outcome !== "cold" && (
          <label className="block text-[13px] text-drift">
            {l.retainedLead}
            <select
              value={retained}
              onChange={(e) => setRetained(e.target.value)}
              required={needsLead}
              className="mt-1 block h-9 w-full rounded-md border border-rule bg-harbor px-2 text-sm text-fog focus:border-signal"
            >
              <option value="">{needsLead ? l.pickLead : l.noRetained}</option>
              {live.map((lead) => (
                <option key={lead.id} value={lead.id}>
                  {lead.title}
                </option>
              ))}
            </select>
          </label>
        )}
        {error && (
          <p role="alert" className={ALERT}>
            {error}
          </p>
        )}
        <div className="flex justify-end gap-2">
          <button type="button" onClick={onDismiss} className={BUTTON}>
            {l.cancel}
          </button>
          <button
            type="submit"
            disabled={busy || (needsLead && retained === "")}
            className="rounded-md bg-signal px-3 py-1 text-[13px] font-medium text-harbor hover:brightness-110 disabled:opacity-50"
          >
            {busy ? l.working : l.close}
          </button>
        </div>
      </form>
    </dialog>
  );
}

/** Status of a team case with Close (open case) or Reopen (closed case), for who holds the right. */
export function CaseBar({
  detail,
  csrf,
  onChanged,
  onOpen,
}: {
  detail: CaseDetail;
  csrf: string;
  onChanged: () => Promise<unknown>;
  onOpen: (path: string) => void;
}) {
  const { t } = useI18n();
  const l = t.leads;
  const { busy, error, run } = useAction(onChanged);
  const [closing, setClosing] = useState<{ lead?: number } | null>(null);
  const [pending, setPending] = useState(0);
  useEffect(() => {
    const controller = new AbortController();
    // The badge is a hint; a failed fetch just leaves it hidden.
    fetchProposals({ status: "pending", caseId: detail.case.id }, controller.signal).then(
      (proposals) => setPending(proposals.length),
      () => setPending(0),
    );
    return () => controller.abort();
  }, [detail.case.id]);
  const isOpen = detail.case.status === "open";
  const archived = detail.case.status === "archived";
  const retained = detail.leads.find((lead) => lead.id === detail.case.retained_lead_id);
  // Only a closed case is archived and offered as a precedent to later investigations.
  const best = detail.leads
    .filter((lead) => lead.status !== "refuted" && lead.status !== "dismissed")
    .reduce<LeadView | undefined>(
      (top, lead) => (top === undefined || (lead.confidence.value ?? -1) > (top.confidence.value ?? -1) ? lead : top),
      undefined,
    );
  const suggest =
    detail.rights.close && isOpen && detail.runs.at(-1)?.status === "succeeded" && detail.ambiguous === null
      ? best
      : undefined;
  return (
    <div className="flex flex-wrap items-center gap-2 border-b border-rule px-6 py-2 text-[13px]">
      <CaseStatusBadge status={detail.case.status} />
      {retained && <span className="min-w-0 break-words text-drift">{l.retained(retained.title)}</span>}
      {pending > 0 && (
        <a
          href="/admin/proposals"
          onClick={(event) => {
            event.preventDefault();
            onOpen("/admin/proposals");
          }}
          className="rounded-full border border-signal/60 px-2 py-0.5 text-xs text-signal hover:bg-deck-2"
        >
          {t.proposals.pendingBadge(pending)}
        </a>
      )}
      {detail.rights.close && !archived && (
        <button
          type="button"
          disabled={busy}
          onClick={() => (isOpen ? setClosing({}) : void run(() => setCaseStatus(csrf, detail.case.id, "open")))}
          className={`ml-auto ${BUTTON}`}
        >
          {isOpen ? l.close : l.reopen}
        </button>
      )}
      {detail.rights.close && !isOpen && !archived && (
        <button
          type="button"
          disabled={busy}
          onClick={() => {
            if (window.confirm(l.archiveConfirm)) void run(() => setCaseStatus(csrf, detail.case.id, "archived"));
          }}
          className={BUTTON}
        >
          {l.archive}
        </button>
      )}
      {suggest && (
        <p className="flex w-full flex-wrap items-center gap-2 text-drift">
          <span className="min-w-0 break-words">{l.closeSuggestion(suggest.title)}</span>
          <button type="button" onClick={() => setClosing({ lead: suggest.id })} className={BUTTON}>
            {l.closeWithLead}
          </button>
        </p>
      )}
      {error && (
        <p role="alert" className={`w-full ${ALERT}`}>
          {error}
        </p>
      )}
      {closing && (
        <CloseDialog
          detail={detail}
          csrf={csrf}
          onChanged={onChanged}
          onDismiss={() => setClosing(null)}
          lead={closing.lead}
        />
      )}
    </div>
  );
}
