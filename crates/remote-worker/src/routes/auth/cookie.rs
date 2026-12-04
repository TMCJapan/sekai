//! Cookie mechanics and the per-request cookie policy.
//!
//! The site only ever sees opaque random tokens: D1 stores the session token's
//! SHA-256 hash and the OAuth state's hash (see `store`). [`Cookies`] resolves
//! the Secure/SameSite decision once per request so every cookie that request
//! writes shares one policy.

use worker::{Env, Request, Result, console_warn};

const SESSION_COOKIE: &str = "sekai_session";
const FLOW_COOKIE: &str = "sekai_oauth";

/// The `SameSite` cookie attribute. `None` requires `Secure`; the policy
/// enforces that pairing before a cookie is written.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SameSite {
    Lax,
    Strict,
    None,
}

impl SameSite {
    const fn as_str(self) -> &'static str {
        match self {
            Self::Lax => "Lax",
            Self::Strict => "Strict",
            Self::None => "None",
        }
    }

    /// A cross-site top-level navigation (the provider's redirect back to the
    /// callback) withholds `Strict` cookies but sends `Lax` ones. Cap at `Lax`
    /// wherever a cookie must survive that round trip.
    const fn at_most_lax(self) -> Self {
        match self {
            Self::Strict => Self::Lax,
            other => other,
        }
    }
}

/// `__Host-` is the strongest cookie prefix, but browsers reject it over
/// plain HTTP. Local `wrangler dev` runs on HTTP, so only HTTPS gets the
/// prefix.
fn prefixed_name(secure: bool, base: &str) -> String {
    if secure {
        format!("__Host-{base}")
    } else {
        base.to_owned()
    }
}

fn is_secure(request: &Request) -> Result<bool> {
    Ok(request.url()?.scheme() == "https")
}

fn read(request: &Request, name: &str) -> Result<Option<String>> {
    let Some(header) = request.headers().get("cookie")? else {
        return Ok(None);
    };
    Ok(parse(&header, name).map(str::to_owned))
}

/// Find `name` in a `Cookie` header. Values are opaque tokens, so no
/// unquoting or decoding applies.
fn parse<'a>(header: &'a str, name: &str) -> Option<&'a str> {
    header.split(';').find_map(|part| {
        let (key, value) = part.trim().split_once('=')?;
        (key == name).then_some(value)
    })
}

/// Serialize a cookie. `max_age` is measured in seconds; zero expires it now.
fn serialize(name: &str, value: &str, max_age: i64, secure: bool, same_site: SameSite) -> String {
    let mut cookie = format!(
        "{name}={value}; Path=/; SameSite={}; Max-Age={}",
        same_site.as_str(),
        max_age.max(0)
    );
    if max_age <= 0 {
        cookie.push_str("; Expires=Thu, 01 Jan 1970 00:00:00 GMT");
    }
    cookie.push_str("; HttpOnly");
    if secure {
        cookie.push_str("; Secure");
    }
    cookie
}

/// Parse `AUTH_COOKIE_SAMESITE`. `None` requires HTTPS; an unusable value
/// reports `None` so the caller can fall back to Lax with a warning.
fn parse_same_site(value: &str, secure: bool) -> Option<SameSite> {
    match value.trim().to_ascii_lowercase().as_str() {
        "" | "lax" => Some(SameSite::Lax),
        "strict" => Some(SameSite::Strict),
        "none" if secure => Some(SameSite::None),
        _ => None,
    }
}

fn configured_same_site(env: &Env, secure: bool) -> SameSite {
    let Ok(configured) = env.var("AUTH_COOKIE_SAMESITE") else {
        return SameSite::Lax;
    };
    let configured = configured.to_string();
    parse_same_site(&configured, secure).unwrap_or_else(|| {
        console_warn!("AUTH_COOKIE_SAMESITE={configured:?} is not usable here; using Lax");
        SameSite::Lax
    })
}

/// The cookie policy resolved once per request: the Secure flag from the
/// request URL and the `SameSite` attribute from configuration.
pub struct Cookies {
    secure: bool,
    same_site: SameSite,
}

impl Cookies {
    pub fn new(request: &Request, env: &Env) -> Result<Self> {
        let secure = is_secure(request)?;
        Ok(Self {
            secure,
            same_site: configured_same_site(env, secure),
        })
    }

    pub fn session(&self, value: &str, max_age: i64) -> String {
        self.write(SESSION_COOKIE, value, max_age, self.same_site)
    }

    /// The session cookie capped at `Lax` for the duration of a link flow.
    /// The provider's callback is a cross-site navigation that would withhold
    /// a `Strict` session cookie, so the link could never re-authenticate its
    /// owner; the callback restores the configured policy afterwards.
    pub fn session_lax(&self, value: &str, max_age: i64) -> String {
        self.write(SESSION_COOKIE, value, max_age, self.same_site.at_most_lax())
    }

    /// The flow cookie only carries the opaque `state`; it must survive the
    /// provider's cross-site redirect, so it is capped at `Lax` regardless of
    /// the session policy. `state` plus the server-side flow row protect it.
    pub fn flow(&self, value: &str, max_age: i64) -> String {
        self.write(FLOW_COOKIE, value, max_age, self.same_site.at_most_lax())
    }

    pub fn clear_session(&self) -> String {
        self.session("", 0)
    }

    pub fn clear_flow(&self) -> String {
        self.flow("", 0)
    }

    pub fn read_session(&self, request: &Request) -> Result<Option<String>> {
        read(request, &prefixed_name(self.secure, SESSION_COOKIE))
    }

    pub fn read_flow(&self, request: &Request) -> Result<Option<String>> {
        read(request, &prefixed_name(self.secure, FLOW_COOKIE))
    }

    fn write(&self, base: &str, value: &str, max_age: i64, same_site: SameSite) -> String {
        serialize(
            &prefixed_name(self.secure, base),
            value,
            max_age,
            self.secure,
            same_site,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn writes_secure_host_cookie() {
        assert_eq!(
            serialize("__Host-sekai_session", "abc", 3600, true, SameSite::Lax),
            "__Host-sekai_session=abc; Path=/; SameSite=Lax; Max-Age=3600; HttpOnly; Secure"
        );
        assert_eq!(prefixed_name(true, "sekai_session"), "__Host-sekai_session");
        assert_eq!(prefixed_name(false, "sekai_session"), "sekai_session");
    }

    #[test]
    fn expires_cookie_in_the_past() {
        let cookie = serialize("sekai_session", "", 0, false, SameSite::Lax);
        assert!(cookie.contains("Max-Age=0"));
        assert!(cookie.contains("Expires=Thu, 01 Jan 1970 00:00:00 GMT"));
        assert!(!cookie.contains("Secure"));
    }

    #[test]
    fn reads_the_named_cookie_only() {
        assert_eq!(
            parse("other=1; sekai_session=abc; third=2", "sekai_session"),
            Some("abc")
        );
        assert_eq!(parse("sekai_session=a=b", "sekai_session"), Some("a=b"));
        assert_eq!(parse("sekai_session=", "sekai_session"), Some(""));
        assert_eq!(parse("sekai_sessionX=abc", "sekai_session"), None);
        assert_eq!(parse("other=1", "sekai_session"), None);
        assert_eq!(parse("", "sekai_session"), None);
    }

    #[test]
    fn reads_trimmed_case_insensitive_same_site_policy() {
        assert_eq!(parse_same_site("", true), Some(SameSite::Lax));
        assert_eq!(parse_same_site(" Lax\n", true), Some(SameSite::Lax));
        assert_eq!(parse_same_site("STRICT ", true), Some(SameSite::Strict));
        assert_eq!(parse_same_site(" none\t", true), Some(SameSite::None));
    }

    #[test]
    fn rejects_unusable_same_site_values() {
        // Browsers reject SameSite=None without Secure.
        assert_eq!(parse_same_site("none", false), None);
        assert_eq!(parse_same_site("laxx", true), None);
    }

    #[test]
    fn caps_cross_site_cookies_at_lax() {
        assert_eq!(SameSite::Strict.at_most_lax(), SameSite::Lax);
        assert_eq!(SameSite::Lax.at_most_lax(), SameSite::Lax);
        assert_eq!(SameSite::None.at_most_lax(), SameSite::None);
    }
}
