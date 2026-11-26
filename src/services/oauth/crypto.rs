//! Maps to: CC `services/oauth/crypto.ts` — the PKCE code verifier and
//! challenge and the OAuth state.

use base64::Engine as _;
use sha2::{Digest, Sha256};

/// Maps to: CC `crypto.ts:3-9` `base64URLEncode`: base64 with `+` and `/`
/// replaced by `-` and `_`, and the `=` padding removed.
fn base64_url_encode(bytes: &[u8]) -> String {
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(bytes)
}

fn random_32_bytes() -> [u8; 32] {
    let mut bytes = [0_u8; 32];
    getrandom::fill(&mut bytes).expect("OS randomness is required for OAuth PKCE");
    bytes
}

/// Maps to: CC `crypto.ts:11-13` `generateCodeVerifier`.
pub fn generate_code_verifier() -> String {
    base64_url_encode(&random_32_bytes())
}

/// Maps to: CC `crypto.ts:15-19` `generateCodeChallenge`: SHA-256 of the
/// verifier, base64url-encoded.
pub fn generate_code_challenge(verifier: &str) -> String {
    base64_url_encode(&Sha256::digest(verifier.as_bytes()))
}

/// Maps to: CC `crypto.ts:21-23` `generateState`.
pub fn generate_state() -> String {
    base64_url_encode(&random_32_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Node and Bun values for a fixed buffer
    /// (`tests/fixtures/oracles/generators/sl1_oauth_oracle.mjs`).
    #[test]
    fn the_verifier_encoding_and_challenge_match_node_and_bun() {
        let oracle = include_str!("../../../tests/fixtures/oracles/sl1-oauth-2.1.88/cases.jsonl")
            .lines()
            .map(|line| serde_json::from_str::<serde_json::Value>(line).unwrap())
            .find(|case| case.get("verifier").is_some())
            .unwrap();
        let bytes = oracle["bytes"]
            .as_array()
            .unwrap()
            .iter()
            .map(|byte| byte.as_u64().unwrap() as u8)
            .collect::<Vec<_>>();
        let verifier = base64_url_encode(&bytes);
        assert_eq!(verifier, oracle["verifier"]);
        assert_eq!(generate_code_challenge(&verifier), oracle["challenge"]);
    }

    /// 32 random bytes are 43 base64url characters, fresh each time.
    #[test]
    fn verifiers_and_states_are_fresh_32_byte_values() {
        let (a, b) = (generate_code_verifier(), generate_code_verifier());
        assert_eq!(a.len(), 43);
        assert_ne!(a, b);
        assert_eq!(generate_state().len(), 43);
        assert!(
            a.chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
        );
    }
}
