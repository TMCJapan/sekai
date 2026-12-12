//! The origin allow-list shared by the CORS boundary and the auth handlers.
//!
//! The fetch entry point resolves one allowed origin per request and passes
//! it to handlers as router data, so the CORS echo and the CSRF check are
//! the same decision and cannot drift.

use worker::{Env, Headers, Request, Result, Url, console_warn};

/// The origin the boundary allowed for this request, if any. `None` means
/// the request carried no `Origin` or one outside the allow-list;
/// state-changing handlers treat it as a failed CSRF check.
pub(crate) type AllowedOrigin = Option<String>;

/// Parse a configured origin into the form a browser sends:
/// `Url::origin().ascii_serialization()` lowercases the scheme and host and
/// drops the default port, path, and query.
fn parse_origin(value: &str) -> Option<String> {
    let url = Url::parse(value.trim()).ok()?;
    matches!(url.scheme(), "http" | "https").then(|| url.origin().ascii_serialization())
}

/// A configured origin, normalized. An unusable value is dropped with a
/// warning: removing an entry only narrows the allow-list, so a bad
/// configuration fails closed.
fn configured_origin(env: &Env, key: &str) -> Option<String> {
    let raw = env.var(key).ok()?.to_string();
    let raw = raw.trim();
    if raw.is_empty() {
        return None;
    }
    let origin = parse_origin(raw);
    if origin.is_none() {
        console_warn!("{key} is not an absolute http(s) origin: {raw:?}; ignoring it");
    }
    origin
}

/// The origins one request may come from: its own origin plus the
/// configured app and site origins. An unset variable adds nothing, so a
/// same-origin deployment needs neither.
pub(crate) struct Origins {
    request: String,
    app: Option<String>,
    site: Option<String>,
}

impl Origins {
    pub(crate) fn from_request(request: &Request, env: &Env) -> Result<Self> {
        Ok(Self {
            request: request.url()?.origin().ascii_serialization(),
            app: configured_origin(env, "APP_ORIGIN"),
            site: configured_origin(env, "SITE_ORIGIN"),
        })
    }

    /// The public origin of this worker, used to build the OAuth redirect
    /// URI. Falls back to the origin the request reached, so a same-origin
    /// deployment needs no `APP_ORIGIN`.
    pub(crate) fn app(&self) -> &str {
        self.app.as_deref().unwrap_or(&self.request)
    }

    /// The origin of the static site that receives sign-in and account
    /// redirects; defaults to [`Self::app`].
    pub(crate) fn site(&self) -> &str {
        self.site.as_deref().unwrap_or_else(|| self.app())
    }

    /// Whether `origin` may drive a state-changing request or receive
    /// credentialed CORS headers.
    pub(crate) fn allows(&self, origin: &str) -> bool {
        origin == self.request
            || self.app.as_deref() == Some(origin)
            || self.site.as_deref() == Some(origin)
    }
}

/// Whether a state-changing request passes the CSRF check.
///
/// The session cookie is an ambient credential: a cross-site form or fetch
/// sends it automatically, so a cookie-authenticated write must carry an
/// origin the boundary allowed (`Some`). An explicit `Authorization` header
/// is not ambient - a cross-site form cannot set it, and a cross-site fetch
/// that does triggers a preflight the boundary already gates - so bearer
/// clients (the CLI) pass without an `Origin`.
pub(crate) fn csrf_allows(request: &Request, allowed: &AllowedOrigin) -> Result<bool> {
    let has_authorization = request.headers().get("authorization")?.is_some();
    Ok(csrf_decision(has_authorization, allowed))
}

/// The pure CSRF decision, split out so it is testable off-worker.
const fn csrf_decision(has_authorization: bool, allowed: &AllowedOrigin) -> bool {
    has_authorization || allowed.is_some()
}

/// Ensure a response varies on `Origin` without dropping a `Vary` a
/// handler already produced. `Headers::get` combines every `Vary` line
/// into one comma-separated value, so the split covers them all;
/// `Vary: *` already covers every header.
pub(crate) fn vary_origin(headers: &Headers) -> Result<()> {
    let varying = headers.get("vary")?;
    if !varies_on_origin(varying.as_deref()) {
        headers.append("vary", "Origin")?;
    }
    Ok(())
}

fn varies_on_origin(varying: Option<&str>) -> bool {
    varying.is_some_and(|varying| {
        varying.split(',').any(|value| {
            let value = value.trim();
            value == "*" || value.eq_ignore_ascii_case("origin")
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn origins(request: &str, app: Option<&str>, site: Option<&str>) -> Origins {
        Origins {
            request: request.to_owned(),
            app: app.map(str::to_owned),
            site: site.map(str::to_owned),
        }
    }

    #[test]
    fn normalizes_configured_origins_to_browser_form() {
        assert_eq!(
            parse_origin(" https://sekai.example/ "),
            Some("https://sekai.example".to_owned())
        );
        assert_eq!(
            parse_origin("HTTPS://Sekai.Example:443"),
            Some("https://sekai.example".to_owned())
        );
        assert_eq!(
            parse_origin("https://sekai.example/account?tab=sessions"),
            Some("https://sekai.example".to_owned())
        );
        assert_eq!(
            parse_origin("http://localhost:5173"),
            Some("http://localhost:5173".to_owned())
        );
        assert_eq!(parse_origin("sekai.example"), None);
        assert_eq!(parse_origin("ftp://sekai.example"), None);
        assert_eq!(parse_origin(""), None);
    }

    #[test]
    fn allows_the_request_origin_without_configuration() {
        let same_origin = origins("https://worker.example", None, None);
        assert!(same_origin.allows("https://worker.example"));
        assert!(!same_origin.allows("https://evil.example"));
        assert!(!same_origin.allows("null"));
        assert!(!same_origin.allows(""));
    }

    #[test]
    fn allows_configured_app_and_site_origins() {
        let split = origins(
            "https://worker.example",
            Some("https://app.example"),
            Some("https://site.example"),
        );
        assert!(split.allows("https://worker.example"));
        assert!(split.allows("https://app.example"));
        assert!(split.allows("https://site.example"));
        assert!(!split.allows("https://evil.example"));
        // Comparison is exact: a configured origin never matches a
        // subdomain or a different port.
        assert!(!split.allows("https://sub.site.example"));
        assert!(!split.allows("https://site.example:8443"));
    }

    #[test]
    fn falls_back_to_the_request_origin_for_redirects() {
        let same_origin = origins("https://worker.example", None, None);
        assert_eq!(same_origin.app(), "https://worker.example");
        assert_eq!(same_origin.site(), "https://worker.example");

        let split = origins(
            "https://worker.example",
            Some("https://app.example"),
            Some("https://site.example"),
        );
        assert_eq!(split.app(), "https://app.example");
        assert_eq!(split.site(), "https://site.example");

        let site_defaults_to_app =
            origins("https://worker.example", Some("https://app.example"), None);
        assert_eq!(site_defaults_to_app.site(), "https://app.example");
    }

    #[test]
    fn csrf_requires_an_allowed_origin_for_cookie_writes() {
        let allowed = Some("https://site.example".to_owned());
        // A cookie-authenticated write (no Authorization) needs an allowed origin.
        assert!(csrf_decision(false, &allowed));
        assert!(!csrf_decision(false, &None));
        // A bearer token is not an ambient credential, so it passes without one.
        assert!(csrf_decision(true, &None));
        assert!(csrf_decision(true, &allowed));
    }

    #[test]
    fn detects_existing_vary_origin() {
        assert!(!varies_on_origin(None));
        assert!(!varies_on_origin(Some("accept-encoding")));
        assert!(varies_on_origin(Some("accept-encoding, origin")));
        assert!(varies_on_origin(Some("ORIGIN")));
        assert!(varies_on_origin(Some("Accept-Encoding, Origin, Cookie")));
        assert!(varies_on_origin(Some("*")));
    }
}
