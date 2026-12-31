//! Continuous 24/7 Control Tower Daemon (`v8.1` Route A).
//!
//! Unifies all three `v8.0` control-plane pillars into a single supervised daemon:
//! 1. Authenticated [`CollabServer`] serving `/tower`, `/api/v8/*`, `/a2a`, and `/.well-known/agent.json`.
//! 2. Background [`FleetScheduler`] worker loop continuously draining queued multi-repo jobs with
//!    per-canonical-repo exclusive locks, global budget caps, and shared atomic KillSwitch.
//! 3. Background [`FederatedAgentRegistry`] discovery loop periodically probing remote A2A peer
//!    health & governance compliance without blocking request threads.

use crate::autonomy::AutonomyPolicy;
use crate::collab::{CollabHub, CollabServer, CollabServerConfig, CollabServerHandle};
use crate::control_tower::ControlTowerState;
use crate::federation::{FederatedAgentRegistry, FederatedGovernancePolicy, FederatedPeerHealth};
use crate::fleet::{
    FleetJobExecutor, FleetJobStore, FleetScheduler, FleetSchedulerConfig, MAX_FLEET_CONCURRENCY,
};
use crate::runner::RepoFixLlmOptions;
use omega_core::{AutonomyLevel, OmegaError, Result};
use serde_json::json;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

/// Configuration for [`TowerDaemon::start`].
pub struct TowerDaemonConfig {
    /// Socket address to bind (defaults to loopback `127.0.0.1:8787`).
    pub bind_addr: String,
    /// Mandatory non-empty Bearer token (never logged; redacted in `Debug`).
    pub bearer_token: String,
    /// Effective autonomy posture for the embedded [`CollabHub`].
    pub autonomy_level: AutonomyLevel,
    /// Durable multi-repo [`FleetJobStore`] JSON file path.
    pub fleet_store_path: PathBuf,
    /// Optional persisted federated peers JSON file (env-var token names only).
    pub peers_file: Option<PathBuf>,
    /// Governance admission policy enforced on remote federated A2A peers.
    pub governance_policy: FederatedGovernancePolicy,
    /// Max distinct repositories processed concurrently (`1..=8`, default `2`).
    pub max_concurrency: usize,
    /// Polling cadence for queued fleet jobs in milliseconds (`50..=60_000`, default `1000`).
    pub poll_interval_ms: u64,
    /// Periodic federated peer discovery interval in seconds (`0` disables periodic sweeps, default `30`).
    pub discover_interval_secs: u64,
    /// Optional fleet-wide cumulative token budget ceiling.
    pub max_fleet_tokens: Option<u64>,
    /// Optional fleet-wide cumulative micro-USD cost budget ceiling.
    pub max_fleet_cost_micros: Option<u64>,
    /// Optional LLM options used by the built-in fleet executor.
    pub llm: Option<RepoFixLlmOptions>,
    /// Optional custom fleet executor (primarily for embedded runners and deterministic tests).
    pub custom_executor: Option<FleetJobExecutor>,
}

impl std::fmt::Debug for TowerDaemonConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TowerDaemonConfig")
            .field("bind_addr", &self.bind_addr)
            .field("bearer_token", &"[REDACTED]")
            .field("autonomy_level", &self.autonomy_level)
            .field("fleet_store_path", &self.fleet_store_path)
            .field("peers_file", &self.peers_file)
            .field("max_concurrency", &self.max_concurrency)
            .field("poll_interval_ms", &self.poll_interval_ms)
            .field("discover_interval_secs", &self.discover_interval_secs)
            .field("max_fleet_tokens", &self.max_fleet_tokens)
            .field("max_fleet_cost_micros", &self.max_fleet_cost_micros)
            .field("has_llm", &self.llm.is_some())
            .field("has_custom_executor", &self.custom_executor.is_some())
            .finish()
    }
}

impl TowerDaemonConfig {
    /// Creates a hardened loopback configuration with sensible defaults.
    pub fn loopback(
        bind_addr: impl Into<String>,
        bearer_token: impl Into<String>,
        fleet_store_path: PathBuf,
    ) -> Self {
        Self {
            bind_addr: bind_addr.into(),
            bearer_token: bearer_token.into(),
            autonomy_level: AutonomyLevel::L2BoundedReversible,
            fleet_store_path,
            peers_file: None,
            governance_policy: FederatedGovernancePolicy::default(),
            max_concurrency: 2,
            poll_interval_ms: 1000,
            discover_interval_secs: 30,
            max_fleet_tokens: None,
            max_fleet_cost_micros: None,
            llm: None,
            custom_executor: None,
        }
    }
}

/// Running handle for a live [`TowerDaemon`] instance.
pub struct TowerDaemonHandle {
    local_addr: SocketAddr,
    hub: Arc<CollabHub>,
    tower: Arc<ControlTowerState>,
    fleet_store: Arc<FleetJobStore>,
    federation: Arc<FederatedAgentRegistry>,
    shutdown: Arc<AtomicBool>,
    batches_processed: Arc<AtomicU64>,
    discovery_cycles: Arc<AtomicU64>,
    server: Option<CollabServerHandle>,
    fleet_thread: Option<JoinHandle<()>>,
    discover_thread: Option<JoinHandle<()>>,
}

impl TowerDaemonHandle {
    /// Actual bound TCP socket address (resolves ephemeral `:0` ports).
    pub fn local_addr(&self) -> SocketAddr {
        self.local_addr
    }

    /// Embedded [`CollabHub`] serving A2A, HITL, SSE events, and Control Tower state.
    pub fn hub(&self) -> &Arc<CollabHub> {
        &self.hub
    }

    /// Attached [`ControlTowerState`].
    pub fn tower(&self) -> &Arc<ControlTowerState> {
        &self.tower
    }

    /// Durable [`FleetJobStore`] drained by the background scheduler loop.
    pub fn fleet_store(&self) -> &Arc<FleetJobStore> {
        &self.fleet_store
    }

    /// Embedded [`FederatedAgentRegistry`] refreshed by the background discovery loop.
    pub fn federation(&self) -> &Arc<FederatedAgentRegistry> {
        &self.federation
    }

    /// Number of non-empty fleet batches processed since startup.
    pub fn batches_processed(&self) -> u64 {
        self.batches_processed.load(Ordering::Acquire)
    }

    /// Number of federated peer discovery sweeps completed since startup.
    pub fn discovery_cycles(&self) -> u64 {
        self.discovery_cycles.load(Ordering::Acquire)
    }

    /// Atomically trips both the Hub KillSwitch and the Fleet KillSwitch fail-closed.
    pub fn trip_kill_switch(&self, reason: impl Into<String>) {
        self.tower.trip_fleet_kill_switch();
        self.hub.trip_kill_switch(reason);
    }

    /// Gracefully stops the HTTP server and joins all background worker loops.
    pub fn shutdown(&mut self) {
        self.shutdown.store(true, Ordering::Release);
        if let Some(mut srv) = self.server.take() {
            srv.shutdown();
        }
        if let Some(t) = self.fleet_thread.take() {
            let _ = t.join();
        }
        if let Some(t) = self.discover_thread.take() {
            let _ = t.join();
        }
    }
}

impl Drop for TowerDaemonHandle {
    fn drop(&mut self) {
        self.shutdown();
    }
}

/// Entrypoint for booting a unified 24/7 `v8.1` Control Tower daemon.
pub struct TowerDaemon;

impl TowerDaemon {
    /// Starts the authenticated HTTP Control Tower, continuous Fleet scheduler loop,
    /// and periodic Federated A2A discovery loop.
    pub fn start(config: TowerDaemonConfig) -> Result<TowerDaemonHandle> {
        let server_cfg = CollabServerConfig::new(config.bind_addr, config.bearer_token)?;
        let fleet_store = Arc::new(FleetJobStore::open(&config.fleet_store_path)?);
        let recovered = fleet_store.recover_interrupted_jobs()?;

        let federation = Arc::new(FederatedAgentRegistry::new(config.governance_policy));
        if let Some(ref peers_path) = config.peers_file {
            federation.load_peers_file(peers_path)?;
        }

        let tower = Arc::new(ControlTowerState::new(
            Some(Arc::clone(&fleet_store)),
            Some(Arc::clone(&federation)),
        ));
        let policy = AutonomyPolicy {
            level: config.autonomy_level,
            ..AutonomyPolicy::default()
        };
        let hub = Arc::new(CollabHub::new(policy, None));
        hub.attach_control_tower(Arc::clone(&tower));
        if recovered > 0 {
            hub.emit_tower_event(
                "fleet_jobs_recovered",
                json!({ "recovered_jobs": recovered }),
            );
        }

        let server = CollabServer::start(server_cfg, Arc::clone(&hub))?;
        let local_addr = server.local_addr();
        hub.emit_tower_event(
            "tower_daemon_started",
            json!({
                "bind_addr": local_addr.to_string(),
                "autonomy_level": config.autonomy_level.as_str(),
                "peers_loaded": federation.list_peers().len(),
            }),
        );

        let shutdown = Arc::new(AtomicBool::new(false));
        let batches_processed = Arc::new(AtomicU64::new(0));
        let discovery_cycles = Arc::new(AtomicU64::new(0));

        // 1. Background continuous Fleet worker loop.
        let fleet_thread = {
            let stop = Arc::clone(&shutdown);
            let store = Arc::clone(&fleet_store);
            let tower_ref = Arc::clone(&tower);
            let hub_ref = Arc::clone(&hub);
            let batches = Arc::clone(&batches_processed);
            let poll_ms = config.poll_interval_ms.clamp(50, 60_000);
            let max_concurrency = config.max_concurrency.clamp(1, MAX_FLEET_CONCURRENCY);
            let max_fleet_tokens = config.max_fleet_tokens;
            let max_fleet_cost_micros = config.max_fleet_cost_micros;
            let llm = config.llm;
            let custom_executor = config.custom_executor;
            thread::Builder::new()
                .name("omega-tower-fleet".into())
                .spawn(move || {
                    let scheduler = FleetScheduler::new(
                        Arc::clone(&store),
                        FleetSchedulerConfig {
                            max_concurrency,
                            max_fleet_tokens,
                            max_fleet_cost_micros,
                            llm,
                        },
                    )
                    .with_kill_switch(tower_ref.fleet_kill_switch());

                    while !stop.load(Ordering::Acquire) {
                        if hub_ref.snapshot().kill_switch_tripped {
                            tower_ref.trip_fleet_kill_switch();
                        }
                        if store.summary().queued > 0 {
                            match scheduler.run_pending_batch(custom_executor.clone()) {
                                Ok(rep) => {
                                    if rep.executed_jobs > 0 || rep.blocked_jobs > 0 {
                                        batches.fetch_add(1, Ordering::AcqRel);
                                        hub_ref.emit_tower_event(
                                            "fleet_batch_completed",
                                            json!({
                                                "executed": rep.executed_jobs,
                                                "completed": rep.completed_jobs,
                                                "failed": rep.failed_jobs,
                                                "blocked": rep.blocked_jobs,
                                                "tokens_used": rep.total_tokens_used,
                                                "kill_switch_tripped": rep.kill_switch_tripped,
                                            }),
                                        );
                                    }
                                }
                                Err(err) => {
                                    hub_ref.emit_tower_event(
                                        "fleet_batch_error",
                                        json!({ "error": err.to_string() }),
                                    );
                                }
                            }
                        }
                        sleep_interruptible(&stop, Duration::from_millis(poll_ms));
                    }
                })
                .map_err(|e| {
                    OmegaError::ExecutionBlocked(format!("spawn fleet daemon thread: {e}"))
                })?
        };

        // 2. Background periodic Federated A2A peer health discovery loop.
        let discover_thread = if config.discover_interval_secs > 0 {
            let stop = Arc::clone(&shutdown);
            let fed = Arc::clone(&federation);
            let hub_ref = Arc::clone(&hub);
            let cycles = Arc::clone(&discovery_cycles);
            let interval = Duration::from_secs(config.discover_interval_secs.clamp(1, 3600));
            Some(
                thread::Builder::new()
                    .name("omega-tower-federation".into())
                    .spawn(move || {
                        while !stop.load(Ordering::Acquire) {
                            if !fed.list_peers().is_empty() {
                                if let Ok(recs) = fed.discover_all() {
                                    let healthy = recs
                                        .iter()
                                        .filter(|r| r.health == FederatedPeerHealth::Healthy)
                                        .count();
                                    let rejected = recs
                                        .iter()
                                        .filter(|r| r.health == FederatedPeerHealth::RejectedPolicy)
                                        .count();
                                    cycles.fetch_add(1, Ordering::AcqRel);
                                    hub_ref.emit_tower_event(
                                        "federation_health_refreshed",
                                        json!({
                                            "total_peers": recs.len(),
                                            "healthy_peers": healthy,
                                            "rejected_peers": rejected,
                                        }),
                                    );
                                }
                            }
                            sleep_interruptible(&stop, interval);
                        }
                    })
                    .map_err(|e| {
                        OmegaError::ExecutionBlocked(format!("spawn federation daemon thread: {e}"))
                    })?,
            )
        } else {
            None
        };

        Ok(TowerDaemonHandle {
            local_addr,
            hub,
            tower,
            fleet_store,
            federation,
            shutdown,
            batches_processed,
            discovery_cycles,
            server: Some(server),
            fleet_thread: Some(fleet_thread),
            discover_thread,
        })
    }
}

fn sleep_interruptible(stop: &AtomicBool, total: Duration) {
    let deadline = Instant::now() + total;
    while !stop.load(Ordering::Acquire) {
        let Some(remaining) = deadline.checked_duration_since(Instant::now()) else {
            break;
        };
        if remaining.is_zero() {
            break;
        }
        thread::sleep(remaining.min(Duration::from_millis(50)));
    }
}
