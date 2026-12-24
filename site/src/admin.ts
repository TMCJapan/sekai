import { apiRequest } from "./api";
import type { AdminUser } from "./api-types";

/** List every account and its roles. Admin role required. */
export async function listAdminUsers(): Promise<AdminUser[]> {
  return apiRequest<AdminUser[]>("/v1/admin/users");
}
