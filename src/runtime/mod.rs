//! Autonomous Agent Runtime contracts, event bus, durable task queue, and step-budget guardrails.
//!
//! This module provides the foundational `v2.2.0` Phase 1 building blocks for running
//! `omega-cognitive-kernel` as an event-driven, crash-recoverable background runtime while
//! keeping `no_std`, `wasm32`, and Rust 1.89 MSRV core boundaries untouched.

#[cfg(any(feature = "runtime", feature = "async"))]
#[cfg_attr(docsrs, doc(cfg(any(feature = "runtime", feature = "async"))))]
pub mod bus;
pub mod queue;
#[cfg(feature = "sqlite")]
#[cfg_attr(docsrs, doc(cfg(feature = "sqlite")))]
pub mod sqlite_queue;
pub mod types;

#[cfg(any(feature = "runtime", feature = "async"))]
#[cfg_attr(docsrs, doc(cfg(any(feature = "runtime", feature = "async"))))]
pub use bus::{EventBus, EventSubscription};
pub use queue::{InMemoryTaskQueue, TaskQueue};
#[cfg(feature = "sqlite")]
#[cfg_attr(docsrs, doc(cfg(feature = "sqlite")))]
pub use sqlite_queue::SqliteTaskQueue;
pub use types::{
    BudgetUsage, BudgetVerdict, BudgetViolation, RuntimeConfig, StepBudget, TaskRecord, TaskStatus,
    TriggerEvent, TriggerSource, DEFAULT_EVENT_BUS_CAPACITY, DEFAULT_MAX_CONCURRENT_TASKS,
    DEFAULT_MAX_STEPS, DEFAULT_MAX_TOKENS, DEFAULT_WALL_CLOCK_TIMEOUT_MS,
};
