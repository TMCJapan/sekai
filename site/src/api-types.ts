/**
 * Wire types for `/api/auth`, `/v1/admin`, `/v1/organizations`, `/v1/repos`,
 * and `/v1/users`, implemented by `crates/remote-worker`.
 *
 * The admin-only `GET /v1/admin/users` listing returns one bounded page of
 * accounts and their roles. The public organization detail, member listing,
 * follower listing, and follow toggle live under
 * `GET /v1/organizations/:name`,
 * `GET /v1/organizations/:name/members`,
 * `GET /v1/organizations/:name/followers`, and
 * `POST`/`DELETE /v1/organizations/:name/follow`; the public stargazer
 * listing lives under `GET /v1/repos/:organization/:name/stargazers`, the
 * history reads under `GET /v1/repos/:organization/:name/refs` and
 * `.../commits`, and the public profile, follow toggle, and
 * following/follower listings live under `GET /v1/users/:id`,
 * `POST`/`DELETE /v1/users/:id/follow`, and
 * `GET /v1/users/:id/following`,
 * `GET /v1/users/:id/following/organizations`, and
 * `GET /v1/users/:id/followers`.
 *
 * Keep these in sync with the Rust DTOs in
 * `crates/remote-worker/src/routes/admin.rs`,
 * `crates/remote-worker/src/routes/auth/dto.rs`,
 * `crates/remote-worker/src/routes/history.rs`,
 * `crates/remote-worker/src/routes/organizations.rs`,
 * `crates/remote-worker/src/routes/repos.rs`, and
 * `crates/remote-worker/src/routes/users.rs`.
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
  roles: string[];
}

/** One account with its roles as shown on the admin-only page. */
export interface AdminUser {
  id: string;
  displayName: string;
  avatarUrl: string | null;
  createdAt: string;
  roles: string[];
}

/**
 * One bounded page of accounts; `total` counts every account and is only
 * included on the first page (`offset === 0`) to avoid recounting per page.
 */
export interface AdminUsersResponse {
  users: AdminUser[];
  total?: number;
  limit: number;
  offset: number;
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

/**
 * `GET /v1/organizations/:name`; public. `following` reflects the viewer
 * (false for anonymous callers).
 */
export interface OrganizationDetail {
  name: string;
  /** Versioned public avatar URL, or null when none is uploaded. */
  avatarUrl: string | null;
  followerCount: number;
  following: boolean;
}

/** `POST`/`DELETE /v1/organizations/:name/follow`; idempotent. */
export interface OrganizationFollowState {
  following: boolean;
  followerCount: number;
}

/** One public account shown in organization, stargazer, and follow listings. */
export interface PublicAccount {
  /** Account id, used as the public profile address. */
  userId: string;
  displayName: string;
  avatarUrl: string | null;
}

/** One public member shown on an organization page. */
export type OrganizationMember = PublicAccount;

/** One public account following an organization. */
export type OrganizationFollower = PublicAccount;

/** One member as the settings page sees them, including the account id. */
export type OrganizationSettingsMember = OrganizationMember;

/** An account the member search offers for adding. */
export interface OrganizationMemberCandidate {
  userId: string;
  displayName: string;
  avatarUrl: string | null;
  username: string | null;
}

export interface CreateOrganizationRequest {
  name: string;
}

/** `POST /v1/organizations` reports whether this call created the name. */
export interface OrganizationRecord {
  name: string;
  created: boolean;
}

/** One repository in a `GET /v1/repos` listing. */
export interface RepositorySummary {
  organization: string;
  name: string;
  description: string | null;
  /** Active main snapshot payload bytes; present on repository listings. */
  sizeBytes?: number;
}

/**
 * `GET /v1/users/:id`; public. The profile carries the public collections
 * the user page renders, so one request fills the whole page.
 */
export interface UserProfile {
  id: string;
  displayName: string;
  avatarUrl: string | null;
  createdAt: string;
  followerCount: number;
  followingCount: number;
  followingOrganizationCount: number;
  following: boolean;
  organizations: OrganizationSummary[];
  starredRepositories: RepositorySummary[];
}

/** One public account shown on a following or follower listing. */
export type FollowUser = PublicAccount;

/** `POST`/`DELETE /v1/users/:id/follow`; idempotent. */
export interface UserFollowState {
  following: boolean;
  followerCount: number;
  followingCount: number;
}

/**
 * `POST /v1/repos` returns the stored record. `created` is false when the
 * address already existed and the original record was left untouched.
 */
export interface RepositoryRecord extends RepositorySummary {
  created: boolean;
}

/** One dimension's stored chunk payload bytes in the active snapshot. */
export interface RepositoryDimensionSize {
  /** Canonical label (`overworld`, `nether`, `end`) or a custom raw code. */
  dimension: string;
  bytes: number;
}

/** `GET /v1/repos/:organization/:name`; `starred` reflects the viewer. */
export interface RepositoryDetail extends RepositorySummary {
  starCount: number;
  starred: boolean;
  dimensions: RepositoryDimensionSize[];
}

/** `POST`/`DELETE /v1/repos/:organization/:name/star`; idempotent. */
export interface RepositoryStarState {
  starred: boolean;
  starCount: number;
}

/** One public stargazer shown on the repository stargazers page. */
export type RepositoryStargazer = PublicAccount;

/** One advertised ref from `GET /v1/repos/:organization/:name/refs`. */
export interface RepositoryRef {
  /** Full Git refname, such as `refs/heads/main` or `refs/tags/v1`. */
  name: string;
  /** Commit the ref points at, as 64 lowercase hex digits. */
  commit: string;
  createdAtMs: number;
}

/** One commit in a `GET /v1/repos/:organization/:name/commits` page. */
export interface RepositoryCommit {
  /** Commit hash as 64 lowercase hex digits. */
  id: string;
  createdAtMs: number;
}

export const ORGANIZATION_ERROR = {
  badRequest: "bad_request",
  invalidName: "invalid_name",
  exists: "organization_exists",
  notMember: "not_organization_member",
  userNotFound: "user_not_found",
  alreadyMember: "already_member",
  memberNotFound: "member_not_found",
  lastMember: "last_member",
  invalidUserId: "invalid_user_id",
  invalidQuery: "invalid_query",
  avatarTooLarge: "avatar_too_large",
  unsupportedAvatarType: "unsupported_media_type",
  invalidAvatar: "invalid_avatar",
  avatarNotFound: "avatar_not_found",
  invalidOrigin: "invalid_origin",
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
  repositoryNotFound: "repository_not_found",
  invalidOrigin: "invalid_origin",
  unauthorized: "unauthorized",
  storage: "storage_error",
} as const;

export type RepoErrorCode = (typeof REPO_ERROR)[keyof typeof REPO_ERROR];

export const HISTORY_ERROR = {
  invalidRevision: "invalid_revision",
  invalidLimit: "invalid_limit",
  unknownRef: "unknown_ref",
  ambiguousRef: "ambiguous_ref",
  unknownCommit: "unknown_commit",
  ambiguousCommit: "ambiguous_commit",
  unknownRevision: "unknown_revision",
} as const;

export type HistoryErrorCode =
  (typeof HISTORY_ERROR)[keyof typeof HISTORY_ERROR];
