//! `auth` subcommand execution: store and forget remote bearer tokens.
//!
//! `auth login --with-token` reads the secret from standard input, verifies
//! it against `GET /v1/auth/me`, and writes it to the store's
//! `config.toml`. A token never appears on the command line, in output, or
//! in an error message.

use std::io::Read as _;

use anyhow::{Context as _, bail};
use reqwest::Url;
use sekai_app::SekaiStoreOpener as _;
use sekai_storage_local::LocalStore;
use serde::{Deserialize, Serialize};

use super::remote::{client, endpoint, remote_key, response_json, store_present};
use crate::cli::AuthCommand;
use crate::envelope::envelope_ok;
use crate::style::Styler;

/// Upper bound on a pasted token. Real tokens are well under this; the cap
/// keeps accidental huge input away from the HTTP header.
const MAX_TOKEN_BYTES: usize = 4096;

pub async fn run(action: &AuthCommand, store: &str, style: Styler) -> anyhow::Result<()> {
    match action {
        AuthCommand::Login {
            with_token,
            remote,
            json,
        } => login(store, *with_token, remote, *json, style).await,
        AuthCommand::Logout { remote, json } => logout(store, remote, *json, style).await,
    }
}

async fn login(
    store: &str,
    with_token: bool,
    remote: &Url,
    json: bool,
    style: Styler,
) -> anyhow::Result<()> {
    if !with_token {
        bail!(
            "interactive sign-in is not implemented yet; \
             pipe a token to `sekai auth login --with-token`"
        );
    }
    if !store_present(store) {
        bail!("store {store} is missing; run `sekai init` first");
    }
    let token = read_token()?;
    let key = remote_key(remote);
    let response = client()?
        .get(endpoint(remote, "v1/auth/me")?)
        .bearer_auth(&token)
        .header("accept", "application/json")
        .send()
        .await
        .with_context(|| format!("token verification with {key} failed to reach the remote"))?;
    let user: UserRecord =
        response_json(response, &format!("token verification with {key}")).await?;
    let opened = LocalStore::open(store)
        .await
        .with_context(|| format!("open of {store} failed"))?;
    let mut config = opened
        .read_config()
        .with_context(|| format!("config read for {store} failed"))?;
    config
        .credentials_mut()
        .insert(&key, &token, &user.display_name);
    opened
        .write_config(&config)
        .with_context(|| format!("config write for {store} failed"))?;

    if json {
        println!(
            "{}",
            envelope_ok(
                "auth",
                &LoginJson {
                    remote: &key,
                    user: &user,
                }
            )?
        );
    } else {
        println!(
            "Logged in to {} as {}",
            style.bold(&key),
            style.bold(&user.display_name)
        );
    }
    Ok(())
}

async fn logout(store: &str, remote: &Url, json: bool, style: Styler) -> anyhow::Result<()> {
    let key = remote_key(remote);
    let opened = LocalStore::open(store)
        .await
        .with_context(|| format!("open of {store} failed"))?;
    let mut config = opened
        .read_config()
        .with_context(|| format!("config read for {store} failed"))?;
    if !config.credentials_mut().remove(&key) {
        bail!(
            "no stored credentials for {key} in store {store}; \
             run `sekai auth login --with-token --remote {key}`"
        );
    }
    opened
        .write_config(&config)
        .with_context(|| format!("config write for {store} failed"))?;

    if json {
        println!("{}", envelope_ok("auth", &LogoutJson { remote: &key })?);
    } else {
        println!("Logged out of {}", style.bold(&key));
    }
    Ok(())
}

/// Read exactly one token from standard input. Surrounding whitespace from
/// a newline or a heredoc is ignored; embedded whitespace is refused.
fn read_token() -> anyhow::Result<String> {
    let mut input = String::new();
    std::io::stdin()
        .read_to_string(&mut input)
        .context("failed to read the token from standard input")?;
    parse_token(&input)
}

fn parse_token(input: &str) -> anyhow::Result<String> {
    let token = input.trim();
    if token.is_empty() {
        bail!("no token on standard input; pipe one to `sekai auth login --with-token`");
    }
    if token.len() > MAX_TOKEN_BYTES {
        bail!("the token on standard input exceeds {MAX_TOKEN_BYTES} bytes");
    }
    if token.chars().any(char::is_whitespace) {
        bail!("the token on standard input contains whitespace; pass exactly one token");
    }
    if token.chars().any(char::is_control) {
        bail!("the token on standard input contains control characters");
    }
    Ok(token.to_owned())
}

/// `GET /v1/auth/me` payload (ADR-0045).
#[derive(Deserialize, Serialize)]
struct UserRecord {
    id: String,
    display_name: String,
    avatar_url: Option<String>,
}

/// `auth login --json` result.
#[derive(Serialize)]
struct LoginJson<'a> {
    remote: &'a str,
    user: &'a UserRecord,
}

/// `auth logout --json` result.
#[derive(Serialize)]
struct LogoutJson<'a> {
    remote: &'a str,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_one_trimmed_token() {
        assert_eq!(
            parse_token("session-token-abc\n").unwrap(),
            "session-token-abc"
        );
        assert_eq!(
            parse_token("  session-token-abc  ").unwrap(),
            "session-token-abc"
        );
        assert_eq!(
            parse_token("opaque.token/value").unwrap(),
            "opaque.token/value"
        );
    }

    #[test]
    fn rejects_empty_multiple_or_control_tokens() {
        for bad in [
            "",
            " \n\t ",
            "one two",
            "one\ntwo",
            "one\rtwo",
            "one\u{0}two",
        ] {
            assert!(parse_token(bad).is_err(), "{bad:?}");
        }
        assert!(parse_token(&"a".repeat(MAX_TOKEN_BYTES + 1)).is_err());
    }

    #[test]
    fn renders_login_and_logout_payloads() {
        let user = UserRecord {
            id: "user-id".to_owned(),
            display_name: "Alice".to_owned(),
            avatar_url: None,
        };
        assert_eq!(
            serde_json::to_string(&LoginJson {
                remote: "http://localhost:8787",
                user: &user,
            })
            .unwrap(),
            r#"{"remote":"http://localhost:8787","user":{"id":"user-id","display_name":"Alice","avatar_url":null}}"#
        );
        assert_eq!(
            serde_json::to_string(&LogoutJson {
                remote: "http://localhost:8787",
            })
            .unwrap(),
            r#"{"remote":"http://localhost:8787"}"#
        );
    }
}
