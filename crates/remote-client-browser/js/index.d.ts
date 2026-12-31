export interface RemoteRef {
  /** Full Git refname, such as `refs/heads/main` or `refs/tags/v1`. */
  name: string;
  /** Commit the ref points at, as 64 lowercase hex digits. */
  commit: string;
  /** Creation time as Unix millis. */
  createdAtMs: number;
}

export interface RemoteCommit {
  /** Commit hash as 64 lowercase hex digits. */
  id: string;
  /** Creation time as Unix millis. */
  createdAtMs: number;
}

export class RemoteClientError extends Error {
  readonly kind: string;
  readonly status: number | null;
  readonly code: string | null;
}

export class RemoteClient {
  listRefs(): Promise<RemoteRef[]>;
  listCommits(revision: string, limit?: number): Promise<RemoteCommit[]>;
}

/**
 * Create a repository-scoped client over the browser Fetch API. An empty
 * `baseUri` targets the current page origin; pass the site's `VITE_API_BASE`
 * value for split-origin deployments.
 */
export function createRemoteClient(
  baseUri: string,
  organization: string,
  name: string,
): Promise<RemoteClient>;
