use std::boxed::Box;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use crate::adaptive::guard::{AdaptiveGuard, GuardProposalResult, GuardStats};
use crate::adaptive::session::AdaptiveSessionError;
use crate::adaptive::types::{
    AdaptiveMode, FeedbackReceipt, ParameterBound, RecoveryRecommendation,
};
use crate::ha::LeaseManager;
use crate::l0::WitnessReceipt;
#[cfg(feature = "sqlite")]
use crate::persist::SqliteStateStore;
use crate::persist::{FileStateStore, MemoryStateStore, StateStore};

/// Sanitizes a logical scope name into a safe `<scope>.json` filename.
///
/// Replaces any contiguous run of characters outside `[A-Za-z0-9_.-]` with `_`,
/// and rejects empty or path-traversal names (`.`, `..`).
/// Sanitizes a logical scope name into a safe `<scope>.<ext>` filename.
pub fn safe_scope_filename_with_ext(
    scope: &str,
    ext: &str,
) -> Result<String, AdaptiveSessionError> {
    let trimmed = scope.trim();
    if trimmed.is_empty() {
        return Err(AdaptiveSessionError::Storage(
            "scope name must not be empty".to_string(),
        ));
    }

    let mut cleaned = String::with_capacity(trimmed.len());
    let mut prev_underscore = false;
    for ch in trimmed.chars() {
        if ch.is_ascii_alphanumeric() || matches!(ch, '_' | '.' | '-') {
            cleaned.push(ch);
            prev_underscore = false;
        } else if !prev_underscore {
            cleaned.push('_');
            prev_underscore = true;
        }
    }

    if cleaned.is_empty() || cleaned == "." || cleaned == ".." {
        return Err(AdaptiveSessionError::Storage(
            "scope name must not be empty".to_string(),
        ));
    }
    Ok(format!("{cleaned}.{ext}"))
}

/// Sanitizes a logical scope name into a safe `<scope>.json` filename.
pub fn safe_scope_filename(scope: &str) -> Result<String, AdaptiveSessionError> {
    safe_scope_filename_with_ext(scope, "json")
}

fn escape_prom_label(value: &str) -> String {
    value
        .replace('\\', "\\\\")
        .replace('"', "\\\"")
        .replace('\n', "\\n")
        .replace('\r', "\\r")
}

/// Aggregates Prometheus text exposition across multiple scopes, deduplicating
/// `# HELP` / `# TYPE` header lines and injecting `scope="<escaped>"` on each sample.
pub fn aggregate_prometheus_text<'a, S: AsRef<str>>(
    entries: impl IntoIterator<Item = (&'a str, S)>,
) -> String {
    let mut emitted_headers = BTreeSet::new();
    let mut lines = Vec::new();

    for (scope, prom_text) in entries {
        let escaped_scope = escape_prom_label(scope);
        for raw_line in prom_text.as_ref().lines() {
            if raw_line.is_empty() {
                continue;
            }
            if raw_line.starts_with("# ") {
                if emitted_headers.insert(raw_line.to_string()) {
                    lines.push(raw_line.to_string());
                }
                continue;
            }
            if let Some((metric, rest)) = raw_line.split_once('{') {
                lines.push(format!("{metric}{{scope=\"{escaped_scope}\",{rest}"));
            } else if let Some((metric, value)) = raw_line.split_once(' ') {
                lines.push(format!("{metric}{{scope=\"{escaped_scope}\"}} {value}"));
            }
        }
    }

    if lines.is_empty() {
        String::new()
    } else {
        let mut out = lines.join("\n");
        out.push('\n');
        out
    }
}

/// Multi-upstream / multi-route namespace manager isolating one [`AdaptiveGuard`] per scope.
///
/// Each registered scope owns an independent [`AdaptiveGuard`] backed either by an
/// in-memory store or by `<state_dir>/<sanitized_scope>.json`, supporting per-scope
/// [`ParameterBound`] enforcement, unified status inspection, and aggregated
/// Prometheus exposition with `scope="..."` labels.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ScopedStoreBackend {
    Json,
    #[cfg(feature = "sqlite")]
    Sqlite,
}

impl ScopedStoreBackend {
    fn extension(self) -> &'static str {
        match self {
            Self::Json => "json",
            #[cfg(feature = "sqlite")]
            Self::Sqlite => "db",
        }
    }

    fn supports_fenced_persistence(self) -> bool {
        match self {
            Self::Json => true,
            #[cfg(feature = "sqlite")]
            Self::Sqlite => true,
        }
    }
}

/// Multi-upstream / multi-route namespace manager isolating one [`AdaptiveGuard`] per scope.
pub struct ScopedAdaptiveGuard {
    state_dir: Option<PathBuf>,
    backend: ScopedStoreBackend,
    guards: BTreeMap<String, AdaptiveGuard>,
    lease_manager: Option<LeaseManager>,
    last_lease_epoch: Option<u64>,
    ha_configuration_error: Option<String>,
    reconcile_count: u64,
}

impl ScopedAdaptiveGuard {
    /// Creates a [`ScopedAdaptiveGuard`] manager.
    ///
    /// When `state_dir` is `Some`, creates the directory if needed and persists each
    /// registered scope into `<state_dir>/<sanitized_scope>.json`.
    pub fn new(state_dir: Option<PathBuf>) -> Result<Self, AdaptiveSessionError> {
        if let Some(ref dir) = state_dir {
            crate::private_fs::create_dir_all(dir)
                .map_err(|e| AdaptiveSessionError::Storage(e.to_string()))?;
        }
        Ok(Self {
            state_dir,
            backend: ScopedStoreBackend::Json,
            guards: BTreeMap::new(),
            lease_manager: None,
            last_lease_epoch: None,
            ha_configuration_error: None,
            reconcile_count: 0,
        })
    }

    /// Creates a [`ScopedAdaptiveGuard`] backed by per-scope SQLite WAL databases
    /// (`<state_dir>/<sanitized_scope>.db`) for concurrent multi-process safety.
    #[cfg(feature = "sqlite")]
    #[cfg_attr(docsrs, doc(cfg(feature = "sqlite")))]
    pub fn with_sqlite_dir(state_dir: PathBuf) -> Result<Self, AdaptiveSessionError> {
        std::fs::create_dir_all(&state_dir)
            .map_err(|e| AdaptiveSessionError::Storage(e.to_string()))?;
        Ok(Self {
            state_dir: Some(state_dir),
            backend: ScopedStoreBackend::Sqlite,
            guards: BTreeMap::new(),
            lease_manager: None,
            last_lease_epoch: None,
            ha_configuration_error: None,
            reconcile_count: 0,
        })
    }

    /// Creates an in-memory [`ScopedAdaptiveGuard`] manager with no disk persistence.
    pub fn in_memory() -> Self {
        Self {
            state_dir: None,
            backend: ScopedStoreBackend::Json,
            guards: BTreeMap::new(),
            lease_manager: None,
            last_lease_epoch: None,
            ha_configuration_error: None,
            reconcile_count: 0,
        }
    }

    /// Returns the configured persistence directory, if any.
    pub fn state_dir(&self) -> Option<&Path> {
        self.state_dir.as_deref()
    }

    /// Creates or reloads an isolated [`AdaptiveGuard`] for `scope` and returns a mutable reference.
    ///
    /// With HA enabled, configuring initial bounds requires a verified leader lease and the
    /// bounds are persisted with its fencing epoch. A standby cannot initialize bounds.
    pub fn register(
        &mut self,
        scope: impl Into<String>,
        baseline_params: BTreeMap<String, f64>,
        mode: AdaptiveMode,
        bounds: Option<BTreeMap<String, ParameterBound>>,
    ) -> Result<&mut AdaptiveGuard, AdaptiveSessionError> {
        if let Some(error) = &self.ha_configuration_error {
            return Err(AdaptiveSessionError::Storage(error.clone()));
        }
        let scope = scope.into();
        let ext = self.backend.extension();
        let filename = safe_scope_filename_with_ext(&scope, ext)?;
        if self.state_dir.is_some() {
            for existing_scope in self.guards.keys() {
                if existing_scope != &scope
                    && safe_scope_filename_with_ext(existing_scope, ext)
                        .ok()
                        .as_deref()
                        == Some(filename.as_str())
                {
                    return Err(AdaptiveSessionError::Storage(format!(
                        "scope '{scope}' collides with existing scope '{existing_scope}' on state file '{filename}'"
                    )));
                }
            }
        }
        let ha_enabled = self.lease_manager.is_some();
        if ha_enabled && !self.backend.supports_fenced_persistence() {
            return Err(AdaptiveSessionError::Storage(
                "HA requires state store fenced persistence capability".to_string(),
            ));
        }
        if ha_enabled && bounds.is_some() {
            self.prepare_leader_write()?;
        }
        let store: Box<dyn StateStore> = match (&self.state_dir, self.backend) {
            (Some(dir), ScopedStoreBackend::Json) => {
                Box::new(FileStateStore::new(dir.join(filename)))
            }
            #[cfg(feature = "sqlite")]
            (Some(dir), ScopedStoreBackend::Sqlite) => Box::new(
                SqliteStateStore::open(dir.join(filename))
                    .map_err(|e| AdaptiveSessionError::Storage(e.to_string()))?,
            ),
            (None, _) => Box::new(MemoryStateStore::new()),
        };
        if ha_enabled && !store.supports_fenced_persistence() {
            return Err(AdaptiveSessionError::Storage(
                "HA requires state store fenced persistence capability".to_string(),
            ));
        }
        let mut guard = AdaptiveGuard::open(
            store,
            mode,
            baseline_params,
            if ha_enabled { None } else { bounds.clone() },
        )?;
        if let Some(lease_manager) = &self.lease_manager {
            guard.set_lease_manager(lease_manager.clone());
            guard.set_fencing_epoch(self.last_lease_epoch)?;
        }
        if ha_enabled {
            if let Some(bounds) = bounds {
                guard.set_initial_bounds(bounds)?;
            }
        }
        self.guards.insert(scope.clone(), guard);
        self.guards.get_mut(&scope).ok_or_else(|| {
            AdaptiveSessionError::Storage(format!("failed to register guard scope '{scope}'"))
        })
    }

    /// Returns a read-only reference to the guard registered under `scope`.
    pub fn guard(&self, scope: &str) -> Option<&AdaptiveGuard> {
        self.guards.get(scope)
    }

    /// Removes and returns the guard registered under `scope`, if present.
    pub fn remove(&mut self, scope: &str) -> Option<AdaptiveGuard> {
        self.guards.remove(scope)
    }

    /// Returns all registered scope names in deterministic sorted order.
    pub fn scopes(&self) -> Vec<String> {
        self.guards.keys().cloned().collect()
    }

    /// Returns the current confirmed parameters for `scope`, if registered.
    pub fn params(&self, scope: &str) -> Option<&BTreeMap<String, f64>> {
        self.guards.get(scope).map(AdaptiveGuard::params)
    }

    /// Returns the summary stats snapshot for `scope`, if registered.
    pub fn stats(&self, scope: &str) -> Option<GuardStats> {
        self.guards.get(scope).map(AdaptiveGuard::stats)
    }

    /// Returns summary stats snapshots for all registered scopes in sorted order.
    pub fn all_stats(&self) -> BTreeMap<String, GuardStats> {
        self.guards
            .iter()
            .map(|(scope, guard)| (scope.clone(), guard.stats()))
            .collect()
    }

    /// Configures hard safety bounds for `scope`.
    pub fn set_bounds(
        &mut self,
        scope: &str,
        bounds: BTreeMap<String, ParameterBound>,
    ) -> Result<(), AdaptiveSessionError> {
        self.prepare_leader_write()?;
        let guard = self.require_guard_mut(scope)?;
        guard.set_bounds(bounds)
    }

    /// Legacy source-compatible HA attachment; prefer [`Self::try_with_lease`].
    ///
    /// If a registered store lacks fenced persistence, this method records a sticky
    /// configuration error and subsequent registration or mutation fails closed.
    /// Whenever leadership changes epoch, the next mutating operation reconciles
    /// durable state before proceeding.
    pub fn with_lease(mut self, lease_mgr: LeaseManager) -> Self {
        if let Err(error) = self.attach_lease(lease_mgr.clone()) {
            self.lease_manager = Some(lease_mgr.clone());
            self.last_lease_epoch = None;
            for guard in self.guards.values_mut() {
                guard.set_lease_manager(lease_mgr.clone());
            }
            self.ha_configuration_error = Some(error.to_string());
        }
        self
    }

    /// Attaches an HA [`LeaseManager`] after validating every registered store.
    ///
    /// This fallible constructor is the canonical API. Stores without fenced
    /// persistence are rejected before lease state is queried or any writes occur.
    pub fn try_with_lease(mut self, lease_mgr: LeaseManager) -> Result<Self, AdaptiveSessionError> {
        self.attach_lease(lease_mgr)?;
        Ok(self)
    }

    fn attach_lease(&mut self, lease_mgr: LeaseManager) -> Result<(), AdaptiveSessionError> {
        self.validate_fenced_stores()?;
        let initial_epoch = lease_mgr
            .local_lease()
            .ok()
            .flatten()
            .filter(|_| lease_mgr.is_leader())
            .map(|l| l.epoch);
        self.lease_manager = Some(lease_mgr.clone());
        self.last_lease_epoch = initial_epoch;
        for guard in self.guards.values_mut() {
            guard.set_lease_manager(lease_mgr.clone());
            guard.set_fencing_epoch(initial_epoch)?;
        }
        self.ha_configuration_error = None;
        Ok(())
    }

    fn validate_fenced_stores(&self) -> Result<(), AdaptiveSessionError> {
        if let Some((scope, _)) = self
            .guards
            .iter()
            .find(|(_, guard)| !guard.supports_fenced_persistence())
        {
            return Err(AdaptiveSessionError::Storage(format!(
                "HA requires fenced persistence capability; scope '{scope}' uses an unsupported state store"
            )));
        }
        Ok(())
    }

    /// Verifies leadership and installs the current epoch on every durable guard.
    /// Returns whether the epoch changed since the last verified write.
    fn prepare_leader_write(&mut self) -> Result<Option<usize>, AdaptiveSessionError> {
        if let Some(error) = &self.ha_configuration_error {
            return Err(AdaptiveSessionError::Storage(error.clone()));
        }
        let Some(lease_mgr) = self.lease_manager.clone() else {
            return Ok(None);
        };
        let lease = lease_mgr.ensure_leader().map_err(|e| {
            lease_mgr.record_fenced_rejection();
            AdaptiveSessionError::Storage(format!("HA leader check failed: {e}"))
        })?;
        let changed = self.last_lease_epoch != Some(lease.epoch);
        self.last_lease_epoch = Some(lease.epoch);
        for guard in self.guards.values_mut() {
            guard.set_fencing_epoch(Some(lease.epoch))?;
        }
        if changed {
            return self.reconcile_inner().map(Some);
        }
        Ok(None)
    }

    /// Returns the attached HA [`LeaseManager`], if configured.
    pub fn lease_manager(&self) -> Option<&LeaseManager> {
        self.lease_manager.as_ref()
    }

    /// Returns how many times [`Self::reconcile`] has completed on this manager.
    pub fn reconcile_count(&self) -> u64 {
        self.reconcile_count
    }

    /// Reconciles all registered scopes against durable storage after leader failover
    /// or lease expiration, reloading persisted in-flight proposals and bounds.
    ///
    /// When HA is configured, reconciliation itself is fenced to the active epoch.
    pub fn reconcile(&mut self) -> Result<usize, AdaptiveSessionError> {
        if let Some(count) = self.prepare_leader_write()? {
            return Ok(count);
        }
        self.reconcile_inner()
    }

    fn reconcile_inner(&mut self) -> Result<usize, AdaptiveSessionError> {
        let started = std::time::Instant::now();
        let scope_names: Vec<String> = self.guards.keys().cloned().collect();
        let ext = self.backend.extension();
        let mut reconciled = 0usize;

        for scope in scope_names {
            if let Some(ref dir) = self.state_dir {
                let (mode, baseline) = {
                    let existing = self.require_guard(&scope)?;
                    (existing.mode(), existing.baseline_params().clone())
                };
                let filename = safe_scope_filename_with_ext(&scope, ext)?;
                let store: Box<dyn StateStore> = match self.backend {
                    ScopedStoreBackend::Json => Box::new(FileStateStore::new(dir.join(filename))),
                    #[cfg(feature = "sqlite")]
                    ScopedStoreBackend::Sqlite => Box::new(
                        SqliteStateStore::open(dir.join(filename))
                            .map_err(|e| AdaptiveSessionError::Storage(e.to_string()))?,
                    ),
                };
                let mut reloaded = AdaptiveGuard::open(store, mode, baseline, None)?;
                if let Some(lease_manager) = &self.lease_manager {
                    reloaded.set_lease_manager(lease_manager.clone());
                    reloaded.set_fencing_epoch(self.last_lease_epoch)?;
                }
                self.guards.insert(scope.clone(), reloaded);
            }
            if let Some(guard) = self.guards.get(&scope) {
                let _ = guard.recommend_recovery(None);
                reconciled += 1;
            }
        }

        self.reconcile_count = self.reconcile_count.saturating_add(1);
        if let Some(ref lease_mgr) = self.lease_manager {
            lease_mgr.record_reconcile_duration(started.elapsed());
        }
        Ok(reconciled)
    }

    /// Proposes (and in `active` mode applies) a parameter update for `scope`.
    ///
    /// When a [`LeaseManager`] is attached via [`Self::try_with_lease`], only the active
    /// leader is permitted to process proposals; if the lease expired or leadership
    /// changed epoch, [`Self::reconcile`] is triggered automatically first.
    pub fn propose_and_apply(
        &mut self,
        scope: &str,
        candidate_params: Option<BTreeMap<String, f64>>,
        request_digest: Option<String>,
        clamp: bool,
    ) -> Result<GuardProposalResult, AdaptiveSessionError> {
        self.prepare_leader_write()?;
        let guard = self.require_guard_mut(scope)?;
        guard.propose_and_apply(candidate_params, request_digest, clamp)
    }

    /// Records completed outcome feedback for a previously applied proposal in `scope`.
    pub fn record_outcome(
        &mut self,
        scope: &str,
        proposal_id: &str,
        reward: f64,
        error_delta: f64,
        risk_delta: f64,
    ) -> Result<FeedbackReceipt, AdaptiveSessionError> {
        self.prepare_leader_write()?;
        let guard = self.require_guard_mut(scope)?;
        guard.record_outcome(proposal_id, reward, error_delta, risk_delta)
    }

    /// Reports an unknown execution outcome for `proposal_id` in `scope`.
    pub fn record_unknown(
        &mut self,
        scope: &str,
        proposal_id: &str,
    ) -> Result<FeedbackReceipt, AdaptiveSessionError> {
        self.prepare_leader_write()?;
        let guard = self.require_guard_mut(scope)?;
        guard.record_unknown(proposal_id)
    }

    /// Records a verified `ShanAgain` [`WitnessReceipt`] for `scope` and anchors its proven parameters.
    pub fn record_witness(
        &mut self,
        scope: &str,
        receipt: WitnessReceipt,
        anchored_params: Option<BTreeMap<String, f64>>,
    ) -> Result<(), AdaptiveSessionError> {
        self.prepare_leader_write()?;
        let guard = self.require_guard_mut(scope)?;
        guard.record_witness(receipt, anchored_params)
    }

    /// Returns the latest verified `ShanAgain` anchor parameters for `scope`, if any.
    pub fn witness_anchor_params(&self, scope: &str) -> Option<&BTreeMap<String, f64>> {
        self.guards
            .get(scope)
            .and_then(|g| g.witness_anchor_params())
    }

    /// Returns the append-only [`WitnessReceipt`] history for `scope`, if registered.
    pub fn witness_history(&self, scope: &str) -> Option<&[WitnessReceipt]> {
        self.guards.get(scope).map(|g| g.witness_history())
    }

    /// Produces a monotonic recovery recommendation for `scope`.
    pub fn recommend_recovery(
        &self,
        scope: &str,
        recovery_params: Option<BTreeMap<String, f64>>,
    ) -> Result<RecoveryRecommendation, AdaptiveSessionError> {
        let guard = self.require_guard(scope)?;
        guard.recommend_recovery(recovery_params)
    }

    /// Aggregates Prometheus exposition across all registered scopes with `scope="..."` labels.
    pub fn to_prometheus_text(&self) -> String {
        let mut out = aggregate_prometheus_text(
            self.guards
                .iter()
                .map(|(scope, guard)| (scope.as_str(), guard.to_prometheus_text())),
        );
        if let Some(ref lease_mgr) = self.lease_manager {
            if !out.is_empty() && !out.ends_with('\n') {
                out.push('\n');
            }
            out.push_str(&lease_mgr.to_prometheus_text());
        }
        out
    }

    fn require_guard(&self, scope: &str) -> Result<&AdaptiveGuard, AdaptiveSessionError> {
        self.guards.get(scope).ok_or_else(|| {
            AdaptiveSessionError::Storage(format!("unregistered guard scope: '{scope}'"))
        })
    }

    fn require_guard_mut(
        &mut self,
        scope: &str,
    ) -> Result<&mut AdaptiveGuard, AdaptiveSessionError> {
        self.guards.get_mut(scope).ok_or_else(|| {
            AdaptiveSessionError::Storage(format!("unregistered guard scope: '{scope}'"))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::adaptive::types::AdaptiveError;

    use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
    use std::sync::Arc;
    use std::time::Duration;

    struct SnapshotOnlyStore {
        inner: crate::persist::MemoryStateStore,
        writes: Arc<AtomicUsize>,
    }

    impl crate::persist::StateStore for SnapshotOnlyStore {
        fn load_snapshot(&self) -> crate::error::Result<Option<crate::persist::KernelSnapshot>> {
            self.inner.load_snapshot()
        }

        fn save_snapshot(
            &self,
            snapshot: &crate::persist::KernelSnapshot,
        ) -> crate::error::Result<()> {
            self.writes.fetch_add(1, Ordering::SeqCst);
            self.inner.save_snapshot(snapshot)
        }
    }

    struct CountingLeaseBackend(Arc<AtomicUsize>);

    impl crate::ha::LeaseBackend for CountingLeaseBackend {
        fn try_acquire(
            &self,
            _key: &str,
            _holder_id: &str,
            _ttl: Duration,
        ) -> std::result::Result<Option<crate::ha::LeaseState>, crate::ha::LeaseError> {
            self.0.fetch_add(1, Ordering::SeqCst);
            Ok(None)
        }

        fn renew(
            &self,
            _key: &str,
            _holder_id: &str,
            _epoch: u64,
            _ttl: Duration,
        ) -> std::result::Result<Option<crate::ha::LeaseState>, crate::ha::LeaseError> {
            self.0.fetch_add(1, Ordering::SeqCst);
            Ok(None)
        }

        fn release(
            &self,
            _key: &str,
            _holder_id: &str,
            _epoch: u64,
        ) -> std::result::Result<(), crate::ha::LeaseError> {
            self.0.fetch_add(1, Ordering::SeqCst);
            Ok(())
        }

        fn current(
            &self,
            _key: &str,
        ) -> std::result::Result<Option<crate::ha::LeaseState>, crate::ha::LeaseError> {
            self.0.fetch_add(1, Ordering::SeqCst);
            Ok(None)
        }
    }

    fn unfenced_manager(writes: Arc<AtomicUsize>) -> ScopedAdaptiveGuard {
        let guard = AdaptiveGuard::open(
            Box::new(SnapshotOnlyStore {
                inner: crate::persist::MemoryStateStore::new(),
                writes,
            }),
            AdaptiveMode::Active,
            BTreeMap::from([("max_concurrency".to_string(), 4.0)]),
            None,
        )
        .expect("open standalone custom guard");
        let mut manager = ScopedAdaptiveGuard::in_memory();
        manager.guards.insert("custom".to_string(), guard);
        manager
    }

    fn counting_lease_manager(calls: Arc<AtomicUsize>) -> crate::ha::LeaseManager {
        let config = crate::ha::LeaseConfig::new(
            "omega/adaptive/capability",
            "node-a",
            Duration::from_secs(5),
        )
        .expect("valid lease config");
        crate::ha::LeaseManager::new(Arc::new(CountingLeaseBackend(calls)), config)
    }

    #[test]
    fn try_with_lease_rejects_unfenced_store_before_lease_calls_or_writes() {
        let writes = Arc::new(AtomicUsize::new(0));
        let lease_calls = Arc::new(AtomicUsize::new(0));
        let manager = unfenced_manager(Arc::clone(&writes));

        let error = match manager.try_with_lease(counting_lease_manager(Arc::clone(&lease_calls))) {
            Err(error) => error,
            Ok(_) => panic!("try_with_lease accepted a store without fenced capability"),
        };

        assert!(error.to_string().contains("fenced persistence"), "{error}");
        assert_eq!(lease_calls.load(Ordering::SeqCst), 0);
        assert_eq!(writes.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn legacy_with_lease_fails_closed_without_leadership_calls_or_writes() {
        let writes = Arc::new(AtomicUsize::new(0));
        let lease_calls = Arc::new(AtomicUsize::new(0));
        let mut manager = unfenced_manager(Arc::clone(&writes))
            .with_lease(counting_lease_manager(Arc::clone(&lease_calls)));

        let error = manager
            .propose_and_apply(
                "custom",
                Some(BTreeMap::from([("max_concurrency".to_string(), 6.0)])),
                None,
                false,
            )
            .expect_err("legacy attachment must remain fail-closed");
        assert!(error.to_string().contains("fenced persistence"), "{error}");
        assert_eq!(lease_calls.load(Ordering::SeqCst), 0);
        assert_eq!(writes.load(Ordering::SeqCst), 0);

        let registration_error =
            match manager.register("later", BTreeMap::new(), AdaptiveMode::Keep, None) {
                Err(error) => error,
                Ok(_) => panic!("failed HA configuration accepted a new scope"),
            };
        assert!(registration_error
            .to_string()
            .contains("fenced persistence"));
        assert_eq!(lease_calls.load(Ordering::SeqCst), 0);
        assert_eq!(writes.load(Ordering::SeqCst), 0);

        let mut removed_guard = manager
            .remove("custom")
            .expect("remove existing custom scope after legacy attachment failure");
        let direct_error = removed_guard
            .set_bounds(BTreeMap::from([(
                "max_concurrency".to_string(),
                ParameterBound::new(1.0, 12.0, Some(2.0)).expect("valid bounds"),
            )]))
            .expect_err("failed HA attachment must not leave a direct ordinary-save escape");
        assert!(direct_error.to_string().contains("fenced persistence"));
        assert_eq!(lease_calls.load(Ordering::SeqCst), 0);
        assert_eq!(writes.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn standby_registration_with_bounds_fails_before_persisting_snapshot() {
        let dir = std::env::temp_dir().join(format!("omega-scoped-standby-{}", crate::new_uuid()));
        let lease_calls = Arc::new(AtomicUsize::new(0));
        let mut manager = ScopedAdaptiveGuard::new(Some(dir.clone()))
            .expect("create scoped manager")
            .try_with_lease(counting_lease_manager(Arc::clone(&lease_calls)))
            .expect("attach lease before any scopes are registered");
        let bounds = BTreeMap::from([(
            "max_concurrency".to_string(),
            ParameterBound::new(1.0, 12.0, Some(2.0)).expect("valid bounds"),
        )]);

        let error = match manager.register(
            "standby",
            BTreeMap::from([("max_concurrency".to_string(), 8.0)]),
            AdaptiveMode::Active,
            Some(bounds.clone()),
        ) {
            Err(error) => error,
            Ok(_) => panic!("standby registered and persisted initial bounds"),
        };

        let snapshot_path = dir.join("standby.json");
        let fenced_path = std::path::PathBuf::from(format!("{}.fenced", snapshot_path.display()));
        assert!(error.to_string().contains("not leader"), "{error}");
        assert!(lease_calls.load(Ordering::SeqCst) > 0);
        assert!(
            !snapshot_path.exists(),
            "standby wrote an unfenced snapshot"
        );
        assert!(
            !fenced_path.exists(),
            "standby wrote a fenced snapshot without leadership"
        );

        let guard = manager
            .register(
                "standby",
                BTreeMap::from([("max_concurrency".to_string(), 8.0)]),
                AdaptiveMode::Active,
                None,
            )
            .expect("standby may open a scope without writing it");
        let direct_write_error = guard
            .set_bounds(bounds)
            .expect_err("mutable guard handle must not fall back to an ordinary HA save");
        assert!(direct_write_error
            .to_string()
            .contains("active fencing epoch"));
        assert!(
            !snapshot_path.exists(),
            "standby direct setter wrote a snapshot"
        );
    }

    #[test]
    fn direct_guard_mutator_rejects_expired_lease_before_fenced_write() {
        let now = Arc::new(AtomicU64::new(1_000));
        let clock = Arc::clone(&now);
        let backend: Arc<dyn crate::ha::LeaseBackend> =
            Arc::new(crate::ha::InMemoryLeaseBackend::with_clock(Arc::new(
                move || clock.load(Ordering::SeqCst),
            )));
        let lease_manager = crate::ha::LeaseManager::new(
            backend,
            crate::ha::LeaseConfig::new(
                "omega/adaptive/direct-guard-expiry",
                "node-a",
                Duration::from_millis(100),
            )
            .expect("valid lease config"),
        );
        let dir = std::env::temp_dir().join(format!(
            "omega-scoped-expired-direct-guard-{}",
            crate::new_uuid()
        ));
        let mut manager = ScopedAdaptiveGuard::new(Some(dir.clone()))
            .expect("create scoped manager")
            .try_with_lease(lease_manager)
            .expect("attach lease before registering scopes");
        let baseline = BTreeMap::from([("max_concurrency".to_string(), 8.0)]);
        manager
            .register("scope", baseline.clone(), AdaptiveMode::Active, None)
            .expect("register scope");
        manager
            .reconcile()
            .expect("acquire leadership and install the initial epoch");

        let guard = manager
            .register("scope", baseline, AdaptiveMode::Active, None)
            .expect("obtain the public mutable guard handle");
        let fenced_path = dir.join("scope.json.fenced");
        assert!(
            !fenced_path.exists(),
            "registration unexpectedly wrote state"
        );

        now.fetch_add(101, Ordering::SeqCst);
        let error = guard
            .set_bounds(BTreeMap::from([(
                "max_concurrency".to_string(),
                ParameterBound::new(1.0, 12.0, Some(2.0)).expect("valid bounds"),
            )]))
            .expect_err("direct mutation must not write with an expired lease");

        assert!(error.to_string().contains("active leader lease"), "{error}");
        assert!(
            !fenced_path.exists(),
            "expired leader wrote a fenced snapshot"
        );
    }

    #[test]
    fn safe_scope_filename_sanitizes_and_rejects_invalid_names() {
        assert_eq!(safe_scope_filename("openai").unwrap(), "openai.json");
        assert_eq!(
            safe_scope_filename("  api/v1:search  ").unwrap(),
            "api_v1_search.json"
        );
        assert!(safe_scope_filename("").is_err());
        assert!(safe_scope_filename("   ").is_err());
        assert!(safe_scope_filename(".").is_err());
        assert!(safe_scope_filename("..").is_err());
    }

    #[test]
    fn scoped_guard_isolates_routes_persists_and_aggregates_prometheus() {
        let dir = std::env::temp_dir().join(format!(
            "omega_scoped_guard_test_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));

        let mut mgr = ScopedAdaptiveGuard::new(Some(dir.clone())).expect("create scoped guard");
        let bounds = BTreeMap::from([(
            "max_concurrency".to_string(),
            ParameterBound::new(1.0, 8.0, Some(2.0)).unwrap(),
        )]);

        mgr.register(
            "openai",
            BTreeMap::from([("max_concurrency".to_string(), 4.0)]),
            AdaptiveMode::Active,
            Some(bounds.clone()),
        )
        .expect("register openai");
        mgr.register(
            "github_api",
            BTreeMap::from([("max_concurrency".to_string(), 6.0)]),
            AdaptiveMode::Shadow,
            None,
        )
        .expect("register github_api");

        // Out-of-bounds update fails closed on openai
        let err = mgr
            .propose_and_apply(
                "openai",
                Some(BTreeMap::from([("max_concurrency".to_string(), 99.0)])),
                None,
                false,
            )
            .expect_err("out-of-bounds must fail closed");
        assert!(matches!(
            err,
            AdaptiveSessionError::Protocol(AdaptiveError::ParameterOutOfBounds)
        ));

        // Valid bounded update applies on openai
        let step = mgr
            .propose_and_apply(
                "openai",
                Some(BTreeMap::from([("max_concurrency".to_string(), 2.0)])),
                None,
                false,
            )
            .expect("bounded apply");
        assert!(step.applied);
        let pid = step.proposal_id.expect("proposal id");
        mgr.record_outcome("openai", &pid, 0.85, 0.0, 0.0)
            .expect("settle openai");

        // Shadow route never mutates confirmed params
        let gh_step = mgr
            .propose_and_apply(
                "github_api",
                Some(BTreeMap::from([("max_concurrency".to_string(), 3.0)])),
                None,
                false,
            )
            .expect("shadow propose");
        assert!(!gh_step.applied);
        assert_eq!(mgr.params("github_api").unwrap()["max_concurrency"], 6.0);

        assert_eq!(mgr.scopes(), vec!["github_api", "openai"]);
        assert_eq!(mgr.all_stats().len(), 2);

        let prom = mgr.to_prometheus_text();
        assert!(prom.contains("omega_adaptive_confirmed_version{scope=\"openai\"} 1"));
        assert!(prom.contains("omega_adaptive_confirmed_version{scope=\"github_api\"} 0"));
        assert!(prom.contains("omega_adaptive_param{scope=\"openai\",name=\"max_concurrency\"} 2"));
        assert!(
            prom.contains("omega_adaptive_param{scope=\"github_api\",name=\"max_concurrency\"} 6")
        );
        // Header lines must appear only once across multiple scopes
        assert_eq!(
            prom.matches("# TYPE omega_adaptive_confirmed_version gauge")
                .count(),
            1
        );

        // Reload from same state_dir preserves persisted openai state
        let mut mgr2 = ScopedAdaptiveGuard::new(Some(dir.clone())).expect("reopen scoped guard");
        mgr2.register(
            "openai",
            BTreeMap::from([("max_concurrency".to_string(), 4.0)]),
            AdaptiveMode::Active,
            None,
        )
        .expect("reload openai");
        assert_eq!(mgr2.params("openai").unwrap()["max_concurrency"], 2.0);
        assert!(mgr2.remove("openai").is_some());
        assert!(mgr2.guard("openai").is_none());
        assert!(mgr2
            .propose_and_apply("missing", None, None, false)
            .is_err());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn scoped_guard_creates_private_state_directory() {
        use std::os::unix::fs::PermissionsExt;

        let dir =
            std::env::temp_dir().join(format!("omega-scoped-private-state-{}", crate::new_uuid()));
        ScopedAdaptiveGuard::new(Some(dir.clone())).expect("create private state dir");
        assert_eq!(
            std::fs::metadata(&dir)
                .expect("state dir metadata")
                .permissions()
                .mode()
                & 0o777,
            0o700
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn scoped_guard_rejects_sanitized_filename_collision_in_file_mode() {
        let dir = std::env::temp_dir().join(format!(
            "omega_scoped_collision_test_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));

        let mut mgr = ScopedAdaptiveGuard::new(Some(dir.clone())).expect("create scoped guard");
        mgr.register(
            "api/v1",
            BTreeMap::from([("max_concurrency".to_string(), 4.0)]),
            AdaptiveMode::Shadow,
            None,
        )
        .expect("register api/v1");

        let err = mgr
            .register(
                "api:v1",
                BTreeMap::from([("max_concurrency".to_string(), 4.0)]),
                AdaptiveMode::Shadow,
                None,
            )
            .err()
            .expect("distinct scope sanitizing to same filename must fail closed");
        assert!(err.to_string().contains("collides"));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(feature = "sqlite")]
    #[test]
    fn scoped_guard_sqlite_wal_persists_isolated_scopes_across_restarts() {
        let dir = std::env::temp_dir().join(format!(
            "omega_scoped_sqlite_test_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));

        let mut mgr = ScopedAdaptiveGuard::with_sqlite_dir(dir.clone()).expect("sqlite scoped");
        mgr.register(
            "openai",
            BTreeMap::from([("max_concurrency".to_string(), 4.0)]),
            AdaptiveMode::Active,
            None,
        )
        .expect("register openai");
        let step = mgr
            .propose_and_apply(
                "openai",
                Some(BTreeMap::from([("max_concurrency".to_string(), 2.0)])),
                None,
                false,
            )
            .expect("apply");
        assert!(step.applied);
        mgr.record_outcome("openai", &step.proposal_id.unwrap(), 0.9, 0.0, 0.0)
            .expect("settle");
        assert!(dir.join("openai.db").exists());

        // Reload from SQLite WAL directory
        let mut mgr2 = ScopedAdaptiveGuard::with_sqlite_dir(dir.clone()).expect("reopen sqlite");
        mgr2.register(
            "openai",
            BTreeMap::from([("max_concurrency".to_string(), 4.0)]),
            AdaptiveMode::Active,
            None,
        )
        .expect("reload openai");
        assert_eq!(mgr2.params("openai").unwrap()["max_concurrency"], 2.0);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn ha_lease_failover() {
        use std::sync::atomic::{AtomicU64, Ordering};
        use std::sync::Arc;
        use std::time::Duration;

        use crate::ha::{InMemoryLeaseBackend, LeaseBackend, LeaseConfig, LeaseManager};

        let tmp = std::env::temp_dir().join(format!("omega-ha-failover-{}", crate::new_uuid()));
        let now = Arc::new(AtomicU64::new(10_000));
        let clock_now = Arc::clone(&now);
        let backend: Arc<dyn LeaseBackend> =
            Arc::new(InMemoryLeaseBackend::with_clock(Arc::new(move || {
                clock_now.load(Ordering::SeqCst)
            })));

        let lease_a = LeaseManager::new(
            Arc::clone(&backend),
            LeaseConfig::new("omega/adaptive/leader", "leader-a", Duration::from_secs(5))
                .expect("cfg a"),
        );
        let lease_b = LeaseManager::new(
            Arc::clone(&backend),
            LeaseConfig::new("omega/adaptive/leader", "leader-b", Duration::from_secs(5))
                .expect("cfg b"),
        );

        // Node A acquires the lease first.
        let initial = lease_a
            .try_acquire()
            .expect("acquire a")
            .expect("leader-a should become leader");
        assert_eq!(initial.epoch, 1);

        let baseline = BTreeMap::from([("max_concurrency".to_string(), 8.0)]);
        let bounds = Some(BTreeMap::from([(
            "max_concurrency".to_string(),
            ParameterBound::new(1.0, 12.0, Some(2.0)).expect("valid bound"),
        )]));

        let mut node_a = ScopedAdaptiveGuard::new(Some(tmp.clone()))
            .expect("node_a")
            .try_with_lease(lease_a)
            .expect("attach node-a lease");
        node_a
            .register(
                "openai",
                baseline.clone(),
                AdaptiveMode::Active,
                bounds.clone(),
            )
            .expect("register openai on a");
        assert!(tmp.join("openai.json.fenced").exists());
        assert!(!tmp.join("openai.json").exists());

        let mut node_b = ScopedAdaptiveGuard::new(Some(tmp.clone()))
            .expect("node_b")
            .try_with_lease(lease_b)
            .expect("attach node-b lease");
        node_b
            .register("openai", baseline, AdaptiveMode::Active, None)
            .expect("register openai on b");

        // Standby Node B must reject proposals while Node A holds the active lease.
        let standby_err = node_b
            .propose_and_apply(
                "openai",
                Some(BTreeMap::from([("max_concurrency".to_string(), 6.0)])),
                None,
                true,
            )
            .expect_err("standby must not process proposals");
        assert!(standby_err.to_string().contains("not leader"));

        // Leader A applies an in-flight proposal (not yet settled) and then crashes.
        let step_a = node_a
            .propose_and_apply(
                "openai",
                Some(BTreeMap::from([("max_concurrency".to_string(), 4.0)])),
                None,
                true,
            )
            .expect("leader-a proposal");
        assert!(step_a.applied);
        assert_eq!(step_a.params.get("max_concurrency"), Some(&6.0));
        let in_flight_id = step_a
            .proposal_id
            .clone()
            .expect("leader-a in-flight proposal id");

        // Advance clock past TTL to simulate Leader A crash & lease expiration.
        now.store(20_000, Ordering::SeqCst);

        // Node B takes over leadership, automatically reconciles persisted state from disk,
        // and recovers the in-flight proposal written by Leader A without losing it.
        assert_eq!(node_b.reconcile_count(), 0);
        let failover_step = node_b
            .propose_and_apply(
                "openai",
                Some(BTreeMap::from([("max_concurrency".to_string(), 5.0)])),
                None,
                true,
            )
            .expect("leader-b takes over after reconcile");
        assert_eq!(node_b.reconcile_count(), 1);
        assert!(!failover_step.applied);
        assert_eq!(
            node_b
                .stats("openai")
                .expect("stats")
                .pending_active_proposal_id
                .as_deref(),
            Some(in_flight_id.as_str())
        );

        // Node B settles the recovered in-flight proposal and then applies a new update.
        node_b
            .record_outcome("openai", &in_flight_id, 0.9, -0.1, 0.0)
            .expect("settle recovered proposal");
        let next_step = node_b
            .propose_and_apply(
                "openai",
                Some(BTreeMap::from([("max_concurrency".to_string(), 4.0)])),
                None,
                true,
            )
            .expect("leader-b applies new proposal after settlement");
        assert!(next_step.applied);
        assert_eq!(next_step.params.get("max_concurrency"), Some(&4.0));

        // Revived stale Node A must be fenced out because Node B holds epoch 2.
        let fenced_err = node_a
            .propose_and_apply(
                "openai",
                Some(BTreeMap::from([("max_concurrency".to_string(), 8.0)])),
                None,
                true,
            )
            .expect_err("revived stale leader-a must be fenced out");
        assert!(fenced_err.to_string().contains("not leader"));

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn scoped_guard_anchors_witness_and_exports_prometheus_labels() {
        use crate::l0::HealthRegime;

        let mut mgr = ScopedAdaptiveGuard::in_memory();
        let mut baseline = BTreeMap::new();
        baseline.insert("max_concurrency".to_string(), 8.0);
        mgr.register("openai", baseline, AdaptiveMode::Active, None)
            .expect("register");

        let mut anchored = BTreeMap::new();
        anchored.insert("max_concurrency".to_string(), 5.0);
        let receipt = WitnessReceipt {
            cycle_id: 1,
            anchor_hash: "anchor_openai_v1".to_string(),
            wall_hits: vec!["429_burst".to_string()],
            attributions: vec![],
            calibration_note: "verified_at_5".to_string(),
            phase: HealthRegime::ShanAgain,
        };
        mgr.record_witness("openai", receipt, Some(anchored))
            .expect("record witness");

        let rec = mgr.recommend_recovery("openai", None).expect("recovery");
        assert_eq!(rec.recovery_params.get("max_concurrency"), Some(&5.0));

        let prom = mgr.to_prometheus_text();
        assert!(prom.contains("omega_adaptive_witness_cycles_total{scope=\"openai\"} 1"));
        assert!(prom.contains("omega_adaptive_shan_again_anchored{scope=\"openai\"} 1"));
    }
}
