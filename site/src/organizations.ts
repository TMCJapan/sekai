import { apiRequest } from "./api";
import type {
  CreateOrganizationRequest,
  OrganizationDetail,
  OrganizationFollower,
  OrganizationFollowState,
  OrganizationMember,
  OrganizationMemberCandidate,
  OrganizationRecord,
  OrganizationSettingsMember,
  OrganizationSummary,
} from "./api-types";

/** Maximum organization avatar size accepted by the worker (2 MiB). */
export const ORGANIZATION_AVATAR_MAX_BYTES = 2 * 1024 * 1024;

/** Raster media types accepted by the worker for organization avatars. */
export const ORGANIZATION_AVATAR_TYPES = [
  "image/png",
  "image/jpeg",
  "image/gif",
  "image/webp",
] as const;

export function isSupportedOrganizationAvatarType(type: string): boolean {
  return ORGANIZATION_AVATAR_TYPES.some((allowed) => allowed === type);
}

function organizationPath(name: string): string {
  return `/v1/organizations/${encodeURIComponent(name)}`;
}

/** List the organizations the signed-in user belongs to. */
export async function listOrganizations(): Promise<OrganizationSummary[]> {
  return apiRequest<OrganizationSummary[]>("/v1/organizations");
}

/** Read one organization by its public name. */
export async function getOrganization(
  name: string,
): Promise<OrganizationDetail> {
  return apiRequest<OrganizationDetail>(organizationPath(name));
}

/** List the public members of an organization, in display-name order. */
export async function listOrganizationMembers(
  name: string,
): Promise<OrganizationMember[]> {
  return apiRequest<OrganizationMember[]>(`${organizationPath(name)}/members`);
}

/** List the public accounts following an organization, in display-name order. */
export async function listOrganizationFollowers(
  name: string,
): Promise<OrganizationFollower[]> {
  return apiRequest<OrganizationFollower[]>(
    `${organizationPath(name)}/followers`,
  );
}

/**
 * Follow or unfollow the organization. Both directions are idempotent, so a
 * repeated toggle keeps the server and the button agreeing on the state.
 */
export async function setOrganizationFollow(
  name: string,
  following: boolean,
): Promise<OrganizationFollowState> {
  return apiRequest<OrganizationFollowState>(
    `${organizationPath(name)}/follow`,
    { method: following ? "POST" : "DELETE" },
  );
}

/**
 * List members with the account ids the settings page needs. Requires a
 * session and organization membership.
 */
export async function getOrganizationMemberSettings(
  name: string,
): Promise<OrganizationSettingsMember[]> {
  return apiRequest<OrganizationSettingsMember[]>(
    `${organizationPath(name)}/settings/members`,
  );
}

/** Search accounts that are not members yet. Members only. */
export async function searchOrganizationMemberCandidates(
  name: string,
  query: string,
): Promise<OrganizationMemberCandidate[]> {
  const params = new URLSearchParams({ query });
  return apiRequest<OrganizationMemberCandidate[]>(
    `${organizationPath(name)}/settings/members/search?${params}`,
  );
}

/** Add an account to the organization. Members only. */
export async function addOrganizationMember(
  name: string,
  userId: string,
): Promise<OrganizationSettingsMember> {
  return apiRequest<OrganizationSettingsMember>(
    `${organizationPath(name)}/members`,
    {
      method: "POST",
      headers: { "content-type": "application/json" },
      body: JSON.stringify({ userId }),
    },
  );
}

/** Remove a member. Members only; the last member is refused by the server. */
export async function removeOrganizationMember(
  name: string,
  userId: string,
): Promise<{ ok: boolean }> {
  return apiRequest<{ ok: boolean }>(
    `${organizationPath(name)}/members/${encodeURIComponent(userId)}`,
    { method: "DELETE" },
  );
}

/** Create an organization owned by the signed-in user. */
export async function createOrganization(
  input: CreateOrganizationRequest,
): Promise<OrganizationRecord> {
  return apiRequest<OrganizationRecord>("/v1/organizations", {
    method: "POST",
    headers: { "content-type": "application/json" },
    body: JSON.stringify(input),
  });
}

/**
 * Upload or replace the organization avatar. The image is sent as a raw blob
 * with its media type; any member can call this.
 */
export async function updateOrganizationAvatar(
  name: string,
  image: Blob,
): Promise<OrganizationDetail> {
  return apiRequest<OrganizationDetail>(`${organizationPath(name)}/avatar`, {
    method: "POST",
    headers: { "content-type": image.type },
    body: image,
  });
}

/** Remove the organization avatar. Members only; removing none is a no-op. */
export async function removeOrganizationAvatar(
  name: string,
): Promise<OrganizationDetail> {
  return apiRequest<OrganizationDetail>(`${organizationPath(name)}/avatar`, {
    method: "DELETE",
  });
}
