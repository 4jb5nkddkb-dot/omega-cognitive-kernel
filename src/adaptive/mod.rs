//! Adaptive Kernel Protocol v1 contract types and pure state machine.
//!
//! This module implements the Phase 0 protocol contract defined in
//! `docs/ADAPTIVE_V1.md` and verified against
//! `docs/adaptive-v1-conformance.json`. It is `no_std` + `alloc` compatible,
//! defaults to [`AdaptiveMode::Keep`], and preserves all legacy `Kernel` and
//! `ClosedLoopSession` APIs unchanged.

/// Durable `StateStore`-backed Phase 1 Keep/Shadow session.
#[cfg(feature = "std")]
#[cfg_attr(docsrs, doc(cfg(feature = "std")))]
pub mod session;
/// Pure deterministic state transitions and conformance invariants.
pub mod state;
/// Protocol contract types, requests, receipts, and error definitions.
pub mod types;

#[cfg(feature = "std")]
pub use session::{AdaptiveSessionError, DurableAdaptiveSession};
pub use state::AdaptiveStateMachine;
pub use types::{
    AdaptiveConfig, AdaptiveError, AdaptiveMode, AdaptivePersistedState, ExecutionReceipt,
    FeedbackOutcome, FeedbackReceipt, FeedbackRequest, JournalRecoveryAction, JournalRecoveryInput,
    PersistedFeedbackRecord, PersistedProposalRecord, PersistedRequestRecord, PolicySnapshot,
    ProposalDecision, ProposalRequest, ProposalResponse, ProposalState, RecoveryRecommendation,
};
