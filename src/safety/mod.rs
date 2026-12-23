//! Authorization, action-boundary, and storage-protection APIs.
//!
//! Portable `no_std + alloc` primitives (`crypto`, `token_book`, `default_constraints`)
//! are re-exported directly from [`omega_core::safety`]; host-only encrypted vault and
//! file-lock primitives live in [`vault`] under the `std` feature.

pub use omega_core::safety::{
    crypto, default_constraints, token_book, ActionBoundary, AuthorizationToken, TokenBook,
};

#[cfg(feature = "std")]
/// Encrypted vault and storage-lock APIs.
pub mod vault;

#[cfg(feature = "std")]
pub use vault::{StorageLock, Vault};
