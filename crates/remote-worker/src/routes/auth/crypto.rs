//! Tokens, PKCE, and hashing for the OAuth flow and browser sessions.
//!
//! The Workers runtime supplies randomness; hashing is pure Rust so it also
//! works in native unit tests.

use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use sha2::{Digest, Sha256};
use worker::{Error, Result, js_sys, wasm_bindgen::JsCast, web_sys};

fn random_bytes(buffer: &mut [u8]) -> Result<()> {
    let global: web_sys::WorkerGlobalScope = js_sys::global().unchecked_into();
    let crypto = global.crypto().map_err(Error::from)?;
    crypto
        .get_random_values_with_u8_array(buffer)
        .map_err(Error::from)?;
    Ok(())
}

/// A URL-safe random token, used for session cookies and OAuth state.
pub fn random_token(byte_length: usize) -> Result<String> {
    let mut bytes = vec![0_u8; byte_length];
    random_bytes(&mut bytes)?;
    Ok(URL_SAFE_NO_PAD.encode(bytes))
}

pub fn sha256(value: &str) -> [u8; 32] {
    Sha256::digest(value.as_bytes()).into()
}

/// The S256 PKCE challenge for a verifier (RFC 7636): base64url of its SHA-256.
pub fn pkce_challenge(verifier: &str) -> String {
    URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hashes_with_sha256() {
        assert_eq!(
            sha256("abc"),
            *b"\xba\x78\x16\xbf\x8f\x01\xcf\xea\x41\x41\x40\xde\x5d\xae\x22\x23\xb0\x03\x61\xa3\x96\x17\x7a\x9c\xb4\x10\xff\x61\xf2\x00\x15\xad"
        );
    }

    #[test]
    fn pkce_challenge_is_base64url_without_padding() {
        assert_eq!(
            pkce_challenge("verifier"),
            "iMnq5o6zALKXGivsnlom_0F5_WYda32GHkxlV7mq7hQ"
        );
    }
}
