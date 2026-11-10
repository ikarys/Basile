import { useState, type FormEvent } from "react";
import { askableTeams, openCase, type Me } from "./api";
import { useI18n } from "./i18n";

const MAX_CHARS = 4000;

export default function Ask({ me, onOpen }: { me: Me; onOpen: (path: string) => void }) {
  const { t, formatNumber, errorMessage } = useI18n();
  const teams = askableTeams(me);
  const [teamId, setTeamId] = useState(teams[0]?.team_id ?? "");
  const [question, setQuestion] = useState("");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  // Same unit as the server's limit: characters, not UTF-16 units.
  const length = Array.from(question.trim()).length;
  const valid = length >= 1 && length <= MAX_CHARS && teamId !== "";

  if (teams.length === 0) {
    return (
      <div className="rounded-xl border border-rule bg-deck/40 p-6 text-sm text-drift">
        {t.ask.viewerOnly}
      </div>
    );
  }

  const submit = async (event: FormEvent) => {
    event.preventDefault();
    if (!valid || busy) return;
    setBusy(true);
    setError(null);
    try {
      const { id } = await openCase(me.csrf_token, teamId, question.trim());
      onOpen(`/cases/${encodeURIComponent(id)}`);
    } catch (failure) {
      setError(errorMessage(failure));
      setBusy(false);
    }
  };

  return (
    <div>
      <h1 className="font-display text-2xl">{t.ask.title}</h1>
      <p className="mt-1 max-w-2xl text-sm text-drift">{t.ask.description}</p>
      <form onSubmit={submit} className="mt-6 max-w-3xl rounded-xl border border-rule bg-deck/40 p-5">
        {teams.length > 1 && (
          <label className="mb-4 block text-[13px] text-drift">
            {t.ask.team}
            <select
              value={teamId}
              onChange={(e) => setTeamId(e.target.value)}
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
        <label className="block text-[13px] text-drift" htmlFor="question">
          {t.ask.question}
        </label>
        <textarea
          id="question"
          value={question}
          onChange={(e) => setQuestion(e.target.value)}
          placeholder={t.ask.placeholder}
          rows={6}
          aria-describedby="question-count"
          className="mt-1 w-full rounded-md border border-rule bg-harbor px-3 py-2 text-sm text-fog focus:border-signal"
        />
        <div className="mt-3 flex items-center justify-between gap-3">
          <span
            id="question-count"
            className={`text-[13px] ${length > MAX_CHARS ? "text-down" : "text-drift"}`}
          >
            {t.ask.counter(formatNumber(length), formatNumber(MAX_CHARS))}
          </span>
          <button
            type="submit"
            disabled={!valid || busy}
            className="rounded-md bg-signal px-4 py-1.5 text-sm font-medium text-harbor hover:brightness-110 disabled:opacity-50"
          >
            {busy ? t.ask.submitting : t.ask.submit}
          </button>
        </div>
        {error && (
          <p role="alert" className="mt-3 rounded-md border border-down/40 bg-down/10 px-3 py-2 text-[13px] text-fog">
            {error}
          </p>
        )}
      </form>
    </div>
  );
}
