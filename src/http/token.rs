//! Client tokens. The server keeps only a token's SHA-256, so reading its
//! config file gives nobody access.

use base64::Engine;
use sha2::{Digest, Sha256};

use crate::secret::Secret;

const TOKEN_BYTES: usize = 32;
const HASH_BYTES: usize = 32;
/// Marks a token as this server's, for people and secret scanners.
const PREFIX: &str = "gfm_";
/// The shortest token accepted from outside. A plain SHA-256 protects a
/// random token, not one somebody could guess.
const MIN_LENGTH: usize = 32;

/// A new token of 256 random bits.
pub fn generate() -> Secret {
    let mut bytes = [0u8; TOKEN_BYTES];
    dryoc::rng::copy_randombytes(&mut bytes);
    let text = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(bytes);
    Secret::new(format!("{PREFIX}{text}"))
}

/// Bearer credentials use the b64token alphabet with optional trailing padding.
pub(super) fn valid(value: &str) -> bool {
    let data = value.trim_end_matches('=');
    !data.is_empty()
        && data
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"-._~+/".contains(&c))
}

/// The SHA-256 of a client's token.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct TokenHash([u8; HASH_BYTES]);

impl TokenHash {
    pub fn of(token: &str) -> Self {
        Self(Sha256::digest(token.as_bytes()).into())
    }

    /// The hash of a token somebody chose, refusing one too short to be
    /// random.
    pub fn of_chosen(token: &Secret) -> Result<Self, String> {
        if token.expose().len() < MIN_LENGTH {
            return Err(format!(
                "it is shorter than {MIN_LENGTH} characters; make one with `gitforge-mcp http token`"
            ));
        }
        if !valid(token.expose()) {
            return Err("invalid bearer token characters".into());
        }
        Ok(Self::of(token.expose()))
    }

    /// Reads 64 hex digits.
    pub fn parse(hex: &str) -> Option<Self> {
        let digits: Vec<u8> = hex
            .chars()
            .map(|c| c.to_digit(16).and_then(|d| u8::try_from(d).ok()))
            .collect::<Option<_>>()?;
        let bytes: Vec<u8> = digits
            .as_chunks::<2>()
            .0
            .iter()
            .map(|[high, low]| high << 4 | low)
            .collect();
        (digits.len() == 2 * HASH_BYTES)
            .then(|| bytes.try_into().ok().map(Self))
            .flatten()
    }

    pub fn hex(&self) -> String {
        self.0.iter().map(|b| format!("{b:02x}")).collect()
    }

    /// Compares without stopping at the first difference.
    pub fn matches(&self, other: &Self) -> bool {
        self.0
            .iter()
            .zip(other.0)
            .fold(0, |difference, (a, b)| difference | (a ^ b))
            == 0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn new_tokens_differ_and_are_long_enough() {
        let (a, b) = (generate(), generate());
        assert_ne!(a.expose(), b.expose());
        assert!(a.expose().starts_with(PREFIX));
        assert!(TokenHash::of_chosen(&a).is_ok());
        let refused = TokenHash::of_chosen(&Secret::new("hunter2")).unwrap_err();
        assert!(!refused.contains("hunter2"), "{refused}");
    }

    #[test]
    fn hashes_read_back_what_they_print() {
        // The SHA-256 of "abc", from FIPS 180-2.
        let known = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"; // pragma: allowlist secret
        let hash = TokenHash::of("abc");
        assert_eq!(hash.hex(), known);
        assert_eq!(TokenHash::parse(known), Some(hash));
        assert_eq!(TokenHash::parse(&known.to_uppercase()), Some(hash));
        assert!(hash.matches(&TokenHash::of("abc")));
        assert!(!hash.matches(&TokenHash::of("abd")));
        for wrong in [
            "",
            "abc",
            &known[2..],
            &format!("{known}00"),
            &known.replace('b', "é"),
        ] {
            assert_eq!(TokenHash::parse(wrong), None, "{wrong}");
        }
    }
}
