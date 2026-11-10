export interface Me {
  subject: string;
  name: string;
  email: string | null;
  platform_admin: boolean;
  memberships: { team_id: string; team_name: string; role: string }[];
  csrf_token: string;
  locale: string | null;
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

  constructor(status: number, code?: string) {
    super(code ?? `HTTP ${status}`);
    this.status = status;
    this.code = code;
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
    throw new HttpError(response.status);
  }

  return response.json() as Promise<T>;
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
