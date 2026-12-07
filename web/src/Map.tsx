import { useCallback, useEffect, useState, type FormEvent } from "react";
import {
  ALIAS_STATUSES,
  ENTITY_KINDS,
  ORIGINS,
  addAlias,
  confirmAliases,
  fetchDiscoveries,
  fetchMap,
  fetchMapPending,
  runAlertCorrelation,
  startDiscovery,
  updateAlias,
  updateNote,
  updateRelation,
  type DiscoverySummary,
  type MapAlias,
  type MapOverview,
  type MapPending,
  type MapRelation,
  type Me,
} from "./api";
import { StatusBadge } from "./Conversation";
import { useI18n } from "./i18n";

const SELECT = "h-9 rounded-md border border-rule bg-harbor px-2 text-sm focus:border-signal";
const INPUT = "h-9 rounded-md border border-rule bg-harbor px-3 text-sm text-fog focus:border-signal";
const ALERT = "rounded-md border border-down/40 bg-down/10 px-3 py-2 text-[13px] text-fog";
const BUTTON = "rounded-md border border-rule px-3 py-1 text-[13px] text-fog hover:bg-deck disabled:opacity-50";
const PRIMARY = "rounded-md bg-signal px-4 py-1.5 text-sm font-medium text-harbor hover:brightness-110 disabled:opacity-50";
const MISS_LIMIT = 3;
const RELATION_KINDS = ["runs_in", "named_by", "ships_to", "targets"] as const;
const STATUS_TONE: Record<string, string> = {
  confirmed: "border-up/40 text-up",
  rejected: "border-down/40 text-down",
  proposed: "border-rule text-drift",
};

const label = <T extends string>(names: Record<T, string>, key: string) =>
  Object.hasOwn(names, key) ? names[key as T] : key;

function Link({ to, onOpen, children }: { to: string; onOpen: (path: string) => void; children: React.ReactNode }) {
  return (
    <a
      href={to}
      onClick={(event) => {
        event.preventDefault();
        onOpen(to);
      }}
      className="text-fog hover:text-signal"
    >
      {children}
    </a>
  );
}

function AliasRow({
  alias,
  busy,
  onAct,
  onOpen,
}: {
  alias: MapAlias;
  busy: boolean;
  onAct: (body: Parameters<typeof updateAlias>[2]) => Promise<boolean>;
  onOpen: (path: string) => void;
}) {
  const { t, formatDate } = useI18n();
  const m = t.map;
  const [selector, setSelector] = useState<string | null>(null);

  return (
    <tr className="border-t border-rule align-top">
      <td className="px-4 py-2 break-all text-fog">{alias.entity}</td>
      <td className="px-4 py-2">{label(m.kinds, alias.kind)}</td>
      <td className="px-4 py-2">{alias.source}</td>
      <td className="px-4 py-2">
        {selector === null ? (
          <code className="break-all text-drift">{alias.selector}</code>
        ) : (
          <form
            onSubmit={async (event) => {
              event.preventDefault();
              if (await onAct({ action: "correct", selector })) setSelector(null);
            }}
            className="flex gap-2"
          >
            <input
              aria-label={`${m.selector}: ${alias.entity}`}
              value={selector}
              onChange={(e) => setSelector(e.target.value)}
              className={`${INPUT} min-w-48 flex-1`}
              maxLength={512}
              required
            />
            <button type="submit" disabled={busy} className={BUTTON}>
              {m.save}
            </button>
            <button type="button" onClick={() => setSelector(null)} className={BUTTON}>
              {m.cancel}
            </button>
          </form>
        )}
      </td>
      <td className="px-4 py-2">{label(m.origins, alias.origin)}</td>
      <td className="px-4 py-2">
        <span
          className={`inline-block rounded-full border px-2 py-0.5 text-xs ${STATUS_TONE[alias.status] ?? "border-rule text-drift"}`}
        >
          {label(m.statuses, alias.status)}
        </span>
      </td>
      <td className="px-4 py-2">{alias.hits}</td>
      <td className="px-4 py-2">
        {alias.misses_in_a_row}
        {alias.misses_in_a_row >= MISS_LIMIT && (
          <span title={m.threeMissesHint} className="ml-2 rounded-full border border-down/40 px-2 py-0.5 text-xs text-down">
            {m.threeMisses}
          </span>
        )}
      </td>
      <td className="px-4 py-2 text-drift">{alias.last_used_at ? formatDate(alias.last_used_at) : m.never}</td>
      <td className="px-4 py-2">
        {alias.case_id ? (
          <Link to={`/cases/${encodeURIComponent(alias.case_id)}`} onOpen={onOpen}>
            {m.proofLink}
          </Link>
        ) : (
          <span className="text-drift">—</span>
        )}
      </td>
      <td className="px-4 py-2">
        <div className="flex flex-wrap gap-2">
          {alias.status !== "confirmed" && (
            <button type="button" disabled={busy} onClick={() => void onAct({ action: "confirm" })} className={BUTTON}>
              {m.validate}
            </button>
          )}
          <button type="button" disabled={busy} onClick={() => setSelector(alias.selector)} className={BUTTON}>
            {m.correct}
          </button>
          {alias.status !== "rejected" && (
            <button type="button" disabled={busy} onClick={() => void onAct({ action: "reject" })} className={BUTTON}>
              {m.reject}
            </button>
          )}
        </div>
      </td>
    </tr>
  );
}

function RelationRow({
  relation,
  busy,
  onAct,
}: {
  relation: MapRelation;
  busy: boolean;
  onAct: (body: Parameters<typeof updateRelation>[2]) => Promise<boolean>;
}) {
  const { t } = useI18n();
  const m = t.map;
  const [kind, setKind] = useState<string | null>(null);

  return (
    <tr className="border-t border-rule align-top">
      <td className="px-4 py-2 break-all text-fog">{relation.from_kind} {relation.from_name}</td>
      <td className="px-4 py-2">{label(m.relationKinds, relation.kind)}</td>
      <td className="px-4 py-2 break-all text-fog">{relation.to_kind} {relation.to_name}</td>
      <td className="px-4 py-2">{label(m.relationSignals, relation.signal)}</td>
      <td className="px-4 py-2">{relation.support}</td>
      <td className="px-4 py-2 text-drift">{relation.evidence_id === null ? "—" : `E-${relation.evidence_id}`}</td>
      <td className="px-4 py-2">
        <span
          className={`inline-block rounded-full border px-2 py-0.5 text-xs ${STATUS_TONE[relation.status] ?? "border-rule text-drift"}`}
        >
          {label(m.statuses, relation.status)}
        </span>
        {relation.status === "proposed" && (
          <span className="ml-2 rounded-full border border-rule px-2 py-0.5 text-xs text-drift">
            {m.relationUnverified}
          </span>
        )}
      </td>
      <td className="px-4 py-2">
        {relation.status !== "rejected" && (
          <div className="flex flex-wrap gap-2">
            {relation.status !== "confirmed" && (
              <button type="button" disabled={busy} onClick={() => void onAct({ action: "confirm" })} className={BUTTON}>
                {m.confirm}
              </button>
            )}
            {kind === null ? (
              <button type="button" disabled={busy} onClick={() => setKind(relation.kind)} className={BUTTON}>
                {m.correct}
              </button>
            ) : (
              <form
                onSubmit={async (event) => {
                  event.preventDefault();
                  if (await onAct({ action: "correct", kind })) setKind(null);
                }}
                className="flex gap-2"
              >
                <select
                  aria-label={`${m.kind}: ${relation.from_name}`}
                  value={kind}
                  onChange={(e) => setKind(e.target.value)}
                  className={SELECT}
                >
                  {RELATION_KINDS.map((k) => (
                    <option key={k} value={k}>
                      {m.relationKinds[k]}
                    </option>
                  ))}
                </select>
                <button type="submit" disabled={busy} className={BUTTON}>
                  {m.save}
                </button>
                <button type="button" onClick={() => setKind(null)} className={BUTTON}>
                  {m.cancel}
                </button>
              </form>
            )}
            <button type="button" disabled={busy} onClick={() => void onAct({ action: "reject" })} className={BUTTON}>
              {m.reject}
            </button>
          </div>
        )}
      </td>
    </tr>
  );
}

function NoteRow({
  source,
  name,
  note,
  busy,
  onSave,
}: {
  source: string;
  name: string;
  note: MapOverview["notes"][number] | undefined;
  busy: boolean;
  onSave: (source: string, body: Parameters<typeof updateNote>[2]) => Promise<boolean>;
}) {
  const { t } = useI18n();
  const m = t.map;
  const [draft, setDraft] = useState<string | null>(null);

  return (
    <li className="border-t border-rule px-4 py-3 first:border-t-0">
      <div className="flex flex-wrap items-center gap-2">
        <span className="font-medium text-fog">{name}</span>
        {note && (
          <>
            <span className="text-[13px] text-drift">{label(m.origins, note.origin)}</span>
            <span
              className={`inline-block rounded-full border px-2 py-0.5 text-xs ${STATUS_TONE[note.status] ?? "border-rule text-drift"}`}
            >
              {label(m.statuses, note.status)}
            </span>
          </>
        )}
      </div>
      {draft === null ? (
        <>
          <p className={`mt-1 whitespace-pre-wrap break-words text-sm ${note ? "text-fog" : "text-drift"}`}>
            {note ? note.body : m.noNote}
          </p>
          <div className="mt-2 flex flex-wrap gap-2">
            <button type="button" disabled={busy} onClick={() => setDraft(note?.body ?? "")} className={BUTTON}>
              {m.edit}
            </button>
            {note && note.status !== "confirmed" && (
              <button type="button" disabled={busy} onClick={() => void onSave(source, { status: "confirmed" })} className={BUTTON}>
                {m.validate}
              </button>
            )}
            {note && note.status !== "rejected" && (
              <button type="button" disabled={busy} onClick={() => void onSave(source, { status: "rejected" })} className={BUTTON}>
                {m.reject}
              </button>
            )}
          </div>
        </>
      ) : (
        <form
          onSubmit={async (event) => {
            event.preventDefault();
            if (await onSave(source, { body: draft })) setDraft(null);
          }}
          className="mt-2"
        >
          <textarea
            aria-label={`${m.notesTitle}: ${name}`}
            value={draft}
            onChange={(e) => setDraft(e.target.value)}
            placeholder={m.notePlaceholder}
            rows={4}
            maxLength={2000}
            className="w-full rounded-md border border-rule bg-harbor px-3 py-2 text-sm text-fog focus:border-signal"
          />
          <div className="mt-2 flex gap-2">
            <button type="submit" disabled={busy || draft.trim() === ""} className={BUTTON}>
              {m.save}
            </button>
            <button type="button" onClick={() => setDraft(null)} className={BUTTON}>
              {m.cancel}
            </button>
          </div>
        </form>
      )}
    </li>
  );
}

export default function MapPage({ me, onOpen, onChange }: { me: Me; onOpen: (path: string) => void; onChange: () => void }) {
  const { t, errorMessage } = useI18n();
  const m = t.map;
  const [filter, setFilter] = useState({ source: "", origin: "", status: "", q: "" });
  const [overview, setOverview] = useState<MapOverview | null>(null);
  const [discoveries, setDiscoveries] = useState<DiscoverySummary[] | null>(null);
  const [chosen, setChosen] = useState<string[]>([]);
  const [add, setAdd] = useState({ entity: "", kind: "service", source: "", selector: "" });
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [pending, setPending] = useState<MapPending | null>(null);
  const [correlation, setCorrelation] = useState<{ teams: number; pairs: number } | null>(null);

  const load = useCallback(
    (signal?: AbortSignal) =>
      fetchMap(filter, signal).then(
        (next) => {
          setOverview(next);
          setError(null);
        },
        (failure) => {
          if (!signal?.aborted) setError(`${m.loadError} ${errorMessage(failure)}`);
        },
      ),
    // errorMessage and the strings change with the locale only; refetching then would be noise.
    [filter],
  );

  // The nav count lives in App: tell it after every load of the counts.
  const loadPending = useCallback(
    () =>
      fetchMapPending().then(
        (next) => {
          setPending(next);
          onChange();
        },
        () => {
          // The review block is a hint; the table below reports a failed load.
        },
      ),
    [onChange],
  );

  useEffect(() => {
    void loadPending();
  }, [loadPending]);

  // The search box refetches on every keystroke, so wait for a pause in typing.
  useEffect(() => {
    const controller = new AbortController();
    const timer = setTimeout(() => void load(controller.signal), 250);
    return () => {
      clearTimeout(timer);
      controller.abort();
    };
  }, [load]);

  useEffect(() => {
    const controller = new AbortController();
    fetchDiscoveries(controller.signal).then(setDiscoveries, (failure) => {
      if (!controller.signal.aborted) setError(errorMessage(failure));
    });
    return () => controller.abort();
  }, []);

  const sources = overview?.sources ?? [];

  // One mutation at a time: returns whether it succeeded so a form can close itself.
  const mutate = async (action: () => Promise<unknown>): Promise<boolean> => {
    setBusy(true);
    try {
      await action();
      await Promise.all([load(), loadPending()]);
      return true;
    } catch (failure) {
      setError(errorMessage(failure));
      return false;
    } finally {
      setBusy(false);
    }
  };

  const submitAdd = async (event: FormEvent) => {
    event.preventDefault();
    const source = add.source || sources[0]?.id || "";
    if (await mutate(() => addAlias(me.csrf_token, { ...add, source }))) {
      setAdd({ ...add, entity: "", selector: "" });
    }
  };

  const start = async () => {
    setBusy(true);
    try {
      const started = await startDiscovery(me.csrf_token, chosen);
      onOpen(`/cases/${encodeURIComponent(started.case_id)}`);
    } catch (failure) {
      setError(errorMessage(failure));
      setBusy(false);
    }
  };

  const correlate = async () => {
    setBusy(true);
    try {
      setCorrelation(await runAlertCorrelation(me.csrf_token));
    } catch (failure) {
      setError(errorMessage(failure));
    } finally {
      setBusy(false);
    }
  };

  const filterSelect = (key: "source" | "origin" | "status", title: string, options: [string, string][]) => (
    <div>
      <label htmlFor={`map-${key}`} className="mb-1 block text-[13px] text-drift">
        {title}
      </label>
      <select
        id={`map-${key}`}
        value={filter[key]}
        onChange={(e) => setFilter({ ...filter, [key]: e.target.value })}
        className={SELECT}
      >
        <option value="">{m.all}</option>
        {options.map(([value, name]) => (
          <option key={value} value={value}>
            {name}
          </option>
        ))}
      </select>
    </div>
  );

  const review = (source: string) => {
    setFilter({ ...filter, source, status: "proposed" });
    document.getElementById("map-aliases")?.scrollIntoView({ behavior: "smooth" });
  };
  const bulkIds =
    filter.source !== "" && filter.status === "proposed" && overview ? overview.aliases.map((a) => a.id) : [];

  const sourceOptions: [string, string][] = sources.map((s) => [s.id, s.name]);

  return (
    <div>
      <h1 className="font-display text-2xl tracking-tight">{m.title}</h1>
      <p className="mt-1 text-sm text-drift">{m.description}</p>

      {error && (
        <p role="alert" className={`mt-4 ${ALERT}`}>
          {error}
        </p>
      )}

      {overview && sources.length === 0 && (
        <p className="mt-6 rounded-xl border border-dashed border-rule p-6 text-sm text-fog">{m.noSources}</p>
      )}

      {pending && pending.total > 0 && (
        <section aria-labelledby="map-review" className="mt-8">
          <h2 id="map-review" className="mb-2 font-display text-lg">
            {m.reviewTitle}
          </h2>
          <ul className="divide-y divide-rule rounded-xl border border-rule bg-deck/40">
            {pending.sources
              .filter((s) => s.aliases > 0 || s.note)
              .map((s) => (
                <li key={s.source} className="flex flex-wrap items-center gap-3 px-4 py-2 text-sm">
                  <span className="font-medium text-fog">{s.name}</span>
                  {s.aliases > 0 && <span className="text-drift">{m.reviewAliases(s.aliases)}</span>}
                  {s.note && <span className="text-drift">{m.reviewNote}</span>}
                  {s.aliases > 0 && (
                    <button type="button" onClick={() => review(s.source)} className={`${BUTTON} ml-auto`}>
                      {m.reviewOpen}
                    </button>
                  )}
                </li>
              ))}
            {pending.relations > 0 && (
              <li className="flex flex-wrap items-center gap-3 px-4 py-2 text-sm">
                <span className="text-drift">{m.reviewRelations(pending.relations)}</span>
                <button
                  type="button"
                  onClick={() => document.getElementById("map-relations")?.scrollIntoView({ behavior: "smooth" })}
                  className={`${BUTTON} ml-auto`}
                >
                  {m.reviewOpen}
                </button>
              </li>
            )}
          </ul>
        </section>
      )}

      <h2 className="mb-2 mt-8 font-display text-lg">{m.correlationTitle}</h2>
      <p className="mb-3 text-sm text-drift">{m.correlationHint}</p>
      <div className="flex flex-wrap items-center gap-3">
        <button type="button" disabled={busy} onClick={() => void correlate()} className={PRIMARY}>
          {m.correlationRun}
        </button>
        {correlation && (
          <span role="status" className="text-sm text-drift">
            {m.correlationDone(correlation.pairs, correlation.teams)}
          </span>
        )}
      </div>

      {overview && sources.length > 0 && (
        <>
          <h2 className="mb-2 mt-8 font-display text-lg">{m.discoveryTitle}</h2>
          <p className="mb-3 text-sm text-drift">{m.discoveryHint}</p>
          <div className="flex flex-wrap items-center gap-x-6 gap-y-2">
            {sources.map((s) => (
              <label key={s.id} className="flex items-center gap-2 text-sm">
                <input
                  type="checkbox"
                  checked={chosen.includes(s.id)}
                  onChange={(e) =>
                    setChosen(e.target.checked ? [...chosen, s.id] : chosen.filter((id) => id !== s.id))
                  }
                />
                {s.name}
              </label>
            ))}
            <button type="button" disabled={busy || chosen.length === 0} onClick={() => void start()} className={PRIMARY}>
              {busy ? m.discoveryStarting : m.discoveryStart}
            </button>
          </div>
          <h3 className="mb-1 mt-4 text-[13px] text-drift">{m.discoveryPast}</h3>
          {discoveries?.length === 0 && <p className="text-sm text-drift">{m.discoveryNone}</p>}
          {discoveries && discoveries.length > 0 && (
            <ul className="divide-y divide-rule rounded-xl border border-rule bg-deck/40">
              {discoveries.map((d) => (
                <li key={d.id} className="flex flex-wrap items-center gap-3 px-4 py-2 text-sm">
                  <StatusBadge status={d.run_status ?? d.status} />
                  <Link to={`/cases/${encodeURIComponent(d.id)}`} onOpen={onOpen}>
                    {d.question}
                  </Link>
                  <TimeStamp at={d.created_at} />
                </li>
              ))}
            </ul>
          )}

          <h2 className="mb-2 mt-8 font-display text-lg">{m.notesTitle}</h2>
          <ul className="rounded-xl border border-rule bg-deck/40">
            {sources.map((s) => (
              <NoteRow
                key={s.id}
                source={s.id}
                name={s.name}
                note={overview.notes.find((n) => n.source === s.id)}
                busy={busy}
                onSave={(source, body) => mutate(() => updateNote(me.csrf_token, source, body))}
              />
            ))}
          </ul>

          <h2 id="map-aliases" className="mb-2 mt-8 scroll-mt-4 font-display text-lg">
            {m.aliasesTitle}
          </h2>
          <div className="flex flex-wrap gap-4">
            {filterSelect("source", m.filterSource, sourceOptions)}
            {filterSelect(
              "origin",
              m.filterOrigin,
              ORIGINS.map((o) => [o, m.origins[o]]),
            )}
            {filterSelect(
              "status",
              m.filterStatus,
              ALIAS_STATUSES.map((s) => [s, m.statuses[s]]),
            )}
            <div>
              <label htmlFor="map-q" className="mb-1 block text-[13px] text-drift">
                {m.search}
              </label>
              <input
                id="map-q"
                type="search"
                value={filter.q}
                maxLength={128}
                onChange={(e) => setFilter({ ...filter, q: e.target.value })}
                placeholder={m.searchPlaceholder}
                className={INPUT}
              />
            </div>
          </div>

          {bulkIds.length > 0 && (
            <div className="mt-4 flex flex-wrap items-center gap-3 text-sm text-drift">
              <span>{m.bulkHint(bulkIds.length)}</span>
              <button
                type="button"
                disabled={busy}
                onClick={() => void mutate(() => confirmAliases(me.csrf_token, filter.source, bulkIds))}
                className={PRIMARY}
              >
                {m.bulkConfirm(bulkIds.length)}
              </button>
            </div>
          )}

          <div className="mt-4 overflow-x-auto rounded-xl border border-rule">
            <table className="w-full text-left text-sm">
              <thead className="bg-deck/40 text-[13px] text-drift">
                <tr>
                  {[m.entity, m.kind, m.source, m.selector, m.origin, m.status, m.hits, m.misses, m.lastUsed, m.proof].map(
                    (title) => (
                      <th key={title} className="px-4 py-2 font-normal">
                        {title}
                      </th>
                    ),
                  )}
                  <th className="px-4 py-2" />
                </tr>
              </thead>
              <tbody>
                {overview.aliases.length === 0 && (
                  <tr>
                    <td colSpan={11} className="px-4 py-6 text-center text-drift">
                      {m.empty}
                    </td>
                  </tr>
                )}
                {overview.aliases.map((alias) => (
                  <AliasRow
                    key={alias.id}
                    alias={alias}
                    busy={busy}
                    onAct={(body) => mutate(() => updateAlias(me.csrf_token, alias.id, body))}
                    onOpen={onOpen}
                  />
                ))}
              </tbody>
            </table>
          </div>

          <h3 className="mb-2 mt-6 font-display text-base">{m.addTitle}</h3>
          <form onSubmit={submitAdd} className="flex flex-wrap items-end gap-3">
            <label className="text-[13px] text-drift">
              {m.entity}
              <input
                value={add.entity}
                onChange={(e) => setAdd({ ...add, entity: e.target.value })}
                maxLength={128}
                required
                className={`${INPUT} mt-1 block`}
              />
            </label>
            <label className="text-[13px] text-drift">
              {m.kind}
              <select value={add.kind} onChange={(e) => setAdd({ ...add, kind: e.target.value })} className={`${SELECT} mt-1 block`}>
                {ENTITY_KINDS.map((k) => (
                  <option key={k} value={k}>
                    {m.kinds[k]}
                  </option>
                ))}
              </select>
            </label>
            <label className="text-[13px] text-drift">
              {m.source}
              <select
                value={add.source || sources[0].id}
                onChange={(e) => setAdd({ ...add, source: e.target.value })}
                className={`${SELECT} mt-1 block`}
              >
                {sources.map((s) => (
                  <option key={s.id} value={s.id}>
                    {s.name}
                  </option>
                ))}
              </select>
            </label>
            <label className="min-w-48 flex-1 text-[13px] text-drift">
              {m.selector}
              <input
                value={add.selector}
                onChange={(e) => setAdd({ ...add, selector: e.target.value })}
                maxLength={512}
                required
                className={`${INPUT} mt-1 block w-full`}
              />
            </label>
            <button type="submit" disabled={busy} className={PRIMARY}>
              {m.add}
            </button>
          </form>

          <h2 id="map-relations" className="mb-2 mt-8 scroll-mt-4 font-display text-lg">
            {m.relationsTitle}
          </h2>
          <div className="mt-4 overflow-x-auto rounded-xl border border-rule">
            <table className="w-full text-left text-sm">
              <thead className="bg-deck/40 text-[13px] text-drift">
                <tr>
                  {[m.relationFrom, m.kind, m.relationTo, m.relationSignal, m.relationSupport, m.relationEvidence, m.status].map(
                    (title) => (
                      <th key={title} className="px-4 py-2 font-normal">
                        {title}
                      </th>
                    ),
                  )}
                  <th className="px-4 py-2" />
                </tr>
              </thead>
              <tbody>
                {overview.relations.length === 0 && (
                  <tr>
                    <td colSpan={8} className="px-4 py-6 text-center text-drift">
                      {m.relationEmpty}
                    </td>
                  </tr>
                )}
                {overview.relations.map((relation) => (
                  <RelationRow
                    key={relation.id}
                    relation={relation}
                    busy={busy}
                    onAct={(body) => mutate(() => updateRelation(me.csrf_token, relation.id, body))}
                  />
                ))}
              </tbody>
            </table>
          </div>
        </>
      )}
    </div>
  );
}

function TimeStamp({ at }: { at: string }) {
  const { formatDate } = useI18n();
  return <span className="text-[13px] text-drift">{formatDate(at)}</span>;
}
