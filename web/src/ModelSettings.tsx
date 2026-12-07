import { useEffect, useState, type FormEvent } from "react";
import { fetchModel, putModel, testLlm, type Me, type ModelSettings as Settings } from "./api";
import { useI18n } from "./i18n";
import { CARD, ErrorLine, FIELD, PRIMARY, SECONDARY } from "./Teams";

type Outcome = { ok: true; model: string; latency: number } | { ok: false; saved: boolean; message: string };

/** Where an admin connects the LLM; `welcome` adds the first-start line while no model is set. */
export default function ModelSettings({
  me,
  welcome,
  onSaved,
}: {
  me: Me;
  welcome: boolean;
  onSaved: () => void;
}) {
  const { t, errorMessage } = useI18n();
  const [settings, setSettings] = useState<Settings | null>(null);
  const [loadFailed, setLoadFailed] = useState(false);
  const [baseUrl, setBaseUrl] = useState("");
  const [model, setModel] = useState("");
  const [apiKey, setApiKey] = useState("");
  const [removeKey, setRemoveKey] = useState(false);
  const [running, setRunning] = useState(false);
  const [outcome, setOutcome] = useState<Outcome | null>(null);
  const [saveError, setSaveError] = useState<string | null>(null);

  useEffect(() => {
    const controller = new AbortController();
    fetchModel(controller.signal)
      .then((data) => {
        setSettings(data);
        setBaseUrl(data.base_url ?? "");
        setModel(data.model ?? "");
      })
      .catch(() => {
        if (!controller.signal.aborted) setLoadFailed(true);
      });
    return () => controller.abort();
  }, []);

  const runTest = async (saved: boolean) => {
    try {
      const result = await testLlm(me.csrf_token);
      setOutcome({ ok: true, model: result.model, latency: result.latency_ms });
    } catch (failure) {
      setOutcome({ ok: false, saved, message: errorMessage(failure) });
    }
  };

  const save = async (event: FormEvent) => {
    event.preventDefault();
    if (!settings) return;
    setRunning(true);
    setOutcome(null);
    setSaveError(null);
    try {
      await putModel(me.csrf_token, {
        base_url: baseUrl.trim(),
        model: model.trim(),
        ...(removeKey ? { api_key: "" } : apiKey !== "" ? { api_key: apiKey } : {}),
      });
    } catch (failure) {
      setSaveError(errorMessage(failure));
      setRunning(false);
      return;
    }
    setSettings({
      ...settings,
      source: "database",
      has_api_key: removeKey ? false : apiKey !== "" || settings.has_api_key,
    });
    setApiKey("");
    setRemoveKey(false);
    onSaved();
    await runTest(true);
    setRunning(false);
  };

  const test = async () => {
    setRunning(true);
    setOutcome(null);
    await runTest(false);
    setRunning(false);
  };

  const heading = (
    <>
      <h1 className="font-display text-2xl tracking-tight">{t.model.title}</h1>
      <p className="mt-1 text-sm text-drift">{t.model.description}</p>
    </>
  );

  if (loadFailed) {
    return (
      <div>
        {heading}
        <ErrorLine message={t.model.loadError} />
      </div>
    );
  }

  if (!settings) {
    return (
      <div>
        {heading}
        <p className="mt-6 text-sm text-drift">{t.nav.loading}</p>
      </div>
    );
  }

  const fromEnvironment = settings.source === "environment";
  const label = "mb-1 block text-[13px] text-drift";
  const result = outcome && (
    <p
      role={outcome.ok ? "status" : "alert"}
      className={
        outcome.ok
          ? "mt-3 rounded-md border border-signal/40 bg-signal/10 px-3 py-2 text-[13px] text-fog"
          : "mt-3 rounded-md border border-down/40 bg-down/10 px-3 py-2 text-[13px] text-fog"
      }
    >
      {outcome.ok
        ? t.model.success(outcome.model, outcome.latency)
        : `${outcome.saved ? t.model.savedButFailed : t.model.testFailed} ${outcome.message}`}
    </p>
  );
  const runningLine = running && (
    <p role="status" className="mt-3 text-[13px] text-drift">
      {fromEnvironment ? t.model.testRunning : t.model.saveAndTestRunning}
    </p>
  );

  return (
    <div>
      {heading}
      {welcome && <p className="mt-4 text-sm text-fog">{t.model.welcome}</p>}

      <form onSubmit={save} className={`${CARD} mt-6 max-w-xl`}>
        <div className="space-y-4">
          <div>
            <label htmlFor="model-base-url" className={label}>
              {t.model.baseUrl}
            </label>
            <input
              id="model-base-url"
              type="url"
              className={FIELD}
              value={baseUrl}
              onChange={(event) => setBaseUrl(event.target.value)}
              placeholder={t.model.baseUrlPlaceholder}
              aria-describedby="model-base-url-help"
              readOnly={fromEnvironment}
              required
            />
            <p id="model-base-url-help" className="mt-1 text-[13px] text-drift">
              {t.model.baseUrlHelp}
            </p>
          </div>
          <div>
            <label htmlFor="model-name" className={label}>
              {t.model.modelName}
            </label>
            <input
              id="model-name"
              className={FIELD}
              value={model}
              onChange={(event) => setModel(event.target.value)}
              readOnly={fromEnvironment}
              required
            />
          </div>
          {!fromEnvironment && (
            <div>
              <label htmlFor="model-api-key" className={label}>
                {t.model.apiKey}
              </label>
              <input
                id="model-api-key"
                type="password"
                autoComplete="off"
                className={FIELD}
                value={apiKey}
                onChange={(event) => setApiKey(event.target.value)}
                placeholder={settings.has_api_key ? t.model.apiKeyStored : ""}
                disabled={!settings.can_store_key || removeKey}
                aria-describedby={settings.can_store_key ? undefined : "model-api-key-help"}
              />
              {!settings.can_store_key && (
                <p id="model-api-key-help" className="mt-1 text-[13px] text-drift">
                  {t.model.needsSecretsKey}
                </p>
              )}
              {settings.has_api_key && settings.can_store_key && (
                <div className="mt-1 flex items-center gap-3 text-[13px] text-drift">
                  {removeKey && <span>{t.model.keyWillBeRemoved}</span>}
                  <button
                    type="button"
                    className="underline underline-offset-2 hover:text-fog"
                    onClick={() => {
                      setRemoveKey((value) => !value);
                      setApiKey("");
                    }}
                  >
                    {removeKey ? t.model.keepKey : t.model.removeKey}
                  </button>
                </div>
              )}
            </div>
          )}
        </div>

        {fromEnvironment ? (
          <>
            <p className="mt-4 text-[13px] text-drift">{t.model.environment}</p>
            <div className="mt-4">
              <button type="button" className={SECONDARY} onClick={() => void test()} disabled={running}>
                {t.model.test}
              </button>
            </div>
          </>
        ) : (
          <div className="mt-4">
            <button type="submit" className={PRIMARY} disabled={running}>
              {t.model.saveAndTest}
            </button>
          </div>
        )}
        {runningLine}
        <ErrorLine message={saveError} />
        {result}
      </form>
    </div>
  );
}
