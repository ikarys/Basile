import type { RestApi } from "./api";
import { useI18n } from "./i18n";
import { Switch } from "./SourcePolicy";

export type RestTool = RestApi["tools"][number];

const FIELD = "w-full rounded-md border border-rule bg-harbor px-3 py-2 text-fog focus:border-signal";
const LABEL = "text-[13px] text-drift";
const SMALL_BUTTON = "rounded-md px-2 py-1 text-[13px] text-drift hover:text-fog";

type Param = NonNullable<RestTool["params"]>[number];

export default function RestOperations({ value, onChange }: { value: RestTool[]; onChange: (tools: RestTool[]) => void }) {
  const { t } = useI18n();

  const updateTool = (index: number, updater: (tool: RestTool) => RestTool) => {
    onChange(value.map((tool, i): RestTool => (i === index ? updater(tool) : tool)));
  };

  const removeOperation = (index: number) => {
    onChange(value.filter((_, i) => i !== index));
  };

  const addOperation = () => {
    onChange([...value, { name: "", description: "", path: "", params: [] } as RestTool]);
  };

  const updateParam = (toolIndex: number, paramIndex: number, updater: (param: Param) => Param) => {
    onChange(
      value.map((tool, i): RestTool =>
        i === toolIndex
          ? { ...tool, params: (tool.params ?? []).map((param, j) => (j === paramIndex ? updater(param) : param)) }
          : tool
      )
    );
  };

  const removeParam = (toolIndex: number, paramIndex: number) => {
    onChange(
      value.map((tool, i): RestTool =>
        i === toolIndex ? { ...tool, params: (tool.params ?? []).filter((_, j) => j !== paramIndex) } : tool
      )
    );
  };

  const addParam = (toolIndex: number) => {
    onChange(
      value.map((tool, i): RestTool =>
        i === toolIndex
          ? { ...tool, params: [...(tool.params ?? []), { name: "", description: "", required: false } as Param] }
          : tool
      )
    );
  };

  return (
    <div className="space-y-3">
      {value.length === 0 ? (
        <p className="text-[13px] text-drift">{t.restOps.empty}</p>
      ) : (
        value.map((tool, i) => {
          const params = tool.params ?? [];
          return (
            <section key={i} className="rounded-md border border-rule p-3 space-y-3">
              <div className="flex items-center justify-between">
                <span className={LABEL}>{t.restOps.operation}</span>
                <button type="button" className={SMALL_BUTTON} onClick={() => removeOperation(i)}>
                  {t.restOps.removeOperation}
                </button>
              </div>
              <div className="space-y-2">
                <label htmlFor={`rest-op-${i}-name`} className={LABEL}>
                  {t.restOps.name}
                </label>
                <input
                  id={`rest-op-${i}-name`}
                  required
                  className={FIELD}
                  value={tool.name}
                  onChange={(e) => updateTool(i, (current) => ({ ...current, name: e.target.value }))}
                  placeholder="list_alerts"
                />
              </div>
              <div className="space-y-2">
                <label htmlFor={`rest-op-${i}-path`} className={LABEL}>
                  {t.restOps.path}
                </label>
                <input
                  id={`rest-op-${i}-path`}
                  required
                  className={`${FIELD} font-mono`}
                  value={tool.path}
                  onChange={(e) => updateTool(i, (current) => ({ ...current, path: e.target.value }))}
                  placeholder="/v2/alerts"
                />
                <p className="mt-1 text-[13px] text-drift">{t.restOps.pathHint}</p>
              </div>
              <div className="space-y-2">
                <label htmlFor={`rest-op-${i}-description`} className={LABEL}>
                  {t.restOps.description}
                </label>
                <textarea
                  id={`rest-op-${i}-description`}
                  rows={2}
                  className={FIELD}
                  value={tool.description ?? ""}
                  onChange={(e) => updateTool(i, (current) => ({ ...current, description: e.target.value }))}
                  placeholder="List alerts, newest first."
                />
              </div>
              <div className="space-y-2">
                <div className="flex items-center justify-between">
                  <span className={LABEL}>{t.restOps.params}</span>
                  <button type="button" className={SMALL_BUTTON} onClick={() => addParam(i)}>
                    + {t.restOps.addParam}
                  </button>
                </div>
                {params.length > 0 ? (
                  <div className="space-y-2">
                    {params.map((param, j) => (
                      <div key={j} className="grid gap-2 sm:grid-cols-[1fr_2fr_auto_auto] items-end">
                        <div>
                          <label htmlFor={`rest-op-${i}-param-${j}-name`} className={LABEL}>
                            {t.restOps.paramName}
                          </label>
                          <input
                            id={`rest-op-${i}-param-${j}-name`}
                            className={`${FIELD} font-mono`}
                            value={param.name}
                            onChange={(e) => updateParam(i, j, (current) => ({ ...current, name: e.target.value }))}
                            placeholder="query"
                          />
                        </div>
                        <div>
                          <label htmlFor={`rest-op-${i}-param-${j}-description`} className={LABEL}>
                            {t.restOps.paramDescription}
                          </label>
                          <input
                            id={`rest-op-${i}-param-${j}-description`}
                            className={FIELD}
                            value={param.description ?? ""}
                            onChange={(e) => updateParam(i, j, (current) => ({ ...current, description: e.target.value }))}
                            placeholder="search query"
                          />
                        </div>
                        <div className="flex items-center gap-2 pb-2">
                          <Switch
                            checked={param.required ?? false}
                            label={t.restOps.required}
                            onChange={(checked) => updateParam(i, j, (current) => ({ ...current, required: checked }))}
                          />
                          <span className={LABEL}>{t.restOps.required}</span>
                        </div>
                        <button type="button" className={SMALL_BUTTON} onClick={() => removeParam(i, j)}>
                          {t.restOps.removeParam}
                        </button>
                      </div>
                    ))}
                  </div>
                ) : null}
              </div>
            </section>
          );
        })
      )}
      <button type="button" className={SMALL_BUTTON} onClick={addOperation}>
        + {t.restOps.addOperation}
      </button>
    </div>
  );
}
