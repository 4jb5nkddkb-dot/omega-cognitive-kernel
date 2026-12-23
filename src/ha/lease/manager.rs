//! High-availability [`LeaseManager`] and low-cardinality operational metrics.

#[cfg(feature = "ureq")]
use super::remote::{ConsulLeaseBackend, EtcdLeaseBackend};
#[cfg(feature = "toml")]
use super::LeaseTtlFileConfig;
use super::{
    duration_to_ms, InMemoryLeaseBackend, LeaseBackend, LeaseConfig, LeaseError, LeaseState,
};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fmt;
use std::fmt::Write as _;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant};

/// Operational counters for lease release/revoke/session-destroy cleanup.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct LeaseCleanupMetrics {
    /// Total remote cleanups completed successfully.
    pub succeeded: u64,
    /// Total remote cleanup attempts that failed.
    pub failed: u64,
    /// Total pending cleanup retry attempts executed via [`LeaseManager::drain_pending_cleanups`].
    pub retried: u64,
    /// Number of unique `(key, holder_id, epoch)` leases currently queued for cleanup retry.
    pub pending: usize,
}

/// Low-cardinality operational metrics snapshot for [`LeaseManager`] and HA failover.
///
/// Exported Prometheus series attach only the bounded `backend` label (`in_memory`,
/// `etcd`, `consul`, or `custom`) and never include unbounded `holder_id` or `lease_key`
/// values.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct LeaseOperationalMetrics {
    /// Bounded coordination backend kind label (`in_memory`, `etcd`, `consul`, or `custom`).
    pub backend: String,
    /// Total lease renew attempts observed.
    pub renew_count: u64,
    /// Cumulative lease renew latency in milliseconds.
    pub renew_latency_sum_ms: u64,
    /// Maximum single lease renew latency observed in milliseconds.
    pub renew_latency_max_ms: u64,
    /// Total detected lease losses (expiry or supersession).
    pub lease_loss_total: u64,
    /// Total observed leader fencing epoch transitions.
    pub epoch_changes_total: u64,
    /// Latest leader fencing epoch held by this manager (`0` if never acquired).
    pub current_epoch: u64,
    /// Total HA writes or proposals rejected due to missing leadership or stale fencing epoch.
    pub fenced_rejections_total: u64,
    /// Total completed failover reconciliations.
    pub reconcile_count: u64,
    /// Cumulative reconciliation duration in milliseconds.
    pub reconcile_duration_sum_ms: u64,
    /// Maximum single reconciliation duration observed in milliseconds.
    pub reconcile_duration_max_ms: u64,
    /// Current number of unique leases queued for remote cleanup retry.
    pub cleanup_pending: usize,
    /// Total remote cleanup attempts that failed.
    pub cleanup_failed_total: u64,
    /// Total remote cleanup attempts that succeeded.
    pub cleanup_succeeded_total: u64,
}

impl LeaseOperationalMetrics {
    /// Formats these metrics in Prometheus text exposition format using only the bounded
    /// `backend="..."` label (no high-cardinality `holder_id` or `lease_key` labels).
    pub fn to_prometheus_text(&self) -> String {
        let b = &self.backend;
        let mut out = String::new();
        let _ = writeln!(out, "# HELP omega_ha_lease_renew_duration_ms_sum Cumulative HA lease renew latency in milliseconds");
        let _ = writeln!(out, "# TYPE omega_ha_lease_renew_duration_ms_sum counter");
        let _ = writeln!(
            out,
            "omega_ha_lease_renew_duration_ms_sum{{backend=\"{b}\"}} {}",
            self.renew_latency_sum_ms
        );
        let _ = writeln!(
            out,
            "# HELP omega_ha_lease_renew_duration_ms_count Total HA lease renew observations"
        );
        let _ = writeln!(out, "# TYPE omega_ha_lease_renew_duration_ms_count counter");
        let _ = writeln!(
            out,
            "omega_ha_lease_renew_duration_ms_count{{backend=\"{b}\"}} {}",
            self.renew_count
        );
        let _ = writeln!(out, "# HELP omega_ha_lease_renew_duration_ms_max Maximum observed HA lease renew latency in milliseconds");
        let _ = writeln!(out, "# TYPE omega_ha_lease_renew_duration_ms_max gauge");
        let _ = writeln!(
            out,
            "omega_ha_lease_renew_duration_ms_max{{backend=\"{b}\"}} {}",
            self.renew_latency_max_ms
        );
        let _ = writeln!(
            out,
            "# HELP omega_ha_lease_loss_total Total detected HA leader lease losses"
        );
        let _ = writeln!(out, "# TYPE omega_ha_lease_loss_total counter");
        let _ = writeln!(
            out,
            "omega_ha_lease_loss_total{{backend=\"{b}\"}} {}",
            self.lease_loss_total
        );
        let _ = writeln!(
            out,
            "# HELP omega_ha_lease_epoch_changes_total Total HA leader fencing epoch transitions"
        );
        let _ = writeln!(out, "# TYPE omega_ha_lease_epoch_changes_total counter");
        let _ = writeln!(
            out,
            "omega_ha_lease_epoch_changes_total{{backend=\"{b}\"}} {}",
            self.epoch_changes_total
        );
        let _ = writeln!(out, "# HELP omega_ha_lease_current_epoch Latest HA leader fencing epoch held by this instance");
        let _ = writeln!(out, "# TYPE omega_ha_lease_current_epoch gauge");
        let _ = writeln!(
            out,
            "omega_ha_lease_current_epoch{{backend=\"{b}\"}} {}",
            self.current_epoch
        );
        let _ = writeln!(out, "# HELP omega_ha_lease_fenced_rejections_total Total HA operations rejected due to non-leader or stale fencing epoch");
        let _ = writeln!(out, "# TYPE omega_ha_lease_fenced_rejections_total counter");
        let _ = writeln!(
            out,
            "omega_ha_lease_fenced_rejections_total{{backend=\"{b}\"}} {}",
            self.fenced_rejections_total
        );
        let _ = writeln!(out, "# HELP omega_ha_lease_reconcile_duration_ms_sum Cumulative HA failover reconciliation duration in milliseconds");
        let _ = writeln!(
            out,
            "# TYPE omega_ha_lease_reconcile_duration_ms_sum counter"
        );
        let _ = writeln!(
            out,
            "omega_ha_lease_reconcile_duration_ms_sum{{backend=\"{b}\"}} {}",
            self.reconcile_duration_sum_ms
        );
        let _ = writeln!(out, "# HELP omega_ha_lease_reconcile_duration_ms_count Total HA failover reconciliations completed");
        let _ = writeln!(
            out,
            "# TYPE omega_ha_lease_reconcile_duration_ms_count counter"
        );
        let _ = writeln!(
            out,
            "omega_ha_lease_reconcile_duration_ms_count{{backend=\"{b}\"}} {}",
            self.reconcile_count
        );
        let _ = writeln!(out, "# HELP omega_ha_lease_reconcile_duration_ms_max Maximum observed HA failover reconciliation duration in milliseconds");
        let _ = writeln!(out, "# TYPE omega_ha_lease_reconcile_duration_ms_max gauge");
        let _ = writeln!(
            out,
            "omega_ha_lease_reconcile_duration_ms_max{{backend=\"{b}\"}} {}",
            self.reconcile_duration_max_ms
        );
        let _ = writeln!(out, "# HELP omega_ha_lease_cleanup_pending Current number of pending remote lease cleanups queued for retry");
        let _ = writeln!(out, "# TYPE omega_ha_lease_cleanup_pending gauge");
        let _ = writeln!(
            out,
            "omega_ha_lease_cleanup_pending{{backend=\"{b}\"}} {}",
            self.cleanup_pending
        );
        let _ = writeln!(
            out,
            "# HELP omega_ha_lease_cleanup_failed_total Total failed remote lease cleanup attempts"
        );
        let _ = writeln!(out, "# TYPE omega_ha_lease_cleanup_failed_total counter");
        let _ = writeln!(
            out,
            "omega_ha_lease_cleanup_failed_total{{backend=\"{b}\"}} {}",
            self.cleanup_failed_total
        );
        let _ = writeln!(out, "# HELP omega_ha_lease_cleanup_succeeded_total Total succeeded remote lease cleanup attempts");
        let _ = writeln!(out, "# TYPE omega_ha_lease_cleanup_succeeded_total counter");
        let _ = writeln!(
            out,
            "omega_ha_lease_cleanup_succeeded_total{{backend=\"{b}\"}} {}",
            self.cleanup_succeeded_total
        );
        out
    }
}

type PendingCleanupKey = (String, String, u64);

struct LeaseManagerInner {
    backend: Arc<dyn LeaseBackend>,
    config: RwLock<LeaseConfig>,
    local_lease: RwLock<Option<LeaseState>>,
    operation_generation: AtomicU64,
    ttl_generation: AtomicU64,
    pending_cleanups: Mutex<BTreeMap<PendingCleanupKey, ()>>,
    cleanup_succeeded: AtomicU64,
    cleanup_failed: AtomicU64,
    cleanup_retried: AtomicU64,
    renew_count: AtomicU64,
    renew_latency_sum_ms: AtomicU64,
    renew_latency_max_ms: AtomicU64,
    lease_loss_total: AtomicU64,
    epoch_changes_total: AtomicU64,
    current_epoch: AtomicU64,
    fenced_rejections_total: AtomicU64,
    reconcile_count: AtomicU64,
    reconcile_duration_sum_ms: AtomicU64,
    reconcile_duration_max_ms: AtomicU64,
}

/// Coordinates single-active leader election, lease renewal, and fencing epochs.
#[derive(Clone)]
pub struct LeaseManager {
    inner: Arc<LeaseManagerInner>,
}

impl fmt::Debug for LeaseManager {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let cfg = self.inner.config.read().ok().map(|c| c.clone());
        let local = self.inner.local_lease.read().ok().and_then(|l| l.clone());
        f.debug_struct("LeaseManager")
            .field("config", &cfg)
            .field("local_lease", &local)
            .finish()
    }
}

impl LeaseManager {
    /// Creates a [`LeaseManager`] backed by any [`LeaseBackend`].
    pub fn new(backend: Arc<dyn LeaseBackend>, config: LeaseConfig) -> Self {
        backend.set_ttl(config.ttl);
        Self {
            inner: Arc::new(LeaseManagerInner {
                backend,
                config: RwLock::new(config),
                local_lease: RwLock::new(None),
                operation_generation: AtomicU64::new(0),
                ttl_generation: AtomicU64::new(0),
                pending_cleanups: Mutex::new(BTreeMap::new()),
                cleanup_succeeded: AtomicU64::new(0),
                cleanup_failed: AtomicU64::new(0),
                cleanup_retried: AtomicU64::new(0),
                renew_count: AtomicU64::new(0),
                renew_latency_sum_ms: AtomicU64::new(0),
                renew_latency_max_ms: AtomicU64::new(0),
                lease_loss_total: AtomicU64::new(0),
                epoch_changes_total: AtomicU64::new(0),
                current_epoch: AtomicU64::new(0),
                fenced_rejections_total: AtomicU64::new(0),
                reconcile_count: AtomicU64::new(0),
                reconcile_duration_sum_ms: AtomicU64::new(0),
                reconcile_duration_max_ms: AtomicU64::new(0),
            }),
        }
    }

    /// Creates a [`LeaseManager`] backed by a fresh [`InMemoryLeaseBackend`].
    pub fn in_memory(
        lease_key: impl Into<String>,
        holder_id: impl Into<String>,
        ttl: Duration,
    ) -> Result<Self, LeaseError> {
        let config = LeaseConfig::new(lease_key, holder_id, ttl)?;
        Ok(Self::new(Arc::new(InMemoryLeaseBackend::new()), config))
    }

    /// Creates a [`LeaseManager`] backed by an [`EtcdLeaseBackend`].
    #[cfg(feature = "ureq")]
    #[cfg_attr(docsrs, doc(cfg(feature = "ureq")))]
    pub fn with_etcd(endpoint: impl Into<String>, config: LeaseConfig) -> Result<Self, LeaseError> {
        let backend = EtcdLeaseBackend::new_with_ttl(endpoint, config.ttl)?;
        Ok(Self::new(Arc::new(backend), config))
    }

    /// Creates a [`LeaseManager`] backed by a [`ConsulLeaseBackend`].
    #[cfg(feature = "ureq")]
    #[cfg_attr(docsrs, doc(cfg(feature = "ureq")))]
    pub fn with_consul(
        endpoint: impl Into<String>,
        config: LeaseConfig,
    ) -> Result<Self, LeaseError> {
        let backend = ConsulLeaseBackend::new_with_ttl(endpoint, config.ttl)?;
        Ok(Self::new(Arc::new(backend), config))
    }

    /// Returns a snapshot of the current [`LeaseConfig`].
    pub fn config(&self) -> Result<LeaseConfig, LeaseError> {
        self.inner
            .config
            .read()
            .map(|c| c.clone())
            .map_err(|_| LeaseError::Backend("lease config lock poisoned".to_string()))
    }

    /// Updates the lease TTL and renewal interval dynamically across both manager config
    /// and the coordination backend.
    ///
    /// - If the local lease is already expired (`expires_at_ms <= now`), it is cleared and
    ///   never extended.
    /// - If the local lease is active and the new TTL tightens its remaining lifetime, both
    ///   the local deadline and the backend lease are tightened immediately.
    pub fn update_ttl(
        &self,
        ttl: Duration,
        renew_interval: Option<Duration>,
    ) -> Result<LeaseConfig, LeaseError> {
        if ttl.is_zero() {
            return Err(LeaseError::InvalidConfig(
                "ttl must be greater than zero".to_string(),
            ));
        }
        let ttl_ms = duration_to_ms(ttl);
        let renew = renew_interval.unwrap_or_else(|| Duration::from_millis((ttl_ms / 3).max(1)));
        if renew.is_zero() || renew >= ttl {
            return Err(LeaseError::InvalidConfig(
                "renew_interval must be > 0 and < ttl".to_string(),
            ));
        }

        let updated_cfg = {
            let mut cfg = self
                .inner
                .config
                .write()
                .map_err(|_| LeaseError::Backend("lease config lock poisoned".to_string()))?;
            cfg.ttl = ttl;
            cfg.renew_interval = renew;
            self.inner.ttl_generation.fetch_add(1, Ordering::AcqRel);
            self.inner.backend.set_ttl(ttl);
            cfg.clone()
        };

        let now = self.inner.backend.now_ms();
        let tightened_deadline = now.saturating_add(ttl_ms);
        let tighten_target = {
            let mut local = self
                .inner
                .local_lease
                .write()
                .map_err(|_| LeaseError::Backend("local lease lock poisoned".to_string()))?;
            match local.as_mut() {
                Some(cur) if cur.expires_at_ms <= now => {
                    *local = None;
                    None
                }
                Some(cur) if cur.expires_at_ms > tightened_deadline => {
                    cur.expires_at_ms = tightened_deadline;
                    Some(cur.epoch)
                }
                _ => None,
            }
        };

        if let Some(epoch) = tighten_target {
            if let Ok(Some(backend_state)) = self.inner.backend.renew(
                &updated_cfg.lease_key,
                &updated_cfg.holder_id,
                epoch,
                updated_cfg.ttl,
            ) {
                let mut local =
                    self.inner.local_lease.write().map_err(|_| {
                        LeaseError::Backend("local lease lock poisoned".to_string())
                    })?;
                if let Some(cur) = local.as_mut() {
                    if cur.epoch == epoch {
                        cur.expires_at_ms = cur.expires_at_ms.min(backend_state.expires_at_ms);
                    }
                }
            }
        }

        Ok(updated_cfg)
    }

    /// Hot-reloads the lease TTL and renewal interval from a TOML file.
    #[cfg(feature = "toml")]
    #[cfg_attr(docsrs, doc(cfg(feature = "toml")))]
    pub fn reload_ttl_from_toml<P: AsRef<std::path::Path>>(
        &self,
        path: P,
    ) -> Result<LeaseConfig, LeaseError> {
        let content = std::fs::read_to_string(path.as_ref())
            .map_err(|e| LeaseError::InvalidConfig(format!("failed to read lease config: {e}")))?;
        let parsed: LeaseTtlFileConfig = toml::from_str(&content)
            .map_err(|e| LeaseError::InvalidConfig(format!("failed to parse lease config: {e}")))?;
        if parsed.ttl_ms == 0 {
            return Err(LeaseError::InvalidConfig(
                "ttl_ms must be greater than zero".to_string(),
            ));
        }
        let ttl = Duration::from_millis(parsed.ttl_ms);
        let renew = parsed.renew_interval_ms.map(Duration::from_millis);
        self.update_ttl(ttl, renew)
    }

    /// Attempts to acquire leadership for this node.
    pub fn try_acquire(&self) -> Result<Option<LeaseState>, LeaseError> {
        let generation = self
            .inner
            .operation_generation
            .fetch_add(1, Ordering::AcqRel)
            + 1;
        let ttl_gen = self.inner.ttl_generation.load(Ordering::Acquire);
        let cfg = self.config()?;
        let mut acquired =
            self.inner
                .backend
                .try_acquire(&cfg.lease_key, &cfg.holder_id, cfg.ttl)?;
        if self.inner.operation_generation.load(Ordering::Acquire) != generation {
            if let Some(state) = acquired.as_ref() {
                self.release_remote_tracked(&cfg.lease_key, &cfg.holder_id, state.epoch)?;
            }
            return Ok(None);
        }
        if let Some(ref mut state) = acquired {
            if self.inner.ttl_generation.load(Ordering::Acquire) != ttl_gen {
                let latest = self.config()?;
                let now = self.inner.backend.now_ms();
                let max_deadline = now.saturating_add(duration_to_ms(latest.ttl));
                if state.expires_at_ms > max_deadline {
                    if let Ok(Some(updated)) = self.inner.backend.renew(
                        &latest.lease_key,
                        &latest.holder_id,
                        state.epoch,
                        latest.ttl,
                    ) {
                        *state = updated;
                    }
                    state.expires_at_ms = state.expires_at_ms.min(max_deadline);
                }
            }
        }
        if let Some(ref state) = acquired {
            self.record_observed_epoch(state.epoch);
        }
        let mut local = self
            .inner
            .local_lease
            .write()
            .map_err(|_| LeaseError::Backend("local lease lock poisoned".to_string()))?;
        *local = acquired.clone();
        Ok(acquired)
    }

    /// Renews the currently held leader lease. Returns `Err(LeaseError::Expired)` if lost.
    pub fn renew(&self) -> Result<LeaseState, LeaseError> {
        let started = Instant::now();
        let generation = self.inner.operation_generation.load(Ordering::Acquire);
        let ttl_gen = self.inner.ttl_generation.load(Ordering::Acquire);
        let cfg = self.config()?;
        let now = self.inner.backend.now_ms();
        let cur = self.local_lease()?;
        let Some(cur) = cur else {
            self.record_renew_latency(started.elapsed());
            self.inner.lease_loss_total.fetch_add(1, Ordering::Relaxed);
            return Err(LeaseError::Expired);
        };
        if cur.expires_at_ms <= now {
            if let Ok(mut local) = self.inner.local_lease.write() {
                if local.as_ref().map(|s| s.epoch) == Some(cur.epoch) {
                    *local = None;
                }
            }
            self.record_renew_latency(started.elapsed());
            self.inner.lease_loss_total.fetch_add(1, Ordering::Relaxed);
            return Err(LeaseError::Expired);
        }

        let mut renewed =
            self.inner
                .backend
                .renew(&cfg.lease_key, &cfg.holder_id, cur.epoch, cfg.ttl)?;

        if self.inner.ttl_generation.load(Ordering::Acquire) != ttl_gen {
            let latest = self.config()?;
            let post_now = self.inner.backend.now_ms();
            let current_local = self.local_lease()?;
            if current_local
                .as_ref()
                .is_none_or(|s| s.epoch != cur.epoch || s.expires_at_ms <= post_now)
            {
                return Err(LeaseError::Expired);
            }
            renewed = self.inner.backend.renew(
                &latest.lease_key,
                &latest.holder_id,
                cur.epoch,
                latest.ttl,
            )?;
            if let Some(ref mut state) = renewed {
                let cap = post_now.saturating_add(duration_to_ms(latest.ttl));
                state.expires_at_ms = state.expires_at_ms.min(cap);
            }
        }

        let mut local = self
            .inner
            .local_lease
            .write()
            .map_err(|_| LeaseError::Backend("local lease lock poisoned".to_string()))?;
        if self.inner.operation_generation.load(Ordering::Acquire) != generation
            || local.as_ref().map(|state| state.epoch) != Some(cur.epoch)
        {
            return Err(LeaseError::Expired);
        }
        self.record_renew_latency(started.elapsed());
        match renewed {
            Some(mut state) => {
                let latest = self.config()?;
                let cap = self
                    .inner
                    .backend
                    .now_ms()
                    .saturating_add(duration_to_ms(latest.ttl));
                state.expires_at_ms = state.expires_at_ms.min(cap);
                *local = Some(state.clone());
                Ok(state)
            }
            None => {
                *local = None;
                self.inner.lease_loss_total.fetch_add(1, Ordering::Relaxed);
                Err(LeaseError::Expired)
            }
        }
    }

    fn release_remote_tracked(
        &self,
        key: &str,
        holder_id: &str,
        epoch: u64,
    ) -> Result<(), LeaseError> {
        let entry = (key.to_string(), holder_id.to_string(), epoch);
        match self.inner.backend.release(key, holder_id, epoch) {
            Ok(()) => {
                self.inner.cleanup_succeeded.fetch_add(1, Ordering::Relaxed);
                if let Ok(mut pending) = self.inner.pending_cleanups.lock() {
                    pending.remove(&entry);
                }
                Ok(())
            }
            Err(err) => {
                self.inner.cleanup_failed.fetch_add(1, Ordering::Relaxed);
                if let Ok(mut pending) = self.inner.pending_cleanups.lock() {
                    pending.insert(entry, ());
                }
                tracing::warn!(
                    epoch,
                    error = %err,
                    "remote lease cleanup failed; queued for idempotent retry"
                );
                Err(match err {
                    cleanup @ LeaseError::CleanupFailed { .. } => cleanup,
                    other => LeaseError::CleanupFailed {
                        resource: format!("lease epoch {epoch}"),
                        detail: other.to_string(),
                    },
                })
            }
        }
    }

    /// Voluntarily releases this node's leader lease if currently held.
    ///
    /// Local leadership is always cleared before attempting remote cleanup. Repeated calls
    /// are idempotent (`Ok(())` when no lease is held). If remote revoke/destroy fails, the
    /// lease is queued for retry via [`Self::drain_pending_cleanups`] and
    /// [`LeaseError::CleanupFailed`] is returned.
    pub fn release(&self) -> Result<(), LeaseError> {
        self.inner
            .operation_generation
            .fetch_add(1, Ordering::AcqRel);
        let cfg = self.config()?;
        let cur = self
            .inner
            .local_lease
            .write()
            .map_err(|_| LeaseError::Backend("local lease lock poisoned".to_string()))?
            .take();
        if let Some(cur) = cur {
            self.release_remote_tracked(&cfg.lease_key, &cfg.holder_id, cur.epoch)?;
        }
        Ok(())
    }

    /// Retries all queued failed remote lease cleanups idempotently.
    ///
    /// Returns the number of queued entries successfully cleaned up, or returns
    /// [`LeaseError::CleanupFailed`] if one or more entries still fail (keeping them queued).
    pub fn drain_pending_cleanups(&self) -> Result<usize, LeaseError> {
        let entries: Vec<PendingCleanupKey> = self
            .inner
            .pending_cleanups
            .lock()
            .map_err(|_| LeaseError::Backend("pending cleanups mutex poisoned".to_string()))?
            .keys()
            .cloned()
            .collect();
        let mut cleaned = 0usize;
        let mut last_err: Option<LeaseError> = None;
        for (key, holder_id, epoch) in entries {
            self.inner.cleanup_retried.fetch_add(1, Ordering::Relaxed);
            match self.release_remote_tracked(&key, &holder_id, epoch) {
                Ok(()) => cleaned += 1,
                Err(err) => last_err = Some(err),
            }
        }
        if let Some(err) = last_err {
            return Err(err);
        }
        Ok(cleaned)
    }

    /// Returns operational counters for remote lease cleanup and pending retries.
    pub fn cleanup_metrics(&self) -> LeaseCleanupMetrics {
        let pending = self
            .inner
            .pending_cleanups
            .lock()
            .map(|m| m.len())
            .unwrap_or(0);
        LeaseCleanupMetrics {
            succeeded: self.inner.cleanup_succeeded.load(Ordering::Relaxed),
            failed: self.inner.cleanup_failed.load(Ordering::Relaxed),
            retried: self.inner.cleanup_retried.load(Ordering::Relaxed),
            pending,
        }
    }

    fn record_observed_epoch(&self, epoch: u64) {
        let prev = self.inner.current_epoch.swap(epoch, Ordering::AcqRel);
        if prev != epoch {
            self.inner
                .epoch_changes_total
                .fetch_add(1, Ordering::Relaxed);
        }
    }

    fn record_renew_latency(&self, elapsed: Duration) {
        let ms = u64::try_from(elapsed.as_millis()).unwrap_or(u64::MAX);
        self.inner.renew_count.fetch_add(1, Ordering::Relaxed);
        self.inner
            .renew_latency_sum_ms
            .fetch_add(ms, Ordering::Relaxed);
        self.inner
            .renew_latency_max_ms
            .fetch_max(ms, Ordering::Relaxed);
    }

    /// Records a fenced write or non-leader rejection observed by a caller (for example
    /// [`crate::ScopedAdaptiveGuard`]).
    pub fn record_fenced_rejection(&self) {
        self.inner
            .fenced_rejections_total
            .fetch_add(1, Ordering::Relaxed);
    }

    /// Records the duration of a completed HA failover reconciliation pass.
    pub fn record_reconcile_duration(&self, elapsed: Duration) {
        let ms = u64::try_from(elapsed.as_millis()).unwrap_or(u64::MAX);
        self.inner.reconcile_count.fetch_add(1, Ordering::Relaxed);
        self.inner
            .reconcile_duration_sum_ms
            .fetch_add(ms, Ordering::Relaxed);
        self.inner
            .reconcile_duration_max_ms
            .fetch_max(ms, Ordering::Relaxed);
    }

    /// Returns a low-cardinality operational metrics snapshot for this [`LeaseManager`].
    pub fn operational_metrics(&self) -> LeaseOperationalMetrics {
        let cleanup = self.cleanup_metrics();
        LeaseOperationalMetrics {
            backend: self.inner.backend.backend_kind().to_string(),
            renew_count: self.inner.renew_count.load(Ordering::Relaxed),
            renew_latency_sum_ms: self.inner.renew_latency_sum_ms.load(Ordering::Relaxed),
            renew_latency_max_ms: self.inner.renew_latency_max_ms.load(Ordering::Relaxed),
            lease_loss_total: self.inner.lease_loss_total.load(Ordering::Relaxed),
            epoch_changes_total: self.inner.epoch_changes_total.load(Ordering::Relaxed),
            current_epoch: self.inner.current_epoch.load(Ordering::Relaxed),
            fenced_rejections_total: self.inner.fenced_rejections_total.load(Ordering::Relaxed),
            reconcile_count: self.inner.reconcile_count.load(Ordering::Relaxed),
            reconcile_duration_sum_ms: self.inner.reconcile_duration_sum_ms.load(Ordering::Relaxed),
            reconcile_duration_max_ms: self.inner.reconcile_duration_max_ms.load(Ordering::Relaxed),
            cleanup_pending: cleanup.pending,
            cleanup_failed_total: cleanup.failed,
            cleanup_succeeded_total: cleanup.succeeded,
        }
    }

    /// Renders HA lease operational metrics in Prometheus text exposition format.
    pub fn to_prometheus_text(&self) -> String {
        self.operational_metrics().to_prometheus_text()
    }

    /// Returns the locally cached lease snapshot (may be expired if not yet checked).
    pub fn local_lease(&self) -> Result<Option<LeaseState>, LeaseError> {
        self.inner
            .local_lease
            .read()
            .map(|l| l.clone())
            .map_err(|_| LeaseError::Backend("local lease lock poisoned".to_string()))
    }

    /// Queries the backend for the currently active leader lease.
    pub fn current_leader(&self) -> Result<Option<LeaseState>, LeaseError> {
        let cfg = self.config()?;
        let now = self.inner.backend.now_ms();
        let cap = now.saturating_add(duration_to_ms(cfg.ttl));
        Ok(self
            .inner
            .backend
            .current(&cfg.lease_key)?
            .and_then(|mut state| {
                state.expires_at_ms = state.expires_at_ms.min(cap);
                (state.expires_at_ms > now).then_some(state)
            }))
    }

    /// Returns `true` if this node currently holds an unexpired leader lease verified
    /// against the coordination backend.
    pub fn is_leader(&self) -> bool {
        let Ok(Some(local)) = self.local_lease() else {
            return false;
        };
        self.is_active_lease(&local, local.epoch)
    }

    /// Returns whether `expected_epoch` is the locally cached, backend-verified active lease.
    pub(crate) fn is_leader_at_epoch(&self, expected_epoch: u64) -> bool {
        let Ok(Some(local)) = self.local_lease() else {
            return false;
        };
        self.is_active_lease(&local, expected_epoch)
    }

    fn is_active_lease(&self, local: &LeaseState, expected_epoch: u64) -> bool {
        let Ok(cfg) = self.config() else {
            return false;
        };
        let now = self.inner.backend.now_ms();
        if local.epoch != expected_epoch || local.expires_at_ms <= now {
            return false;
        }
        matches!(
            self.inner.backend.current(&cfg.lease_key),
            Ok(Some(active))
                if active.holder_id == cfg.holder_id
                    && active.epoch == expected_epoch
                    && active.expires_at_ms > now
        )
    }

    /// Verifies that this node is the active leader, returning the verified [`LeaseState`].
    ///
    /// If the local lease expired, clears it and attempts re-acquisition so a surviving
    /// node can cleanly reclaim leadership with a new fencing epoch (triggering
    /// reconciliation in [`crate::ScopedAdaptiveGuard`]).
    pub fn ensure_leader(&self) -> Result<LeaseState, LeaseError> {
        let cfg = self.config()?;
        let now = self.inner.backend.now_ms();
        let cap = now.saturating_add(duration_to_ms(cfg.ttl));
        let local = self.local_lease()?;

        if let Some(cur) = local {
            if cur.expires_at_ms > now {
                if let Some(mut active) = self.inner.backend.current(&cfg.lease_key)? {
                    active.expires_at_ms = active.expires_at_ms.min(cur.expires_at_ms).min(cap);
                    if active.holder_id == cfg.holder_id
                        && active.epoch == cur.epoch
                        && active.expires_at_ms > now
                    {
                        return Ok(active);
                    }
                }
            }
            // Local lease expired or superseded; clear cache before failing closed or re-acquiring.
            if let Ok(mut guard) = self.inner.local_lease.write() {
                *guard = None;
            }
            self.inner.lease_loss_total.fetch_add(1, Ordering::Relaxed);
        }

        if let Some(acquired) = self.try_acquire()? {
            return Ok(acquired);
        }

        let current_holder = self
            .inner
            .backend
            .current(&cfg.lease_key)?
            .map(|s| s.holder_id);
        Err(LeaseError::NotLeader { current_holder })
    }
}
