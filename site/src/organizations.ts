import { apiRequest } from "./api";
import type {
  CreateOrganizationRequest,
  OrganizationRecord,
  OrganizationSummary,
} from "./api-types";

/** List the organizations the signed-in user belongs to. */
export async function listOrganizations(): Promise<OrganizationSummary[]> {
  return apiRequest<OrganizationSummary[]>("/v1/organizations");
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
