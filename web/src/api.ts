export interface Me {
  subject: string;
  name: string;
  email: string | null;
  platform_admin: boolean;
  memberships: { team_id: string; team_name: string; role: string }[];
  csrf_token: string;
  locale: string | null;
  /** The server build, from its Cargo manifest. */
  version: string;
}

export interface Tool {
  id: string;
  name: string;
  description: string;
  url: string;
  health: "up" | "down" | "unknown";
  latency_ms: number | null;
}

export interface AuditEvent {
  id: number;
  at: string;
  actor: string;
  actor_name: string;
  action: string;
  target: string;
  outcome: "ok" | "denied" | "error";
  details: unknown;
}

export interface AuditPage {
  events: AuditEvent[];
  next_before_id: number | null;
}

/** An API failure; `code` is the server's stable error code, when the body carried one. */
export class HttpError extends Error {
  status: number;
  code?: string;
  /** Free-text detail some codes carry, e.g. why `invalid_recipe` was refused. */
  reason?: string;

  constructor(status: number, code?: string, reason?: string) {
    super(code ?? `HTTP ${status}`);
    this.status = status;
    this.code = code;
    this.reason = reason;
    this.name = "HttpError";
  }
}

async function getJson<T>(path: string, signal?: AbortSignal): Promise<T> {
  const response = await fetch(path, {
    credentials: "same-origin",
    signal,
    headers: {
      Accept: "application/json",
    },
  });

  if (!response.ok) {
    throw await httpError(response);
  }

  return response.json() as Promise<T>;
}

async function httpError(response: Response): Promise<HttpError> {
  try {
    const data = (await response.json()) as { error?: unknown; reason?: unknown };
    return new HttpError(
      response.status,
      typeof data.error === "string" ? data.error : undefined,
      typeof data.reason === "string" ? data.reason : undefined,
    );
  } catch {
    return new HttpError(response.status);
  }
}

/** A JSON request that may mutate; `csrf` is omitted only for the anonymous sign-in calls. */
async function send<T = void>(
  method: string,
  path: string,
  csrf: string | null,
  body?: unknown,
): Promise<T> {
  const headers: Record<string, string> = { Accept: "application/json" };
  if (csrf !== null) headers["x-csrf-token"] = csrf;
  if (body !== undefined) headers["Content-Type"] = "application/json";

  const response = await fetch(path, {
    method,
    credentials: "same-origin",
    headers,
    body: body === undefined ? undefined : JSON.stringify(body),
  });

  if (!response.ok) {
    throw await httpError(response);
  }

  return (response.status === 204 ? undefined : await response.json()) as T;
}

export function fetchMe(): Promise<Me> {
  return getJson<Me>("/api/me");
}

export function fetchTools(signal?: AbortSignal): Promise<{ tools: Tool[] }> {
  return getJson<{ tools: Tool[] }>("/api/tools", signal);
}

export function fetchAudit(
  params: {
    actor?: string;
    action?: string;
    before_id?: number;
    limit?: number;
  },
  signal?: AbortSignal,
): Promise<AuditPage> {
  const search = new URLSearchParams();

  if (params.actor) {
    search.set("actor", params.actor);
  }

  if (params.action) {
    search.set("action", params.action);
  }

  if (params.before_id !== undefined) {
    search.set("before_id", String(params.before_id));
  }

  if (params.limit !== undefined) {
    search.set("limit", String(params.limit));
  }

  const query = search.toString();

  return getJson<AuditPage>(`/api/audit${query ? `?${query}` : ""}`, signal);
}

export function logout(csrf: string): Promise<void> {
  return fetch("/auth/logout", {
    method: "POST",
    credentials: "same-origin",
    headers: {
      "x-csrf-token": csrf,
    },
  }).then((response) => {
    if (!response.ok) {
      throw new HttpError(response.status);
    }
  });
}

export function isAdmin(me: Me): boolean {
  return me.platform_admin;
}

export interface LlmStatus {
  base_url: string;
  model: string;
  ok: boolean;
  latency_ms: number;
  models: string[];
  model_listed: boolean;
  error: string | null;
}

export interface McpStatus {
  id: string;
  name: string;
  url: string;
  ok: boolean;
  latency_ms: number;
  tools: { name: string; description: string }[];
  error: string | null;
}

export interface Connections {
  llm: LlmStatus | null;
  mcp: McpStatus[];
}

export interface LlmTestResult {
  ok: true;
  reply: unknown;
  model: string;
  prompt_tokens: number;
  completion_tokens: number;
  latency_ms: number;
}

export interface UsageTotal {
  actor: string;
  tool: string;
  calls: number;
  prompt_tokens: number;
  completion_tokens: number;
}

export interface Usage {
  days: number;
  since: string;
  totals: UsageTotal[];
  prompt_tokens: number;
  completion_tokens: number;
  calls: number;
}

export async function fetchConnections(
  signal?: AbortSignal,
): Promise<Connections> {
  return getJson<Connections>("/api/connections", signal);
}

export async function fetchUsage(
  days: number,
  signal?: AbortSignal,
): Promise<Usage> {
  return getJson<Usage>(`/api/usage?days=${days}`, signal);
}

export async function testLlm(csrf: string): Promise<LlmTestResult> {
  const response = await fetch("/api/connections/llm-test", {
    method: "POST",
    credentials: "same-origin",
    headers: { "x-csrf-token": csrf },
    body: "",
  });

  if (!response.ok) {
    let code: string | undefined;

    try {
      const data = (await response.json()) as { error?: string };
      if (data && typeof data.error === "string") {
        code = data.error;
      }
    } catch {
      // The response body was not JSON.
    }

    throw new HttpError(response.status, code);
  }

  return (await response.json()) as LlmTestResult;
}

export interface ModelSettings {
  source: "environment" | "database" | "none";
  base_url: string | null;
  model: string | null;
  has_api_key: boolean;
  can_store_key: boolean;
}

export async function fetchModel(signal?: AbortSignal): Promise<ModelSettings> {
  return getJson<ModelSettings>("/api/model", signal);
}

/** `api_key` omitted keeps the stored key, `""` removes it, a value replaces it. */
export async function putModel(
  csrf: string,
  body: { base_url: string; model: string; api_key?: string },
): Promise<void> {
  const response = await fetch("/api/model", {
    method: "PUT",
    credentials: "same-origin",
    headers: { "x-csrf-token": csrf, "Content-Type": "application/json" },
    body: JSON.stringify(body),
  });

  if (!response.ok) {
    throw await httpError(response);
  }
}

export async function putLocale(csrf: string, locale: string | null): Promise<void> {
  const response = await fetch("/api/me/locale", {
    method: "PUT",
    credentials: "same-origin",
    headers: { "x-csrf-token": csrf, "Content-Type": "application/json" },
    body: JSON.stringify({ locale }),
  });

  if (!response.ok) {
    throw new HttpError(response.status);
  }
}

export interface AuthSources {
  oidc: boolean;
  local: boolean;
}

export type TeamRole = "viewer" | "operator" | "team_admin";
export const TEAM_ROLES: readonly TeamRole[] = ["viewer", "operator", "team_admin"];

export interface Team {
  id: string;
  name: string;
}

/** A team as `/api/teams` lists it, with the size of its roster and the sources it is granted. */
export interface TeamSummary extends Team {
  members: number;
  groups: number;
  sources: number;
}

export interface GroupEntry {
  group: string;
  role: TeamRole;
}

export interface MemberEntry {
  user_id: string;
  role: TeamRole;
}

export interface Account {
  id: string;
  username: string;
  name: string;
  platform_admin: boolean;
  has_password: boolean;
}

export type ToolCategory = "read" | "write" | "destructive";
export const TOOL_CATEGORIES: readonly ToolCategory[] = ["read", "write", "destructive"];

export interface McpSource {
  id: string;
  name: string;
}

export interface McpTool {
  name: string;
  description: string;
  category: ToolCategory;
  hint_category: ToolCategory;
  category_override: ToolCategory | null;
  reviewed: boolean;
  new: boolean;
  ceiling_on: boolean;
}

export type Switches = Record<ToolCategory, boolean>;

/** A stored policy layer: category switches plus per-tool overrides that win over them. */
export interface Layer {
  switches: Switches;
  overrides: Record<string, boolean>;
}

export function fetchAuthSources(signal?: AbortSignal): Promise<AuthSources> {
  return getJson<AuthSources>("/auth/sources", signal);
}

export function localLogin(username: string, password: string): Promise<void> {
  return send("POST", "/auth/local/login", null, { username, password });
}

export function setPassword(token: string, password: string): Promise<void> {
  return send("POST", "/auth/local/set-password", null, { token, password });
}

export const fetchTeams = () => getJson<TeamSummary[]>("/api/teams");
export interface NewTeam {
  name: string;
  members: MemberEntry[];
  accounts: { username: string; name: string; role: TeamRole }[];
  sources: string[];
}
export const createTeam = (csrf: string, body: NewTeam) =>
  send<Team & { links: { username: string; set_password_url: string }[] }>("POST", "/api/teams", csrf, body);
export const deleteTeam = (csrf: string, id: string) =>
  send("DELETE", `/api/teams/${id}`, csrf);
export const fetchGroups = (id: string) => getJson<GroupEntry[]>(`/api/teams/${id}/groups`);
export const putGroups = (csrf: string, id: string, groups: GroupEntry[]) =>
  send("PUT", `/api/teams/${id}/groups`, csrf, groups);
export const fetchMembers = (id: string) => getJson<MemberEntry[]>(`/api/teams/${id}/members`);
export const putMembers = (csrf: string, id: string, members: MemberEntry[]) =>
  send("PUT", `/api/teams/${id}/members`, csrf, members);

export const fetchAccounts = () => getJson<Account[]>("/api/accounts");
export const createAccount = (
  csrf: string,
  account: { username: string; name: string; email: string | null },
) => send<{ id: string; set_password_url: string }>("POST", "/api/accounts", csrf, account);
export const resetLink = (csrf: string, id: string) =>
  send<{ set_password_url: string }>("POST", `/api/accounts/${id}/reset-link`, csrf);
export const deleteAccount = (csrf: string, id: string) =>
  send("DELETE", `/api/accounts/${id}`, csrf);

export const fetchMcpSources = () => getJson<McpSource[]>("/api/mcp/sources");
export const fetchMcpTools = (source: string, team: string | null, signal?: AbortSignal) =>
  getJson<McpTool[]>(
    `/api/mcp/${encodeURIComponent(source)}/tools${team ? `?team=${team}` : ""}`,
    signal,
  );
/** The stored layer; `null` when the team has none (the source is not shared with it). */
export const fetchMcpPolicy = (source: string, team: string | null, signal?: AbortSignal) =>
  getJson<Layer | null>(
    `/api/mcp/${encodeURIComponent(source)}/policy${team ? `?team=${team}` : ""}`,
    signal,
  );
export const putMcpPolicy = (
  csrf: string,
  source: string,
  policy: { team_id: string | null; switches: Layer["switches"] | null; overrides: Layer["overrides"] },
) => send("PUT", `/api/mcp/${encodeURIComponent(source)}/policy`, csrf, policy);
export const putMcpTool = (
  csrf: string,
  source: string,
  name: string,
  body: { category_override: ToolCategory | null; reviewed: boolean },
) =>
  send("PUT", `/api/mcp/${encodeURIComponent(source)}/tools/${encodeURIComponent(name)}`, csrf, body);

export interface McpHeader {
  name: string;
  value: string;
}

/** Admin view of an MCP server; `source` determines whether the card is editable. */
export interface McpServerView {
  id: string;
  name: string;
  url: string;
  enabled: boolean;
  allowed_tools: string[] | null;
  fan_out: { argument: string; values: string[] } | null;
  header_names: string[];
  headers_unreadable?: boolean;
  auth: "headers" | "oauth";
  source: "file" | "database";
}

/**
 * `headers` omitted keeps all stored headers, `headers: []` removes all,
 * otherwise the list replaces the set and an entry with `value: ""` keeps
 * the stored value of the header with the same name.
 */
export interface McpServerForm {
  name: string;
  url: string;
  enabled: boolean;
  allowed_tools: string[] | null;
  fan_out: { argument: string; values: string[] } | null;
  headers?: McpHeader[];
  /** Omitted on edit keeps the stored mode; switching drops the OAuth connections. */
  oauth?: boolean;
}

/** Connection test result; `tools` is only meaningful when `ok` is true. */
export interface McpServerTest {
  ok: boolean;
  tools: string[];
  error?: string;
  /** The server answered with OAuth metadata: it can be switched to OAuth. */
  oauth_available?: boolean;
}

/** Reads the MCP server list; the signal aborts the request on unmount. */
export const fetchMcpServers = (signal?: AbortSignal) =>
  getJson<McpServerView[]>("/api/mcp-servers", signal);

/** Creates a database server; `id` must be unique. */
export const createMcpServer = (csrf: string, form: McpServerForm & { id: string }) =>
  send<McpServerView>("POST", "/api/mcp-servers", csrf, form);

/** Updates a database server; `headers` follows the form contract. */
export const updateMcpServer = (csrf: string, id: string, form: McpServerForm) =>
  send("PUT", `/api/mcp-servers/${encodeURIComponent(id)}`, csrf, form);

/** Deletes a database server; file servers are rejected by the API. */
export const deleteMcpServer = (csrf: string, id: string) =>
  send("DELETE", `/api/mcp-servers/${encodeURIComponent(id)}`, csrf);

/** Tests a saved server by `id` or an unsaved form by `url` and `headers`. */
export const testMcpServer = (
  csrf: string,
  target: { id: string } | { url: string; headers: McpHeader[] },
) => send<McpServerTest>("POST", "/api/mcp-servers/test", csrf, target);

export interface CatalogueHeader {
  name: string;
  label: string;
  prefix?: string;
  optional?: boolean;
}

/** A connector shipped with Basile; enabling it pre-fills the create form. */
export interface CatalogueEntry {
  id: string;
  name: string;
  description: string;
  category: "observability" | "kubernetes" | "deployment" | "cloud" | "alerting" | "code" | "docs";
  url: string;
  headers: CatalogueHeader[];
  oauth?: boolean;
}

/** One stored OAuth token: the shared one (`source`) or the caller's own (`me`); never the token. */
export interface OAuthStatus {
  source_id: string;
  owner: "source" | "me";
  connected_by: string | null;
  connected_at: string;
  needs_reconnect: boolean;
}

export const fetchOAuthStatuses = (signal?: AbortSignal) =>
  getJson<OAuthStatus[]>("/api/mcp-oauth", signal);

/** Starts a connect and sends the browser to the authorization server; it comes back here. */
export async function connectOAuth(csrf: string, source: string, owner: "source" | "me") {
  const back = new URL(window.location.href);
  back.searchParams.delete("oauth");
  const { authorization_url } = await send<{ authorization_url: string }>(
    "POST",
    `/api/mcp-servers/${encodeURIComponent(source)}/oauth/start`,
    csrf,
    { owner, return_to: back.pathname + back.search },
  );
  window.location.assign(authorization_url);
}

export const disconnectOAuth = (csrf: string, source: string, owner: "source" | "me") =>
  send("DELETE", `/api/mcp-servers/${encodeURIComponent(source)}/oauth/${owner}`, csrf);

/** Reads and clears the `?oauth=` outcome the callback appended. */
export function takeOAuthOutcome(): "connected" | "failed" | "denied" | null {
  const url = new URL(window.location.href);
  const outcome = url.searchParams.get("oauth");
  if (outcome !== "connected" && outcome !== "failed" && outcome !== "denied") return null;
  url.searchParams.delete("oauth");
  window.history.replaceState(window.history.state, "", url.pathname + url.search + url.hash);
  return outcome;
}

/** Reads the connector catalogue (platform admin only). */
export const fetchCatalogue = (signal?: AbortSignal) =>
  getJson<CatalogueEntry[]>("/api/catalogue", signal);

export interface RecipeView {
  id: string;
  builtin: boolean;
  /** A built-in whose stored YAML replaces the embedded one. */
  edited: boolean;
  enabled: boolean;
  /** `null` when the stored YAML no longer passes the loader. */
  kind: "metrics" | "logs" | null;
  yaml: string;
}

export const fetchRecipes = (signal?: AbortSignal) => getJson<RecipeView[]>("/api/recipes", signal);

/** Adds a custom recipe; its id is read from the YAML. */
export const createRecipe = (csrf: string, yaml: string, enabled: boolean) =>
  send("POST", "/api/recipes", csrf, { yaml, enabled });

/** Saves a recipe; `yaml: null` puts a built-in back on its embedded text. */
export const updateRecipe = (csrf: string, id: string, yaml: string | null, enabled: boolean) =>
  send("PUT", `/api/recipes/${encodeURIComponent(id)}`, csrf, { yaml, enabled });

/** Deletes a custom recipe; built-ins are rejected by the API. */
export const deleteRecipe = (csrf: string, id: string) =>
  send("DELETE", `/api/recipes/${encodeURIComponent(id)}`, csrf);

export interface CaseSummary {
  id: string;
  team_id: string;
  team_name: string;
  question: string;
  status: string;
  created_at: string;
  run_status: string | null;
}

export interface Dimensions {
  tool_calls: number;
  tokens: number;
  seconds: number;
  requests?: number;
  rounds?: number;
}

export interface RunView {
  id: string;
  status: string;
  created_at: string;
  steps: StepView[];
  used: Dimensions;
  budget: { max_tool_calls: number; max_tokens: number; max_seconds: number };
  conclusion: string | null;
  unsupported_citations: number[] | null;
}

export interface Plan {
  entities: { name: string; kind: string }[];
  window: { start: string; end: string };
  signals: string[];
  sources: string[];
  unknown: string[];
}

/** A step as the server exposes it: only the fields listed per kind, all others absent. */
export interface StepView {
  seq: number;
  kind: string;
  created_at: string;
  text?: string;
  connectors?: string[];
  map_empty?: boolean;
  content?: string;
  tool_calls?: { id: string; name: string; arguments: unknown }[];
  unsupported?: number[];
  call_id?: string;
  name?: string;
  evidence_id?: number;
  raw_chars?: number;
  truncated?: boolean;
  reason?: string;
  message?: string;
  plan?: Plan | null;
  refused?: string | null;
  source?: string;
  tool?: string;
  arguments?: unknown;
  widening?: number;
  cached?: boolean;
  error?: string;
  evidence_ids?: number[];
  limits?: string[];
}

export interface EvidenceView {
  id: number;
  run_id: string;
  source: string;
  tool: string;
  arguments: unknown;
  collected_at: string;
  raw_chars: number;
  truncated: boolean;
  compact: string;
  admission: "admitted" | "rejected";
}

export interface LeadView {
  id: number;
  title: string;
  status: "open" | "supported" | "refuted" | "dismissed";
  origin: "agent" | "human";
  reason: string | null;
  level: "hypothesis" | "low" | "medium" | "high" | null;
  net: number | null;
  confidence: { value: number | null; reasons: string[]; raise: string[] };
  links: { evidence_id: number; stance: "for" | "against"; strength: "weak" | "moderate" | "strong" }[];
}

export interface CaseRights {
  act: boolean;
  close: boolean;
}

export type CaseStatus = "open" | "solved" | "unsolved" | "cold" | "archived";

export interface CaseDetail {
  case: {
    id: string;
    team_id: string | null;
    kind: "ask" | "discovery";
    question: string;
    status: string;
    created_at: string;
    retained_lead_id: number | null;
    closed_at: string | null;
  };
  runs: RunView[];
  evidence: EvidenceView[];
  leads: LeadView[];
  ambiguous: [number, number] | null;
  rights: CaseRights;
}

export const fetchCases = (signal?: AbortSignal) => getJson<CaseSummary[]>("/api/cases", signal);
export interface ArchiveFilter {
  q: string;
  since: string;
  until: string;
}
export interface ArchivedCase {
  id: string;
  team_id: string;
  team_name: string;
  question: string;
  closed_at: string | null;
  retained_lead: string | null;
}
export const fetchArchives = (filter: ArchiveFilter, signal?: AbortSignal) => {
  const params = new URLSearchParams({ q: filter.q });
  if (filter.since) params.set("since", filter.since);
  if (filter.until) params.set("until", filter.until);
  return getJson<ArchivedCase[]>(`/api/archives?${params}`, signal);
};
export const fetchCase = (id: string, signal?: AbortSignal) =>
  getJson<CaseDetail>(`/api/cases/${id}`, signal);
export const fetchEvidence = (id: number, signal?: AbortSignal) =>
  getJson<EvidenceView & { raw: string; raw_sha256: string }>(`/api/evidence/${id}`, signal);
export interface Connector {
  id: string;
  name: string;
  oauth: boolean;
}
export const fetchConnectors = (teamId: string, signal?: AbortSignal) =>
  getJson<Connector[]>(`/api/teams/${encodeURIComponent(teamId)}/connectors`, signal);
// getTimezoneOffset is minutes west of UTC; the server wants minutes east.
const utcOffset = () => -new Date().getTimezoneOffset();
/** Without `full` the message is a chat turn; with it, the full analysis (plan, fetch, synthesis). */
export const openCase = (csrf: string, teamId: string, question: string, connectors: string[], full = false) =>
  send<{ id: string }>("POST", "/api/cases", csrf, {
    team_id: teamId,
    question,
    connectors,
    utc_offset: utcOffset(),
    full,
  });
export const followUp = (
  csrf: string,
  caseId: string,
  question: string,
  connectors: string[],
  full = false,
) =>
  send<{ run_id: string }>("POST", `/api/cases/${caseId}/runs`, csrf, {
    question,
    connectors,
    utc_offset: utcOffset(),
    full,
  });
export const cancelCase = (csrf: string, id: string) =>
  send("POST", `/api/cases/${id}/cancel`, csrf);
/** Deletes a case; the API allows it to platform admins only. */
export const deleteCase = (csrf: string, id: string) =>
  send("DELETE", `/api/cases/${id}`, csrf);
export const addLead = (csrf: string, caseId: string, title: string) =>
  send<{ id: number }>("POST", `/api/cases/${caseId}/leads`, csrf, { title });
export const dismissLead = (csrf: string, caseId: string, leadId: number, reason: string) =>
  send("POST", `/api/cases/${caseId}/leads/${leadId}/dismiss`, csrf, { reason });
export const rejectEvidence = (csrf: string, caseId: string, id: number, reason: string) =>
  send("POST", `/api/cases/${caseId}/evidence/${id}/reject`, csrf, { reason });
export const restoreEvidence = (csrf: string, caseId: string, id: number) =>
  send("POST", `/api/cases/${caseId}/evidence/${id}/restore`, csrf);
export const setCaseStatus = (csrf: string, caseId: string, status: CaseStatus, retainedLead?: number) =>
  send("PUT", `/api/cases/${caseId}/status`, csrf, { status, retained_lead: retainedLead ?? null });

/** Teams where the user may ask questions (operator or above). */
export const askableTeams = (me: Me) => me.memberships.filter((m) => m.role !== "viewer");

export const ENTITY_KINDS = ["service", "namespace", "app", "team", "host", "database", "other"] as const;
export const ORIGINS = ["manual", "learned", "discovered"] as const;
export const ALIAS_STATUSES = ["proposed", "confirmed", "rejected"] as const;

export interface MapAlias {
  id: number;
  entity: string;
  kind: string;
  source: string;
  selector: string;
  origin: string;
  status: string;
  case_id: string | null;
  hits: number;
  misses_in_a_row: number;
  last_used_at: string | null;
}

export interface MapRelation {
  id: number;
  from_id: number;
  from_name: string;
  from_kind: string;
  kind: string;
  to_id: number;
  to_name: string;
  to_kind: string;
  signal: "content" | "name" | "human";
  support: number;
  evidence_id: number | null;
  origin: string;
  status: "proposed" | "confirmed" | "rejected";
  misses_in_a_row: number;
  last_seen_at: string;
}

export interface MapNote {
  source: string;
  body: string;
  origin: string;
  status: string;
  updated_at: string;
}

export interface MapOverview {
  aliases: MapAlias[];
  relations: MapRelation[];
  notes: MapNote[];
  sources: McpSource[];
}

export interface DiscoverySummary {
  id: string;
  question: string;
  status: string;
  created_at: string;
  run_status: string | null;
}

export function fetchMap(
  filter: { source: string; origin: string; status: string; q: string },
  signal?: AbortSignal,
) {
  const search = new URLSearchParams();
  for (const [key, value] of Object.entries(filter)) if (value) search.set(key, value);
  return getJson<MapOverview>(`/api/map?${search}`, signal);
}
export const addAlias = (
  csrf: string,
  alias: { entity: string; kind: string; source: string; selector: string },
) => send<{ id: number }>("POST", "/api/map/aliases", csrf, alias);
export const updateAlias = (
  csrf: string,
  id: number,
  body: { action: "confirm" | "reject" } | { action: "correct"; selector: string },
) => send("PUT", `/api/map/aliases/${id}`, csrf, body);
export const updateRelation = (
  csrf: string,
  id: number,
  body: { action: "confirm" | "reject" } | { action: "correct"; kind: string },
) => send("PUT", `/api/map/relations/${id}`, csrf, body);
export const updateNote = (
  csrf: string,
  source: string,
  body: { body: string } | { status: "confirmed" | "rejected" },
) => send("PUT", `/api/map/notes/${encodeURIComponent(source)}`, csrf, body);
export interface MapPending {
  total: number;
  sources: { source: string; name: string; aliases: number; note: boolean }[];
  relations: number;
}
export const fetchMapPending = (signal?: AbortSignal) => getJson<MapPending>("/api/map/pending", signal);
export const confirmAliases = (csrf: string, source: string, ids: number[]) =>
  send<{ confirmed: number }>("POST", "/api/map/aliases/confirm", csrf, { source, ids });
export const startDiscovery = (csrf: string, connectors: string[]) =>
  send<{ case_id: string; run_id: string }>("POST", "/api/map/discoveries", csrf, { connectors });
export const runAlertCorrelation = (csrf: string) =>
  send<{ teams: number; pairs: number }>("POST", "/api/analytics/alert-correlation", csrf);
export const fetchDiscoveries = (signal?: AbortSignal) =>
  getJson<DiscoverySummary[]>("/api/map/discoveries", signal);

export interface Setting {
  key: string;
  value: number;
  default: number;
  min: number;
  max: number;
}
export const getSettings = (signal?: AbortSignal) =>
  getJson<Setting[]>("/api/platform/settings", signal);
export const putSetting = (csrf: string, key: string, value: number | null) =>
  send("PUT", `/api/platform/settings/${encodeURIComponent(key)}`, csrf, { value });

export type ProposalStatus = "pending" | "approved" | "rejected";

export interface LabelSuggestion {
  source: string;
  target: string;
  key: string;
  value: string;
  reason: string;
}

export type RuleChange = "threshold" | "duration" | "grouping" | "labels" | "remove" | "other";

export interface RuleSuggestion {
  alertname: string;
  change: RuleChange;
  suggestion: string;
  reason: string;
}

export interface AliasReview {
  action: "confirm" | "reject";
  alias_id: number;
  entity: string;
  source: string;
  selector: string;
  hits: number;
  misses_in_a_row: number;
}

export interface SettingChange {
  key: string;
  value: number;
  current: number;
  reason: string;
}

export type Proposal = ProposalBase &
  (
    | { kind: "label_suggestion"; payload: LabelSuggestion }
    | { kind: "rule_suggestion"; payload: RuleSuggestion }
    | { kind: "superintendent"; payload: AliasReview }
    | { kind: "setting_change"; payload: SettingChange }
  );

interface ProposalBase {
  id: string;
  team_id: string | null;
  team_name: string | null;
  case_id: string | null;
  run_id: string | null;
  justification: number[];
  status: ProposalStatus;
  decided_by: string | null;
  decided_at: string | null;
  created_at: string;
}

export const fetchProposals = (filter: { status?: ProposalStatus; caseId?: string }, signal?: AbortSignal) => {
  const params = new URLSearchParams();
  if (filter.status) params.set("status", filter.status);
  if (filter.caseId) params.set("case_id", filter.caseId);
  const query = params.toString();
  return getJson<Proposal[]>(`/api/proposals${query ? `?${query}` : ""}`, signal);
};

export const decideProposal = (csrf: string, id: string, decision: "approve" | "reject") =>
  send<void>("PUT", `/api/proposals/${encodeURIComponent(id)}`, csrf, { decision });

export interface AlertWebhook {
  created_at: string;
  created_by_name: string;
}

export async function fetchAlertWebhook(teamId: string, signal?: AbortSignal) {
  return getJson<{ webhook: AlertWebhook | null }>(
    `/api/teams/${encodeURIComponent(teamId)}/alert-webhook`,
    signal,
  );
}

export async function rotateAlertWebhook(csrf: string, teamId: string) {
  return send<{ token: string }>(
    "POST",
    `/api/teams/${encodeURIComponent(teamId)}/alert-webhook`,
    csrf,
  );
}

export async function deleteAlertWebhook(csrf: string, teamId: string) {
  return send<void>(
    "DELETE",
    `/api/teams/${encodeURIComponent(teamId)}/alert-webhook`,
    csrf,
  );
}
