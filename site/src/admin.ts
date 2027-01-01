import { apiRequest } from "./api";
import type { AdminUsersResponse } from "./api-types";

/** Role that permits the admin page; mirrors `ADMIN_ROLE` in the worker. */
export const ADMIN_ROLE = "admin";

/** Accounts requested per admin listing page. */
export const ADMIN_USERS_PAGE_SIZE = 50;

/** List one bounded page of accounts and their roles. Admin role required. */
export async function listAdminUsers(
  offset = 0,
  limit = ADMIN_USERS_PAGE_SIZE,
): Promise<AdminUsersResponse> {
  const params = new URLSearchParams({
    limit: String(limit),
    offset: String(offset),
  });
  return apiRequest<AdminUsersResponse>(`/v1/admin/users?${params}`);
}
