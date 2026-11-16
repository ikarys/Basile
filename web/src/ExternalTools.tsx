import { useEffect, useState } from "react";
import { fetchTools, type Tool } from "./api";
import { useI18n } from "./i18n";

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

export default function ExternalTools({ reloadKey }: { reloadKey: number }) {
  const { t } = useI18n();
  const [tools, setTools] = useState<Tool[]>([]);
  const [loading, setLoading] = useState(true);
  const [error, setError] = useState(false);

  useEffect(() => {
    const controller = new AbortController();

    setLoading(true);
    setError(false);

    fetchTools(controller.signal)
      .then((data) => {
        setTools(data.tools);
      })
      .catch((err) => {
        if (err instanceof DOMException && err.name === "AbortError") {
          return;
        }

        setError(true);
      })
      .finally(() => {
        if (!controller.signal.aborted) {
          setLoading(false);
        }
      });

    return () => {
      controller.abort();
    };
  }, [reloadKey]);

  const total = tools.length;

  return (
    <section className="mt-4 rounded-xl border border-rule bg-deck/40 p-5">
      <h2 className="mb-3 font-display text-lg">{t.home.yourTools}</h2>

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
    </section>
  );
}
