import { apiRequest } from "./api";
import type {
  FollowUser,
  OrganizationSummary,
  UserFollowState,
  UserProfile,
} from "./api-types";

function userPath(id: string): string {
  return `/v1/users/${encodeURIComponent(id)}`;
}

/** Read one public account profile by its canonical UUID. */
export async function getUser(id: string): Promise<UserProfile> {
  return apiRequest<UserProfile>(userPath(id));
}

/** List the public accounts this user follows, in display-name order. */
export async function listUserFollowing(id: string): Promise<FollowUser[]> {
  return apiRequest<FollowUser[]>(`${userPath(id)}/following`);
}

/** List the public accounts following this user, in display-name order. */
export async function listUserFollowers(id: string): Promise<FollowUser[]> {
  return apiRequest<FollowUser[]>(`${userPath(id)}/followers`);
}

/** List the organizations this user follows, in name order. */
export async function listUserFollowingOrganizations(
  id: string,
): Promise<OrganizationSummary[]> {
  return apiRequest<OrganizationSummary[]>(
    `${userPath(id)}/following/organizations`,
  );
}

/**
 * Follow or unfollow the account. Both directions are idempotent, so a
 * repeated toggle keeps the server and the button agreeing on the state.
 */
export async function setUserFollow(
  id: string,
  following: boolean,
): Promise<UserFollowState> {
  return apiRequest<UserFollowState>(`${userPath(id)}/follow`, {
    method: following ? "POST" : "DELETE",
  });
}
