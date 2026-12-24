import { apiRequest } from "./api";
import type {
  CreateRepositoryRequest,
  RepositoryDetail,
  RepositoryRecord,
  RepositoryStarState,
  RepositoryStargazer,
  RepositorySummary,
} from "./api-types";

/** Address components share the name grammar from `sekai_util::RepoName`. */
export const REPO_NAME_MAX_BYTES = 255;

/** The worker's minimum organization name length, in characters. */
export const ORGANIZATION_NAME_MIN_CHARS = 8;

/** The worker's cap on a repository description, in UTF-8 bytes. */
export const REPO_DESCRIPTION_MAX_BYTES = 1024;

const REPO_NAME_PATTERN = /^[A-Za-z0-9._-]+$/;
const encoder = new TextEncoder();

export type RepoNameIssue = "empty" | "too-long" | "invalid" | "traversal";
export type OrganizationNameIssue = RepoNameIssue | "too-short";

/**
 * Mirror the server-side grammar so the form can report problems without a
 * round trip. The server stays authoritative; this only improves feedback.
 */
export function repoNameIssue(value: string): RepoNameIssue | null {
  if (value.length === 0) {
    return "empty";
  }
  if (value.length > REPO_NAME_MAX_BYTES) {
    return "too-long";
  }
  if (!REPO_NAME_PATTERN.test(value)) {
    return "invalid";
  }
  if (value === "." || value === "..") {
    return "traversal";
  }
  return null;
}

/** Organization names add the worker-only minimum length to the grammar. */
export function organizationNameIssue(
  value: string,
): OrganizationNameIssue | null {
  const issue = repoNameIssue(value);
  if (issue) {
    return issue;
  }
  if (value.length < ORGANIZATION_NAME_MIN_CHARS) {
    return "too-short";
  }
  return null;
}

export function utf8Length(value: string): number {
  return encoder.encode(value).length;
}

/** List repositories, optionally narrowed to one organization. */
export async function listRepositories(
  organization: string,
): Promise<RepositorySummary[]> {
  return apiRequest<RepositorySummary[]>(
    `/v1/repos?organization=${encodeURIComponent(organization)}`,
  );
}

/** Resolve one public repository and the viewer's star state. */
export async function getRepository(
  organization: string,
  name: string,
): Promise<RepositoryDetail> {
  return apiRequest<RepositoryDetail>(
    `/v1/repos/${encodeURIComponent(organization)}/${encodeURIComponent(name)}`,
  );
}

/** List the public stargazers of a repository, in display-name order. */
export async function listRepositoryStargazers(
  organization: string,
  name: string,
): Promise<RepositoryStargazer[]> {
  return apiRequest<RepositoryStargazer[]>(
    `/v1/repos/${encodeURIComponent(organization)}/${encodeURIComponent(name)}/stargazers`,
  );
}

/** Create the repository; the endpoint is idempotent per address. */
export async function createRepository(
  input: CreateRepositoryRequest,
): Promise<RepositoryRecord> {
  return apiRequest<RepositoryRecord>("/v1/repos", {
    method: "POST",
    headers: { "content-type": "application/json" },
    body: JSON.stringify(input),
  });
}

/**
 * Star or unstar the repository. Both directions are idempotent, so a
 * repeated toggle keeps the server and the button agreeing on the state.
 */
export async function setRepositoryStar(
  organization: string,
  name: string,
  starred: boolean,
): Promise<RepositoryStarState> {
  return apiRequest<RepositoryStarState>(
    `/v1/repos/${encodeURIComponent(organization)}/${encodeURIComponent(name)}/star`,
    { method: starred ? "POST" : "DELETE" },
  );
}
