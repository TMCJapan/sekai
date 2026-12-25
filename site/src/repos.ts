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

/** The worker's cap on a repository description, in UTF-8 bytes. */
export const REPO_DESCRIPTION_MAX_BYTES = 1024;

const REPO_NAME_PATTERN = /^[A-Za-z0-9._-]+$/;
const encoder = new TextEncoder();
const BYTE_UNITS = ["B", "KB", "MB", "GB", "TB"] as const;

export type RepoNameIssue = "empty" | "too-long" | "invalid" | "traversal";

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

export function utf8Length(value: string): number {
  return encoder.encode(value).length;
}

function fractionDigits(unit: number, value: number): number {
  if (unit === 0 || value >= 100) {
    return 0;
  }
  if (value >= 10) {
    return 1;
  }
  return 2;
}

/** Format stored payload bytes using binary units. */
export function formatBytes(bytes: number): string {
  if (!Number.isFinite(bytes) || bytes <= 0) {
    return "0 B";
  }
  let unit = 0;
  while (unit < BYTE_UNITS.length - 1 && bytes >= 1024 ** (unit + 1)) {
    unit += 1;
  }
  let value = bytes / 1024 ** unit;
  let digits = fractionDigits(unit, value);
  // Rounding can reach the next unit (e.g. 1048575 B would print 1024 KB).
  while (
    unit < BYTE_UNITS.length - 1 &&
    Number(value.toFixed(digits)) >= 1024
  ) {
    unit += 1;
    value = bytes / 1024 ** unit;
    digits = fractionDigits(unit, value);
  }
  return `${value.toFixed(digits)} ${BYTE_UNITS[unit]}`;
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
