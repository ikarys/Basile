import { useCallback, useEffect, useRef, useState, type FormEvent } from "react";
import type {
  CatalogueEntry,
  McpServerForm,
  McpServerTest,
  McpServerView,
  Me,
  RestApi,
} from "./api";
import {
  createMcpServer,
  deleteMcpServer,
  fetchCatalogue,
  fetchMcpServers,
  testMcpServer,
  updateMcpServer,
  HttpError,
} from "./api";
import { useI18n } from "./i18n";
import { Pager, pageOf } from "./Pager";
import RestOperations, { type RestTool } from "./RestOperations";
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
type KeyMode = "keep" | "replace" | "remove";

function parseAllowedTools(value: string): string[] | null {
  const lines = value
    .split("\n")
    .map((line) => line.trim())
    .filter((line) => line.length > 0);
  return lines.length === 0 ? null : lines;
}

function authFields(
  auth: RestApi["auth"] | undefined,
): { scheme: "bearer" | "geniekey" | "azure"; tenant: string; clientId: string } {
  if (auth === undefined) return { scheme: "bearer", tenant: "", clientId: "" };
  if (typeof auth === "string") return { scheme: auth, tenant: "", clientId: "" };
  return { scheme: "azure", tenant: auth.azure.tenant, clientId: auth.azure.client_id };
}

function ServerCard({
  server,
  me,
  testResult,
  onTest,
  onEdit,
  onDelete,
  onToggle,
}: {
  server: McpServerView;
  me: Me;
  testResult: McpServerTest | "running" | undefined;
  onTest: () => void;
  onEdit: () => void;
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
            <span className="rounded-full bg-white/5 px-2 py-0.5 text-xs text-drift">
              {server.kind === "rest" ? t.mcpServers.kindRest : t.mcpServers.kindMcp}
            </span>
            {!server.enabled && (
              <span className="rounded-full bg-down/10 px-2 py-0.5 text-xs text-down">
                {t.mcpServers.disabled}
              </span>
            )}
            {server.api_key_configured && (
              <span className="rounded-full bg-up/10 px-2 py-0.5 text-xs text-up">
                {t.mcpServers.keyConfigured}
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
  const [filterKind, setFilterKind] = useState<"all" | McpServerView["kind"]>("all");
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
  const [apiKey, setApiKey] = useState("");
  const [keyMode, setKeyMode] = useState<KeyMode>("keep");
  const [kind, setKind] = useState<"mcp" | "rest">("mcp");
  const [restAuth, setRestAuth] = useState<"bearer" | "geniekey" | "azure">("bearer");
  const [azureTenant, setAzureTenant] = useState("");
  const [azureClientId, setAzureClientId] = useState("");
  const [restTools, setRestTools] = useState<RestTool[]>([]);
  const [catalogue, setCatalogue] = useState<CatalogueEntry[]>([]);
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
      const data = await fetchMcpServers(controller.signal);
      setServers(data);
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
    loadServers();

    return () => {
      controllerRef.current?.abort();
      controllerRef.current = null;
    };
  }, [loadServers]);

  useEffect(() => {
    const controller = new AbortController();
    fetchCatalogue(controller.signal)
      .then(setCatalogue)
      .catch(() => undefined);
    return () => controller.abort();
  }, []);

  const openCreate = () => {
    setId("");
    setName("");
    setUrl("");
    setEnabled(true);
    setAllowedTools("");
    setFanOutArgument("");
    setFanOutValues("");
    setApiKey("");
    setKeyMode("keep");
    setKind("mcp");
    setRestAuth("bearer");
    setAzureTenant("");
    setAzureClientId("");
    setRestTools([]);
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
    setApiKey("");
    setKeyMode("keep");
    setKind(server.kind);
    const auth = authFields(server.rest?.auth);
    setRestAuth(auth.scheme);
    setAzureTenant(auth.tenant);
    setAzureClientId(auth.clientId);
    setRestTools(server.rest?.tools ?? []);
    const serverTools = server.rest?.tools.map((tool) => tool.name) ?? [];
    setFromCatalogue(
      server.kind === "rest"
        ? (catalogue.find((entry) =>
            entry.rest.tools.every((tool) => serverTools.includes(tool.name)),
          ) ?? null)
        : null,
    );
    setFormError(null);
    setFormTestResult(null);
    setForm({ mode: "edit", server });
  };

  const openFromCatalogue = (entry: CatalogueEntry) => {
    openCreate();
    setFromCatalogue(entry);
    setName(entry.name);
    setUrl(entry.url);
    setKind("rest");
    setRestTools(entry.rest.tools);
    const auth = authFields(entry.rest.auth);
    setRestAuth(auth.scheme);
    setAzureTenant(auth.tenant);
    setAzureClientId(auth.clientId);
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
        rest: server.rest,
      });
      setServers(
        (current) =>
          current?.map((item) => (item.id === server.id ? { ...item, enabled: on } : item)) ?? null,
      );
    } catch (error) {
      setListError(error instanceof HttpError ? errorMessage(error) : t.mcpServers.requestFailed);
    }
  };

  const buildForm = (): McpServerForm | null => {
    let rest: RestApi | null = null;

    if (kind === "rest") {
      if (restTools.length === 0) {
        setFormError(t.mcpServers.restToolsInvalid);
        return null;
      }
      rest = {
        auth:
          restAuth === "azure"
            ? { azure: { tenant: azureTenant.trim(), client_id: azureClientId.trim() } }
            : restAuth,
        tools: restTools,
      };
    }

    const payload: McpServerForm = {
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
      rest,
    };

    if (form && form.mode === "edit" && form.server.api_key_configured) {
      if (keyMode === "keep") {
        return payload;
      }
      if (keyMode === "remove") {
        return { ...payload, api_key: "" };
      }
      if (apiKey.trim().length > 0) {
        return { ...payload, api_key: apiKey.trim() };
      }
      return payload;
    }

    if (apiKey.trim().length > 0) {
      return { ...payload, api_key: apiKey.trim() };
    }
    return payload;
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

    const payload = buildForm();

    if (!payload) {
      setFormTestRunning(false);
      return;
    }

    const trimmedUrl = url.trim();
    const trimmedKey = apiKey.trim();
    let target:
      | { id: string; rest?: RestApi | null }
      | { url: string; api_key?: string; rest?: RestApi | null };

    if (form.mode === "edit" && form.server.api_key_configured && trimmedKey.length === 0) {
      target =
        trimmedUrl === form.server.url
          ? { id: form.server.id, rest: payload.rest }
          : { url: trimmedUrl, rest: payload.rest };
    } else if (trimmedKey.length > 0) {
      target = { url: trimmedUrl, api_key: trimmedKey, rest: payload.rest };
    } else {
      target = { url: trimmedUrl, rest: payload.rest };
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
      (filterKind === "all" || server.kind === filterKind) &&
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
            <label htmlFor="sources-kind" className="text-[13px] text-drift">
              {t.mcpServers.filter}
            </label>
            <select
              id="sources-kind"
              value={filterKind}
              onChange={(event) => {
                setFilterKind(event.target.value as typeof filterKind);
                setPage(0);
              }}
              className={FILTER_INPUT}
            >
              <option value="all">{t.mcpServers.filterAll}</option>
              <option value="mcp">{t.mcpServers.kindMcp}</option>
              <option value="rest">{t.mcpServers.kindRest}</option>
            </select>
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
                {t.mcpServers.catalogueSource(fromCatalogue.name)}{" "}
                <span className="text-fog">{t.catalogue.account}</span> {fromCatalogue.account}
              </p>
            )}
            {!fromCatalogue && (
              <div className="sm:col-span-2">
                <label htmlFor="mcp-server-kind" className="text-[13px] text-drift">
                  {t.mcpServers.kind}
                </label>
                <select
                  id="mcp-server-kind"
                  name="kind"
                  value={kind}
                  onChange={(event) => setKind(event.target.value as "mcp" | "rest")}
                  disabled={form.mode === "edit"}
                  className={`mt-1 ${FIELD}`}
                >
                  <option value="mcp">{t.mcpServers.kindMcp}</option>
                  <option value="rest">{t.mcpServers.kindRest}</option>
                </select>
              </div>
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

            {kind === "rest" && (
              <>
                {!fromCatalogue && (
                  <div className="sm:col-span-2">
                    <label htmlFor="mcp-server-rest-auth" className="text-[13px] text-drift">
                      {t.mcpServers.restAuth}
                    </label>
                    <select
                      id="mcp-server-rest-auth"
                      name="rest_auth"
                      value={restAuth}
                      onChange={(event) =>
                        setRestAuth(event.target.value as "bearer" | "geniekey" | "azure")
                      }
                      className={`mt-1 ${FIELD}`}
                    >
                      <option value="bearer">{t.mcpServers.restAuthBearer}</option>
                      <option value="geniekey">{t.mcpServers.restAuthGenieKey}</option>
                      <option value="azure">{t.mcpServers.restAuthAzure}</option>
                    </select>
                  </div>
                )}

                {restAuth === "azure" && (
                  <>
                    <div>
                      <label htmlFor="mcp-server-azure-tenant" className="text-[13px] text-drift">
                        {t.mcpServers.azureTenant}
                      </label>
                      <input
                        id="mcp-server-azure-tenant"
                        name="azure_tenant"
                        value={azureTenant}
                        onChange={(event) => setAzureTenant(event.target.value)}
                        required
                        maxLength={64}
                        className={`mt-1 ${FIELD}`}
                      />
                    </div>
                    <div>
                      <label htmlFor="mcp-server-azure-client-id" className="text-[13px] text-drift">
                        {t.mcpServers.azureClientId}
                      </label>
                      <input
                        id="mcp-server-azure-client-id"
                        name="azure_client_id"
                        value={azureClientId}
                        onChange={(event) => setAzureClientId(event.target.value)}
                        required
                        maxLength={64}
                        className={`mt-1 ${FIELD}`}
                      />
                    </div>
                  </>
                )}

                {!fromCatalogue && (
                  <fieldset className="sm:col-span-2">
                    <legend className="text-[13px] text-drift">{t.mcpServers.restTools}</legend>
                    <p className="mb-2 text-[13px] text-drift">{t.mcpServers.restToolsHint}</p>
                    <RestOperations value={restTools} onChange={setRestTools} />
                  </fieldset>
                )}
              </>
            )}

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

            <div className="sm:col-span-2">
              {form.mode === "edit" && form.server.api_key_configured ? (
                <div>
                  <p className="text-[13px] text-drift">{t.mcpServers.keyStored}</p>
                  <div className="mt-2 space-y-2">
                    <label className="flex items-center gap-2 text-[13px] text-fog">
                      <input
                        type="radio"
                        name="key_mode"
                        value="keep"
                        checked={keyMode === "keep"}
                        onChange={() => setKeyMode("keep")}
                        className="h-4 w-4 rounded border-rule bg-harbor text-signal focus-visible:outline focus-visible:outline-2 focus-visible:outline-signal"
                      />
                      {t.mcpServers.keyKeep}
                    </label>
                    <label className="flex items-center gap-2 text-[13px] text-fog">
                      <input
                        type="radio"
                        name="key_mode"
                        value="replace"
                        checked={keyMode === "replace"}
                        onChange={() => setKeyMode("replace")}
                        className="h-4 w-4 rounded border-rule bg-harbor text-signal focus-visible:outline focus-visible:outline-2 focus-visible:outline-signal"
                      />
                      {t.mcpServers.keyReplace}
                    </label>
                    {keyMode === "replace" && (
                      <div className="pl-6">
                        <input
                          id="mcp-server-api-key"
                          name="api_key"
                          type="password"
                          autoComplete="new-password"
                          value={apiKey}
                          onChange={(event) => setApiKey(event.target.value)}
                          className={FIELD}
                        />
                        <p className="mt-1 text-[13px] text-drift">
                          {kind === "rest" && restAuth === "geniekey"
                            ? t.mcpServers.apiKeyHintGenieKey
                            : kind === "rest" && restAuth === "azure"
                              ? t.mcpServers.apiKeyHintAzure
                              : t.mcpServers.apiKeyHint}
                        </p>
                      </div>
                    )}
                    <label className="flex items-center gap-2 text-[13px] text-fog">
                      <input
                        type="radio"
                        name="key_mode"
                        value="remove"
                        checked={keyMode === "remove"}
                        onChange={() => setKeyMode("remove")}
                        className="h-4 w-4 rounded border-rule bg-harbor text-signal focus-visible:outline focus-visible:outline-2 focus-visible:outline-signal"
                      />
                      {t.mcpServers.keyRemove}
                    </label>
                  </div>
                </div>
              ) : (
                <div>
                  <label htmlFor="mcp-server-api-key" className="text-[13px] text-drift">
                    {t.mcpServers.apiKey}
                  </label>
                  <input
                    id="mcp-server-api-key"
                    name="api_key"
                    type="password"
                    autoComplete="new-password"
                    value={apiKey}
                    onChange={(event) => setApiKey(event.target.value)}
                    className={`mt-1 ${FIELD}`}
                  />
                  <p className="mt-1 text-[13px] text-drift">
                    {kind === "rest" && restAuth === "geniekey"
                      ? t.mcpServers.apiKeyHintGenieKey
                      : kind === "rest" && restAuth === "azure"
                        ? t.mcpServers.apiKeyHintAzure
                        : t.mcpServers.apiKeyHint}
                  </p>
                </div>
              )}
            </div>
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
                    testResult={testResults[server.id]}
                    onTest={() => handleTestServer(server)}
                    onEdit={() => openEdit(server)}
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
