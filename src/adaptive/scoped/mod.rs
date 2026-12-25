mod helpers;

pub use helpers::{aggregate_prometheus_text, safe_scope_filename, safe_scope_filename_with_ext};

use std::boxed::Box;
use std::collections::BTreeMap;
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
mod tests;
