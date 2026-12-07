/**
 * Wire types for `/api/auth` and `/v1/repos`, implemented by
 * `crates/remote-worker`.
 *
 * Keep these in sync with the Rust DTOs in
 * `crates/remote-worker/src/routes/auth/dto.rs` and
 * `crates/remote-worker/src/routes/repos.rs`.
 */

export const AUTH_ERROR = {
  unconfigured: "unconfigured",
  denied: "denied",
  state: "state",
  provider: "provider",
  identityConflict: "identity_conflict",
  linkRequiresLogin: "link_requires_login",
  invalidRequest: "invalid_request",
  unauthorized: "unauthorized",
} as const;

export type AuthErrorCode = (typeof AUTH_ERROR)[keyof typeof AUTH_ERROR];

export interface AuthUser {
  id: string;
  displayName: string;
  avatarUrl: string | null;
  createdAt: string;
}

export interface AuthIdentity {
  provider: string;
  providerLabel: string;
  username: string | null;
  displayName: string | null;
  avatarUrl: string | null;
  linkedAt: string;
}

/**
 * A session represents one browser. Several sessions can belong to the same
 * user at once, which is how multiple devices are supported.
 */
export interface AuthSessionSummary {
  id: string;
  current: boolean;
  browser: string | null;
  os: string | null;
  createdAt: string;
  lastSeenAt: string;
  expiresAt: string;
}

export interface AuthSessionResponse {
  user: AuthUser | null;
  identities: AuthIdentity[];
}

export interface AuthSessionsResponse {
  sessions: AuthSessionSummary[];
}

export interface CreateRepositoryRequest {
  organization: string;
  name: string;
  description?: string;
}

/**
 * `POST /v1/repos` returns the stored record. `created` is false when the
 * address already existed and the original record was left untouched.
 */
export interface RepositoryRecord {
  organization: string;
  name: string;
  description: string | null;
  created: boolean;
}

export const REPO_ERROR = {
  badRequest: "bad_request",
  invalidName: "invalid_name",
  invalidDescription: "invalid_description",
  storage: "storage_error",
} as const;

export type RepoErrorCode = (typeof REPO_ERROR)[keyof typeof REPO_ERROR];
