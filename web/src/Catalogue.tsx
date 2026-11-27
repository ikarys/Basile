import { useEffect, useState } from "react";
import { fetchCatalogue, fetchMcpServers, type CatalogueEntry, type McpServerView } from "./api";
import { useI18n } from "./i18n";

const CATEGORIES = ["alerting", "deployment", "cloud"] as const;
type Category = (typeof CATEGORIES)[number];
const FILTER_INPUT =
  "rounded-md border border-rule bg-harbor px-2 py-1 text-[13px] text-fog focus:border-signal";

export default function Catalogue({ onEnable }: { onEnable: (entry: CatalogueEntry) => void }) {
  const { t } = useI18n();
  const [entries, setEntries] = useState<CatalogueEntry[]>([]);
  const [servers, setServers] = useState<McpServerView[]>([]);
  const [loading, setLoading] = useState(true);
  const [failed, setFailed] = useState(false);
  const [query, setQuery] = useState("");
  const [category, setCategory] = useState<"all" | Category>("all");

  useEffect(() => {
    const controller = new AbortController();
    Promise.all([fetchCatalogue(controller.signal), fetchMcpServers(controller.signal)])
      .then(([catalogue, serverList]) => {
        setEntries(catalogue);
        setServers(serverList);
        setLoading(false);
      })
      .catch((caught: unknown) => {
        if (caught instanceof DOMException && caught.name === "AbortError") return;
        setFailed(true);
        setLoading(false);
      });
    return () => controller.abort();
  }, []);

  const isEntryEnabled = (entry: CatalogueEntry) =>
    servers.some((server) => {
      if (server.kind !== "rest") return false;
      const serverTools = server.rest?.tools ?? [];
      return entry.rest.tools.every((tool) =>
        serverTools.some((serverTool) => serverTool.name === tool.name)
      );
    });

  const q = query.trim().toLowerCase();
  const visible = entries.filter((entry) => {
    const matchesQuery =
      q === "" ||
      entry.name.toLowerCase().includes(q) ||
      entry.description.toLowerCase().includes(q) ||
      entry.account.toLowerCase().includes(q);
    const matchesCategory = category === "all" || entry.category === category;
    return matchesQuery && matchesCategory;
  });
  const groups = CATEGORIES.map((value) => ({
    value,
    entries: visible.filter((entry) => entry.category === value),
  })).filter((group) => group.entries.length > 0);

  return (
    <div>
      <header>
        <h1 className="font-display text-[28px] leading-[1.1] tracking-tight">{t.catalogue.title}</h1>
        <p className="mt-1 text-sm text-drift">{t.catalogue.description}</p>
      </header>

      <div role="search" className="mt-4 flex flex-wrap items-end gap-3">
        <div className="flex flex-col gap-1">
          <label htmlFor="catalogue-q" className="text-[13px] text-drift">
            {t.catalogue.search}
          </label>
          <input
            id="catalogue-q"
            type="search"
            maxLength={200}
            value={query}
            onChange={(event) => setQuery(event.target.value)}
            placeholder={t.catalogue.searchPlaceholder}
            className={FILTER_INPUT}
          />
        </div>
        <div className="flex flex-col gap-1">
          <label htmlFor="catalogue-category" className="text-[13px] text-drift">
            {t.catalogue.category}
          </label>
          <select
            id="catalogue-category"
            value={category}
            onChange={(event) => setCategory(event.target.value as "all" | Category)}
            className={FILTER_INPUT}
          >
            <option value="all">{t.catalogue.all}</option>
            {CATEGORIES.map((value) => (
              <option key={value} value={value}>
                {t.catalogue.categories[value]}
              </option>
            ))}
          </select>
        </div>
      </div>

      {loading ? (
        <p className="mt-6 text-sm text-drift">{t.nav.loading}</p>
      ) : failed ? (
        <div className="mt-6 rounded-md border border-down/40 bg-down/10 px-4 py-3 text-fog">
          {t.catalogue.loadError}
        </div>
      ) : groups.length === 0 ? (
        <p className="mt-6 text-sm text-drift">{t.catalogue.empty}</p>
      ) : (
        groups.map((group) => (
          <section key={group.value} aria-labelledby={`catalogue-${group.value}`} className="mt-6">
            <h2
              id={`catalogue-${group.value}`}
              className="text-[13px] font-medium uppercase tracking-wide text-drift"
            >
              {t.catalogue.categories[group.value]}
            </h2>
            <ul className="mt-2 divide-y divide-rule rounded-lg border border-rule bg-harbor/60">
              {group.entries.map((entry) => (
                <li
                  key={entry.id}
                  className="flex flex-wrap items-start justify-between gap-3 px-4 py-3"
                >
                  <div className="min-w-0 flex-1">
                    <h3 className="text-sm font-medium text-fog">{entry.name}</h3>
                    <p className="mt-0.5 text-[13px] text-drift">{entry.description}</p>
                    <p className="mt-1 text-[12px] text-drift">
                      <span className="text-fog">{t.catalogue.account}</span> {entry.account}
                    </p>
                  </div>
                  <div className="flex items-center gap-2">
                    {isEntryEnabled(entry) ? (
                      <>
                        <span className="rounded-full border border-rule px-2 py-0.5 text-[12px] text-drift">
                          {t.catalogue.enabled}
                        </span>
                        <button
                          type="button"
                          onClick={() => onEnable(entry)}
                          className="rounded-md px-2 py-1 text-[13px] text-drift hover:text-fog"
                        >
                          {t.catalogue.enableAgain}
                        </button>
                      </>
                    ) : (
                      <button
                        type="button"
                        onClick={() => onEnable(entry)}
                        className="rounded-md bg-signal px-3 py-1.5 text-sm font-medium text-harbor hover:brightness-110 focus-visible:outline focus-visible:outline-2 focus-visible:outline-signal"
                      >
                        {t.catalogue.enable}
                      </button>
                    )}
                  </div>
                </li>
              ))}
            </ul>
          </section>
        ))
      )}
    </div>
  );
}
