import { apiRequest } from "./api";
import type { UserProfile } from "./api-types";

/** Read one public account profile by its canonical UUID. */
export async function getUser(id: string): Promise<UserProfile> {
  return apiRequest<UserProfile>(`/v1/users/${encodeURIComponent(id)}`);
}
