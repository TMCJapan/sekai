import { apiRequest } from "./api";
import type {
  CreateOrganizationRequest,
  OrganizationDetail,
  OrganizationMember,
  OrganizationRecord,
  OrganizationSummary,
} from "./api-types";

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
