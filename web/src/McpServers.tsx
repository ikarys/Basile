import { useCallback, useEffect, useRef, useState, type FormEvent } from "react";
import type {
  CatalogueEntry,
  McpHeader,
  McpServerForm,
  McpServerTest,
  McpServerView,
  Me,
  OAuthStatus,
} from "./api";
import {
  connectOAuth,
  createMcpServer,
  deleteMcpServer,
  disconnectOAuth,
  fetchMcpServers,
  fetchOAuthStatuses,
  takeOAuthOutcome,
  testMcpServer,
  updateMcpServer,
  HttpError,
} from "./api";
import { useI18n } from "./i18n";
import { Pager, pageOf } from "./Pager";
import HeaderFields, { headersToSend, type HeaderRow } from "./HeaderFields";
import SourcePolicy, { Switch } from "./SourcePolicy";

// Mirrors basile_connectors::mcp::valid_id: lowercase ASCII, digits and hyphens, 64 at most.
function slugOf(name: string): string {
  return name
    .normalize("NFD")
    .replace(/[\u0300-\u036f]/g, "")
    .toLowerCase()
    .replace(/[^a-z0-9]+/g, "-")
    .slice(0, 64)
    .replace(/^-+|-+$/g, "");
}

const FIELD =
  "w-full rounded-md border border-rule bg-harbor px-3 py-2 text-sm text-fog focus-visible:outline focus-visible:outline-2 focus-visible:outline-signal";
const PRIMARY_BUTTON =
  "rounded-md bg-signal px-3 py-1.5 text-sm font-medium text-harbor hover:brightness-110 focus-visible:outline focus-visible:outline-2 focus-visible:outline-signal disabled:opacity-50";
const SECONDARY_BUTTON = "rounded-md px-2 py-1 text-[13px] text-drift hover:text-fog";
const FILTER_INPUT =
  "rounded-md border border-rule bg-harbor px-2 py-1 text-[13px] text-fog focus:border-signal";
const PAGE_SIZE = 10;
const ERROR_BOX = "rounded-md border border-down/40 bg-down/10 px-4 py-3 text-fog";
const ICON_BUTTON = "rounded-md p-1.5 text-drift hover:bg-white/5 hover:text-fog";

function ActionIcon({ d }: { d: string }) {
  return (
    <svg width="16" height="16" viewBox="0 0 16 16" fill="none" aria-hidden="true">
      <path d={d} stroke="currentColor" strokeWidth="1.5" strokeLinecap="round" strokeLinejoin="round" />
    </svg>
  );
}

const PENCIL = "M10.5 2.5l3 3L6 13H3v-3l7.5-7.5Z";
const TRASH = "M3 4.5h10M6.5 4.5V3h3v1.5M4.5 4.5l.5 8.5h6l.5-8.5M7 7v4M9 7v4";

function isAbortError(error: unknown): boolean {
  return error instanceof Error && error.name === "AbortError";
}

type FormMode = { mode: "create" } | { mode: "edit"; server: McpServerView };

function parseAllowedTools(value: string): string[] | null {
  const lines = value
    .split("\n")
    .map((line) => line.trim())
    .filter((line) => line.length > 0);
  return lines.length === 0 ? null : lines;
}

function OAuthChip({ token }: { token: OAuthStatus | undefined }) {
  const { t } = useI18n();
  if (token === undefined) {
    return <span className="rounded-full bg-down/10 px-2 py-0.5 text-xs text-down">{t.mcpServers.notConnected}</span>;
  }
  if (token.needs_reconnect) {
    return <span className="rounded-full bg-down/10 px-2 py-0.5 text-xs text-down">{t.mcpServers.reconnect}</span>;
  }
  return (
    <span className="rounded-full bg-up/10 px-2 py-0.5 text-xs text-up">
      {t.mcpServers.connectedBy(token.connected_by ?? "?")}
    </span>
  );
}

function ServerCard({
  server,
  me,
  token,
  testResult,
  onTest,
  onEdit,
  onUseOAuth,
  onConnect,
  onDisconnect,
  onDelete,
  onToggle,
}: {
  server: McpServerView;
  me: Me;
  token: OAuthStatus | undefined;
  testResult: McpServerTest | "running" | undefined;
  onTest: () => void;
  onEdit: () => void;
  onUseOAuth: () => void;
  onConnect: () => void;
  onDisconnect: () => void;
  onDelete: () => void;
  onToggle: (enabled: boolean) => void;
}) {
  const { t } = useI18n();
  const [open, setOpen] = useState(false);

  return (
    // The tool table needs the full width.
    <div className={`rounded-xl border border-rule bg-deck/40 p-5 ${open ? "sm:col-span-2" : ""}`}>
      <div className="flex items-start gap-3">
        <div className="flex h-9 w-9 items-center justify-center rounded-md border border-rule bg-harbor font-display text-signal">
          {server.name.charAt(0)}
        </div>
        <div className="min-w-0 flex-1">
          <div className="flex flex-wrap items-center gap-2">
            <p className="font-medium text-fog">{server.name}</p>
            {!server.enabled && (
              <span className="rounded-full bg-down/10 px-2 py-0.5 text-xs text-down">
                {t.mcpServers.disabled}
              </span>
            )}
            {server.header_names.length > 0 && (
              <span className="rounded-full bg-up/10 px-2 py-0.5 text-xs text-up">
                {t.mcpServers.headersChip(server.header_names.join(", "))}
              </span>
            )}
            {server.auth === "oauth" && <OAuthChip token={token} />}
            {server.headers_unreadable === true && (
              <span className="rounded-full bg-down/10 px-2 py-0.5 text-xs text-down">
                {t.mcpServers.headersUnreadable}
              </span>
            )}
          </div>
          <p className="truncate text-[13px] text-drift">{server.url}</p>
          {server.allowed_tools !== null && (
            <p className="mt-1 text-[13px] text-drift">
              {t.mcpServers.allowedCount(server.allowed_tools.length)}
            </p>
          )}
          {server.fan_out !== null && (
            <p className="mt-1 text-[13px] text-drift">
              {t.mcpServers.fanOutSummary(server.fan_out.argument, server.fan_out.values.length)}
            </p>
          )}
          {server.source === "file" && (
            <p className="mt-2 text-[13px] text-drift">{t.mcpServers.fileReadOnly}</p>
          )}

          <div className="mt-3 flex flex-wrap items-center gap-2">
            <button
              type="button"
              onClick={onTest}
              disabled={!server.enabled || testResult === "running"}
              className={SECONDARY_BUTTON}
            >
              {testResult === "running" ? t.mcpServers.testing : t.mcpServers.test}
            </button>
            {server.enabled && (
              <button
                type="button"
                onClick={() => setOpen(!open)}
                aria-expanded={open}
                className={SECONDARY_BUTTON}
              >
                {t.mcpServers.policy}
              </button>
            )}
            {server.auth === "oauth" && (
              <>
                <button
                  type="button"
                  onClick={onConnect}
                  title={t.mcpServers.connectNotice}
                  className={SECONDARY_BUTTON}
                >
                  {token?.needs_reconnect ? t.mcpServers.reconnect : t.mcpServers.connectForEveryone}
                </button>
                {token !== undefined && (
                  <button type="button" onClick={onDisconnect} className={SECONDARY_BUTTON}>
                    {t.mcpServers.disconnect}
                  </button>
                )}
              </>
            )}
            {server.source === "database" && (
              <>
                <button
                  type="button"
                  onClick={onEdit}
                  className={ICON_BUTTON}
                  title={t.mcpServers.edit}
                  aria-label={t.mcpServers.edit}
                >
                  <ActionIcon d={PENCIL} />
                </button>
                <button
                  type="button"
                  onClick={onDelete}
                  className={`${ICON_BUTTON} hover:text-down`}
                  title={t.mcpServers.delete}
                  aria-label={t.mcpServers.delete}
                >
                  <ActionIcon d={TRASH} />
                </button>
              </>
            )}
          </div>

          {testResult && testResult !== "running" && (
            <div className="mt-3">
              {testResult.ok ? (
                <div>
                  <span className="rounded-full bg-up/10 px-2 py-0.5 text-xs text-up">
                    {t.mcpServers.testOk(testResult.tools.length)}
                  </span>
                  <details className="mt-2">
                    <summary className="cursor-pointer text-[13px] text-drift hover:text-fog">
                      {t.mcpServers.test}
                    </summary>
                    {testResult.tools.length === 0 ? (
                      <p className="pt-2 text-[13px] text-drift">{t.mcpServers.empty}</p>
                    ) : (
                      <ul className="max-h-48 overflow-auto pt-2">
                        {testResult.tools.map((tool, index) => (
                          <li key={`${tool}-${index}`} className="py-1 text-[13px] text-fog">
                            {tool}
                          </li>
                        ))}
                      </ul>
                    )}
                  </details>
                </div>
              ) : (
                <p className="text-[13px] text-down">
                  {t.mcpServers.testFailed}: {testResult.error ?? t.mcpServers.requestFailed}
                  {testResult.oauth_available && server.source === "database" && (
                    <>
                      {" "}
                      {t.mcpServers.oauthOffered}{" "}
                      <button type="button" onClick={onUseOAuth} className="text-signal hover:underline">
                        {t.mcpServers.useOauth}
                      </button>
                    </>
                  )}
                </p>
              )}
            </div>
          )}
        </div>
        {server.source === "database" && (
          <Switch
            checked={server.enabled}
            label={`${t.mcpServers.enabled}: ${server.name}`}
            onChange={onToggle}
          />
        )}
      </div>
      {open && server.enabled && (
        <div className="mt-4 border-t border-rule pt-4">
          <p className="text-[13px] text-drift">{t.mcpServers.policyHint}</p>
          <SourcePolicy me={me} source={server.id} team={null} />
        </div>
      )}
    </div>
  );
}

/** Admin page for managing MCP servers. */
export default function McpServers({
  me,
  preset,
  onPresetUsed,
  onBrowseCatalogue,
}: {
  me: Me;
  preset: CatalogueEntry | null;
  onPresetUsed: () => void;
  onBrowseCatalogue: () => void;
}) {
  const { t, errorMessage } = useI18n();
  const [servers, setServers] = useState<McpServerView[] | null>(null);
  const [tokens, setTokens] = useState<OAuthStatus[]>([]);
  const [notice, setNotice] = useState<string | null>(null);
  const [status, setStatus] = useState<"all" | "on" | "off">("all");
  const [search, setSearch] = useState("");
  const [page, setPage] = useState(0);
  const [loading, setLoading] = useState(true);
  const [listError, setListError] = useState<string | null>(null);
  const [form, setForm] = useState<FormMode | null>(null);
  const [testResults, setTestResults] = useState<Record<string, McpServerTest | "running">>({});

  const [id, setId] = useState("");
  const [name, setName] = useState("");
  const [url, setUrl] = useState("");
  const [enabled, setEnabled] = useState(true);
  const [allowedTools, setAllowedTools] = useState("");
  const [fanOutArgument, setFanOutArgument] = useState("");
  const [fanOutValues, setFanOutValues] = useState("");
  const [headerRows, setHeaderRows] = useState<HeaderRow[]>([]);
  const [oauth, setOauth] = useState(false);
  const [fromCatalogue, setFromCatalogue] = useState<CatalogueEntry | null>(null);

  const [saving, setSaving] = useState(false);
  const [formError, setFormError] = useState<string | null>(null);
  const [formTestRunning, setFormTestRunning] = useState(false);
  const [formTestResult, setFormTestResult] = useState<McpServerTest | null>(null);

  const controllerRef = useRef<AbortController | null>(null);

  const loadServers = useCallback(async () => {
    controllerRef.current?.abort();
    const controller = new AbortController();
    controllerRef.current = controller;
    setLoading(true);
    setListError(null);

    try {
      const [data, statuses] = await Promise.all([
        fetchMcpServers(controller.signal),
        fetchOAuthStatuses(controller.signal),
      ]);
      setServers(data);
      setTokens(statuses.filter((status) => status.owner === "source"));
      setTestResults({});
    } catch (error) {
      if (!isAbortError(error)) {
        setListError(t.mcpServers.loadError);
      }
    } finally {
      if (controllerRef.current === controller) {
        setLoading(false);
      }
    }
  }, [t.mcpServers.loadError]);

  useEffect(() => {
    const outcome = takeOAuthOutcome();
    if (outcome === "connected") setNotice(t.mcpServers.oauthConnected);
    else if (outcome === "failed") setListError(t.mcpServers.oauthFailed);
    else if (outcome === "denied") setListError(t.mcpServers.oauthDenied);
  }, []);

  useEffect(() => {
    loadServers();

    return () => {
      controllerRef.current?.abort();
      controllerRef.current = null;
    };
  }, [loadServers]);

  const openCreate = () => {
    setId("");
    setName("");
    setUrl("");
    setEnabled(true);
    setAllowedTools("");
    setFanOutArgument("");
    setFanOutValues("");
    setHeaderRows([]);
    setOauth(false);
    setFromCatalogue(null);
    setFormError(null);
    setFormTestResult(null);
    setForm({ mode: "create" });
  };

  const openEdit = (server: McpServerView) => {
    setId(server.id);
    setName(server.name);
    setUrl(server.url);
    setEnabled(server.enabled);
    setAllowedTools(server.allowed_tools?.join("\n") ?? "");
    setFanOutArgument(server.fan_out?.argument ?? "");
    setFanOutValues(server.fan_out?.values.join("\n") ?? "");
    setHeaderRows(server.header_names.map((headerName) => ({ name: headerName, value: "" })));
    setOauth(server.auth === "oauth");
    setFromCatalogue(null);
    setFormError(null);
    setFormTestResult(null);
    setForm({ mode: "edit", server });
  };

  const openFromCatalogue = (entry: CatalogueEntry) => {
    openCreate();
    setFromCatalogue(entry);
    setName(entry.name);
    setUrl(entry.url);
    setOauth(entry.oauth === true);
    setHeaderRows(
      entry.headers.map((header) => ({
        name: header.name,
        value: "",
        label: header.label,
        prefix: header.prefix,
        optional: header.optional,
      })),
    );
  };

  useEffect(() => {
    if (preset) {
      openFromCatalogue(preset);
      onPresetUsed();
    }
  }, [preset]);

  const handleTestServer = async (server: McpServerView) => {
    setTestResults((previous) => ({ ...previous, [server.id]: "running" }));

    try {
      const result = await testMcpServer(me.csrf_token, { id: server.id });
      setTestResults((previous) => ({ ...previous, [server.id]: result }));
    } catch (error) {
      const message =
        error instanceof HttpError ? errorMessage(error) : t.mcpServers.requestFailed;
      setTestResults((previous) => ({
        ...previous,
        [server.id]: { ok: false, tools: [], error: message },
      }));
    }
  };

  const handleConnect = async (server: McpServerView) => {
    try {
      await connectOAuth(me.csrf_token, server.id, "source");
    } catch (error) {
      setListError(error instanceof HttpError ? errorMessage(error) : t.mcpServers.requestFailed);
    }
  };

  const handleDisconnect = async (server: McpServerView) => {
    try {
      await disconnectOAuth(me.csrf_token, server.id, "source");
      await loadServers();
    } catch (error) {
      setListError(error instanceof HttpError ? errorMessage(error) : t.mcpServers.requestFailed);
    }
  };

  const handleDelete = async (server: McpServerView) => {
    if (!window.confirm(t.mcpServers.confirmDelete(server.name))) {
      return;
    }

    try {
      await deleteMcpServer(me.csrf_token, server.id);
      await loadServers();
    } catch (error) {
      setListError(
        error instanceof HttpError ? errorMessage(error) : t.mcpServers.requestFailed,
      );
    }
  };

  const handleToggle = async (server: McpServerView, on: boolean) => {
    try {
      await updateMcpServer(me.csrf_token, server.id, {
        name: server.name,
        url: server.url,
        enabled: on,
        allowed_tools: server.allowed_tools,
        fan_out: server.fan_out,
      });
      setServers(
        (current) =>
          current?.map((item) => (item.id === server.id ? { ...item, enabled: on } : item)) ?? null,
      );
    } catch (error) {
      setListError(error instanceof HttpError ? errorMessage(error) : t.mcpServers.requestFailed);
    }
  };

  const storedNames = form?.mode === "edit" ? form.server.header_names : [];

  const buildForm = (): McpServerForm | null => {
    const headers = oauth ? [] : headersToSend(headerRows, storedNames);
    if (headers === "missing") {
      setFormError(t.mcpServers.headerRequired);
      return null;
    }

    return {
      name: name.trim(),
      url: url.trim(),
      enabled,
      allowed_tools: parseAllowedTools(allowedTools),
      fan_out: fanOutArgument.trim()
        ? {
            argument: fanOutArgument.trim(),
            values: parseAllowedTools(fanOutValues) ?? [],
          }
        : null,
      headers,
      oauth,
    };
  };

  const handleSave = async (event: FormEvent<HTMLFormElement>) => {
    event.preventDefault();
    if (!form) {
      return;
    }

    setSaving(true);
    setFormError(null);
    const payload = buildForm();

    if (!payload) {
      setSaving(false);
      return;
    }

    try {
      if (form.mode === "create") {
        await createMcpServer(me.csrf_token, { id: slugOf(name), ...payload });
      } else {
        await updateMcpServer(me.csrf_token, id, payload);
      }
      setForm(null);
      await loadServers();
    } catch (error) {
      setFormError(
        error instanceof HttpError ? errorMessage(error) : t.mcpServers.requestFailed,
      );
    } finally {
      setSaving(false);
    }
  };

  const handleTestForm = async () => {
    if (!form) {
      return;
    }

    setFormTestRunning(true);
    setFormTestResult(null);
    setFormError(null);

    const allEmpty = headerRows.every((row) => row.value.trim().length === 0);
    const noneRemoved =
      form.mode === "edit" && headerRows.length === form.server.header_names.length;
    let target: { id: string } | { url: string; headers: McpHeader[] };

    if (oauth) {
      target = { url: url.trim(), headers: [] };
    } else if (form.mode === "edit" && allEmpty && noneRemoved) {
      target = { id: form.server.id };
    } else {
      const headers = headersToSend(headerRows, storedNames);
      if (headers === "missing") {
        setFormError(t.mcpServers.headerRequired);
        setFormTestRunning(false);
        return;
      }
      target = { url: url.trim(), headers: headers.filter((header) => header.value.length > 0) };
    }

    try {
      const result = await testMcpServer(me.csrf_token, target);
      setFormTestResult(result);
    } catch (error) {
      setFormError(
        error instanceof HttpError ? errorMessage(error) : t.mcpServers.requestFailed,
      );
    } finally {
      setFormTestRunning(false);
    }
  };

  const needle = search.trim().toLowerCase();
  const shown = (servers ?? []).filter(
    (server) =>
      (status === "all" || server.enabled === (status === "on")) &&
      (needle === "" ||
        server.name.toLowerCase().includes(needle) ||
        server.id.toLowerCase().includes(needle)),
  );
  // A toggle under the "on" filter can shrink the list below the current page.
  const current = pageOf(page, shown.length, PAGE_SIZE);

  return (
    <div>
      <header className="flex flex-wrap items-start justify-between gap-3">
        <div>
          <h1 className="font-display text-[28px] leading-[1.1] tracking-tight">
            {t.mcpServers.title}
          </h1>
          <p className="mt-1 text-sm text-drift">{t.mcpServers.description}</p>
        </div>
        {!form && (
          <div className="flex gap-2">
            <button
              type="button"
              onClick={onBrowseCatalogue}
              className="rounded-md border border-rule px-3 py-1.5 text-sm text-fog hover:bg-white/5"
            >
              {t.mcpServers.browseCatalogue}
            </button>
            <button
              type="button"
              onClick={openCreate}
              disabled={loading}
              className={PRIMARY_BUTTON}
            >
              {t.mcpServers.add}
            </button>
          </div>
        )}
      </header>

      {servers && servers.length > 0 && (
        <div role="search" className="mt-4 flex flex-wrap items-end gap-3">
          <div className="flex flex-col gap-1">
            <label htmlFor="sources-q" className="text-[13px] text-drift">
              {t.mcpServers.search}
            </label>
            <input
              id="sources-q"
              type="search"
              maxLength={200}
              value={search}
              placeholder={t.mcpServers.searchPlaceholder}
              onChange={(event) => {
                setSearch(event.target.value);
                setPage(0);
              }}
              className={FILTER_INPUT}
            />
          </div>
          <div className="flex flex-col gap-1">
            <label htmlFor="sources-status" className="text-[13px] text-drift">
              {t.mcpServers.filterStatus}
            </label>
            <select
              id="sources-status"
              value={status}
              onChange={(event) => {
                setStatus(event.target.value as typeof status);
                setPage(0);
              }}
              className={FILTER_INPUT}
            >
              <option value="all">{t.mcpServers.filterAll}</option>
              <option value="on">{t.mcpServers.statusOn}</option>
              <option value="off">{t.mcpServers.statusOff}</option>
            </select>
          </div>
        </div>
      )}

      {listError && <div className={`mt-4 ${ERROR_BOX}`}>{listError}</div>}
      {notice && (
        <p role="status" className="mt-4 text-sm text-up">
          {notice}
        </p>
      )}

      {form && (
        <form
          onSubmit={handleSave}
          className="mt-4 rounded-xl border border-rule bg-deck/40 p-5"
        >
          <h2 className="mb-4 font-display text-lg">
            {form.mode === "create" ? t.mcpServers.formCreate : t.mcpServers.formEdit}
          </h2>

          <div className="grid gap-4 sm:grid-cols-2">
            <div>
              <label htmlFor="mcp-server-id" className="text-[13px] text-drift">
                {t.mcpServers.id}
              </label>
              <input
                id="mcp-server-id"
                name="id"
                value={form.mode === "create" ? slugOf(name) : id}
                readOnly
                className={`mt-1 ${FIELD} opacity-70`}
              />
              {form.mode === "create" && (
                <p className="mt-1 text-[13px] text-drift">{t.mcpServers.idHint}</p>
              )}
            </div>

            <div>
              <label htmlFor="mcp-server-name" className="text-[13px] text-drift">
                {t.mcpServers.name}
              </label>
              <input
                id="mcp-server-name"
                name="name"
                value={name}
                onChange={(event) => setName(event.target.value)}
                required
                className={`mt-1 ${FIELD}`}
              />
            </div>

            {fromCatalogue && (
              <p className="text-[13px] text-drift sm:col-span-2">
                {t.mcpServers.catalogueSource(fromCatalogue.name)}
              </p>
            )}

            <div className="sm:col-span-2">
              <label htmlFor="mcp-server-url" className="text-[13px] text-drift">
                {t.mcpServers.url}
              </label>
              <input
                id="mcp-server-url"
                name="url"
                type="url"
                value={url}
                onChange={(event) => setUrl(event.target.value)}
                required
                className={`mt-1 ${FIELD}`}
              />
            </div>

            <div className="flex items-center gap-3 sm:col-span-2">
              <Switch checked={oauth} label={t.mcpServers.oauth} onChange={setOauth} />
              <span className="text-[13px] text-drift">{t.mcpServers.oauth}</span>
            </div>

            <div className="sm:col-span-2">
              {oauth ? (
                <p className="text-[13px] text-drift">{t.mcpServers.oauthHint}</p>
              ) : (
                <HeaderFields
                  rows={headerRows}
                  onChange={setHeaderRows}
                  fixedNames={fromCatalogue !== null}
                  stored={storedNames}
                />
              )}
            </div>

            <div className="flex items-center gap-3 sm:col-span-2">
              <Switch checked={enabled} label={t.mcpServers.enabled} onChange={setEnabled} />
              <span className="text-[13px] text-drift">{t.mcpServers.enabled}</span>
            </div>

            {!fromCatalogue && (
              <details className="sm:col-span-2">
                <summary className="text-[13px] text-drift hover:text-fog">
                  {t.mcpServers.advancedOptions}
                </summary>
                <div className="mt-3 grid gap-4">
                <div className="sm:col-span-2">
                  <label htmlFor="mcp-server-allowed-tools" className="text-[13px] text-drift">
                    {t.mcpServers.allowedTools}
                  </label>
                  <textarea
                    id="mcp-server-allowed-tools"
                    name="allowed_tools"
                    value={allowedTools}
                    onChange={(event) => setAllowedTools(event.target.value)}
                    rows={4}
                    className={`mt-1 ${FIELD}`}
                  />
                  <p className="mt-1 text-[13px] text-drift">
                    {t.mcpServers.allowedToolsHint}
                  </p>
                </div>

                <div className="sm:col-span-2">
                  <label htmlFor="mcp-server-fan-out-argument" className="text-[13px] text-drift">
                    {t.mcpServers.fanOutArgument}
                  </label>
                  <input
                    id="mcp-server-fan-out-argument"
                    name="fan_out_argument"
                    value={fanOutArgument}
                    onChange={(event) => setFanOutArgument(event.target.value)}
                    className={`mt-1 ${FIELD}`}
                  />
                </div>

                <div className="sm:col-span-2">
                  <label htmlFor="mcp-server-fan-out-values" className="text-[13px] text-drift">
                    {t.mcpServers.fanOutValues}
                  </label>
                  <textarea
                    id="mcp-server-fan-out-values"
                    name="fan_out_values"
                    value={fanOutValues}
                    onChange={(event) => setFanOutValues(event.target.value)}
                    rows={4}
                    className={`mt-1 ${FIELD}`}
                  />
                  <p className="mt-1 text-[13px] text-drift">
                    {t.mcpServers.fanOutHint}
                  </p>
                </div>

                </div>
              </details>
            )}
          </div>

          {formError && <div className={`mt-4 ${ERROR_BOX}`}>{formError}</div>}

          {formTestResult && (
            <div className="mt-4">
              {formTestResult.ok ? (
                <span className="rounded-full bg-up/10 px-2 py-0.5 text-xs text-up">
                  {t.mcpServers.testOk(formTestResult.tools.length)}
                </span>
              ) : (
                <p className="text-[13px] text-down">
                  {t.mcpServers.testFailed}: {formTestResult.error ?? t.mcpServers.requestFailed}
                  {formTestResult.oauth_available && !oauth && (
                    <>
                      {" "}
                      {t.mcpServers.oauthOffered}{" "}
                      <button type="button" onClick={() => setOauth(true)} className="text-signal hover:underline">
                        {t.mcpServers.useOauth}
                      </button>
                    </>
                  )}
                </p>
              )}
            </div>
          )}

          <div className="mt-4 flex flex-wrap items-center gap-2">
            <button type="submit" disabled={saving} className={PRIMARY_BUTTON}>
              {saving ? t.mcpServers.saving : t.mcpServers.save}
            </button>
            <button
              type="button"
              onClick={handleTestForm}
              disabled={formTestRunning}
              className={SECONDARY_BUTTON}
            >
              {formTestRunning ? t.mcpServers.testing : t.mcpServers.testForm}
            </button>
            <button
              type="button"
              onClick={() => setForm(null)}
              className={SECONDARY_BUTTON}
            >
              {t.mcpServers.cancel}
            </button>
          </div>
        </form>
      )}

      <section className="mt-4">
        {loading && !servers ? (
          <div className="grid gap-3 sm:grid-cols-2">
            <div className="h-24 animate-pulse rounded-xl bg-deck-2" />
            <div className="h-24 animate-pulse rounded-xl bg-deck-2" />
          </div>
        ) : servers ? (
          servers.length === 0 ? (
            <div className="rounded-xl border border-dashed border-rule p-6">
              <p className="text-sm text-fog">{t.mcpServers.empty}</p>
            </div>
          ) : shown.length === 0 ? (
            <p className="text-sm text-drift">{t.mcpServers.noMatch}</p>
          ) : (
            <>
              <div className="grid gap-3 sm:grid-cols-2">
                {shown.slice(current * PAGE_SIZE, (current + 1) * PAGE_SIZE).map((server) => (
                  <ServerCard
                    key={server.id}
                    server={server}
                    me={me}
                    token={tokens.find((token) => token.source_id === server.id)}
                    testResult={testResults[server.id]}
                    onTest={() => handleTestServer(server)}
                    onEdit={() => openEdit(server)}
                    onUseOAuth={() => {
                      openEdit(server);
                      setOauth(true);
                    }}
                    onConnect={() => void handleConnect(server)}
                    onDisconnect={() => void handleDisconnect(server)}
                    onDelete={() => handleDelete(server)}
                    onToggle={(on) => void handleToggle(server, on)}
                  />
                ))}
              </div>
              <Pager page={current} size={PAGE_SIZE} total={shown.length} onPage={setPage} />
            </>
          )
        ) : (
          <p className="text-sm text-drift">{t.mcpServers.empty}</p>
        )}
      </section>
    </div>
  );
}
