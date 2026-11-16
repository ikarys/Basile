import { useCallback, useEffect, useRef, useState } from "react";
import {
  HttpError,
  TOOL_CATEGORIES,
  fetchMcpPolicy,
  fetchMcpTools,
  putMcpPolicy,
  putMcpTool,
  type Layer,
  type McpTool,
  type Me,
  type ToolCategory,
} from "./api";
import { useI18n } from "./i18n";

const SELECT = "h-9 rounded-md border border-rule bg-harbor px-2 text-sm focus:border-signal";

export function Switch({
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
      className={`relative h-5 w-9 shrink-0 rounded-[3px] border transition-colors disabled:opacity-40 ${
        checked ? "border-signal bg-signal" : "border-rule bg-harbor"
      }`}
    >
      <span
        className={`absolute top-0.5 h-3.5 w-3.5 rounded-[2px] transition-all ${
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

export default function SourcePolicy({ me, source, team }: { me: Me; source: string; team: string | null }) {
  const { t, errorMessage } = useI18n();
  const [tools, setTools] = useState<McpTool[] | null>(null);
  const [layer, setLayer] = useState<Layer | null>(null);
  const latest = useRef(0);
  const [error, setError] = useState<string | null>(null);

  const teamView = team !== null;

  // A slow answer for a previous source or team must not overwrite the current one.
  const load = useCallback(async () => {
    if (!source) return;
    const request = ++latest.current;
    try {
      const [list, stored] = await Promise.all([
        fetchMcpTools(source, team),
        fetchMcpPolicy(source, team),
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
  }, [source, team, errorMessage, t.mcp.loadError]);

  useEffect(() => {
    setTools(null);
    setLayer(null);
    if (source) void load();
    // Only a change of source or team reloads; `load` also changes with the locale.
  }, [source, team]);

  const persist = async (next: Layer) => {
    try {
      await putMcpPolicy(me.csrf_token, source, { team_id: team, ...next });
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
                  disabled={teamView && !tools.some((tool) => tool.category === category && tool.ceiling_on)}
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
                  {team === null && <th className="px-4 py-2 font-normal">{t.mcp.reviewed}</th>}
                </tr>
              </thead>
              <tbody>
                {tools.length === 0 && (
                  <tr>
                    <td colSpan={team === null ? 4 : 3} className="px-4 py-6 text-center text-drift">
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
                        disabled={teamView}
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
                        disabled={teamView && !tool.ceiling_on}
                      />
                    </td>
                    {team === null && (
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
