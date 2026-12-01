//! Cookie mechanics for the browser session.
//!
//! The site only ever sees an opaque random token; D1 stores its SHA-256
//! hash (see `store`).

use worker::{Request, Result};

/// The `SameSite` cookie attribute. `None` requires `Secure`; the auth
/// module's policy enforces that pairing before a cookie is written.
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
}

/// `__Host-` is the strongest cookie prefix, but browsers reject it over
/// plain HTTP. Local `wrangler dev` runs on HTTP, so only HTTPS gets the
/// prefix.
pub fn prefixed_name(secure: bool, base: &str) -> String {
    if secure {
        format!("__Host-{base}")
    } else {
        base.to_owned()
    }
}

pub fn is_secure(request: &Request) -> Result<bool> {
    Ok(request.url()?.scheme() == "https")
}

pub fn read(request: &Request, name: &str) -> Result<Option<String>> {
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

/// Serialize a session cookie. `max_age` is measured in seconds; zero
/// expires it now.
pub fn serialize(
    name: &str,
    value: &str,
    max_age: i64,
    secure: bool,
    same_site: SameSite,
) -> String {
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
}
