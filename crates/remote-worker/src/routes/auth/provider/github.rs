//! GitHub OAuth: authorize URL, code exchange, and the `/user` profile.

use serde::Deserialize;
use worker::{Env, Error, Fetch, Headers, Method, Request, RequestInit, Result, Url};

use super::{Profile, binding, post_form};

const GITHUB_AUTHORIZE_URL: &str = "https://github.com/login/oauth/authorize";
const GITHUB_TOKEN_URL: &str = "https://github.com/login/oauth/access_token";
const GITHUB_PROFILE_URL: &str = "https://api.github.com/user";
/// Only `read:user` is requested: the site never needs repository or email
/// access. `/user` still carries the public email when the user shows one.
const GITHUB_SCOPE: &str = "read:user";

#[derive(Debug, Deserialize)]
struct TokenResponse {
    access_token: Option<String>,
    error: Option<String>,
}

#[derive(Debug, Deserialize)]
struct ProfileResponse {
    id: Option<u64>,
    login: Option<String>,
    name: Option<String>,
    avatar_url: Option<String>,
    email: Option<String>,
}

pub(super) fn is_configured(env: &Env) -> bool {
    binding(env, "GITHUB_CLIENT_ID").is_some() && binding(env, "GITHUB_CLIENT_SECRET").is_some()
}

pub(super) fn authorize_url(
    env: &Env,
    redirect_uri: &str,
    state: &str,
    code_challenge: &str,
) -> Result<Url> {
    let client_id = binding(env, "GITHUB_CLIENT_ID")
        .ok_or_else(|| Error::RustError("missing GITHUB_CLIENT_ID".to_owned()))?;
    let mut url = Url::parse(GITHUB_AUTHORIZE_URL)?;
    url.query_pairs_mut()
        .append_pair("client_id", &client_id)
        .append_pair("redirect_uri", redirect_uri)
        .append_pair("scope", GITHUB_SCOPE)
        .append_pair("state", state)
        .append_pair("code_challenge", code_challenge)
        .append_pair("code_challenge_method", "S256");
    Ok(url)
}

/// Exchange the code and load the profile; the access token stays local.
pub(super) async fn fetch_profile(
    env: &Env,
    code: &str,
    redirect_uri: &str,
    code_verifier: &str,
) -> Result<Profile> {
    let access_token = exchange_code(env, code, redirect_uri, code_verifier).await?;
    load_profile(&access_token).await
}

async fn exchange_code(
    env: &Env,
    code: &str,
    redirect_uri: &str,
    code_verifier: &str,
) -> Result<String> {
    let client_id = binding(env, "GITHUB_CLIENT_ID")
        .ok_or_else(|| Error::RustError("missing GITHUB_CLIENT_ID".to_owned()))?;
    let client_secret = binding(env, "GITHUB_CLIENT_SECRET")
        .ok_or_else(|| Error::RustError("missing GITHUB_CLIENT_SECRET".to_owned()))?;
    let body = worker::url::form_urlencoded::Serializer::new(String::new())
        .append_pair("client_id", &client_id)
        .append_pair("client_secret", &client_secret)
        .append_pair("code", code)
        .append_pair("redirect_uri", redirect_uri)
        .append_pair("code_verifier", code_verifier)
        .finish();

    let mut response = Fetch::Request(post_form(GITHUB_TOKEN_URL, &body)?)
        .send()
        .await?;
    if !(200..300).contains(&response.status_code()) {
        return Err(Error::RustError(format!(
            "github_token_{}",
            response.status_code()
        )));
    }
    let token: TokenResponse = response.json().await?;
    // GitHub reports exchange failures as `error` inside a 200 response.
    if let Some(error) = token.error.filter(|value| !value.is_empty()) {
        return Err(Error::RustError(format!("github_token_{error}")));
    }
    token
        .access_token
        .filter(|value| !value.is_empty())
        .ok_or_else(|| Error::RustError("github_token_missing".to_owned()))
}

async fn load_profile(access_token: &str) -> Result<Profile> {
    let headers = Headers::new();
    headers.set("accept", "application/json")?;
    headers.set("authorization", &format!("Bearer {access_token}"))?;
    // The GitHub API rejects requests without a User-Agent.
    headers.set("user-agent", "sekai")?;
    let mut init = RequestInit::new();
    init.with_method(Method::Get).with_headers(headers);
    let request = Request::new_with_init(GITHUB_PROFILE_URL, &init)?;

    let mut response = Fetch::Request(request).send().await?;
    if !(200..300).contains(&response.status_code()) {
        return Err(Error::RustError(format!(
            "github_profile_{}",
            response.status_code()
        )));
    }
    profile_from(response.json().await?)
}

fn profile_from(profile: ProfileResponse) -> Result<Profile> {
    let id = profile
        .id
        .ok_or_else(|| Error::RustError("github_profile_invalid".to_owned()))?;
    let username = profile.login.filter(|value| !value.is_empty());
    let display_name = profile
        .name
        .filter(|value| !value.trim().is_empty())
        .or_else(|| username.clone())
        .unwrap_or_else(|| "GitHub user".to_owned());

    Ok(Profile {
        provider_user_id: id.to_string(),
        username,
        display_name,
        avatar_url: profile.avatar_url.filter(|value| !value.is_empty()),
        email: profile.email.filter(|value| !value.is_empty()),
        // `/user` exposes the public email without its verification state,
        // and the `user:email` scope is deliberately not requested.
        email_verified: false,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn github_response(value: serde_json::Value) -> ProfileResponse {
        serde_json::from_value(value).unwrap()
    }

    #[test]
    fn maps_github_profiles() {
        let profile = profile_from(github_response(serde_json::json!({
            "id": 583_231,
            "login": "octocat",
            "name": "The Octocat",
            "avatar_url": "https://avatars.githubusercontent.com/u/583231?v=4",
            "email": null,
        })))
        .unwrap();
        assert_eq!(profile.provider_user_id, "583231");
        assert_eq!(profile.username.as_deref(), Some("octocat"));
        assert_eq!(profile.display_name, "The Octocat");
        assert_eq!(
            profile.avatar_url.as_deref(),
            Some("https://avatars.githubusercontent.com/u/583231?v=4")
        );
        assert!(profile.email.is_none());
        assert!(!profile.email_verified);
    }

    #[test]
    fn github_display_name_falls_back_to_login() {
        let profile = profile_from(github_response(serde_json::json!({
            "id": 1,
            "login": "octocat",
            "name": "   ",
        })))
        .unwrap();
        assert_eq!(profile.display_name, "octocat");
        assert!(profile.avatar_url.is_none());

        let profile = profile_from(github_response(serde_json::json!({ "id": 1 }))).unwrap();
        assert_eq!(profile.display_name, "GitHub user");
        assert!(profile.username.is_none());
    }

    #[test]
    fn rejects_github_profiles_without_an_id() {
        let profile = github_response(serde_json::json!({ "login": "octocat" }));
        assert!(profile_from(profile).is_err());
    }
}
