//! Filesystem and directory snapshot observers (sync and async).

#[cfg(feature = "async")]
use super::AsyncObserver;
use super::Observer;
use crate::error::{OmegaError, Result};
use crate::types::{Modality, Observation};
#[cfg(feature = "async")]
use std::future::Future;
use std::path::{Path, PathBuf};

/// Reads a single JSON (or plain-text) file on each observe call.
#[cfg(feature = "std")]
pub struct FileObserver {
    path: PathBuf,
    step_counter: u64,
}

#[cfg(feature = "std")]
impl FileObserver {
    /// Creates a new value of this type.
    pub fn new(path: impl AsRef<Path>) -> Self {
        Self {
            path: path.as_ref().to_path_buf(),
            step_counter: 0,
        }
    }
}

#[cfg(feature = "std")]
impl Observer for FileObserver {
    fn observe(&mut self) -> Result<Vec<Observation>> {
        self.step_counter += 1;
        let raw = std::fs::read_to_string(&self.path).map_err(|e| {
            OmegaError::ExecutionBlocked(format!(
                "FileObserver failed to read {}: {e}",
                self.path.display()
            ))
        })?;

        let content = serde_json::from_str::<serde_json::Value>(&raw).unwrap_or_else(|_| {
            serde_json::json!({
                "raw": raw,
                "step": self.step_counter
            })
        });

        Ok(vec![Observation {
            timestamp: crate::now_utc(),
            modality: Modality::Structured,
            content,
            confidence: 0.9,
            source: format!("file:{}", self.path.display()),
        }])
    }
}

/// Snapshot of a directory: file names, sizes, modified times.
///
/// Offline-friendly monitoring adapter — good for log folders or drop directories.
#[cfg(feature = "std")]
pub struct DirSnapshotObserver {
    path: PathBuf,
    step_counter: u64,
    max_entries: usize,
}

#[cfg(feature = "std")]
impl DirSnapshotObserver {
    /// Creates a new value of this type.
    pub fn new(path: impl AsRef<Path>) -> Self {
        Self {
            path: path.as_ref().to_path_buf(),
            step_counter: 0,
            max_entries: 64,
        }
    }

    /// Performs maximum entries for this type.
    pub fn max_entries(mut self, n: usize) -> Self {
        self.max_entries = n.max(1);
        self
    }
}

#[cfg(feature = "std")]
impl Observer for DirSnapshotObserver {
    fn observe(&mut self) -> Result<Vec<Observation>> {
        self.step_counter += 1;
        let rd = std::fs::read_dir(&self.path).map_err(|e| {
            OmegaError::ExecutionBlocked(format!(
                "DirSnapshotObserver {}: {e}",
                self.path.display()
            ))
        })?;

        let mut entries = Vec::new();
        for ent in rd.flatten().take(self.max_entries) {
            let meta = ent.metadata().ok();
            let modified = meta.as_ref().and_then(|m| m.modified().ok()).and_then(|t| {
                t.duration_since(std::time::UNIX_EPOCH)
                    .ok()
                    .map(|d| d.as_secs())
            });
            entries.push(serde_json::json!({
                "name": ent.file_name().to_string_lossy(),
                "is_dir": meta.as_ref().map(|m| m.is_dir()).unwrap_or(false),
                "len": meta.as_ref().map(|m| m.len()).unwrap_or(0),
                "modified_unix": modified,
            }));
        }

        Ok(vec![Observation {
            timestamp: crate::now_utc(),
            modality: Modality::Structured,
            content: serde_json::json!({
                "step": self.step_counter,
                "dir": self.path.display().to_string(),
                "entry_count": entries.len(),
                "entries": entries,
            }),
            confidence: 0.92,
            source: format!("dir:{}", self.path.display()),
        }])
    }
}

/// Async file observer using tokio's async filesystem.
#[cfg(all(feature = "std", feature = "async"))]
#[cfg_attr(docsrs, doc(cfg(all(feature = "std", feature = "async"))))]
pub struct AsyncFileObserver {
    path: PathBuf,
    step_counter: u64,
}

#[cfg(all(feature = "std", feature = "async"))]
#[cfg_attr(docsrs, doc(cfg(all(feature = "std", feature = "async"))))]
impl AsyncFileObserver {
    /// Creates a new value of this type.
    pub fn new(path: impl AsRef<Path>) -> Self {
        Self {
            path: path.as_ref().to_path_buf(),
            step_counter: 0,
        }
    }
}

#[cfg(all(feature = "std", feature = "async"))]
#[cfg_attr(docsrs, doc(cfg(all(feature = "std", feature = "async"))))]
impl AsyncObserver for AsyncFileObserver {
    fn observe_async(&mut self) -> impl Future<Output = Result<Vec<Observation>>> + Send {
        let path = self.path.clone();
        self.step_counter += 1;
        let step = self.step_counter;
        async move {
            let raw = tokio::fs::read_to_string(&path).await.map_err(|e| {
                OmegaError::ExecutionBlocked(format!(
                    "AsyncFileObserver failed to read {}: {e}",
                    path.display()
                ))
            })?;

            let content = serde_json::from_str::<serde_json::Value>(&raw).unwrap_or_else(|_| {
                serde_json::json!({
                    "raw": raw,
                    "step": step
                })
            });

            Ok(vec![Observation {
                timestamp: crate::now_utc(),
                modality: Modality::Structured,
                content,
                confidence: 0.9,
                source: format!("async_file:{}", path.display()),
            }])
        }
    }
}

/// Async directory snapshot observer using tokio's async filesystem.
#[cfg(all(feature = "std", feature = "async"))]
#[cfg_attr(docsrs, doc(cfg(all(feature = "std", feature = "async"))))]
pub struct AsyncDirSnapshotObserver {
    path: PathBuf,
    step_counter: u64,
    max_entries: usize,
}

#[cfg(all(feature = "std", feature = "async"))]
#[cfg_attr(docsrs, doc(cfg(all(feature = "std", feature = "async"))))]
impl AsyncDirSnapshotObserver {
    /// Creates a new value of this type.
    pub fn new(path: impl AsRef<Path>) -> Self {
        Self {
            path: path.as_ref().to_path_buf(),
            step_counter: 0,
            max_entries: 64,
        }
    }

    /// Performs maximum entries for this type.
    pub fn max_entries(mut self, n: usize) -> Self {
        self.max_entries = n.max(1);
        self
    }
}

#[cfg(all(feature = "std", feature = "async"))]
#[cfg_attr(docsrs, doc(cfg(all(feature = "std", feature = "async"))))]
impl AsyncObserver for AsyncDirSnapshotObserver {
    fn observe_async(&mut self) -> impl Future<Output = Result<Vec<Observation>>> + Send {
        let path = self.path.clone();
        self.step_counter += 1;
        let step = self.step_counter;
        let max_entries = self.max_entries;
        async move {
            let mut rd = tokio::fs::read_dir(&path).await.map_err(|e| {
                OmegaError::ExecutionBlocked(format!(
                    "AsyncDirSnapshotObserver {}: {e}",
                    path.display()
                ))
            })?;

            let mut entries = Vec::new();
            while let Some(ent) = rd.next_entry().await.map_err(|e| {
                OmegaError::ExecutionBlocked(format!("AsyncDirSnapshotObserver read entry: {e}"))
            })? {
                if entries.len() >= max_entries {
                    break;
                }
                let meta = ent.metadata().await.ok();
                let modified = meta.as_ref().and_then(|m| m.modified().ok()).and_then(|t| {
                    t.duration_since(std::time::UNIX_EPOCH)
                        .ok()
                        .map(|d| d.as_secs())
                });
                entries.push(serde_json::json!({
                    "name": ent.file_name().to_string_lossy(),
                    "is_dir": meta.as_ref().map(|m| m.is_dir()).unwrap_or(false),
                    "len": meta.as_ref().map(|m| m.len()).unwrap_or(0),
                    "modified_unix": modified,
                }));
            }

            Ok(vec![Observation {
                timestamp: crate::now_utc(),
                modality: Modality::Structured,
                content: serde_json::json!({
                    "step": step,
                    "dir": path.display().to_string(),
                    "entry_count": entries.len(),
                    "entries": entries,
                }),
                confidence: 0.92,
                source: format!("async_dir:{}", path.display()),
            }])
        }
    }
}
