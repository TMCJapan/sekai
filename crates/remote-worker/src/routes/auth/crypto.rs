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

/// Uppercase consonants (RFC 8628 section 6.1): a dictated user code never
/// spells a word and avoids vowel confusion.
const USER_CODE_ALPHABET: &[u8] = b"BCDFGHJKLMNPQRSTVWXZ";
/// `20 * 12`: bytes at or above this are rejected so the modulo below stays
/// uniform over the alphabet.
const USER_CODE_BYTE_LIMIT: u8 = 240;

/// One letter of a user code, or `None` for a rejected (biased) byte.
fn user_code_letter(byte: u8) -> Option<char> {
    (byte < USER_CODE_BYTE_LIMIT)
        .then(|| char::from(USER_CODE_ALPHABET[usize::from(byte) % USER_CODE_ALPHABET.len()]))
}

/// A `XXXX-XXXX` pairing code for the device flow: shown in the terminal,
/// approved in the browser. It is not a secret by itself - approval needs a
/// signed-in session, and the token needs the CLI's device code.
pub fn random_user_code() -> Result<String> {
    let mut code = String::with_capacity(9);
    while code.len() < 9 {
        if code.len() == 4 {
            code.push('-');
            continue;
        }
        let mut byte = [0_u8; 1];
        random_bytes(&mut byte)?;
        if let Some(letter) = user_code_letter(byte[0]) {
            code.push(letter);
        }
    }
    Ok(code)
}

/// Whether `code` has the `XXXX-XXXX` shape over the user-code alphabet.
/// Callers normalize case first; the shape check bounds unauthenticated
/// input before it reaches a query.
pub fn valid_user_code(code: &str) -> bool {
    let bytes = code.as_bytes();
    bytes.len() == 9
        && bytes[4] == b'-'
        && bytes
            .iter()
            .enumerate()
            .all(|(index, byte)| index == 4 || USER_CODE_ALPHABET.contains(byte))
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

    #[test]
    fn user_code_letters_cover_the_alphabet_without_bias() {
        // Every accepted byte maps into the consonant alphabet; the tail of
        // the byte range is rejected so no letter is more likely.
        for byte in 0..USER_CODE_BYTE_LIMIT {
            let letter = user_code_letter(byte).unwrap();
            assert!(USER_CODE_ALPHABET.contains(&(letter as u8)), "{byte}");
        }
        for byte in USER_CODE_BYTE_LIMIT..=u8::MAX {
            assert_eq!(user_code_letter(byte), None, "{byte}");
        }
        // Each letter is hit exactly 12 times across the accepted range.
        for letter in USER_CODE_ALPHABET {
            let hits = (0..USER_CODE_BYTE_LIMIT)
                .filter(|byte| user_code_letter(*byte) == Some(char::from(*letter)))
                .count();
            assert_eq!(hits, 12, "{}", char::from(*letter));
        }
    }

    #[test]
    fn validates_the_user_code_shape() {
        assert!(valid_user_code("BCDF-GHJK"));
        assert!(!valid_user_code("bcdf-ghjk")); // callers normalize case first
        assert!(!valid_user_code("BCDFGHJK"));
        assert!(!valid_user_code("BCDF-GHJKA"));
        assert!(!valid_user_code("BCDF-GHJ"));
        assert!(!valid_user_code("BCDF-GHJA")); // 'A' is a vowel, not in the alphabet
        assert!(!valid_user_code("BCDF-GHJ1"));
        assert!(!valid_user_code(""));
    }
}
