import { inject, provide, ref, type InjectionKey, type Ref } from "vue";
import { apiUrl } from "./api";
import type {
  AuthIdentity,
  AuthSessionResponse,
  AuthSessionSummary,
  AuthSessionsResponse,
  AuthUser,
} from "./api-types";

export class AuthApiError extends Error {
  readonly status: number;
  readonly code: string | null;

  constructor(status: number, code: string | null) {
    super(code ?? `http_${status}`);
    this.name = "AuthApiError";
    this.status = status;
    this.code = code;
  }
}

async function request<T>(path: string, init: RequestInit = {}): Promise<T> {
  const headers = new Headers(init.headers);
  headers.set("accept", "application/json");

  const response = await fetch(apiUrl(path), {
    ...init,
    credentials: "include",
    headers,
  });

  if (!response.ok) {
    let code: string | null = null;
    try {
      const body = (await response.json()) as { error?: unknown };
      if (typeof body.error === "string") {
        code = body.error;
      }
    } catch {
      // Static previews return an HTML 404 rather than the API envelope.
    }
    throw new AuthApiError(response.status, code);
  }

  return (await response.json()) as T;
}

export interface AuthStore {
  user: Ref<AuthUser | null>;
  identities: Ref<AuthIdentity[]>;
  ready: Ref<boolean>;
  unavailable: Ref<boolean>;
  refresh: () => Promise<void>;
  logout: () => Promise<void>;
  loadSessions: () => Promise<AuthSessionSummary[]>;
  revokeSession: (id: string) => Promise<void>;
}

const authKey: InjectionKey<AuthStore> = Symbol("sekai-auth");

export function createAuth(): AuthStore {
  const user = ref<AuthUser | null>(null);
  const identities = ref<AuthIdentity[]>([]);
  const ready = ref(false);
  const unavailable = ref(false);

  async function refresh(): Promise<void> {
    try {
      const data = await request<AuthSessionResponse>("/api/auth/session");
      user.value = data.user;
      identities.value = data.identities;
      unavailable.value = false;
    } catch {
      user.value = null;
      identities.value = [];
      unavailable.value = true;
    } finally {
      ready.value = true;
    }
  }

  async function logout(): Promise<void> {
    await request<{ ok: boolean }>("/api/auth/logout", { method: "POST" });
    user.value = null;
    identities.value = [];
  }

  async function loadSessions(): Promise<AuthSessionSummary[]> {
    const data = await request<AuthSessionsResponse>("/api/auth/sessions");
    return data.sessions;
  }

  async function revokeSession(id: string): Promise<void> {
    await request<{ ok: boolean }>(
      `/api/auth/sessions/${encodeURIComponent(id)}`,
      { method: "DELETE" },
    );
  }

  const store: AuthStore = {
    user,
    identities,
    ready,
    unavailable,
    refresh,
    logout,
    loadSessions,
    revokeSession,
  };

  provide(authKey, store);
  void refresh();
  return store;
}

export function useAuth(): AuthStore {
  const auth = inject(authKey);
  if (!auth) {
    throw new Error("auth context is missing");
  }
  return auth;
}
