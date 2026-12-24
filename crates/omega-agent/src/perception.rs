//! Multimodal [`PerceptionAdapter`] implementations populating [`WorldState`]
//! from real Git repositories, watched files, test runners, and structured
//! browser DOM / VLM vision summaries (`v6.0` Phase 2).

use crate::world::{Modality, StateDelta, WorldFact, WorldObservation, WorldState};
use omega_core::safety::crypto::{hex_encode, sha256};
use omega_core::{OmegaError, Result};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::fs;
use std::path::{Component, Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

/// Pluggable perception channel feeding normalized [`WorldObservation`]s into [`WorldState`].
pub trait PerceptionAdapter: Send + Sync {
    /// Stable adapter identifier (e.g., `"repo-perception"`, `"browser-dom"`).
    fn adapter_name(&self) -> &str;

    /// Primary modality emitted by this adapter.
    fn modality(&self) -> Modality;

    /// Captures a fresh observation snapshot from the external world.
    fn observe(&self) -> Result<WorldObservation>;
}

/// Real Git repository & watched-file [`PerceptionAdapter`].
///
/// Emits canonical facts:
/// - `repo.branch` (`Modality::Repository`)
/// - `repo.head_commit` (`Modality::Repository`)
/// - `repo.dirty_files` (`Modality::Repository`, sorted array of relative paths)
/// - `file.sha256:<relative_path>` (`Modality::Filesystem`, real SHA-256 content hash)
#[derive(Debug, Clone)]
pub struct RepoPerceptionAdapter {
    repo_root: PathBuf,
    watched_files: Vec<String>,
}

impl RepoPerceptionAdapter {
    /// Opens a real Git repository and watches `watched_files` for content-hash drift.
    pub fn new(repo_root: impl AsRef<Path>, watched_files: Vec<String>) -> Result<Self> {
        let canonical = fs::canonicalize(repo_root.as_ref()).map_err(|err| {
            OmegaError::Config(format!(
                "RepoPerceptionAdapter cannot canonicalize '{}': {err}",
                repo_root.as_ref().display()
            ))
        })?;
        if !canonical.join(".git").exists() {
            return Err(OmegaError::Config(format!(
                "RepoPerceptionAdapter directory '{}' is not a Git repository",
                canonical.display()
            )));
        }
        Ok(Self {
            repo_root: canonical,
            watched_files,
        })
    }

    fn resolve_watched_file(&self, rel_path: &str) -> Result<Option<PathBuf>> {
        let rel = Path::new(rel_path);
        if rel_path.trim().is_empty() || rel.is_absolute() {
            return Err(OmegaError::ExecutionBlocked(format!(
                "watched path '{rel_path}' must be relative to repo_root"
            )));
        }
        for comp in rel.components() {
            match comp {
                Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                    return Err(OmegaError::ExecutionBlocked(format!(
                        "watched path traversal rejected: '{rel_path}'"
                    )));
                }
                Component::Normal(seg) if seg == ".git" => {
                    return Err(OmegaError::ExecutionBlocked(format!(
                        "watched .git internal path rejected: '{rel_path}'"
                    )));
                }
                _ => {}
            }
        }
        let joined = self.repo_root.join(rel);
        let canonical = match fs::canonicalize(&joined) {
            Ok(p) => p,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                // Verify any existing ancestor does not escape repo_root or enter .git via symlink.
                let mut cur = joined.parent();
                while let Some(dir) = cur {
                    if let Ok(canon_dir) = fs::canonicalize(dir) {
                        let rel_dir = canon_dir.strip_prefix(&self.repo_root).map_err(|_| {
                            OmegaError::ExecutionBlocked(format!(
                                "watched symlink escape rejected: '{rel_path}'"
                            ))
                        })?;
                        if rel_dir
                            .components()
                            .any(|c| matches!(c, Component::Normal(seg) if seg == ".git"))
                        {
                            return Err(OmegaError::ExecutionBlocked(format!(
                                "watched symlink resolving into .git internals rejected: '{rel_path}'"
                            )));
                        }
                        break;
                    }
                    cur = dir.parent();
                }
                return Ok(None);
            }
            Err(err) => {
                return Err(OmegaError::ExecutionBlocked(format!(
                    "cannot canonicalize '{rel_path}': {err}"
                )));
            }
        };
        let rel_canonical = canonical.strip_prefix(&self.repo_root).map_err(|_| {
            OmegaError::ExecutionBlocked(format!("watched symlink escape rejected: '{rel_path}'"))
        })?;
        if rel_canonical
            .components()
            .any(|c| matches!(c, Component::Normal(seg) if seg == ".git"))
        {
            return Err(OmegaError::ExecutionBlocked(format!(
                "watched symlink resolving into .git internals rejected: '{rel_path}'"
            )));
        }
        Ok(Some(canonical))
    }

    fn git_stdout(&self, args: &[&str]) -> Option<String> {
        let out = Command::new("git")
            .args(args)
            .current_dir(&self.repo_root)
            .output()
            .ok()?;
        if out.status.success() {
            Some(String::from_utf8_lossy(&out.stdout).to_string())
        } else {
            None
        }
    }
}

impl PerceptionAdapter for RepoPerceptionAdapter {
    fn adapter_name(&self) -> &str {
        "repo-perception"
    }

    fn modality(&self) -> Modality {
        Modality::Repository
    }

    fn observe(&self) -> Result<WorldObservation> {
        let now = now_epoch_secs();
        let mut facts = Vec::new();

        match self.git_stdout(&["rev-parse", "--abbrev-ref", "HEAD"]) {
            Some(branch_raw) => {
                let branch = branch_raw.trim().to_string();
                facts.push(WorldFact::new(
                    "repo.branch",
                    json!(branch),
                    Modality::Repository,
                    1.0,
                    "",
                    now,
                ));
            }
            None => {
                facts.push(WorldFact::new(
                    "repo.branch",
                    Value::Null,
                    Modality::Repository,
                    0.0,
                    "",
                    now,
                ));
            }
        }

        match self.git_stdout(&["rev-parse", "HEAD"]) {
            Some(head_raw) => {
                let head = head_raw.trim().to_string();
                facts.push(WorldFact::new(
                    "repo.head_commit",
                    json!(head),
                    Modality::Repository,
                    1.0,
                    head,
                    now,
                ));
            }
            None => {
                facts.push(WorldFact::new(
                    "repo.head_commit",
                    Value::Null,
                    Modality::Repository,
                    0.0,
                    "",
                    now,
                ));
            }
        }

        match self.git_stdout(&["status", "--porcelain"]) {
            Some(porcelain) => {
                let mut dirty: Vec<String> = porcelain
                    .lines()
                    .filter_map(|line| {
                        let trimmed = line.get(3..)?.trim();
                        (!trimmed.is_empty()).then(|| trimmed.to_string())
                    })
                    .collect();
                dirty.sort();
                dirty.dedup();
                facts.push(WorldFact::new(
                    "repo.dirty_files",
                    json!(dirty),
                    Modality::Repository,
                    1.0,
                    "",
                    now,
                ));
            }
            None => {
                facts.push(WorldFact::new(
                    "repo.dirty_files",
                    Value::Null,
                    Modality::Repository,
                    0.0,
                    "",
                    now,
                ));
            }
        }

        for rel in &self.watched_files {
            let Some(path) = self.resolve_watched_file(rel)? else {
                facts.push(WorldFact::new(
                    format!("file.sha256:{rel}"),
                    Value::Null,
                    Modality::Filesystem,
                    0.2,
                    "",
                    now,
                ));
                continue;
            };
            match fs::read(&path) {
                Ok(bytes) => {
                    let hash = hex_encode(&sha256(&bytes));
                    facts.push(WorldFact::new(
                        format!("file.sha256:{rel}"),
                        json!(hash),
                        Modality::Filesystem,
                        1.0,
                        hash,
                        now,
                    ));
                }
                Err(_) => {
                    facts.push(WorldFact::new(
                        format!("file.sha256:{rel}"),
                        Value::Null,
                        Modality::Filesystem,
                        0.2,
                        "",
                        now,
                    ));
                }
            }
        }

        Ok(WorldObservation {
            source: self.adapter_name().into(),
            facts,
            observed_at_epoch_secs: now,
        })
    }
}

/// Structured browser DOM / VLM vision summary normalized into [`WorldObservation`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MultimodalSnapshot {
    /// Modality channel (`BrowserDom` or `VisionSummary`).
    pub modality: Modality,
    /// Optional active page URL (for DOM / Playwright sessions).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    /// Optional page or window title.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    /// Optional SHA-256 hash of raw screenshot or DOM HTML artifact.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub artifact_sha256: Option<String>,
    /// Named UI / semantic anchors extracted by DOM parser or VLM.
    #[serde(default)]
    pub anchors: Vec<String>,
    /// Reported perception confidence in `[0.0, 1.0]`.
    pub confidence: f64,
}

/// Thread-safe multimodal adapter accepting pushed browser DOM or vision-VLM snapshots.
#[derive(Debug)]
pub struct MultimodalSummaryAdapter {
    name: String,
    modality: Modality,
    latest: Mutex<Option<MultimodalSnapshot>>,
}

impl MultimodalSummaryAdapter {
    /// Creates a new multimodal adapter initialized with an optional snapshot.
    pub fn new(
        name: impl Into<String>,
        modality: Modality,
        initial: Option<MultimodalSnapshot>,
    ) -> Self {
        Self {
            name: name.into(),
            modality,
            latest: Mutex::new(initial),
        }
    }

    /// Updates the latest structured DOM/vision snapshot observed by an external sensor.
    pub fn push_snapshot(&self, snapshot: MultimodalSnapshot) {
        let mut guard = match self.latest.lock() {
            Ok(g) => g,
            Err(p) => p.into_inner(),
        };
        *guard = Some(snapshot);
    }
}

impl PerceptionAdapter for MultimodalSummaryAdapter {
    fn adapter_name(&self) -> &str {
        &self.name
    }

    fn modality(&self) -> Modality {
        self.modality
    }

    fn observe(&self) -> Result<WorldObservation> {
        let now = now_epoch_secs();
        let snap = {
            let guard = match self.latest.lock() {
                Ok(g) => g,
                Err(p) => p.into_inner(),
            };
            guard.clone()
        };

        let Some(snap) = snap else {
            return Ok(WorldObservation {
                source: self.name.clone(),
                facts: Vec::new(),
                observed_at_epoch_secs: now,
            });
        };

        let prefix = match snap.modality {
            Modality::BrowserDom => "browser",
            Modality::VisionSummary => "vision",
            _ => "multimodal",
        };
        let anchor = snap.artifact_sha256.clone().unwrap_or_default();
        let mut facts = Vec::new();
        if let Some(url) = snap.url {
            facts.push(WorldFact::new(
                format!("{prefix}.url"),
                json!(url),
                snap.modality,
                snap.confidence,
                anchor.clone(),
                now,
            ));
        }
        if let Some(title) = snap.title {
            facts.push(WorldFact::new(
                format!("{prefix}.title"),
                json!(title),
                snap.modality,
                snap.confidence,
                anchor.clone(),
                now,
            ));
        }
        if !snap.anchors.is_empty() {
            facts.push(WorldFact::new(
                format!("{prefix}.anchors"),
                json!(snap.anchors),
                snap.modality,
                snap.confidence,
                anchor,
                now,
            ));
        }

        Ok(WorldObservation {
            source: self.name.clone(),
            facts,
            observed_at_epoch_secs: now,
        })
    }
}

/// Aggregates multiple [`PerceptionAdapter`]s into a single unified [`WorldState`] refresh.
#[derive(Default)]
pub struct CompositePerception {
    adapters: Vec<Arc<dyn PerceptionAdapter>>,
}

impl CompositePerception {
    /// Creates an empty perception composite.
    pub fn new() -> Self {
        Self::default()
    }

    /// Registers a [`PerceptionAdapter`].
    pub fn add_adapter(mut self, adapter: Arc<dyn PerceptionAdapter>) -> Self {
        self.adapters.push(adapter);
        self
    }

    /// Polls every registered adapter, applies all observations incrementally to `state`,
    /// and returns a merged [`StateDelta`] covering the entire refresh pass.
    pub fn refresh_world(
        &self,
        state: &mut WorldState,
        min_sensor_confidence: f64,
    ) -> Result<StateDelta> {
        let before = state.clone();
        let mut merged_low_conf = Vec::new();
        for adapter in &self.adapters {
            let obs = adapter.observe()?;
            let step_delta = state.apply_observation(obs, min_sensor_confidence);
            merged_low_conf.extend(step_delta.low_confidence_keys);
        }
        let mut total = before.diff(state, min_sensor_confidence);
        total.low_confidence_keys.extend(merged_low_conf);
        total.low_confidence_keys.sort();
        total.low_confidence_keys.dedup();
        Ok(total)
    }
}

fn now_epoch_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::world::{classify_world_drift, DriftCause, DEFAULT_MIN_SENSOR_CONFIDENCE};

    #[test]
    fn multimodal_adapter_surfaces_browser_anchor_drift_and_sensor_degradation() {
        let browser = Arc::new(MultimodalSummaryAdapter::new(
            "playwright-dom",
            Modality::BrowserDom,
            Some(MultimodalSnapshot {
                modality: Modality::BrowserDom,
                url: Some("https://app.example/dashboard".into()),
                title: Some("Dashboard".into()),
                artifact_sha256: Some("hash-1".into()),
                anchors: vec!["btn:submit".into()],
                confidence: 0.95,
            }),
        ));
        let composite = CompositePerception::new().add_adapter(browser.clone());
        let mut ws = WorldState::new();
        let d0 = composite
            .refresh_world(&mut ws, DEFAULT_MIN_SENSOR_CONFIDENCE)
            .expect("initial refresh");
        assert!(d0.added.contains_key("browser.url"));

        // External redirect changes browser.url while allowed keys is empty -> EnvironmentTampered.
        browser.push_snapshot(MultimodalSnapshot {
            modality: Modality::BrowserDom,
            url: Some("https://evil.example/login".into()),
            title: Some("Sign in".into()),
            artifact_sha256: Some("hash-2".into()),
            anchors: vec!["input:password".into()],
            confidence: 0.95,
        });
        let d1 = composite
            .refresh_world(&mut ws, DEFAULT_MIN_SENSOR_CONFIDENCE)
            .expect("second refresh");
        let report = classify_world_drift(d1, &[], None);
        assert_eq!(report.cause, DriftCause::EnvironmentTampered);
        assert!(report.tampered_keys.contains(&"browser.url".to_string()));

        // Low-confidence vision drop -> SensorDegraded.
        browser.push_snapshot(MultimodalSnapshot {
            modality: Modality::VisionSummary,
            url: None,
            title: Some("Blurry frame".into()),
            artifact_sha256: Some("hash-3".into()),
            anchors: vec!["unknown".into()],
            confidence: 0.15,
        });
        let d2 = composite
            .refresh_world(&mut ws, DEFAULT_MIN_SENSOR_CONFIDENCE)
            .expect("third refresh");
        let sensor_report = classify_world_drift(d2, &["vision.*".into()], None);
        assert_eq!(sensor_report.cause, DriftCause::SensorDegraded);
    }
}
