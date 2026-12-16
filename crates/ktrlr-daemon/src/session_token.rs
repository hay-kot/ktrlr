//! The secret that proves a connection runs inside a session's terminal.
//! `KTRLR_SESSION` alone is a plain claim anyone on the machine can make.

use std::sync::Arc;

use sessions::State as SessionState;
use sha2::{Digest, Sha256};

use crate::Inner;

const TOKEN_BYTES: usize = 32;

pub(crate) fn mint() -> String {
    let mut bytes = [0u8; TOKEN_BYTES];
    getrandom::fill(&mut bytes).expect("the OS random source is available");
    hex(&bytes)
}

/// What the store keeps: the daemon never holds a token after it hands it to the terminal.
pub(crate) fn hash(token: &str) -> String {
    sha256_hex(token.as_bytes())
}

/// The full SHA-256 digest of `bytes` as lowercase hex.
pub(crate) fn sha256_hex(bytes: &[u8]) -> String {
    hex(&Sha256::digest(bytes))
}

/// Compares the hashes, not the tokens, in time that does not depend on where they differ.
fn matches(stored_hash: &str, token: &str) -> bool {
    let given = hash(token);
    stored_hash.len() == given.len() && stored_hash.bytes().zip(given.bytes()).fold(0u8, |diff, (a, b)| diff | (a ^ b)) == 0
}

/// What a token proves.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Proof {
    /// The session's own token, which every agent and shell started before per-agent tokens holds.
    Session,
    /// The token of one agent of the session, minted when that agent started.
    Agent(String),
}

/// What `token` proves about the active session `id`. A stopped session's tokens are dead: its terminals are gone.
pub(crate) fn proof(inner: &Arc<Inner>, id: &str, token: &str) -> Option<Proof> {
    let state = inner.state();
    let session = state.sessions.get(id).ok().filter(|s| s.state == SessionState::Active)?;
    if session.token_hash.as_deref().is_some_and(|stored| matches(stored, token)) {
        return Some(Proof::Session);
    }
    let agents = state.sessions.agent_tokens(id).ok()?;
    agents.into_iter().find(|(_, stored)| matches(stored, token)).map(|(name, _)| Proof::Agent(name))
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_token_is_32_random_bytes_in_hex() {
        let (a, b) = (mint(), mint());
        assert_eq!(a.len(), 64);
        assert!(a.bytes().all(|c| c.is_ascii_hexdigit()));
        assert_ne!(a, b);
    }

    #[test]
    fn only_the_minted_token_matches_its_hash() {
        let token = mint();
        let stored = hash(&token);
        assert!(matches(&stored, &token));
        assert!(!matches(&stored, &mint()));
        assert!(!matches(&stored, ""));
        assert!(!matches("", &token));
    }
}
