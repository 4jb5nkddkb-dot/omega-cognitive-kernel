//! Durable atomic persistence for [`PlanGraph`] (`PlanStore`, `InMemoryPlanStore`,
//! and crash-safe `PlanFileStore`).

use crate::planner::PlanGraph;
use omega_core::{OmegaError, Result};
use std::fs::{self, File, OpenOptions};
use std::io::{ErrorKind, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;

static TEMP_FILE_SEQ: AtomicU64 = AtomicU64::new(1);

/// Maximum serialized [`PlanGraph`] size accepted by [`PlanFileStore::load`] (16 MiB).
pub const MAX_PLAN_FILE_BYTES: u64 = 16 * 1024 * 1024;

/// Persistence abstraction for durable multi-step [`PlanGraph`] execution and HITL resume.
pub trait PlanStore: Send + Sync {
    /// Atomically persists `graph`.
    fn save(&self, graph: &PlanGraph) -> Result<()>;

    /// Loads the latest persisted [`PlanGraph`], if one exists.
    fn load(&self) -> Result<Option<PlanGraph>>;
}

/// Thread-safe in-memory [`PlanStore`] for embedded runs and unit benchmarks.
#[derive(Debug, Default)]
pub struct InMemoryPlanStore {
    slot: Mutex<Option<PlanGraph>>,
}

impl InMemoryPlanStore {
    /// Creates an empty in-memory plan store.
    pub fn new() -> Self {
        Self {
            slot: Mutex::new(None),
        }
    }
}

impl PlanStore for InMemoryPlanStore {
    fn save(&self, graph: &PlanGraph) -> Result<()> {
        let mut guard = match self.slot.lock() {
            Ok(g) => g,
            Err(p) => p.into_inner(),
        };
        *guard = Some(graph.clone());
        Ok(())
    }

    fn load(&self) -> Result<Option<PlanGraph>> {
        let guard = match self.slot.lock() {
            Ok(g) => g,
            Err(p) => p.into_inner(),
        };
        Ok(guard.clone())
    }
}

/// Crash-safe file-backed [`PlanStore`] using temp-file `fsync` + atomic rename +
/// Unix parent directory `fsync`.
#[derive(Debug, Clone)]
pub struct PlanFileStore {
    path: PathBuf,
}

impl PlanFileStore {
    /// Creates a file-backed store targeting `path`.
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self { path: path.into() }
    }

    /// Returns the target file path.
    pub fn path(&self) -> &Path {
        &self.path
    }
}

impl PlanStore for PlanFileStore {
    fn save(&self, graph: &PlanGraph) -> Result<()> {
        let parent = self
            .path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."));
        fs::create_dir_all(parent).map_err(|err| {
            OmegaError::Persist(format!(
                "failed to create plan store parent directory '{}': {err}",
                parent.display()
            ))
        })?;

        let payload = serde_json::to_vec_pretty(graph)
            .map_err(|err| OmegaError::Persist(format!("failed to serialize PlanGraph: {err}")))?;

        let seq = TEMP_FILE_SEQ.fetch_add(1, Ordering::Relaxed);
        let file_name = self
            .path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("plan.json");
        let tmp_path = parent.join(format!(".{file_name}.tmp.{}.{seq}", std::process::id()));

        let mut opts = OpenOptions::new();
        opts.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }

        let mut file = opts.open(&tmp_path).map_err(|err| {
            OmegaError::Persist(format!(
                "failed to create temp plan file '{}': {err}",
                tmp_path.display()
            ))
        })?;

        if let Err(err) = file
            .write_all(&payload)
            .and_then(|()| file.flush())
            .and_then(|()| file.sync_all())
        {
            let _ = fs::remove_file(&tmp_path);
            return Err(OmegaError::Persist(format!(
                "failed to write/fsync temp plan file '{}': {err}",
                tmp_path.display()
            )));
        }
        drop(file);

        if let Err(err) = fs::rename(&tmp_path, &self.path) {
            let _ = fs::remove_file(&tmp_path);
            return Err(OmegaError::Persist(format!(
                "failed to atomically replace plan file '{}': {err}",
                self.path.display()
            )));
        }

        #[cfg(unix)]
        {
            // Crash-durability of the rename depends on syncing the parent
            // directory; surface failures instead of silently losing them.
            let dir = fs::File::open(parent).map_err(|err| {
                OmegaError::Persist(format!(
                    "failed to open plan directory '{}' for sync: {err}",
                    parent.display()
                ))
            })?;
            dir.sync_all().map_err(|err| {
                OmegaError::Persist(format!(
                    "failed to sync plan directory '{}': {err}",
                    parent.display()
                ))
            })?;
        }

        Ok(())
    }

    fn load(&self) -> Result<Option<PlanGraph>> {
        let file = match File::open(&self.path) {
            Ok(f) => f,
            Err(err) if err.kind() == ErrorKind::NotFound => return Ok(None),
            Err(err) => {
                return Err(OmegaError::Persist(format!(
                    "failed to open plan file '{}': {err}",
                    self.path.display()
                )));
            }
        };
        let mut buf = Vec::new();
        file.take(MAX_PLAN_FILE_BYTES + 1)
            .read_to_end(&mut buf)
            .map_err(|err| {
                OmegaError::Persist(format!(
                    "failed to read plan file '{}': {err}",
                    self.path.display()
                ))
            })?;
        if buf.len() as u64 > MAX_PLAN_FILE_BYTES {
            return Err(OmegaError::Persist(format!(
                "plan file '{}' exceeds maximum size limit ({MAX_PLAN_FILE_BYTES} bytes)",
                self.path.display()
            )));
        }
        let graph: PlanGraph = serde_json::from_slice(&buf).map_err(|err| {
            OmegaError::Persist(format!(
                "failed to parse plan file '{}': {err}",
                self.path.display()
            ))
        })?;
        graph.validate()?;
        Ok(Some(graph))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::autonomy::ActionRiskTier;
    use crate::planner::{GoalSpec, PlanNode, PlanNodeStatus};
    use omega_core::AutonomyLevel;

    #[test]
    fn plan_file_store_atomically_roundtrips_graph() {
        let dir = std::env::temp_dir().join(format!(
            "omega-plan-store-test-{}-{}",
            std::process::id(),
            TEMP_FILE_SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        let path = dir.join("plan_state.json");
        let store = PlanFileStore::new(&path);

        assert!(store.load().expect("empty load").is_none());

        let graph = PlanGraph::new(
            GoalSpec {
                goal_id: "g1".into(),
                objective: "fix test".into(),
                success_criteria: vec!["tests pass".into()],
                max_steps: 10,
                max_replans: 2,
                autonomy_level: AutonomyLevel::L2BoundedReversible,
            },
            vec![PlanNode {
                node_id: "n1".into(),
                depends_on: vec![],
                intent: "repro".into(),
                expected_postcondition: "repro complete".into(),
                risk_tier: ActionRiskTier::ClickSafe,
                rollback_checkpoint_id: None,
                expected_state_predicate: None,
                allowed_mutated_keys: Vec::new(),
                status: PlanNodeStatus::Pending,
                attempts: 0,
            }],
        )
        .expect("valid graph");

        store.save(&graph).expect("save graph");
        let loaded = store
            .load()
            .expect("load graph")
            .expect("saved graph exists");
        assert_eq!(loaded, graph);

        let _ = fs::remove_dir_all(&dir);
    }
}
