import {
  useCallback,
  useEffect,
  useRef,
  useState,
  type FormEvent,
} from "react";
import {
  fetchAudit,
  actionLabel,
  type Me,
  type AuditEvent,
} from "./api";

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

function relativeAuditTime(date: Date): string {
  const now = new Date();
  const diff = now.getTime() - date.getTime();
  const seconds = Math.floor(diff / 1000);

  if (seconds < 60) return "just now";

  const minutes = Math.floor(seconds / 60);
  if (minutes < 60) return `${minutes} min ago`;

  const hours = Math.floor(minutes / 60);
  if (hours < 24) return `${hours} h ago`;
  if (hours < 48) return "yesterday";

  return date.toLocaleString(undefined, {
    dateStyle: "medium",
    timeStyle: "short",
  });
}

function ResultPill({ outcome }: { outcome: AuditEvent["outcome"] }) {
  if (outcome === "ok") {
    return (
      <span className="rounded-full bg-up/10 px-2 py-0.5 text-xs text-up">
        Allowed
      </span>
    );
  }

  if (outcome === "denied") {
    return (
      <span className="rounded-full bg-down/10 px-2 py-0.5 text-xs text-down">
        Refused
      </span>
    );
  }

  return (
    <span className="rounded-full bg-signal/10 px-2 py-0.5 text-xs text-signal">
      Failed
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
  const date = new Date(event.at);

  return (
    <>
      <tr className="border-t border-rule hover:bg-deck/50">
        <td className="px-4 py-2.5">
          <button
            onClick={onToggle}
            aria-expanded={expanded}
            className="flex items-center gap-2 text-left"
            aria-label={`Details for ${actionLabel(event.action, event.outcome)}`}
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
          {actionLabel(event.action, event.outcome)}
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
              Event ID: {event.id}
            </p>
          </td>
        </tr>
      )}
    </>
  );
}

export default function Audit({ me }: { me: Me }) {
  const [events, setEvents] = useState<AuditEvent[]>([]);
  const [nextBeforeId, setNextBeforeId] = useState<number | null>(null);
  const [loading, setLoading] = useState(true);
  const [error, setError] = useState(false);
  const [expandedId, setExpandedId] = useState<number | null>(null);
  const [actorInput, setActorInput] = useState("");
  const [actionInput, setActionInput] = useState("");
  const [appliedActor, setAppliedActor] = useState("");
  const [appliedAction, setAppliedAction] = useState("");
  const controllerRef = useRef<AbortController | null>(null);

  const load = useCallback(
    async (beforeId?: number, append = false) => {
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

        setEvents((previous) =>
          append ? [...previous, ...data.events] : data.events,
        );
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
    load(undefined, false);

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
      <header aria-label={`Audit log for ${me.name}`}>
        <h1 className="font-display text-2xl tracking-tight">Audit log</h1>
        <p className="mt-1 text-[13px] text-drift">
          Every sign-in and action on the portal, newest first. Entries cannot
          be edited or deleted.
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
            Person
          </label>
          <input
            id="audit-actor"
            value={actorInput}
            onChange={(event) => setActorInput(event.target.value)}
            placeholder="Exact user ID"
            className="h-9 w-full rounded-md border border-rule bg-harbor px-3 text-sm placeholder:text-unknown focus:border-signal"
          />
        </div>

        <div className="flex-1">
          <label
            htmlFor="audit-action"
            className="mb-1 block text-[13px] text-drift"
          >
            Action
          </label>
          <input
            id="audit-action"
            value={actionInput}
            onChange={(event) => setActionInput(event.target.value)}
            placeholder="e.g. auth.login"
            className="h-9 w-full rounded-md border border-rule bg-harbor px-3 text-sm placeholder:text-unknown focus:border-signal"
          />
        </div>

        <div className="flex items-center gap-2">
          <button
            type="submit"
            className="h-9 rounded-md border border-rule px-4 text-sm text-fog hover:bg-deck"
          >
            Filter
          </button>

          {hasFilters && (
            <button
              type="button"
              onClick={handleClear}
              className="text-[13px] text-drift hover:text-fog"
            >
              Clear
            </button>
          )}
        </div>
      </form>

      <div className="mt-6 overflow-hidden rounded-xl border border-rule">
        <table className="w-full text-sm">
          <thead>
            <tr className="bg-deck/60 text-left text-[13px] font-normal text-drift">
              <th scope="col" className="px-4 py-2.5">
                When
              </th>
              <th scope="col" className="px-4 py-2.5">
                Who
              </th>
              <th scope="col" className="px-4 py-2.5">
                What
              </th>
              <th
                scope="col"
                className="hidden px-4 py-2.5 sm:table-cell"
              >
                On
              </th>
              <th scope="col" className="px-4 py-2.5">
                Result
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
                    <span>Could not load the audit log. Try again.</span>
                    <button
                      onClick={() => load(undefined, false)}
                      className="rounded-md border border-rule px-3 py-1 text-[13px] text-fog hover:bg-deck"
                    >
                      Try again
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
                  No entries match these filters.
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

      {!loading && !error && nextBeforeId !== null && (
        <button
          onClick={() => load(nextBeforeId, true)}
          disabled={loading}
          className="mt-4 w-full rounded-md border border-rule px-4 py-2 text-sm text-fog hover:bg-deck sm:w-auto"
        >
          Show older entries
        </button>
      )}
    </div>
  );
}
