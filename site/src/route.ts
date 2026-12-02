export type Route = "home" | "login" | "account";

/** Accepts `/login`, `/login/`, and `/login.html` for static-host friendliness. */
function normalize(pathname: string): string {
  const withoutIndex = pathname.replace(/\/index\.html$/, "/");
  const withoutHtml = withoutIndex.replace(/\.html$/, "");
  const trimmed = withoutHtml.replace(/\/+$/, "");
  return trimmed === "" ? "/" : trimmed;
}

export function currentRoute(): Route {
  const path = normalize(window.location.pathname);
  if (path === "/login") {
    return "login";
  }
  if (path === "/account") {
    return "account";
  }
  return "home";
}
