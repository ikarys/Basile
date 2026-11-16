import { useEffect, useState } from "react";
import { deleteCase, fetchCases, isAdmin, type CaseSummary, type Me } from "./api";
import { useI18n } from "./i18n";
import { Pager, pageOf } from "./Pager";
import { StatusBadge } from "./Conversation";

const PREVIEW_CHARS = 120;
const PAGE_SIZE = 20;

const DELETE_BUTTON =
  "rounded-md border border-rule px-2 py-1 text-[12px] text-drift hover:bg-deck hover:text-down disabled:opacity-50";

function preview(question: string): string {
  const chars = Array.from(question.replace(/\s+/g, " "));
  return chars.length > PREVIEW_CHARS ? `${chars.slice(0, PREVIEW_CHARS).join("")}…` : chars.join("");
}

/** Page title and the Ongoing / Archived tabs shared by the two case lists. */
export function CaseTabs({ onOpen }: { onOpen: (path: string) => void }) {
  const { t } = useI18n();
  const current = window.location.pathname;
  return (
    <>
      <h1 className="font-display text-2xl">{t.nav.cases}</h1>
      <nav className="mt-4 flex gap-1 border-b border-rule" aria-label={t.nav.cases}>
        {[
          { href: "/history", label: t.history.title },
          { href: "/archives", label: t.archives.title },
        ].map((tab) => (
          <a
            key={tab.href}
            href={tab.href}
            aria-current={current === tab.href ? "page" : undefined}
            onClick={(event) => {
              event.preventDefault();
              onOpen(tab.href);
            }}
            className={`-mb-px border-b-2 px-3 py-2 text-sm transition-colors ${
              current === tab.href
                ? "border-signal text-fog"
                : "border-transparent text-drift hover:text-fog"
            }`}
          >
            {tab.label}
          </a>
        ))}
      </nav>
    </>
  );
}

export default function History({ me, onOpen }: { me: Me; onOpen: (path: string) => void }) {
  const { t, formatDate, errorMessage } = useI18n();
  const [cases, setCases] = useState<CaseSummary[] | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [page, setPage] = useState(0);
  const [busy, setBusy] = useState(false);

  useEffect(() => {
    const controller = new AbortController();
    fetchCases(controller.signal).then(setCases, (failure) => {
      if (!controller.signal.aborted)
        setError(`${t.history.loadError} ${errorMessage(failure)}`);
    });
    return () => controller.abort();
    // errorMessage changes with the locale only; refetching then would be noise.
  }, []);

  const remove = async (id: string) => {
    if (!window.confirm(t.history.deleteConfirm)) return;
    setBusy(true);
    try {
      await deleteCase(me.csrf_token, id);
      setCases((current) => (current ?? []).filter((c) => c.id !== id));
    } catch (failure) {
      setError(`${t.history.deleteError} ${errorMessage(failure)}`);
    } finally {
      setBusy(false);
    }
  };

  // A deletion can shrink the list below the current page.
  const current = pageOf(page, cases?.length ?? 0, PAGE_SIZE);

  return (
    <div>
      <CaseTabs onOpen={onOpen} />
      <p className="mt-4 text-sm text-drift">{t.history.description}</p>
      {error && (
        <p role="alert" className="mt-4 rounded-md border border-down/40 bg-down/10 px-3 py-2 text-[13px] text-fog">
          {error}
        </p>
      )}
      {cases?.length === 0 && <p className="mt-6 text-sm text-drift">{t.history.empty}</p>}
      {cases && cases.length > 0 && (
        <div className="mt-6 overflow-x-auto rounded-xl border border-rule bg-deck/40">
          <table className="w-full text-left text-sm">
            <thead className="text-[13px] text-drift">
              <tr>
                <th className="px-4 py-2 font-normal">{t.history.question}</th>
                <th className="px-4 py-2 font-normal">{t.history.team}</th>
                <th className="px-4 py-2 font-normal">{t.history.status}</th>
                <th className="px-4 py-2 font-normal">{t.history.date}</th>
                {isAdmin(me) && <th className="px-4 py-2" />}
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
                  <td className="px-4 py-2">
                    <StatusBadge status={c.run_status ?? c.status} />
                  </td>
                  <td className="whitespace-nowrap px-4 py-2 text-drift">{formatDate(c.created_at)}</td>
                  {isAdmin(me) && (
                    <td className="px-4 py-2 text-right">
                      <button
                        type="button"
                        disabled={busy}
                        onClick={() => remove(c.id)}
                        className={DELETE_BUTTON}
                      >
                        {t.history.delete}
                      </button>
                    </td>
                  )}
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
