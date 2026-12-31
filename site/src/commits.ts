import {
  createRemoteClient,
  RemoteClientError,
} from "@sekai/remote-client-browser";
import { apiBase, ApiError } from "./api";
import type { RepositoryCommit, RepositoryRef } from "./api-types";

async function withClient<T>(
  organization: string,
  name: string,
  action: (
    client: Awaited<ReturnType<typeof createRemoteClient>>,
  ) => Promise<T>,
): Promise<T> {
  try {
    const client = await createRemoteClient(apiBase, organization, name);
    return await action(client);
  } catch (error) {
    if (error instanceof RemoteClientError) {
      throw new ApiError(error.status ?? 0, error.code);
    }
    throw error;
  }
}

/** List the repository's branches and tags in refname order. */
export async function listRepositoryRefs(
  organization: string,
  name: string,
): Promise<RepositoryRef[]> {
  return withClient(organization, name, (client) => client.listRefs());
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
  return withClient(organization, name, (client) =>
    client.listCommits(revision, limit),
  );
}
