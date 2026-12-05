/**
 * Base URL for the account API served by `crates/remote-worker`.
 *
 * Empty by default: the site and worker share an origin (directly or through
 * a reverse proxy such as the Vite dev proxy). Set `VITE_API_BASE` when the
 * worker lives on another origin.
 */
const configured = (import.meta.env.VITE_API_BASE ?? "").trim();
export const apiBase = configured.replace(/\/+$/, "");

export function apiUrl(path: string): string {
  return `${apiBase}${path}`;
}

export function authStartUrl(provider: string, mode?: "link"): string {
  const query = mode ? `?mode=${mode}` : "";
  return apiUrl(`/api/auth/${provider}/start${query}`);
}

/** Sign-in methods offered by the UI; each id resolves in `providers::get`. */
export const AUTH_PROVIDERS = [
  { id: "discord", label: "Discord" },
  { id: "github", label: "GitHub" },
] as const;
