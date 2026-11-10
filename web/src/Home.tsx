import { useCallback, useEffect, useRef, useState } from "react";
import { fetchTools, type Me, type Tool } from "./api";
import { useI18n } from "./i18n";

function RefreshIcon({ spinning }: { spinning: boolean }) {
  return (
    <svg
      width="14"
      height="14"
      viewBox="0 0 14 14"
      fill="none"
      aria-hidden="true"
      className={spinning ? "animate-spin" : undefined}
    >
      <path
        d="M12 7a5 5 0 1 1-1.46-3.54"
        stroke="currentColor"
        strokeWidth="1.5"
        strokeLinecap="round"
      />
      <path
        d="M12 2v3h-3"
        stroke="currentColor"
        strokeWidth="1.5"
        strokeLinecap="round"
        strokeLinejoin="round"
      />
    </svg>
  );
}

function ExternalLinkIcon() {
  return (
    <svg
      width="14"
      height="14"
      viewBox="0 0 14 14"
      fill="none"
      aria-hidden="true"
      className="h-3.5 w-3.5 opacity-0 transition-opacity group-hover:opacity-100"
    >
      <path
        d="M5 3h6v6M11 3L5 9"
        stroke="currentColor"
        strokeWidth="1.5"
        strokeLinecap="round"
        strokeLinejoin="round"
      />
    </svg>
  );
}

function ToolCard({ tool, loading }: { tool: Tool; loading: boolean }) {
  const { t, formatNumber } = useI18n();

  const pill = loading ? (
    <span className="h-5 w-20 animate-pulse rounded-full bg-deck-2" />
  ) : tool.health === "up" ? (
    <span className="rounded-full bg-up/10 px-2 py-0.5 text-xs text-up">
      {tool.latency_ms !== null
        ? t.home.upWithLatency(formatNumber(tool.latency_ms))
        : t.home.up}
    </span>
  ) : tool.health === "down" ? (
    <span className="rounded-full bg-down/10 px-2 py-0.5 text-xs text-down">
      {t.common.notAnswering}
    </span>
  ) : (
    <span className="rounded-full bg-white/5 px-2 py-0.5 text-xs text-drift">
      {t.home.notMonitored}
    </span>
  );

  return (
    <a
      href={tool.url}
      target="_blank"
      rel="noopener noreferrer"
      className="group flex items-start gap-3 rounded-md border border-rule bg-deck/40 p-4 transition-colors hover:border-drift/40 hover:bg-deck-2"
    >
      <div className="flex h-9 w-9 shrink-0 items-center justify-center rounded-md border border-rule bg-harbor font-display text-signal">
        {tool.name.charAt(0).toUpperCase()}
      </div>

      <div className="min-w-0 flex-1">
        <div className="flex items-center gap-1.5">
          <span className="truncate font-medium text-fog">{tool.name}</span>
          <ExternalLinkIcon />
        </div>
        <p
          className={`mt-0.5 line-clamp-2 text-[13px] ${
            tool.description ? "text-drift" : "text-unknown"
          }`}
        >
          {tool.description || t.home.noDescription}
        </p>
      </div>

      <div className="shrink-0">{pill}</div>
    </a>
  );
}

export default function Home({ me }: { me: Me }) {
  const { t } = useI18n();
  const [tools, setTools] = useState<Tool[]>([]);
  const [loading, setLoading] = useState(true);
  const [error, setError] = useState(false);
  const [lastChecked, setLastChecked] = useState<Date>(() => new Date());
  const [now, setNow] = useState<Date>(() => new Date());
  const [revealed, setRevealed] = useState(0);
  const controllerRef = useRef<AbortController | null>(null);

  const load = useCallback(async () => {
    controllerRef.current?.abort();

    const controller = new AbortController();
    controllerRef.current = controller;

    setLoading(true);
    setError(false);
    setRevealed(0);

    try {
      const data = await fetchTools(controller.signal);
      setTools(data.tools);
      setLastChecked(new Date());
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
  }, []);

  useEffect(() => {
    load();

    const refreshInterval = window.setInterval(load, 60_000);
    const clockInterval = window.setInterval(() => setNow(new Date()), 10_000);

    return () => {
      window.clearInterval(refreshInterval);
      window.clearInterval(clockInterval);
      controllerRef.current?.abort();
    };
  }, [load]);

  useEffect(() => {
    if (loading || tools.length === 0) return;

    const reduced = window.matchMedia(
      "(prefers-reduced-motion: reduce)",
    ).matches;

    if (reduced) {
      setRevealed(tools.length);
      return;
    }

    setRevealed(0);
    let count = 0;

    const interval = window.setInterval(() => {
      count += 1;
      setRevealed(count);

      if (count >= tools.length) {
        window.clearInterval(interval);
      }
    }, 70);

    return () => window.clearInterval(interval);
  }, [loading, tools]);

  const relativeTime = (from: Date, to: Date): string => {
    const seconds = Math.floor((to.getTime() - from.getTime()) / 1000);

    if (seconds < 5) return t.common.justNow;
    if (seconds < 60) return t.common.secondsAgo(seconds);

    const minutes = Math.floor(seconds / 60);
    if (minutes < 60) return t.common.minutesAgo(minutes);

    const hours = Math.floor(minutes / 60);
    return t.common.hoursAgo(hours);
  };

  const comingItems = [
    {
      name: t.home.comingIncidentAnalysisTitle,
      description: t.home.comingIncidentAnalysisDescription,
    },
    {
      name: t.home.comingAlertHygieneTitle,
      description: t.home.comingAlertHygieneDescription,
    },
    {
      name: t.home.comingTicketTriageTitle,
      description: t.home.comingTicketTriageDescription,
    },
  ];

  const firstName = me.name.split(" ")[0];
  const hour = new Date().getHours();
  const greeting =
    hour < 12
      ? t.home.goodMorning
      : hour < 18
        ? t.home.goodAfternoon
        : t.home.goodEvening;

  const upCount = tools.filter((tool) => tool.health === "up").length;
  const downCount = tools.filter((tool) => tool.health === "down").length;
  const total = tools.length;

  let heroSentence: string;
  let heroClass = "text-fog";

  if (loading) {
    heroSentence = t.home.checkingTools;
    heroClass = "text-drift";
  } else if (total === 0) {
    heroSentence = t.home.noToolsConnected;
  } else if (downCount > 0) {
    heroSentence = t.home.toolsNeedAttention(downCount, total);
  } else if (upCount > 0) {
    heroSentence =
      upCount === 1
        ? t.home.yourToolAnswering
        : t.home.allToolsAnswering(upCount);
  } else {
    heroSentence = t.home.noToolsAnswering;
    heroClass = "text-drift";
  }

  const visibleTools = tools.slice(0, 48);

  return (
    <div>
      <p className="text-sm text-drift">
        {firstName ? `${greeting}, ${firstName}` : greeting}
      </p>

      <section
        className="mt-4 rounded-xl border border-rule bg-deck/50 p-6"
        aria-live="polite"
      >
        <h1
          className={`font-display text-[28px] leading-[1.1] tracking-tight md:text-[40px] ${heroClass}`}
        >
          {heroSentence}
        </h1>

        <div
          className="mt-6 flex gap-1.5"
          role="list"
          aria-label={t.home.toolStatusListLabel}
        >
          {loading
            ? Array.from({ length: Math.max(total, 1) }, (_, index) => (
                <div
                  key={index}
                  className="h-2.5 flex-1 animate-pulse rounded-full bg-rule"
                />
              ))
            : visibleTools.map((tool, index) => (
                <div key={tool.id} className="min-w-0 flex-1">
                  <div
                    title={tool.name}
                    aria-label={t.home.toolStatusLabel(
                      tool.name,
                      tool.health === "unknown"
                        ? t.home.notMonitored
                        : tool.health === "up"
                          ? t.home.up
                          : t.common.notAnswering,
                    )}
                    className={`h-2.5 rounded-full transition-colors duration-300 ${
                      index < revealed
                        ? tool.health === "up"
                          ? "bg-up"
                          : tool.health === "down"
                            ? "bg-down"
                            : "bg-unknown"
                        : "bg-rule"
                    }`}
                  />
                  {visibleTools.length <= 12 && (
                    <span className="mt-2 hidden truncate text-xs text-drift sm:block">
                      {tool.name}
                    </span>
                  )}
                </div>
              ))}
        </div>

        <div className="mt-6 flex items-center justify-between text-[13px] text-drift">
          <span>{t.home.checked(relativeTime(lastChecked, now))}</span>
          <button
            onClick={load}
            className="flex items-center gap-1.5 rounded-md px-2 py-1 text-drift hover:text-fog"
            aria-label={t.common.checkAgain}
          >
            <RefreshIcon spinning={loading} />
            {t.common.checkAgain}
          </button>
        </div>
      </section>

      <h2 className="mb-3 mt-10 font-display text-lg">{t.home.yourTools}</h2>

      {error && (
        <div className="mb-4 rounded-md border border-down/40 bg-down/10 px-4 py-3 text-fog">
          {t.home.toolsLoadError}
        </div>
      )}

      {!error && total === 0 && !loading && (
        <div className="rounded-xl border border-dashed border-rule p-6">
          <p className="text-fog">{t.home.noToolsConnectedEmpty}</p>
          <p className="mt-1 text-[13px] text-drift">
            {t.home.noToolsConnectedEmptyDetail}
          </p>
        </div>
      )}

      {!error && total > 0 && (
        <div className="grid gap-3 sm:grid-cols-2">
          {tools
            .slice()
            .sort(
              (a, b) =>
                ({ down: 0, up: 1, unknown: 2 }[a.health] -
                  ({ down: 0, up: 1, unknown: 2 }[b.health]) ||
                a.name.localeCompare(b.name)),
            )
            .map((tool) => (
              <ToolCard key={tool.id} tool={tool} loading={loading} />
            ))}
        </div>
      )}

      <section className="mt-10">
        <h3 className="text-sm font-medium text-fog">
          {t.home.comingNext}
        </h3>

        <div className="mt-4 grid gap-6 md:grid-cols-3">
          {comingItems.map((item) => (
            <div key={item.name} className="flex items-start gap-3">
              <span
                className="mt-1.5 h-1.5 w-1.5 rounded-full bg-rule"
                aria-hidden="true"
              />
              <div>
                <p className="text-sm text-fog">{item.name}</p>
                <p className="mt-1 text-[13px] text-drift">
                  {item.description}
                </p>
              </div>
            </div>
          ))}
        </div>
      </section>
    </div>
  );
}
