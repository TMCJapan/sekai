//! Discord OAuth: authorize URL, code exchange, and the `identify` profile.

use serde::Deserialize;
use worker::{Env, Error, Fetch, Headers, Method, Request, RequestInit, Result, Url};

use super::{Profile, binding, post_form};

const DISCORD_AUTHORIZE_URL: &str = "https://discord.com/oauth2/authorize";
const DISCORD_TOKEN_URL: &str = "https://discord.com/api/oauth2/token";
const DISCORD_PROFILE_URL: &str = "https://discord.com/api/users/@me";
/// Only `identify` is requested: the site never needs Discord email or guilds.
const DISCORD_SCOPE: &str = "identify";

#[derive(Debug, Deserialize)]
struct TokenResponse {
    access_token: Option<String>,
}

#[derive(Debug, Deserialize)]
struct ProfileResponse {
    id: Option<String>,
    username: Option<String>,
    global_name: Option<String>,
    avatar: Option<String>,
    email: Option<String>,
    verified: Option<bool>,
}

pub(super) fn is_configured(env: &Env) -> bool {
    binding(env, "DISCORD_CLIENT_ID").is_some() && binding(env, "DISCORD_CLIENT_SECRET").is_some()
}

pub(super) fn authorize_url(
    env: &Env,
    redirect_uri: &str,
    state: &str,
    code_challenge: &str,
) -> Result<Url> {
    let client_id = binding(env, "DISCORD_CLIENT_ID")
        .ok_or_else(|| Error::RustError("missing DISCORD_CLIENT_ID".to_owned()))?;
    let mut url = Url::parse(DISCORD_AUTHORIZE_URL)?;
    url.query_pairs_mut()
        .append_pair("client_id", &client_id)
        .append_pair("response_type", "code")
        .append_pair("redirect_uri", redirect_uri)
        .append_pair("scope", DISCORD_SCOPE)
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
    let client_id = binding(env, "DISCORD_CLIENT_ID")
        .ok_or_else(|| Error::RustError("missing DISCORD_CLIENT_ID".to_owned()))?;
    let client_secret = binding(env, "DISCORD_CLIENT_SECRET")
        .ok_or_else(|| Error::RustError("missing DISCORD_CLIENT_SECRET".to_owned()))?;
    let body = worker::url::form_urlencoded::Serializer::new(String::new())
        .append_pair("client_id", &client_id)
        .append_pair("client_secret", &client_secret)
        .append_pair("grant_type", "authorization_code")
        .append_pair("code", code)
        .append_pair("redirect_uri", redirect_uri)
        .append_pair("code_verifier", code_verifier)
        .finish();

    let mut response = Fetch::Request(post_form(DISCORD_TOKEN_URL, &body)?)
        .send()
        .await?;
    if !(200..300).contains(&response.status_code()) {
        return Err(Error::RustError(format!(
            "discord_token_{}",
            response.status_code()
        )));
    }
    let token: TokenResponse = response.json().await?;
    token
        .access_token
        .filter(|value| !value.is_empty())
        .ok_or_else(|| Error::RustError("discord_token_missing".to_owned()))
}

async fn load_profile(access_token: &str) -> Result<Profile> {
    let headers = Headers::new();
    headers.set("accept", "application/json")?;
    headers.set("authorization", &format!("Bearer {access_token}"))?;
    let mut init = RequestInit::new();
    init.with_method(Method::Get).with_headers(headers);
    let request = Request::new_with_init(DISCORD_PROFILE_URL, &init)?;

    let mut response = Fetch::Request(request).send().await?;
    if !(200..300).contains(&response.status_code()) {
        return Err(Error::RustError(format!(
            "discord_profile_{}",
            response.status_code()
        )));
    }
    let profile: ProfileResponse = response.json().await?;
    let id = profile
        .id
        .filter(|value| !value.is_empty())
        .ok_or_else(|| Error::RustError("discord_profile_invalid".to_owned()))?;
    let username = profile.username.filter(|value| !value.is_empty());
    let display_name = profile
        .global_name
        .filter(|value| !value.trim().is_empty())
        .or_else(|| username.clone())
        .unwrap_or_else(|| "Discord user".to_owned());
    let avatar_url = profile
        .avatar
        .filter(|value| !value.is_empty())
        .map_or_else(
            || default_avatar_url(&id),
            |hash| format!("https://cdn.discordapp.com/avatars/{id}/{hash}.png?size=160"),
        );

    Ok(Profile {
        provider_user_id: id,
        username,
        display_name,
        avatar_url: Some(avatar_url),
        email: profile.email,
        email_verified: profile.verified.unwrap_or(false),
    })
}

fn default_avatar_url(id: &str) -> String {
    let index = id
        .parse::<u64>()
        .map_or(0, |snowflake| (snowflake >> 22) % 6);
    format!("https://cdn.discordapp.com/embed/avatars/{index}.png")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn computes_the_default_avatar_bucket() {
        assert_eq!(
            default_avatar_url("81384788765712384"),
            "https://cdn.discordapp.com/embed/avatars/4.png"
        );
        assert_eq!(
            default_avatar_url("not-a-snowflake"),
            "https://cdn.discordapp.com/embed/avatars/0.png"
        );
    }
}
