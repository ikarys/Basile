import { useEffect, useState } from "react";
import {
  deleteAlertWebhook,
  fetchAlertWebhook,
  fetchTeams,
  rotateAlertWebhook,
  type AlertWebhook,
  type Me,
  type Team,
} from "./api";
import { useI18n } from "./i18n";

export default function Alerts({ me }: { me: Me }) {
  const { t, formatDate, errorMessage } = useI18n();
  const [teams, setTeams] = useState<Team[]>([]);
  const [team, setTeam] = useState("");
  const [webhook, setWebhook] = useState<AlertWebhook | null>(null);
  const [token, setToken] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const [copied, setCopied] = useState(false);
  const [error, setError] = useState<string | null>(null);

  useEffect(() => {
    fetchTeams().then(
      (list) => {
        const admin = new Set(me.memberships.filter((m) => m.role === "team_admin").map((m) => m.team_id));
        const mine = me.platform_admin ? list : list.filter((tm) => admin.has(tm.id));
        setTeams(mine);
        setTeam(mine[0]?.id ?? "");
      },
      (failure) => setError(errorMessage(failure)),
    );
  }, [me]);

  useEffect(() => {
    if (!team) {
      setWebhook(null);
      setToken(null);
      setCopied(false);
      return;
    }

    const controller = new AbortController();
    setToken(null);
    setCopied(false);
    setError(null);

    fetchAlertWebhook(team, controller.signal).then(
      (data) => {
        if (!controller.signal.aborted) {
          setWebhook(data.webhook);
        }
      },
      (failure) => {
        if (!controller.signal.aborted) {
          setError(`${t.alerts.loadError} ${errorMessage(failure)}`);
        }
      },
    );

    return () => controller.abort();
  }, [team]);

  async function createWebhook() {
    if (!team) return;

    setBusy(true);
    setError(null);

    try {
      const created = await rotateAlertWebhook(me.csrf_token, team);
      setToken(created.token);
      setCopied(false);

      try {
        const data = await fetchAlertWebhook(team);
        setWebhook(data.webhook);
      } catch {
        // Keep the token visible if the metadata refresh fails.
      }
    } catch (failure) {
      setError(errorMessage(failure));
    } finally {
      setBusy(false);
    }
  }

  async function rotateWebhook() {
    if (!team) return;
    if (!window.confirm(t.alerts.rotateConfirm)) return;
    await createWebhook();
  }

  async function removeWebhook() {
    if (!team) return;
    if (!window.confirm(t.alerts.removeConfirm)) return;

    setBusy(true);
    setError(null);

    try {
      await deleteAlertWebhook(me.csrf_token, team);
      setWebhook(null);
      setToken(null);
      setCopied(false);
    } catch (failure) {
      setError(errorMessage(failure));
    } finally {
      setBusy(false);
    }
  }

  async function copyToken() {
    if (!token) return;

    try {
      await navigator.clipboard.writeText(token);
      setCopied(true);
      window.setTimeout(() => setCopied(false), 2000);
    } catch {
      setCopied(false);
    }
  }

  function dismissToken() {
    setToken(null);
    setCopied(false);
  }

  const primary =
    "rounded-md bg-signal px-3 py-1.5 text-sm font-medium text-harbor hover:brightness-110 disabled:opacity-50";
  const secondary =
    "rounded-md border border-rule px-3 py-1.5 text-[13px] text-fog hover:bg-deck disabled:opacity-50";

  return (
    <div>
      <h1 className="font-display text-2xl">{t.alerts.title}</h1>
      <p className="mt-1 text-sm text-drift">{t.alerts.description}</p>

      {error ? (
        <p role="alert" className="mt-4 rounded-md border border-down/40 bg-down/10 px-3 py-2 text-[13px] text-fog">
          {error}
        </p>
      ) : null}

      {teams.length === 0 ? (
        <p className="mt-4 text-sm text-drift">{t.alerts.noTeam}</p>
      ) : (
        <>
          <label className="mt-4 block text-sm text-fog" htmlFor="alert-team">
            {t.alerts.team}
          </label>
          <select
            id="alert-team"
            className="mt-1 h-9 rounded-md border border-rule bg-harbor px-2 text-sm focus:border-signal"
            value={team}
            disabled={busy}
            onChange={(event) => setTeam(event.target.value)}
          >
            {teams.map((tm) => (
              <option key={tm.id} value={tm.id}>
                {tm.name}
              </option>
            ))}
          </select>

          <div className="rounded-xl border border-rule bg-deck/40 p-5 mt-4">
            <div className="mb-3 flex items-center gap-2">
              <p className="font-medium text-fog">Alertmanager</p>
              <span className="rounded-full bg-white/5 px-2 py-0.5 text-xs text-drift">
                {t.alerts.webhookKind}
              </span>
            </div>
            {webhook ? (
              <p className="text-sm text-fog">
                {t.alerts.active(formatDate(webhook.created_at), webhook.created_by_name)}
              </p>
            ) : (
              <p className="text-sm text-fog">{t.alerts.none}</p>
            )}

            <div className="mt-4 flex flex-wrap gap-2">
              {webhook ? (
                <>
                  <button type="button" className={secondary} disabled={busy} onClick={rotateWebhook}>
                    {t.alerts.rotate}
                  </button>
                  <button type="button" className={secondary} disabled={busy} onClick={removeWebhook}>
                    {t.alerts.remove}
                  </button>
                </>
              ) : (
                <button type="button" className={primary} disabled={busy} onClick={createWebhook}>
                  {t.alerts.create}
                </button>
              )}
            </div>

            {token ? (
              <div className="mt-4 rounded-md border border-signal/40 bg-signal/10 p-4">
                <p className="text-sm font-medium text-fog">{t.alerts.tokenTitle}</p>
                <p className="text-[13px] text-drift">{t.alerts.tokenShownOnce}</p>
                <code className="mt-2 block break-all rounded-md bg-harbor/60 p-2 text-[13px]">{token}</code>
                <div className="mt-3 flex gap-2">
                  <button type="button" className={secondary} onClick={copyToken}>
                    {copied ? t.alerts.copied : t.alerts.copy}
                  </button>
                  <button type="button" className={secondary} onClick={dismissToken}>
                    {t.alerts.dismiss}
                  </button>
                </div>
              </div>
            ) : null}
          </div>

          <h2 className="mt-6 font-display text-lg">{t.alerts.configTitle}</h2>
          <p className="mt-1 text-sm text-drift">{t.alerts.configHelp}</p>
          <pre className="mt-2 overflow-x-auto rounded-md bg-harbor/60 p-3 text-[13px]">
            {`receivers:
  - name: basile
    webhook_configs:
      - url: ${window.location.origin}/api/alerts
        send_resolved: true
        http_config:
          authorization:
            type: Bearer
            credentials: ${token ?? ""}`}
          </pre>
          <p className="mt-2 text-sm text-drift">{t.alerts.groupHelp}</p>
        </>
      )}
    </div>
  );
}
