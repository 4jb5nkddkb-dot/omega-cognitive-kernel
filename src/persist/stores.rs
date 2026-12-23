//! Local filesystem (`FileStateStore`) and in-memory (`MemoryStateStore`) state stores.

#[allow(unused_imports)]
use crate::prelude::*;

use super::{KernelSnapshot, StateStore};
use crate::error::{OmegaError, Result};
use crate::safety::StorageLock;
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Debug, Serialize, Deserialize)]
pub(super) struct FencedFileSnapshot {
    pub(super) fencing_epoch: u64,
    pub(super) snapshot: KernelSnapshot,
}

#[cfg(test)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum FencedSaveFailpoint {
    PartialWrite,
    StorageFull,
    Flush,
    Sync,
    Rename,
    ParentSync,
    KillAfterPartialWrite,
}

#[cfg(test)]
#[derive(Debug, Clone)]
pub(super) struct FencedSaveTestControl {
    failpoint: FencedSaveFailpoint,
    ready_marker: Option<PathBuf>,
}

/// Local filesystem implementation of [`StateStore`] backed by [`KernelSnapshot::save_to`].
#[derive(Debug, Clone)]
pub struct FileStateStore {
    path: PathBuf,
    #[cfg(test)]
    test_control: Option<FencedSaveTestControl>,
}

impl FileStateStore {
    /// Creates a file-backed store that reads and writes snapshots at `path`.
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self {
            path: path.into(),
            #[cfg(test)]
            test_control: None,
        }
    }

    /// Returns the path used for the persisted snapshot.
    pub fn path(&self) -> &Path {
        &self.path
    }

    #[cfg(test)]
    pub(super) fn with_test_failure(
        path: impl Into<PathBuf>,
        failpoint: FencedSaveFailpoint,
        ready_marker: Option<PathBuf>,
    ) -> Self {
        Self {
            path: path.into(),
            test_control: Some(FencedSaveTestControl {
                failpoint,
                ready_marker,
            }),
        }
    }

    #[cfg(test)]
    fn test_failure_is(&self, failpoint: FencedSaveFailpoint) -> bool {
        self.test_control.as_ref().map(|control| control.failpoint) == Some(failpoint)
    }
}

impl StateStore for FileStateStore {
    fn load_snapshot(&self) -> Result<Option<KernelSnapshot>> {
        let fenced_path = PathBuf::from(format!("{}.fenced", self.path.display()));
        if fenced_path.exists() {
            let bytes =
                fs::read(&fenced_path).map_err(|error| OmegaError::Persist(error.to_string()))?;
            let envelope: FencedFileSnapshot = serde_json::from_slice(&bytes)
                .map_err(|error| OmegaError::Persist(format!("invalid fenced state: {error}")))?;
            return Ok(Some(envelope.snapshot));
        }
        if !self.path.exists() {
            return Ok(None);
        }
        KernelSnapshot::load_from(&self.path).map(Some)
    }

    fn save_snapshot(&self, snapshot: &KernelSnapshot) -> Result<()> {
        let fenced_path = PathBuf::from(format!("{}.fenced", self.path.display()));
        if fenced_path.exists() {
            return Err(OmegaError::Persist(
                "unconditional save is disabled for a fenced file store".to_string(),
            ));
        }
        snapshot.save_to(&self.path)
    }

    fn supports_fenced_persistence(&self) -> bool {
        true
    }

    fn save_snapshot_fenced(
        &self,
        snapshot: &KernelSnapshot,
        expected_revision: u64,
        fencing_epoch: u64,
    ) -> Result<()> {
        let lock_path = PathBuf::from(format!("{}.lock", self.path.display()));
        let _lock = StorageLock::acquire(lock_path)?;
        let current = self.load_snapshot()?;
        let current_revision = current
            .as_ref()
            .and_then(|snap| snap.adaptive_state.as_ref())
            .map(|state| state.revision)
            .unwrap_or(0);
        if current_revision != expected_revision {
            return Err(OmegaError::Persist(format!(
                "state revision conflict: expected {expected_revision}, found {current_revision}"
            )));
        }
        let fenced_path = PathBuf::from(format!("{}.fenced", self.path.display()));
        let current_epoch = if fenced_path.exists() {
            let bytes =
                fs::read(&fenced_path).map_err(|error| OmegaError::Persist(error.to_string()))?;
            let envelope: FencedFileSnapshot = serde_json::from_slice(&bytes)
                .map_err(|error| OmegaError::Persist(format!("invalid fenced state: {error}")))?;
            envelope.fencing_epoch
        } else {
            0
        };
        if current_epoch > fencing_epoch {
            return Err(OmegaError::Persist(format!(
                "state fencing conflict: requested epoch {fencing_epoch}, current epoch {current_epoch}"
            )));
        }
        let envelope = FencedFileSnapshot {
            fencing_epoch,
            snapshot: snapshot.clone(),
        };
        let temp = PathBuf::from(format!(
            "{}.{}.tmp",
            fenced_path.display(),
            crate::new_uuid()
        ));
        let result = (|| -> Result<()> {
            let mut file = crate::private_fs::open_options()
                .write(true)
                .create_new(true)
                .open(&temp)
                .map_err(|error| {
                    OmegaError::Persist(format!("fenced state temp create: {error}"))
                })?;
            use std::io::Write;
            #[cfg(test)]
            match self.test_control.as_ref().map(|control| control.failpoint) {
                Some(FencedSaveFailpoint::PartialWrite) => {
                    file.write_all(b"{").map_err(|error| {
                        OmegaError::Persist(format!("injected partial write setup: {error}"))
                    })?;
                    return Err(OmegaError::Persist(String::from(
                        "injected fenced state partial write failure",
                    )));
                }
                Some(FencedSaveFailpoint::StorageFull) => {
                    file.write_all(b"{").map_err(|error| {
                        OmegaError::Persist(format!("injected disk-full setup: {error}"))
                    })?;
                    let error =
                        std::io::Error::new(std::io::ErrorKind::StorageFull, "injected ENOSPC");
                    return Err(OmegaError::Persist(format!("fenced state write: {error}")));
                }
                Some(FencedSaveFailpoint::KillAfterPartialWrite) => {
                    file.write_all(b"{").map_err(|error| {
                        OmegaError::Persist(format!("injected kill setup write: {error}"))
                    })?;
                    file.flush().map_err(|error| {
                        OmegaError::Persist(format!("injected kill setup flush: {error}"))
                    })?;
                    let marker = self
                        .test_control
                        .as_ref()
                        .and_then(|control| control.ready_marker.as_ref())
                        .ok_or_else(|| {
                            OmegaError::Persist(String::from(
                                "kill failpoint requires a child-ready marker",
                            ))
                        })?;
                    fs::write(marker, b"ready").map_err(|error| {
                        OmegaError::Persist(format!("write kill-ready marker: {error}"))
                    })?;
                    loop {
                        std::thread::sleep(std::time::Duration::from_secs(1));
                    }
                }
                _ => {}
            }
            serde_json::to_writer(&mut file, &envelope)
                .map_err(|error| OmegaError::Persist(format!("fenced state serialize: {error}")))?;
            #[cfg(test)]
            if self.test_failure_is(FencedSaveFailpoint::Flush) {
                return Err(OmegaError::Persist(String::from(
                    "injected fenced state flush failure",
                )));
            }
            file.flush()
                .map_err(|error| OmegaError::Persist(format!("fenced state flush: {error}")))?;
            #[cfg(test)]
            if self.test_failure_is(FencedSaveFailpoint::Sync) {
                return Err(OmegaError::Persist(String::from(
                    "injected fenced state file sync failure",
                )));
            }
            file.sync_all()
                .map_err(|error| OmegaError::Persist(format!("fenced state sync: {error}")))?;
            #[cfg(test)]
            if self.test_failure_is(FencedSaveFailpoint::Rename) {
                return Err(OmegaError::Persist(String::from(
                    "injected fenced state rename failure",
                )));
            }
            fs::rename(&temp, &fenced_path).map_err(|error| {
                OmegaError::Persist(format!("fenced state atomic replace: {error}"))
            })?;
            if let Some(parent) = fenced_path.parent() {
                let dir = fs::File::open(parent).map_err(|error| {
                    OmegaError::Persist(format!("fenced state directory open: {error}"))
                })?;
                #[cfg(test)]
                if self.test_failure_is(FencedSaveFailpoint::ParentSync) {
                    return Err(OmegaError::Persist(String::from(
                        "injected fenced state parent-sync failure",
                    )));
                }
                dir.sync_all().map_err(|error| {
                    OmegaError::Persist(format!("fenced state directory sync: {error}"))
                })?;
            }
            Ok(())
        })();
        KernelSnapshot::finish_temp_write(result, &temp, |path| fs::remove_file(path))
    }
}

/// Thread-safe in-memory [`StateStore`] for tests and ephemeral runtimes.
#[derive(Debug, Default)]
pub struct MemoryStateStore {
    slot: std::sync::RwLock<Option<(KernelSnapshot, Option<u64>)>>,
}

impl MemoryStateStore {
    /// Creates an empty in-memory snapshot store.
    pub fn new() -> Self {
        Self::default()
    }
}

impl StateStore for MemoryStateStore {
    fn load_snapshot(&self) -> Result<Option<KernelSnapshot>> {
        let guard = self
            .slot
            .read()
            .map_err(|_| OmegaError::Persist(String::from("memory state store lock poisoned")))?;
        Ok(guard.as_ref().map(|(snapshot, _)| snapshot.clone()))
    }

    fn save_snapshot(&self, snapshot: &KernelSnapshot) -> Result<()> {
        let mut guard = self
            .slot
            .write()
            .map_err(|_| OmegaError::Persist(String::from("memory state store lock poisoned")))?;
        if guard.as_ref().is_some_and(|(_, epoch)| epoch.is_some()) {
            return Err(OmegaError::Persist(
                "unconditional save is disabled for a fenced memory store".to_string(),
            ));
        }
        *guard = Some((snapshot.clone(), None));
        Ok(())
    }

    fn supports_fenced_persistence(&self) -> bool {
        true
    }

    fn save_snapshot_fenced(
        &self,
        snapshot: &KernelSnapshot,
        expected_revision: u64,
        fencing_epoch: u64,
    ) -> Result<()> {
        let mut guard = self
            .slot
            .write()
            .map_err(|_| OmegaError::Persist(String::from("memory state store lock poisoned")))?;
        let current_revision = guard
            .as_ref()
            .and_then(|(snapshot, _)| snapshot.adaptive_state.as_ref())
            .map(|state| state.revision)
            .unwrap_or(0);
        if current_revision != expected_revision {
            return Err(OmegaError::Persist(format!(
                "state revision conflict: expected {expected_revision}, found {current_revision}"
            )));
        }
        if let Some((_, Some(current_epoch))) = guard.as_ref() {
            if *current_epoch > fencing_epoch {
                return Err(OmegaError::Persist(format!(
                    "state fencing conflict: requested epoch {fencing_epoch}, current epoch {current_epoch}"
                )));
            }
        }
        *guard = Some((snapshot.clone(), Some(fencing_epoch)));
        Ok(())
    }
}
