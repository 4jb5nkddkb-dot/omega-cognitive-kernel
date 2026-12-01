# Kernel v1 runtime contracts

This document defines the stable, `no_std` + `alloc` boundary introduced for the v1 runtime. The implementation is in [`src/adaptive/contracts.rs`](../src/adaptive/contracts.rs) and is re-exported from the crate root.

## Single signal boundary

External interaction enters through `Signal<State, Action, Outcome>` only:

- `PreAct` reads the current state and lets the bridge coordinate the next action.
- `PostAct` records the executed result as one `Experience<State, Action, Outcome>`.
- `EpisodeFinish` closes an episode and passes its ordered experiences to episode-level evaluation.
- `Intervention` applies a boundary-checked human or rule adjustment and requires an audit reason.
- `Feedback` accepts an external score as a learning signal; it is not treated as model self-evaluation.

The default type parameters keep the common spelling `Experience<State>` while typed hosts may provide their own action and outcome types.

## Three capability domains

`Memory` owns canonical experience retention and exposes only bounded storage semantics. `Bridge` owns coordination of the existing L0/L1/L2 control plane and does not duplicate those algorithms. `Training` consumes post-action experiences, episode closures, and external feedback; it is an orchestration contract, not a training algorithm implementation.

All three traits are `no_std` compatible. Implementations may live in host applications or in their respective domain crates. `SignalHandler` is the explicit extension point for composing the three domains without creating parallel shadow state.

## Compatibility rules

The contracts are additive and do not remove the existing `Kernel`, `ClosedLoopSession`, or Adaptive Kernel Protocol v1 APIs. New runtime state must be represented by `Experience` and routed through `Signal`; concrete training algorithms must remain outside the kernel crate. Persistence and audit adapters should consume the same experience instance so replay and audit cannot diverge.
