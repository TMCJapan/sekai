/**
 * Base URL for the API served by `crates/remote-worker`.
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

export class ApiError extends Error {
  readonly status: number;
  readonly code: string | null;

  constructor(status: number, code: string | null) {
    super(code ?? `http_${status}`);
    this.name = "ApiError";
    this.status = status;
    this.code = code;
  }
}

async function readErrorCode(response: Response): Promise<string | null> {
  try {
    const body = (await response.json()) as { error?: unknown; code?: unknown };
    // `/api/auth` reports `error`; the `/v1` surface reports `code`.
    if (typeof body.error === "string") {
      return body.error;
    }
    if (typeof body.code === "string") {
      return body.code;
    }
  } catch {
    // Static previews return an HTML 404 rather than the API envelope.
  }
  return null;
}

export async function apiRequest<T>(
  path: string,
  init: RequestInit = {},
): Promise<T> {
  const headers = new Headers(init.headers);
  headers.set("accept", "application/json");

  const response = await fetch(apiUrl(path), {
    ...init,
    credentials: "include",
    headers,
  });

  if (!response.ok) {
    throw new ApiError(response.status, await readErrorCode(response));
  }

  return (await response.json()) as T;
}

export function authStartUrl(
  provider: string,
  mode?: "link",
  next?: string,
): string {
  const params = new URLSearchParams();
  if (mode) {
    params.set("mode", mode);
  }
  // `next` is a site-relative path the OAuth callback returns to after
  // login; the device approval page rides it through the provider round trip.
  if (next) {
    params.set("next", next);
  }
  const query = params.toString();
  return apiUrl(`/api/auth/${provider}/start${query ? `?${query}` : ""}`);
}

/** Sign-in methods offered by the UI; each id resolves in `providers::get`. */
export const AUTH_PROVIDERS = [
  { id: "discord", label: "Discord" },
  { id: "github", label: "GitHub" },
] as const;
