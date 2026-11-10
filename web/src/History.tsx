import { useEffect, useState } from "react";
import { fetchCases, type CaseSummary, type Me } from "./api";
import { useI18n } from "./i18n";
import { StatusBadge } from "./Case";

const PREVIEW_CHARS = 120;

function preview(question: string): string {
  const chars = Array.from(question.replace(/\s+/g, " "));
  return chars.length > PREVIEW_CHARS ? `${chars.slice(0, PREVIEW_CHARS).join("")}…` : chars.join("");
}

export default function History({ me, onOpen }: { me: Me; onOpen: (path: string) => void }) {
  const { t, formatDate, errorMessage } = useI18n();
  const [cases, setCases] = useState<CaseSummary[] | null>(null);
  const [error, setError] = useState<string | null>(null);

  useEffect(() => {
    const controller = new AbortController();
    fetchCases(controller.signal).then(setCases, (failure) => {
      if (!controller.signal.aborted) setError(errorMessage(failure));
    });
    return () => controller.abort();
    // errorMessage changes with the locale only; refetching then would be noise.
  }, []);

  const teamName = (id: string) => me.memberships.find((m) => m.team_id === id)?.team_name ?? "";

  return (
    <div>
      <h1 className="font-display text-2xl">{t.history.title}</h1>
      <p className="mt-1 text-sm text-drift">{t.history.description}</p>
      {error && (
        <p role="alert" className="mt-4 rounded-md border border-down/40 bg-down/10 px-3 py-2 text-[13px] text-fog">
          {t.history.loadError} {error}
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
              </tr>
            </thead>
            <tbody>
              {cases.map((c) => (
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
                  <td className="px-4 py-2 text-drift">{teamName(c.team_id)}</td>
                  <td className="px-4 py-2">
                    <StatusBadge status={c.run_status ?? c.status} />
                  </td>
                  <td className="whitespace-nowrap px-4 py-2 text-drift">{formatDate(c.created_at)}</td>
                </tr>
              ))}
            </tbody>
          </table>
        </div>
      )}
    </div>
  );
}
