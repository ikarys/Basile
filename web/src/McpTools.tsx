import { useCallback, useEffect, useRef, useState } from "react";
import {
  HttpError,
  TOOL_CATEGORIES,
  fetchMcpPolicy,
  fetchMcpSources,
  fetchMcpTools,
  fetchTeams,
  putMcpPolicy,
  putMcpTool,
  type Layer,
  type McpSource,
  type McpTool,
  type Me,
  type Team,
  type ToolCategory,
} from "./api";
import { useI18n } from "./i18n";

const SELECT = "h-9 rounded-md border border-rule bg-harbor px-2 text-sm focus:border-signal";

function Switch({
  checked,
  onChange,
  label,
  disabled,
}: {
  checked: boolean;
  onChange: (on: boolean) => void;
  label: string;
  disabled?: boolean;
}) {
  return (
    <button
      type="button"
      role="switch"
      aria-checked={checked}
      aria-label={label}
      disabled={disabled}
      onClick={() => onChange(!checked)}
      className={`relative h-5 w-9 shrink-0 rounded-full border transition-colors disabled:opacity-40 ${
        checked ? "border-signal bg-signal" : "border-rule bg-harbor"
      }`}
    >
      <span
        className={`absolute top-0.5 h-3.5 w-3.5 rounded-full transition-all ${
          checked ? "left-[18px] bg-harbor" : "left-0.5 bg-drift"
        }`}
      />
    </button>
  );
}

const NONE: Layer = {
  switches: { read: false, write: false, destructive: false },
  overrides: {},
};

const isOn = (layer: Layer, tool: McpTool) =>
  layer.overrides[tool.name] ?? layer.switches[tool.category];

export default function McpTools({ me }: { me: Me }) {
  const { t, errorMessage } = useI18n();
  const [sources, setSources] = useState<McpSource[] | null>(null);
  const [teams, setTeams] = useState<Team[]>([]);
  const [source, setSource] = useState("");
  const [scope, setScope] = useState(""); // "" is the platform ceiling
  const [tools, setTools] = useState<McpTool[] | null>(null);
  const [layer, setLayer] = useState<Layer | null>(null);
  const latest = useRef(0);
  const [error, setError] = useState<string | null>(null);

  const platform = me.platform_admin;
  const team = scope !== "";

  useEffect(() => {
    fetchMcpSources().then(
      (list) => {
        setSources(list);
        setSource(list[0]?.id ?? "");
      },
      (failure) => setError(errorMessage(failure)),
    );
    fetchTeams().then(
      (list) => {
        const admin = new Set(
          me.memberships.filter((m) => m.role === "team_admin").map((m) => m.team_id),
        );
        const mine = platform ? list : list.filter((tm) => admin.has(tm.id));
        setTeams(mine);
        if (!platform) setScope(mine[0]?.id ?? "");
      },
      (failure) => setError(errorMessage(failure)),
    );
    // Runs once: the lists do not change while the page is open.
  }, []);

  // A slow answer for a previous source or scope must not overwrite the current one.
  const load = useCallback(async () => {
    if (!source) return;
    const request = ++latest.current;
    try {
      const [list, stored] = await Promise.all([
        fetchMcpTools(source, scope || null),
        fetchMcpPolicy(source, scope || null),
      ]);
      if (request !== latest.current) return;
      setTools(list);
      setLayer(stored ?? NONE);
      setError(null);
    } catch (failure) {
      if (request !== latest.current) return;
      setTools(null);
      setLayer(null);
      setError(failure instanceof HttpError ? errorMessage(failure) : t.mcp.loadError);
    }
  }, [source, scope, errorMessage, t.mcp.loadError]);

  useEffect(() => {
    setTools(null);
    setLayer(null);
    // A team admin with no team has no scope to edit.
    if (platform || scope !== "") void load();
    // Only a change of source or scope reloads; `load` also changes with the locale.
  }, [source, scope]);

  const persist = async (next: Layer) => {
    try {
      await putMcpPolicy(me.csrf_token, source, { team_id: scope || null, ...next });
      await load();
    } catch (failure) {
      setError(errorMessage(failure));
    }
  };

  const setCategory = (category: ToolCategory, on: boolean) =>
    layer && persist({ ...layer, switches: { ...layer.switches, [category]: on } });

  const setTool = (tool: McpTool, on: boolean) => {
    if (!layer) return;
    const overrides = { ...layer.overrides };
    if (on === layer.switches[tool.category]) delete overrides[tool.name];
    else overrides[tool.name] = on;
    return persist({ ...layer, overrides });
  };

  const review = async (tool: McpTool, override: ToolCategory | null, reviewed: boolean) => {
    try {
      await putMcpTool(me.csrf_token, source, tool.name, {
        category_override: override,
        reviewed,
      });
      await load();
    } catch (failure) {
      setError(errorMessage(failure));
    }
  };

  return (
    <div>
      <h1 className="font-display text-2xl tracking-tight">{t.mcp.title}</h1>
      <p className="mt-1 text-sm text-drift">{t.mcp.description}</p>

      {sources?.length === 0 && (
        <p className="mt-6 rounded-xl border border-dashed border-rule p-6 text-sm text-fog">
          {t.mcp.noSources}
        </p>
      )}

      {sources && sources.length > 0 && (
        <div className="mt-6 flex flex-wrap gap-4">
          <div>
            <label htmlFor="mcp-source" className="mb-1 block text-[13px] text-drift">
              {t.mcp.source}
            </label>
            <select id="mcp-source" value={source} onChange={(e) => setSource(e.target.value)} className={SELECT}>
              {sources.map((s) => (
                <option key={s.id} value={s.id}>
                  {s.name}
                </option>
              ))}
            </select>
          </div>
          <div>
            <label htmlFor="mcp-scope" className="mb-1 block text-[13px] text-drift">
              {t.mcp.scope}
            </label>
            <select id="mcp-scope" value={scope} onChange={(e) => setScope(e.target.value)} className={SELECT}>
              {platform && <option value="">{t.mcp.ceiling}</option>}
              {teams.map((tm) => (
                <option key={tm.id} value={tm.id}>
                  {tm.name}
                </option>
              ))}
            </select>
          </div>
        </div>
      )}

      {error && (
        <p role="alert" className="mt-4 rounded-md border border-down/40 bg-down/10 px-3 py-2 text-[13px] text-fog">
          {error}
        </p>
      )}

      {layer && tools && (
        <>
          <h2 className="mb-2 mt-8 font-display text-lg">{t.mcp.categories}</h2>
          <div className="flex flex-wrap gap-6">
            {TOOL_CATEGORIES.map((category) => (
              <label key={category} className="flex items-center gap-2 text-sm">
                <Switch
                  checked={layer.switches[category]}
                  onChange={(on) => void setCategory(category, on)}
                  label={t.mcp.categoryNames[category]}
                  disabled={team && !tools.some((tool) => tool.category === category && tool.ceiling_on)}
                />
                {t.mcp.categoryNames[category]}
              </label>
            ))}
          </div>

          <div className="mt-6 overflow-x-auto rounded-xl border border-rule">
            <table className="w-full text-left text-sm">
              <thead className="bg-deck/40 text-[13px] text-drift">
                <tr>
                  <th className="px-4 py-2 font-normal">{t.mcp.toolName}</th>
                  <th className="px-4 py-2 font-normal">{t.mcp.category}</th>
                  <th className="px-4 py-2 font-normal">{t.mcp.state}</th>
                  {platform && <th className="px-4 py-2 font-normal">{t.mcp.reviewed}</th>}
                </tr>
              </thead>
              <tbody>
                {tools.length === 0 && (
                  <tr>
                    <td colSpan={4} className="px-4 py-6 text-center text-drift">
                      {t.mcp.noTools}
                    </td>
                  </tr>
                )}
                {tools.map((tool) => (
                  <tr key={tool.name} className="border-t border-rule align-top">
                    <td className="px-4 py-2">
                      <span className="break-all text-fog">{tool.name}</span>
                      {tool.new && (
                        <span title={t.mcp.newHint} className="ml-2 rounded-full bg-signal/15 px-2 py-0.5 text-xs text-signal">
                          {t.mcp.newBadge}
                        </span>
                      )}
                      {tool.description && (
                        <p className="mt-0.5 line-clamp-2 text-[13px] text-drift">{tool.description}</p>
                      )}
                    </td>
                    <td className="px-4 py-2">
                      <select
                        aria-label={`${t.mcp.category}: ${tool.name}`}
                        title={t.mcp.hintedAs(t.mcp.categoryNames[tool.hint_category])}
                        disabled={!platform}
                        value={tool.category}
                        onChange={(e) => {
                          const next = e.target.value as ToolCategory;
                          void review(tool, next === tool.hint_category ? null : next, tool.reviewed);
                        }}
                        className={`${SELECT} disabled:opacity-60`}
                      >
                        {TOOL_CATEGORIES.map((c) => (
                          <option key={c} value={c}>
                            {t.mcp.categoryNames[c]}
                          </option>
                        ))}
                      </select>
                    </td>
                    <td className="px-4 py-2">
                      <Switch
                        checked={isOn(layer, tool)}
                        onChange={(on) => void setTool(tool, on)}
                        label={`${t.mcp.state}: ${tool.name}`}
                        disabled={team && !tool.ceiling_on}
                      />
                    </td>
                    {platform && (
                      <td className="px-4 py-2">
                        {tool.reviewed ? (
                          <span className="text-[13px] text-up">{t.mcp.reviewed}</span>
                        ) : (
                          <button
                            type="button"
                            onClick={() =>
                              void review(
                                tool,
                                tool.category_override,
                                true,
                              )
                            }
                            className="rounded-md border border-rule px-3 py-1 text-[13px] text-fog hover:bg-deck"
                          >
                            {t.mcp.markReviewed}
                          </button>
                        )}
                      </td>
                    )}
                  </tr>
                ))}
              </tbody>
            </table>
          </div>
        </>
      )}
    </div>
  );
}
