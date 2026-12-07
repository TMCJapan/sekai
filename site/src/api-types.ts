/**
 * Wire types for `/api/auth`, `/v1/organizations`, and `/v1/repos`,
 * implemented by `crates/remote-worker`.
 *
 * Keep these in sync with the Rust DTOs in
 * `crates/remote-worker/src/routes/auth/dto.rs`,
 * `crates/remote-worker/src/routes/organizations.rs`, and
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
  notFound: "not_found",
  expiredToken: "expired_token",
  alreadyApproved: "already_approved",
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

/** One organization the signed-in user belongs to. */
export interface OrganizationSummary {
  name: string;
}

export interface CreateOrganizationRequest {
  name: string;
}

/** `POST /v1/organizations` reports whether this call created the name. */
export interface OrganizationRecord {
  name: string;
  created: boolean;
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

export const ORGANIZATION_ERROR = {
  badRequest: "bad_request",
  invalidName: "invalid_name",
  exists: "organization_exists",
  storage: "storage_error",
  unauthorized: "unauthorized",
} as const;

export type OrganizationErrorCode =
  (typeof ORGANIZATION_ERROR)[keyof typeof ORGANIZATION_ERROR];

export const REPO_ERROR = {
  badRequest: "bad_request",
  invalidName: "invalid_name",
  invalidDescription: "invalid_description",
  notOrganizationMember: "not_organization_member",
  organizationNotFound: "organization_not_found",
  storage: "storage_error",
} as const;

export type RepoErrorCode = (typeof REPO_ERROR)[keyof typeof REPO_ERROR];
