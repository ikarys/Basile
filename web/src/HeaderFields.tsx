import { useId } from "react";
import type { McpHeader } from "./api";
import { useI18n } from "./i18n";

export interface HeaderRow {
  name: string;
  value: string;
  label?: string;
  prefix?: string;
  optional?: boolean;
}

export function headersToSend(rows: HeaderRow[], stored: string[]): McpHeader[] | "missing" {
  const headers: McpHeader[] = [];

  for (const row of rows) {
    const name = row.name.trim();
    if (name.length === 0) {
      continue;
    }
    const value = row.value.trim();

    if (value.length === 0) {
      if (stored.includes(name)) {
        headers.push({ name, value: "" });
      } else if (row.label !== undefined && !row.optional) {
        return "missing";
      }
      continue;
    }

    if (row.prefix !== undefined && !value.toLowerCase().startsWith(row.prefix.toLowerCase())) {
      headers.push({ name, value: `${row.prefix}${value}` });
    } else {
      headers.push({ name, value });
    }
  }

  return headers;
}

const FIELD =
  "w-full rounded-md border border-rule bg-harbor px-3 py-2 text-sm text-fog focus-visible:outline focus-visible:outline-2 focus-visible:outline-signal";
const SMALL_BUTTON = "rounded-md px-2 py-1 text-[13px] text-drift hover:text-fog";

export default function HeaderFields({
  rows,
  onChange,
  fixedNames,
  stored,
}: {
  rows: HeaderRow[];
  onChange: (rows: HeaderRow[]) => void;
  fixedNames: boolean;
  stored: string[];
}) {
  const { t } = useI18n();
  const baseId = useId();

  const updateRow = (index: number, patch: Partial<HeaderRow>) => {
    onChange(rows.map((row, i) => (i === index ? { ...row, ...patch } : row)));
  };

  const removeRow = (index: number) => {
    onChange(rows.filter((_, i) => i !== index));
  };

  const addRow = () => {
    onChange([...rows, { name: "", value: "" }]);
  };

  return (
    <fieldset>
      <legend className="text-[13px] text-drift">{t.mcpServers.headers}</legend>
      <p className="mt-1 text-[13px] text-drift">{t.mcpServers.headersHint}</p>
      <div className="mt-3 space-y-3">
        {rows.map((row, index) => {
          const valueId = `${baseId}-value-${index}`;
          const nameId = `${baseId}-name-${index}`;
          const isStored = stored.includes(row.name);
          const placeholder = isStored
            ? t.mcpServers.unchanged
            : row.prefix !== undefined
              ? `${row.prefix}…`
              : undefined;

          if (fixedNames) {
            return (
              <div key={nameId}>
                <div className="flex items-baseline gap-2">
                  <label htmlFor={valueId} className="text-[13px] text-drift">
                    {row.label}
                    {row.optional === true && (
                      <span className="ml-1">{t.mcpServers.optional}</span>
                    )}
                  </label>
                  <span className="text-[12px] text-drift">{row.name}</span>
                </div>
                <input
                  id={valueId}
                  type="password"
                  autoComplete="off"
                  spellCheck={false}
                  value={row.value}
                  onChange={(event) => updateRow(index, { value: event.target.value })}
                  placeholder={placeholder}
                  className={`mt-1 ${FIELD}`}
                />
              </div>
            );
          }

          return (
            <div key={nameId} className="grid gap-2 sm:grid-cols-[1fr_1fr_auto] sm:items-end">
              <div>
                <label htmlFor={nameId} className="text-[13px] text-drift">
                  {t.mcpServers.headerName}
                </label>
                <input
                  id={nameId}
                  value={row.name}
                  onChange={(event) => updateRow(index, { name: event.target.value })}
                  className={`mt-1 ${FIELD}`}
                />
              </div>
              <div>
                <label htmlFor={valueId} className="text-[13px] text-drift">
                  {t.mcpServers.headerValue}
                </label>
                <input
                  id={valueId}
                  type="password"
                  autoComplete="off"
                  spellCheck={false}
                  value={row.value}
                  onChange={(event) => updateRow(index, { value: event.target.value })}
                  placeholder={placeholder}
                  className={`mt-1 ${FIELD}`}
                />
              </div>
              <button
                type="button"
                onClick={() => removeRow(index)}
                className={SMALL_BUTTON}
              >
                {t.mcpServers.removeHeader}
              </button>
            </div>
          );
        })}
      </div>
      {!fixedNames && (
        <button type="button" onClick={addRow} className={`mt-3 ${SMALL_BUTTON}`}>
          {t.mcpServers.addHeader}
        </button>
      )}
    </fieldset>
  );
}
