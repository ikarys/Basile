import { useEffect, useState, type FormEvent } from "react";
import { fetchArchives, type ArchivedCase, type ArchiveFilter } from "./api";
import { CaseTabs } from "./History";
import { useI18n } from "./i18n";
import { Pager, pageOf } from "./Pager";

const PREVIEW_CHARS = 120;
const PAGE_SIZE = 20;

function preview(question: string): string {
  const chars = Array.from(question.replace(/\s+/g, " "));
  return chars.length > PREVIEW_CHARS ? `${chars.slice(0, PREVIEW_CHARS).join("")}…` : chars.join("");
}

export default function Archives({ onOpen }: { onOpen: (path: string) => void }) {
  const { t, formatDate, errorMessage } = useI18n();
  const [cases, setCases] = useState<ArchivedCase[] | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [page, setPage] = useState(0);
  const [draft, setDraft] = useState<ArchiveFilter>({ q: "", since: "", until: "" });
  const [applied, setApplied] = useState<ArchiveFilter>({ q: "", since: "", until: "" });

  useEffect(() => {
    const controller = new AbortController();
    fetchArchives(applied, controller.signal).then(setCases, (failure) => {
      if (!controller.signal.aborted) setError(errorMessage(failure));
    });
    return () => controller.abort();
    // errorMessage changes with the locale only; refetching then would be noise.
  }, [applied]);

  const handleSubmit = (event: FormEvent<HTMLFormElement>) => {
    event.preventDefault();
    setError(null);
    setCases(null);
    setPage(0);
    setApplied({ ...draft });
  };

  const current = pageOf(page, cases?.length ?? 0, PAGE_SIZE);

  return (
    <div>
      <CaseTabs onOpen={onOpen} />
      <p className="mt-4 text-sm text-drift">{t.archives.description}</p>
      {error && (
        <p role="alert" className="mt-4 rounded-md border border-down/40 bg-down/10 px-3 py-2 text-[13px] text-fog">
          {t.archives.loadError} {error}
        </p>
      )}
      <form role="search" className="mt-6 flex flex-wrap items-end gap-3" onSubmit={handleSubmit}>
        <div className="flex flex-col gap-1">
          <label htmlFor="archives-q" className="text-[13px] text-drift">
            {t.archives.search}
          </label>
          <input
            id="archives-q"
            type="search"
            maxLength={200}
            value={draft.q}
            onChange={(event) => setDraft((current) => ({ ...current, q: event.target.value }))}
            className="rounded-md border border-rule bg-harbor px-2 py-1 text-[13px] text-fog focus:border-signal"
          />
        </div>
        <div className="flex flex-col gap-1">
          <label htmlFor="archives-since" className="text-[13px] text-drift">
            {t.archives.since}
          </label>
          <input
            id="archives-since"
            type="date"
            value={draft.since}
            onChange={(event) => setDraft((current) => ({ ...current, since: event.target.value }))}
            className="rounded-md border border-rule bg-harbor px-2 py-1 text-[13px] text-fog focus:border-signal"
          />
        </div>
        <div className="flex flex-col gap-1">
          <label htmlFor="archives-until" className="text-[13px] text-drift">
            {t.archives.until}
          </label>
          <input
            id="archives-until"
            type="date"
            value={draft.until}
            onChange={(event) => setDraft((current) => ({ ...current, until: event.target.value }))}
            className="rounded-md border border-rule bg-harbor px-2 py-1 text-[13px] text-fog focus:border-signal"
          />
        </div>
        <button
          type="submit"
          disabled={cases === null && !error}
          className="rounded-md border border-rule px-3 py-1 text-[13px] text-fog hover:bg-deck-2 disabled:opacity-50"
        >
          {t.archives.submit}
        </button>
      </form>
      {cases?.length === 0 && <p className="mt-6 text-sm text-drift">{t.archives.empty}</p>}
      {cases && cases.length > 0 && (
        <div className="mt-6 overflow-x-auto rounded-xl border border-rule bg-deck/40">
          <table className="w-full text-left text-sm">
            <thead className="text-[13px] text-drift">
              <tr>
                <th className="px-4 py-2 font-normal">{t.archives.question}</th>
                <th className="px-4 py-2 font-normal">{t.archives.team}</th>
                <th className="px-4 py-2 font-normal">{t.archives.retainedLead}</th>
                <th className="px-4 py-2 font-normal">{t.archives.closedAt}</th>
              </tr>
            </thead>
            <tbody>
              {cases.slice(current * PAGE_SIZE, (current + 1) * PAGE_SIZE).map((c) => (
                <tr key={c.id} className="border-t border-rule hover:bg-deck-2">
                  <td className="px-4 py-2">
                    <a
                      href={`/cases/${c.id}`}
                      onClick={(event) => {
                        event.preventDefault();
                        onOpen(`/cases/${encodeURIComponent(c.id)}`);
                      }}
                      className="text-fog hover:text-signal"
                    >
                      {preview(c.question)}
                    </a>
                  </td>
                  <td className="px-4 py-2 text-drift">{c.team_name}</td>
                  <td className="px-4 py-2 text-drift">{c.retained_lead ?? t.archives.noRetained}</td>
                  <td className="whitespace-nowrap px-4 py-2 text-drift">{c.closed_at ? formatDate(c.closed_at) : ""}</td>
                </tr>
              ))}
            </tbody>
          </table>
        </div>
      )}
      {cases && <Pager page={current} size={PAGE_SIZE} total={cases.length} onPage={setPage} />}
    </div>
  );
}
