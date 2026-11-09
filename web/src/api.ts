export interface Me {
  subject: string;
  name: string;
  email: string | null;
  roles: string[];
  csrf_token: string;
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

export class HttpError extends Error {
  status: number;

  constructor(status: number, message?: string) {
    super(message ?? `HTTP ${status}`);
    this.status = status;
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
  return me.roles.includes("admin");
}

export function actionLabel(action: string, outcome: string): string {
  if (action === "auth.login" && outcome === "ok") {
    return "Signed in";
  }

  if (action === "auth.login" && outcome === "denied") {
    return "Sign-in refused";
  }

  if (action === "auth.logout") {
    return "Signed out";
  }

  return action;
}
