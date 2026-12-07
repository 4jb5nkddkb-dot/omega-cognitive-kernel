//! High-availability (HA) single-active leader election and lease coordination.
//!
//! Ensures at most one active [`crate::ScopedAdaptiveGuard`] instance processes
//! adaptive proposals at a time and automatically reconciles persisted state
//! across leader failover so in-flight proposals are never lost.

/// Leader lease manager and etcd/Consul/in-memory lease backends.
pub mod lease;

#[cfg(feature = "ureq")]
#[cfg_attr(docsrs, doc(cfg(feature = "ureq")))]
pub use lease::{ConsulLeaseBackend, EtcdLeaseBackend, LeaseTransportConfig};
pub use lease::{
    InMemoryLeaseBackend, LeaseBackend, LeaseCleanupMetrics, LeaseConfig, LeaseError, LeaseManager,
    LeaseOperationalMetrics, LeaseState, LeaseTtlFileConfig, DEFAULT_LEASE_KEY, DEFAULT_LEASE_TTL,
};
