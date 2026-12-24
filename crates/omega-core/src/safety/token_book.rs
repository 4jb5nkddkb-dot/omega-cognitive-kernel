#[allow(unused_imports)]
use crate::prelude::*;

use alloc::collections::BTreeSet;
use serde::{Deserialize, Serialize};

use super::crypto::{ct_eq, hex_encode, hmac_sha256};

/// Allowlist of named actions permitted within a sandboxed execution boundary.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ActionBoundary {
    /// Set of explicitly permitted action identifiers.
    pub allowed_actions: BTreeSet<String>,
}

impl ActionBoundary {
    /// Builds an [`ActionBoundary`] from an iterator of allowed action identifiers.
    pub fn new<I, S>(actions: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        let allowed_actions = actions.into_iter().map(Into::into).collect();
        Self { allowed_actions }
    }

    /// Returns `true` if `action` is explicitly listed in [`Self::allowed_actions`].
    pub fn permits(&self, action: &str) -> bool {
        self.allowed_actions.contains(action)
    }
}

/// Single-use, step-TTL-bounded HMAC-SHA256 authorization token for sensitive actions.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AuthorizationToken {
    /// Unique token identifier (`tok-<epoch>-<seq>`).
    pub token_id: String,
    /// Principal or session owner bound to this token.
    pub owner_id: String,
    /// Security epoch preventing cross-epoch replay.
    pub epoch: u64,
    /// Associated proposal or suggestion identifier.
    pub suggestion_id: String,
    /// Action name authorized by this token.
    pub action: String,
    /// Cryptographic digest of the authorized arguments.
    pub args_hash: String,
    /// Logical step number at which the token was issued.
    pub issued_at_step: u64,
    /// Maximum number of steps after `issued_at_step` during which consumption is valid.
    pub ttl_steps: u64,
    /// Hex-encoded HMAC-SHA256 authentication tag over all bound fields.
    pub mac: String,
}

/// Maximum number of issued authorization tokens retained in [`TokenBook::issued`].
pub const MAX_ISSUED_TOKENS: usize = 4_096;

/// Maximum number of consumed token IDs retained in [`TokenBook::consumed`].
pub const MAX_CONSUMED_TOKENS: usize = 8_192;

/// Bounded ledger tracking issued and single-use consumed [`AuthorizationToken`]s.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct TokenBook {
    /// Bounded history of issued authorization tokens (oldest evicted first past [`MAX_ISSUED_TOKENS`]).
    pub issued: Vec<AuthorizationToken>,
    /// Bounded set of already-consumed token IDs preventing replay.
    pub consumed: BTreeSet<String>,
    next_seq: u64,
}

impl TokenBook {
    /// Creates an empty [`TokenBook`].
    pub fn new() -> Self {
        Self::default()
    }

    #[allow(clippy::too_many_arguments)]
    fn compute_mac(
        key: &[u8],
        token_id: &str,
        owner_id: &str,
        epoch: u64,
        suggestion_id: &str,
        action: &str,
        args_hash: &str,
        issued_at_step: u64,
        ttl_steps: u64,
    ) -> String {
        // Length-prefixed fields eliminate delimiter ambiguity if any string contains `|`.
        let msg = format!(
            "{}:{token_id}|{}:{owner_id}|{epoch}|{}:{suggestion_id}|{}:{action}|{}:{args_hash}|{issued_at_step}|{ttl_steps}",
            token_id.len(),
            owner_id.len(),
            suggestion_id.len(),
            action.len(),
            args_hash.len(),
        );
        hex_encode(&hmac_sha256(key, msg.as_bytes()))
    }

    #[allow(clippy::too_many_arguments)]
    /// Issues a new single-use [`AuthorizationToken`] signed with `key`.
    pub fn issue(
        &mut self,
        key: &[u8],
        owner_id: impl Into<String>,
        epoch: u64,
        suggestion_id: impl Into<String>,
        action: impl Into<String>,
        args_hash: impl Into<String>,
        current_step: u64,
        ttl_steps: u64,
    ) -> AuthorizationToken {
        // Guard monotonic sequence progression even after deserialization of externally edited state.
        let max_seen_seq = self
            .issued
            .iter()
            .filter_map(|t| t.token_id.rsplit('-').next()?.parse::<u64>().ok())
            .max()
            .unwrap_or(0);
        if self.next_seq < max_seen_seq {
            self.next_seq = max_seen_seq;
        }
        self.next_seq = self.next_seq.saturating_add(1);
        let token_id = format!("tok-{epoch}-{}", self.next_seq);
        let owner_id = owner_id.into();
        let suggestion_id = suggestion_id.into();
        let action = action.into();
        let args_hash = args_hash.into();
        let mac = Self::compute_mac(
            key,
            &token_id,
            &owner_id,
            epoch,
            &suggestion_id,
            &action,
            &args_hash,
            current_step,
            ttl_steps,
        );
        let tok = AuthorizationToken {
            token_id,
            owner_id,
            epoch,
            suggestion_id,
            action,
            args_hash,
            issued_at_step: current_step,
            ttl_steps,
            mac,
        };
        if self.issued.len() >= MAX_ISSUED_TOKENS {
            let drain_count = self.issued.len() - MAX_ISSUED_TOKENS + 1;
            self.issued.drain(0..drain_count);
        }
        self.issued.push(tok.clone());
        tok
    }

    #[allow(clippy::too_many_arguments)]
    /// Verifies and consumes `token_id` atomically, returning `true` only if the token exists,
    /// matches every bound field, is within its step TTL, passes HMAC verification, and has not
    /// been consumed previously.
    pub fn consume(
        &mut self,
        key: &[u8],
        token_id: &str,
        owner_id: &str,
        epoch: u64,
        suggestion_id: &str,
        action: &str,
        args_hash: &str,
        current_step: u64,
    ) -> bool {
        if self.consumed.contains(token_id) {
            return false;
        }
        let Some(tok) = self.issued.iter().rev().find(|t| t.token_id == token_id) else {
            return false;
        };
        if tok.owner_id != owner_id
            || tok.epoch != epoch
            || tok.suggestion_id != suggestion_id
            || tok.action != action
            || tok.args_hash != args_hash
        {
            return false;
        }
        // Check TTL with overflow-safe arithmetic: token expires at issued_at_step + ttl_steps.
        // Use checked_add to detect overflow (which would make TTL effectively infinite),
        // and reject consumption before issuance.
        let expiry_step = match tok.issued_at_step.checked_add(tok.ttl_steps) {
            Some(step) => step,
            None => return false, // overflow -> token expired
        };
        if current_step < tok.issued_at_step || current_step > expiry_step {
            return false;
        }
        let expected_mac = Self::compute_mac(
            key,
            &tok.token_id,
            &tok.owner_id,
            tok.epoch,
            &tok.suggestion_id,
            &tok.action,
            &tok.args_hash,
            tok.issued_at_step,
            tok.ttl_steps,
        );
        if !ct_eq(tok.mac.as_bytes(), expected_mac.as_bytes()) {
            return false;
        }
        if self.consumed.len() >= MAX_CONSUMED_TOKENS {
            // Retain only consumed IDs still present in `issued` first; if still full, drop oldest.
            let active_ids: BTreeSet<&str> =
                self.issued.iter().map(|t| t.token_id.as_str()).collect();
            self.consumed.retain(|id| active_ids.contains(id.as_str()));
            while self.consumed.len() >= MAX_CONSUMED_TOKENS {
                let _ = self.consumed.pop_first();
            }
        }
        self.consumed.insert(token_id.to_string());
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn token_is_single_use_and_bound_to_context() {
        let key = b"omega-secret-key-0123456789abcdef";
        let boundary = ActionBoundary::new(["write_file", "read_file"]);
        assert!(boundary.permits("write_file"));
        assert!(!boundary.permits("exec_shell"));

        let mut book = TokenBook::new();
        let tok = book.issue(key, "owner-1", 1, "sug-1", "write_file", "abc123", 10, 5);
        assert!(!book.consume(
            key,
            &tok.token_id,
            "owner-1",
            1,
            "sug-1",
            "write_file",
            "bad",
            11
        ));
        assert!(!book.consume(
            key,
            &tok.token_id,
            "owner-1",
            1,
            "sug-1",
            "write_file",
            "abc123",
            16
        ));
        assert!(book.consume(
            key,
            &tok.token_id,
            "owner-1",
            1,
            "sug-1",
            "write_file",
            "abc123",
            12
        ));
        assert!(!book.consume(
            key,
            &tok.token_id,
            "owner-1",
            1,
            "sug-1",
            "write_file",
            "abc123",
            12
        ));
    }

    #[test]
    fn mac_is_unambiguous_with_pipe_delimiters_and_rejects_pre_issue_step() {
        let key = b"omega-secret-key-0123456789abcdef";
        let mac_a = TokenBook::compute_mac(key, "tok-1-1", "a|b", 1, "c", "act", "hash", 10, 5);
        let mac_b = TokenBook::compute_mac(key, "tok-1-1", "a", 1, "b|c", "act", "hash", 10, 5);
        assert_ne!(mac_a, mac_b);

        let mut book = TokenBook::new();
        let tok = book.issue(key, "owner-1", 1, "sug-1", "write_file", "abc123", 10, 5);
        assert!(!book.consume(
            key,
            &tok.token_id,
            "owner-1",
            1,
            "sug-1",
            "write_file",
            "abc123",
            9
        ));
    }
}
