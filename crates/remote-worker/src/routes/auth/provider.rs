//! OAuth providers.
//!
//! [`Provider`] is a closed enum dispatched statically: adding a method means
//! a variant, a submodule, and a match arm. The account, session, and linking
//! code is provider-neutral and keys on [`Provider::id`]. Each provider keeps
//! its access token internal and returns only the neutral [`Profile`], so a
//! token can never reach the persistence or cookie layers.

mod discord;
mod github;

use worker::{Env, Headers, Method, Request, RequestInit, Result, Url, wasm_bindgen::JsValue};

/// The provider-side identity returned by a successful sign-in.
#[derive(Debug)]
pub struct Profile {
    pub provider_user_id: String,
    pub username: Option<String>,
    pub display_name: String,
    pub avatar_url: Option<String>,
    pub email: Option<String>,
    pub email_verified: bool,
}

/// A sign-in method the worker serves.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Provider {
    Discord,
    GitHub,
}

impl Provider {
    pub fn parse(id: &str) -> Option<Self> {
        match id {
            "discord" => Some(Self::Discord),
            "github" => Some(Self::GitHub),
            _ => None,
        }
    }

    pub const fn id(self) -> &'static str {
        match self {
            Self::Discord => "discord",
            Self::GitHub => "github",
        }
    }

    pub fn is_configured(self, env: &Env) -> bool {
        match self {
            Self::Discord => discord::is_configured(env),
            Self::GitHub => github::is_configured(env),
        }
    }

    pub fn authorize_url(
        self,
        env: &Env,
        redirect_uri: &str,
        state: &str,
        code_challenge: &str,
    ) -> Result<Url> {
        match self {
            Self::Discord => discord::authorize_url(env, redirect_uri, state, code_challenge),
            Self::GitHub => github::authorize_url(env, redirect_uri, state, code_challenge),
        }
    }

    /// Exchange the authorization code and fetch the profile in one step; the
    /// access token never leaves the provider module.
    pub async fn fetch_profile(
        self,
        env: &Env,
        code: &str,
        redirect_uri: &str,
        code_verifier: &str,
    ) -> Result<Profile> {
        match self {
            Self::Discord => discord::fetch_profile(env, code, redirect_uri, code_verifier).await,
            Self::GitHub => github::fetch_profile(env, code, redirect_uri, code_verifier).await,
        }
    }
}

/// A non-empty trimmed configuration variable, or `None`.
fn binding(env: &Env, name: &str) -> Option<String> {
    env.var(name)
        .ok()
        .map(|value| value.to_string())
        .filter(|value| !value.trim().is_empty())
}

/// A form-encoded POST request with a JSON `Accept`, the shape every provider
/// token endpoint expects.
fn post_form(url: &str, body: &str) -> Result<Request> {
    let headers = Headers::new();
    headers.set("accept", "application/json")?;
    headers.set("content-type", "application/x-www-form-urlencoded")?;

    let mut init = RequestInit::new();
    init.with_method(Method::Post)
        .with_headers(headers)
        .with_body(Some(JsValue::from_str(body)));
    Request::new_with_init(url, &init)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolves_registered_providers() {
        assert_eq!(Provider::parse("discord"), Some(Provider::Discord));
        assert_eq!(
            Provider::parse("discord").map(Provider::id),
            Some("discord")
        );
        assert_eq!(Provider::parse("github").map(Provider::id), Some("github"));
        assert_eq!(Provider::parse("gitlab"), None);
    }
}
