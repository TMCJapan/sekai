import { inject, provide, ref, type InjectionKey, type Ref } from "vue";
import { apiRequest } from "./api";
import type {
  AuthIdentity,
  AuthSessionResponse,
  AuthSessionSummary,
  AuthSessionsResponse,
  AuthUser,
} from "./api-types";

export interface AuthStore {
  user: Ref<AuthUser | null>;
  identities: Ref<AuthIdentity[]>;
  roles: Ref<string[]>;
  ready: Ref<boolean>;
  unavailable: Ref<boolean>;
  refresh: () => Promise<void>;
  logout: () => Promise<void>;
  loadSessions: () => Promise<AuthSessionSummary[]>;
  revokeSession: (id: string) => Promise<void>;
  approveDevice: (userCode: string) => Promise<void>;
}

const authKey: InjectionKey<AuthStore> = Symbol("sekai-auth");

export function createAuth(): AuthStore {
  const user = ref<AuthUser | null>(null);
  const identities = ref<AuthIdentity[]>([]);
  const roles = ref<string[]>([]);
  const ready = ref(false);
  const unavailable = ref(false);

  async function refresh(): Promise<void> {
    try {
      const data = await apiRequest<AuthSessionResponse>("/api/auth/session");
      user.value = data.user;
      identities.value = data.identities;
      roles.value = data.roles ?? [];
      unavailable.value = false;
    } catch {
      user.value = null;
      identities.value = [];
      roles.value = [];
      unavailable.value = true;
    } finally {
      ready.value = true;
    }
  }

  async function logout(): Promise<void> {
    await apiRequest<{ ok: boolean }>("/api/auth/logout", { method: "POST" });
    user.value = null;
    identities.value = [];
    roles.value = [];
  }

  async function loadSessions(): Promise<AuthSessionSummary[]> {
    const data = await apiRequest<AuthSessionsResponse>("/api/auth/sessions");
    return data.sessions;
  }

  async function revokeSession(id: string): Promise<void> {
    await apiRequest<{ ok: boolean }>(
      `/api/auth/sessions/${encodeURIComponent(id)}`,
      { method: "DELETE" },
    );
  }

  async function approveDevice(userCode: string): Promise<void> {
    await apiRequest<{ ok: boolean }>("/api/auth/device/approve", {
      method: "POST",
      headers: { "content-type": "application/json" },
      body: JSON.stringify({ userCode }),
    });
  }

  const store: AuthStore = {
    user,
    identities,
    roles,
    ready,
    unavailable,
    refresh,
    logout,
    loadSessions,
    revokeSession,
    approveDevice,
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
