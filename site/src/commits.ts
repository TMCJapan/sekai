import { apiRequest } from "./api";
import type { RepositoryCommit, RepositoryRef } from "./api-types";

/** List the repository's branches and tags in refname order. */
export async function listRepositoryRefs(
  organization: string,
  name: string,
): Promise<RepositoryRef[]> {
  return apiRequest<RepositoryRef[]>(
    `/v1/repos/${encodeURIComponent(organization)}/${encodeURIComponent(name)}/refs`,
  );
}

/**
 * List the target commit and its ancestors, newest first. The server accepts
 * a commit hash, an abbreviated commit hash, or a ref name; callers that need
 * the normalized hash use `resolveRepositoryRevision` first so the same
 * revision means the same commit on every page. An unshadowed abbreviated
 * hash is sent as written and resolved to its first (target) commit.
 */
export async function listRepositoryCommits(
  organization: string,
  name: string,
  revision: string,
  limit?: number,
): Promise<RepositoryCommit[]> {
  const params = new URLSearchParams({ ref: revision });
  if (limit !== undefined) {
    params.set("limit", String(limit));
  }
  return apiRequest<RepositoryCommit[]>(
    `/v1/repos/${encodeURIComponent(organization)}/${encodeURIComponent(name)}/commits?${params}`,
  );
}
