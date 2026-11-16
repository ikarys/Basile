import { useCallback, useEffect, useRef, useState } from "react";
import type { Connections, LlmTestResult, Me, Usage } from "./api";
import { fetchConnections, fetchUsage, testLlm, HttpError } from "./api";
import { useI18n } from "./i18n";
import ExternalTools from "./ExternalTools";

function isAbortError(error: unknown): boolean {
  return error instanceof Error && error.name === "AbortError";
}

export default function Connections({ me }: { me: Me }) {
  const { t, formatNumber, errorMessage } = useI18n();
  const [connections, setConnections] = useState<Connections | null>(null);
  const [usage, setUsage] = useState<Usage | null>(null);
  const [loadingConnections, setLoadingConnections] = useState(true);
  const [loadingUsage, setLoadingUsage] = useState(true);
  const [connectionsError, setConnectionsError] = useState(false);
  const [usageError, setUsageError] = useState(false);
  const [testing, setTesting] = useState(false);
  const [testResult, setTestResult] = useState<LlmTestResult | null>(null);
  const [testError, setTestError] = useState<string | null>(null);
  const [toolsKey, setToolsKey] = useState(0);

  const connectionsControllerRef = useRef<AbortController | null>(null);
  const usageControllerRef = useRef<AbortController | null>(null);

  const loadConnections = useCallback(async () => {
    connectionsControllerRef.current?.abort();
    const controller = new AbortController();
    connectionsControllerRef.current = controller;
    setLoadingConnections(true);
    setConnectionsError(false);

    try {
      const data = await fetchConnections(controller.signal);
      setConnections(data);
    } catch (error) {
      if (!isAbortError(error)) {
        setConnectionsError(true);
      }
    } finally {
      if (connectionsControllerRef.current === controller) {
        setLoadingConnections(false);
      }
    }
  }, []);

  const loadUsage = useCallback(async () => {
    usageControllerRef.current?.abort();
    const controller = new AbortController();
    usageControllerRef.current = controller;
    setLoadingUsage(true);
    setUsageError(false);

    try {
      const data = await fetchUsage(7, controller.signal);
      setUsage(data);
    } catch (error) {
      if (!isAbortError(error)) {
        setUsageError(true);
      }
    } finally {
      if (usageControllerRef.current === controller) {
        setLoadingUsage(false);
      }
    }
  }, []);

  useEffect(() => {
    loadConnections();
    loadUsage();

    return () => {
      if (connectionsControllerRef.current) {
        connectionsControllerRef.current.abort();
        connectionsControllerRef.current = null;
      }
      if (usageControllerRef.current) {
        usageControllerRef.current.abort();
        usageControllerRef.current = null;
      }
    };
  }, [loadConnections, loadUsage]);

  const handleCheckAgain = () => {
    loadConnections();
    loadUsage();
    setToolsKey((key) => key + 1);
  };

  const handleTest = async () => {
    setTesting(true);
    setTestError(null);
    setTestResult(null);

    try {
      const result = await testLlm(me.csrf_token);
      setTestResult(result);
      loadUsage();
    } catch (error) {
      if (error instanceof HttpError) {
        setTestError(errorMessage(error));
      } else {
        // No dedicated key for a non-HTTP model test failure.
        setTestError(t.connections.modelTestFailed);
      }
    } finally {
      setTesting(false);
    }
  };

  const loading = loadingConnections || loadingUsage;

  return (
    <div>
      <header className="flex flex-wrap items-start justify-between gap-3">
        <div>
          <h1 className="font-display text-[28px] leading-[1.1] tracking-tight">
            {t.connections.title}
          </h1>
          <p className="mt-1 text-sm text-drift">
            {t.connections.description}
          </p>
        </div>
        <button
          type="button"
          onClick={handleCheckAgain}
          disabled={loading}
          className="flex items-center gap-1.5 rounded-md px-2 py-1 text-[13px] text-drift hover:text-fog focus-visible:outline focus-visible:outline-2 focus-visible:outline-signal disabled:opacity-50"
        >
          <svg
            className={loading ? "h-4 w-4 animate-spin" : "h-4 w-4"}
            viewBox="0 0 24 24"
            fill="none"
            stroke="currentColor"
            strokeWidth="2"
            aria-hidden="true"
          >
            <path
              strokeLinecap="round"
              strokeLinejoin="round"
              d="M4 4v5h5M20 20v-5h-5M5.5 9a7 7 0 0 1 11.9-2.5M18.5 15a7 7 0 0 1-11.9 2.5"
            />
          </svg>
          {t.common.checkAgain}
        </button>
      </header>

      {connectionsError && (
        <div className="mt-4 rounded-md border border-down/40 bg-down/10 px-4 py-3 text-fog">
          {t.connections.connectionsLoadError}
        </div>
      )}

      <section
        aria-live="polite"
        className="mt-4 rounded-xl border border-rule bg-deck/40 p-5"
      >
        <h2 className="mb-3 font-display text-lg">
          {t.connections.aiGateway}
        </h2>

        {loadingConnections && !connections ? (
          <div className="space-y-3">
            <div className="h-5 w-48 animate-pulse rounded bg-deck-2" />
            <div className="h-4 w-64 animate-pulse rounded bg-deck-2" />
            <div className="h-8 w-32 animate-pulse rounded bg-deck-2" />
          </div>
        ) : connections ? (
          <div>
            {connections.llm === null ? (
              <div>
                <span className="rounded-full bg-white/5 px-2 py-0.5 text-xs text-drift">
                  {t.connections.notConfigured}
                </span>
                <p className="mt-2 text-sm text-drift">
                  {t.connections.notConfiguredDetail}
                </p>
              </div>
            ) : (
              <div>
                <div className="flex flex-wrap items-center gap-2">
                  <p className="font-display text-lg">
                    {connections.llm.model}
                  </p>
                  {connections.llm.ok ? (
                    <span className="rounded-full bg-up/10 px-2 py-0.5 text-xs text-up">
                      {t.connections.answeringWithLatency(
                        formatNumber(connections.llm.latency_ms),
                      )}
                    </span>
                  ) : (
                    <span className="rounded-full bg-down/10 px-2 py-0.5 text-xs text-down">
                      {t.common.notAnswering}
                    </span>
                  )}
                </div>
                <p className="mt-1 break-all text-[13px] text-drift">
                  {connections.llm.base_url}
                </p>
                <p className="mt-2 text-[13px] text-drift">
                  {t.connections.modelsAvailable(
                    connections.llm.models.length,
                  )}
                </p>
                {!connections.llm.model_listed && connections.llm.ok && (
                  <p className="mt-1 text-[13px] text-down">
                    {t.connections.modelNotListed}
                  </p>
                )}
                {connections.llm.error && (
                  <p className="mt-1 text-[13px] text-down">
                    {connections.llm.error}
                  </p>
                )}
              </div>
            )}

            {connections.llm && (
              <div className="mt-4">
                <button
                  type="button"
                  onClick={handleTest}
                  disabled={testing}
                  className="rounded-md bg-signal px-3 py-1.5 text-sm font-medium text-harbor hover:brightness-110 focus-visible:outline focus-visible:outline-2 focus-visible:outline-signal disabled:opacity-50"
                >
                  {testing ? t.connections.testing : t.connections.testModel}
                </button>
              </div>
            )}

            {testResult && (
              <div className="mt-4 rounded-md border border-rule bg-harbor/60 p-3 text-[13px]">
                <p>
                  {t.connections.tokensReply(
                    formatNumber(testResult.latency_ms),
                    formatNumber(testResult.prompt_tokens),
                    formatNumber(testResult.completion_tokens),
                    "",
                  )}
                  <code className="break-all">
                    {JSON.stringify(testResult.reply)}
                  </code>
                </p>
                <p className="mt-1 text-drift">
                  {t.connections.testRecorded}
                </p>
              </div>
            )}

            {testError && (
              <div className="mt-4 rounded-md border border-down/40 bg-down/10 px-4 py-3 text-fog">
                {testError}
              </div>
            )}
          </div>
        ) : (
          <p className="text-sm text-drift">
            {t.connections.noConnectionData}
          </p>
        )}
      </section>

      <section className="mt-10">
        <h2 className="mb-3 font-display text-lg">
          {t.connections.dataSources}
        </h2>
        <p className="text-[13px] text-drift">
          {t.connections.dataSourcesDescription}
        </p>

        <div className="mt-4">
          {loadingConnections && !connections ? (
            <div className="grid gap-3 sm:grid-cols-2">
              <div className="h-24 animate-pulse rounded-xl bg-deck-2" />
              <div className="h-24 animate-pulse rounded-xl bg-deck-2" />
            </div>
          ) : connections ? (
            connections.mcp.length === 0 ? (
              <div className="rounded-xl border border-dashed border-rule p-6">
                <p className="text-sm text-fog">
                  {t.connections.noDataSources}
                </p>
                <p className="mt-1 text-[13px] text-drift">
                  {t.connections.noDataSourcesDetail}
                </p>
              </div>
            ) : (
              <div className="grid gap-3 sm:grid-cols-2">
                {connections.mcp.map((source) => (
                  <div
                    key={source.id}
                    className="rounded-xl border border-rule bg-deck/40 p-5"
                  >
                    <div className="flex items-start gap-3">
                      <div className="flex h-9 w-9 items-center justify-center rounded-md border border-rule bg-harbor font-display text-signal">
                        {source.name.charAt(0)}
                      </div>
                      <div className="min-w-0 flex-1">
                        <div className="flex flex-wrap items-center gap-2">
                          <p className="font-medium text-fog">{source.name}</p>
                          {source.ok ? (
                            <span className="rounded-full bg-up/10 px-2 py-0.5 text-xs text-up">
                              {t.connections.upWithTools(source.tools.length)}
                            </span>
                          ) : (
                            <span className="rounded-full bg-down/10 px-2 py-0.5 text-xs text-down">
                              {t.common.notAnswering}
                            </span>
                          )}
                        </div>
                        <p className="truncate text-[13px] text-drift">
                          {source.url}
                        </p>
                        {source.error && (
                          <p className="mt-1 line-clamp-2 text-[13px] text-down">
                            {source.error}
                          </p>
                        )}
                        <details className="mt-2">
                          <summary className="cursor-pointer text-[13px] text-drift hover:text-fog">
                            {t.connections.showTools}
                          </summary>
                          {source.tools.length === 0 ? (
                            <p className="pt-2 text-[13px] text-drift">
                              {t.connections.noTools}
                            </p>
                          ) : (
                            <ul className="max-h-48 overflow-auto pt-2">
                              {source.tools.map((tool, index) => (
                                <li
                                  key={`${tool.name}-${index}`}
                                  className="py-1 text-[13px] text-fog"
                                  title={tool.description}
                                >
                                  {tool.name}
                                </li>
                              ))}
                            </ul>
                          )}
                        </details>
                      </div>
                    </div>
                  </div>
                ))}
              </div>
            )
          ) : (
            <p className="text-sm text-drift">
              {t.connections.noDataSourceData}
            </p>
          )}
        </div>
      </section>

      <section className="mt-10">
        <h2 className="mb-3 font-display text-lg">
          {t.connections.aiUsageLast7Days}
        </h2>

        {usageError && (
          <div className="mb-4 rounded-md border border-down/40 bg-down/10 px-4 py-3 text-fog">
            {t.connections.usageLoadError}
          </div>
        )}

        {loadingUsage && !usage ? (
          <div className="space-y-4">
            <div className="grid grid-cols-3 gap-3">
              <div className="h-20 animate-pulse rounded-xl bg-deck-2" />
              <div className="h-20 animate-pulse rounded-xl bg-deck-2" />
              <div className="h-20 animate-pulse rounded-xl bg-deck-2" />
            </div>
            <div className="h-32 animate-pulse rounded-xl bg-deck-2" />
          </div>
        ) : usage ? (
          <div>
            <div className="grid grid-cols-3 gap-3">
              <div className="rounded-xl border border-rule bg-deck/40 p-5">
                <p className="font-display text-2xl tabular-nums">
                  {formatNumber(usage.calls)}
                </p>
                <p className="mt-1 text-[13px] text-drift">
                  {t.connections.calls}
                </p>
              </div>
              <div className="rounded-xl border border-rule bg-deck/40 p-5">
                <p className="font-display text-2xl tabular-nums">
                  {formatNumber(usage.prompt_tokens)}
                </p>
                <p className="mt-1 text-[13px] text-drift">
                  {t.connections.tokensIn}
                </p>
              </div>
              <div className="rounded-xl border border-rule bg-deck/40 p-5">
                <p className="font-display text-2xl tabular-nums">
                  {formatNumber(usage.completion_tokens)}
                </p>
                <p className="mt-1 text-[13px] text-drift">
                  {t.connections.tokensOut}
                </p>
              </div>
            </div>

            <div className="mt-4 overflow-x-auto">
              <table className="w-full text-sm">
                <thead>
                  <tr>
                    <th className="pb-2 text-left text-[13px] font-normal text-drift">
                      {t.connections.person}
                    </th>
                    <th className="pb-2 text-left text-[13px] font-normal text-drift">
                      {t.connections.tool}
                    </th>
                    <th className="pb-2 text-right text-[13px] font-normal text-drift">
                      {t.connections.calls}
                    </th>
                    <th className="pb-2 text-right text-[13px] font-normal text-drift">
                      {t.connections.tokensIn}
                    </th>
                    <th className="pb-2 text-right text-[13px] font-normal text-drift">
                      {t.connections.tokensOut}
                    </th>
                  </tr>
                </thead>
                <tbody>
                  {usage.totals.length === 0 ? (
                    <tr>
                      <td colSpan={5} className="py-2 text-sm text-drift">
                        {t.connections.noAiCalls}
                      </td>
                    </tr>
                  ) : (
                    usage.totals.map((row, index) => (
                      <tr
                        key={`${row.actor}-${row.tool}-${index}`}
                        className="border-t border-rule"
                      >
                        <td className="py-2 text-fog">{row.actor}</td>
                        <td className="py-2 text-fog">{row.tool}</td>
                        <td className="py-2 text-right tabular-nums text-fog">
                          {formatNumber(row.calls)}
                        </td>
                        <td className="py-2 text-right tabular-nums text-fog">
                          {formatNumber(row.prompt_tokens)}
                        </td>
                        <td className="py-2 text-right tabular-nums text-fog">
                          {formatNumber(row.completion_tokens)}
                        </td>
                      </tr>
                    ))
                  )}
                </tbody>
              </table>
            </div>
          </div>
        ) : (
          <p className="text-sm text-drift">{t.connections.noUsageData}</p>
        )}
      </section>

      <ExternalTools reloadKey={toolsKey} />
    </div>
  );
}
