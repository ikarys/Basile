import {
  useCallback,
  useEffect,
  useRef,
  useState,
  type FormEvent,
} from "react";
import {
  fetchAudit,
  type Me,
  type AuditEvent,
} from "./api";
import { useI18n } from "./i18n";
import type { Messages } from "./i18n/en";

function actionLabel(t: Messages, action: string, outcome: string): string {
  if (action === "auth.login" && outcome === "ok") return t.audit.signedIn;
  if (action === "auth.login" && outcome === "denied") return t.audit.signInRefused;
  if (action === "auth.logout") return t.audit.signedOut;
  if (action === "access.denied") return t.audit.accessDenied;
  if (action === "llm.test") return t.audit.modelTest;
  return action;
}

function ChevronIcon({ open }: { open: boolean }) {
  return (
    <svg
      width="12"
      height="12"
      viewBox="0 0 12 12"
      fill="none"
      aria-hidden="true"
      className={`h-3.5 w-3.5 text-drift transition-transform ${
        open ? "rotate-90" : ""
      }`}
    >
      <path
        d="M4 2l4 4-4 4"
        stroke="currentColor"
        strokeWidth="1.5"
        strokeLinecap="round"
        strokeLinejoin="round"
      />
    </svg>
  );
}

function ResultPill({ outcome }: { outcome: AuditEvent["outcome"] }) {
  const { t } = useI18n();

  if (outcome === "ok") {
    return (
      <span className="rounded-full bg-up/10 px-2 py-0.5 text-xs text-up">
        {t.audit.allowed}
      </span>
    );
  }

  if (outcome === "denied") {
    return (
      <span className="rounded-full bg-down/10 px-2 py-0.5 text-xs text-down">
        {t.audit.refused}
      </span>
    );
  }

  return (
    <span className="rounded-full bg-signal/10 px-2 py-0.5 text-xs text-signal">
      {t.audit.failed}
    </span>
  );
}

function EventRow({
  event,
  expanded,
  onToggle,
}: {
  event: AuditEvent;
  expanded: boolean;
  onToggle: () => void;
}) {
  const { t, formatDate } = useI18n();
  const date = new Date(event.at);

  const relativeAuditTime = (value: Date): string => {
    const now = new Date();
    const diff = now.getTime() - value.getTime();
    const seconds = Math.floor(diff / 1000);

    if (seconds < 60) return t.common.justNow;

    const minutes = Math.floor(seconds / 60);
    if (minutes < 60) return t.common.minutesAgo(minutes);

    const hours = Math.floor(minutes / 60);
    if (hours < 24) return t.common.hoursAgo(hours);
    if (hours < 48) return t.common.yesterday;

    return formatDate(value, {
      dateStyle: "medium",
      timeStyle: "short",
    });
  };

  return (
    <>
      <tr className="border-t border-rule hover:bg-deck/50">
        <td className="px-4 py-2.5">
          <button
            onClick={onToggle}
            aria-expanded={expanded}
            className="flex items-center gap-2 text-left"
            aria-label={t.audit.detailsFor(
              actionLabel(t, event.action, event.outcome),
            )}
          >
            <ChevronIcon open={expanded} />
            <span className="text-fog">{relativeAuditTime(date)}</span>
          </button>
        </td>
        <td className="max-w-[240px] px-4 py-2.5">
          <div className="truncate text-fog">{event.actor_name}</div>
          <div className="truncate text-[13px] text-drift">{event.actor}</div>
        </td>
        <td className="px-4 py-2.5 text-fog">
          {actionLabel(t, event.action, event.outcome)}
        </td>
        <td className="hidden max-w-[240px] truncate px-4 py-2.5 text-drift sm:table-cell">
          {event.target}
        </td>
        <td className="px-4 py-2.5">
          <ResultPill outcome={event.outcome} />
        </td>
      </tr>

      {expanded && (
        <tr className="border-t border-rule bg-harbor/40">
          <td colSpan={5} className="px-4 py-3">
            <pre className="whitespace-pre-wrap text-[12px] text-drift">
              {JSON.stringify(event.details, null, 2)}
            </pre>
            <p className="mt-2 text-[12px] text-unknown">
              {t.audit.eventId(String(event.id))}
            </p>
          </td>
        </tr>
      )}
    </>
  );
}

const PAGE_BUTTON = "rounded-md px-2 py-1 text-[13px] text-drift hover:text-fog disabled:opacity-50";

export default function Audit({ me }: { me: Me }) {
  const { t } = useI18n();
  const [events, setEvents] = useState<AuditEvent[]>([]);
  const [nextBeforeId, setNextBeforeId] = useState<number | null>(null);
  // The server pages by cursor, so going back replays the cursor that opened each page.
  const [cursors, setCursors] = useState<(number | undefined)[]>([undefined]);
  const [loading, setLoading] = useState(true);
  const [error, setError] = useState(false);
  const [expandedId, setExpandedId] = useState<number | null>(null);
  const [actorInput, setActorInput] = useState("");
  const [actionInput, setActionInput] = useState("");
  const [appliedActor, setAppliedActor] = useState("");
  const [appliedAction, setAppliedAction] = useState("");
  const controllerRef = useRef<AbortController | null>(null);

  const load = useCallback(
    async (beforeId?: number) => {
      controllerRef.current?.abort();

      const controller = new AbortController();
      controllerRef.current = controller;

      setLoading(true);
      setError(false);

      try {
        const data = await fetchAudit(
          {
            actor: appliedActor,
            action: appliedAction,
            before_id: beforeId,
            limit: 50,
          },
          controller.signal,
        );

        setEvents(data.events);
        setNextBeforeId(data.next_before_id);
      } catch (err) {
        if (err instanceof DOMException && err.name === "AbortError") {
          return;
        }

        setError(true);
      } finally {
        if (!controller.signal.aborted) {
          setLoading(false);
        }
      }
    },
    [appliedActor, appliedAction],
  );

  useEffect(() => {
    setCursors([undefined]);
    load(undefined);

    return () => {
      controllerRef.current?.abort();
    };
  }, [load]);

  const handleSubmit = (event: FormEvent) => {
    event.preventDefault();
    setAppliedActor(actorInput.trim());
    setAppliedAction(actionInput.trim());
    setExpandedId(null);
  };

  const handleClear = () => {
    setActorInput("");
    setActionInput("");
    setAppliedActor("");
    setAppliedAction("");
    setExpandedId(null);
  };

  const hasFilters = appliedActor !== "" || appliedAction !== "";

  return (
    <div>
      <header aria-label={t.audit.auditLogFor(me.name)}>
        <h1 className="font-display text-2xl tracking-tight">
          {t.audit.auditLog}
        </h1>
        <p className="mt-1 text-[13px] text-drift">
          {t.audit.auditLogDescription}
        </p>
      </header>

      <form
        onSubmit={handleSubmit}
        className="mt-6 flex flex-col gap-4 sm:flex-row sm:items-end"
      >
        <div className="flex-1">
          <label
            htmlFor="audit-actor"
            className="mb-1 block text-[13px] text-drift"
          >
            {t.audit.personLabel}
          </label>
          <input
            id="audit-actor"
            value={actorInput}
            onChange={(event) => setActorInput(event.target.value)}
            className="h-9 w-full rounded-md border border-rule bg-harbor px-3 text-sm focus:border-signal"
          />
        </div>

        <div className="flex-1">
          <label
            htmlFor="audit-action"
            className="mb-1 block text-[13px] text-drift"
          >
            {t.audit.actionFilterLabel}
          </label>
          <input
            id="audit-action"
            value={actionInput}
            onChange={(event) => setActionInput(event.target.value)}
            className="h-9 w-full rounded-md border border-rule bg-harbor px-3 text-sm focus:border-signal"
          />
        </div>

        <div className="flex items-center gap-2">
          <button
            type="submit"
            className="h-9 rounded-md border border-rule px-4 text-sm text-fog hover:bg-deck"
          >
            {t.audit.filter}
          </button>

          {hasFilters && (
            <button
              type="button"
              onClick={handleClear}
              className="text-[13px] text-drift hover:text-fog"
            >
              {t.audit.clear}
            </button>
          )}
        </div>
      </form>

      <div className="mt-6 overflow-hidden rounded-xl border border-rule">
        <table className="w-full text-sm">
          <thead>
            <tr className="bg-deck/60 text-left text-[13px] font-normal text-drift">
              <th scope="col" className="px-4 py-2.5">
                {t.audit.when}
              </th>
              <th scope="col" className="px-4 py-2.5">
                {t.audit.who}
              </th>
              <th scope="col" className="px-4 py-2.5">
                {t.audit.what}
              </th>
              <th
                scope="col"
                className="hidden px-4 py-2.5 sm:table-cell"
              >
                {t.audit.on}
              </th>
              <th scope="col" className="px-4 py-2.5">
                {t.audit.result}
              </th>
            </tr>
          </thead>

          <tbody>
            {loading &&
              Array.from({ length: 6 }, (_, index) => (
                <tr key={index} className="border-t border-rule">
                  <td colSpan={5} className="px-4 py-3">
                    <div className="h-3 animate-pulse rounded bg-deck-2" />
                  </td>
                </tr>
              ))}

            {!loading && error && (
              <tr className="border-t border-rule">
                <td
                  colSpan={5}
                  className="bg-down/10 px-4 py-3 text-fog"
                >
                  <div className="flex items-center justify-between gap-4">
                    <span>{t.audit.auditLoadError}</span>
                    <button
                      onClick={() => load(cursors[cursors.length - 1])}
                      className="rounded-md border border-rule px-3 py-1 text-[13px] text-fog hover:bg-deck"
                    >
                      {t.audit.tryAgain}
                    </button>
                  </div>
                </td>
              </tr>
            )}

            {!loading && !error && events.length === 0 && (
              <tr className="border-t border-rule">
                <td
                  colSpan={5}
                  className="px-4 py-6 text-center text-drift"
                >
                  {t.audit.noMatchingEntries}
                </td>
              </tr>
            )}

            {!loading &&
              !error &&
              events.map((event) => (
                <EventRow
                  key={event.id}
                  event={event}
                  expanded={expandedId === event.id}
                  onToggle={() =>
                    setExpandedId((previous) =>
                      previous === event.id ? null : event.id,
                    )
                  }
                />
              ))}
          </tbody>
        </table>
      </div>

      {(cursors.length > 1 || nextBeforeId !== null) && (
        <nav
          aria-label={t.common.pages}
          className="mt-4 flex items-center justify-end gap-3 text-[13px] text-drift"
        >
          <button
            type="button"
            onClick={() => {
              const previous = cursors.slice(0, -1);
              setCursors(previous);
              setExpandedId(null);
              load(previous[previous.length - 1]);
            }}
            disabled={loading || cursors.length === 1}
            className={PAGE_BUTTON}
          >
            {t.common.previous}
          </button>
          <span>{t.common.page(cursors.length)}</span>
          <button
            type="button"
            onClick={() => {
              if (nextBeforeId === null) return;
              setCursors((current) => [...current, nextBeforeId]);
              setExpandedId(null);
              load(nextBeforeId);
            }}
            disabled={loading || nextBeforeId === null}
            className={PAGE_BUTTON}
          >
            {t.common.next}
          </button>
        </nav>
      )}
    </div>
  );
}
