//! Goal tree and intrinsic motivation primitives.
//!
//! **Maintenance status:** Frozen in `v4.x` for SemVer compatibility (0/3 on the
//! `POSITIONING.md` 3-Question Gate; see `docs/MODULE_AND_FEATURE_AUDIT.md`).

pub mod intrinsic;
pub mod tree;

pub use intrinsic::{IntrinsicMotivation, IntrinsicSignal};
pub use tree::{GoalNode, GoalStatus, GoalTree, GoalTreeSummary};
