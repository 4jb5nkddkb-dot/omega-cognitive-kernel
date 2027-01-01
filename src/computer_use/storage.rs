//! Anchor fingerprinting, fail-closed file kill switch, and persistent Alaya macro store.

use std::fs::File;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;

use crate::dual_brain::{AlayaMacroSnapshot, AlayaMacroStore};

/// Computes a deterministic 64-bit FNV-1a hex fingerprint for structured anchor states.
pub fn fingerprint_hex(bytes: &[u8]) -> String {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for &b in bytes {
        hash ^= u64::from(b);
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    }
    format!("{hash:016x}")
}

/// Fail-closed emergency kill switch backed by an in-process atomic flag and an optional file path.
///
/// Creating the configured file on disk (or calling [`FileKillSwitch::trip`]) immediately halts
/// [`DualBrainRunner`] before any further target execution occurs.
#[derive(Debug, Clone)]
pub struct FileKillSwitch {
    path: Option<PathBuf>,
    tripped: Arc<AtomicBool>,
}

impl Default for FileKillSwitch {
    fn default() -> Self {
        Self::new(None)
    }
}

impl FileKillSwitch {
    /// Creates a new kill switch optionally watching `path` on disk.
    pub fn new(path: Option<PathBuf>) -> Self {
        Self {
            path,
            tripped: Arc::new(AtomicBool::new(false)),
        }
    }

    /// Trips the in-process kill switch immediately.
    pub fn trip(&self) {
        self.tripped.store(true, Ordering::SeqCst);
    }

    /// Resets the in-process kill switch flag (does not delete any kill-switch file on disk).
    pub fn reset_in_memory(&self) {
        self.tripped.store(false, Ordering::SeqCst);
    }

    /// Checks whether the kill switch is engaged, returning a human-readable halt reason if so.
    pub fn check(&self) -> Option<String> {
        if self.tripped.load(Ordering::SeqCst) {
            return Some("in_memory_kill_switch_tripped".to_string());
        }
        if let Some(ref p) = self.path {
            if p.exists() {
                let first_line = std::fs::read_to_string(p)
                    .ok()
                    .and_then(|s| s.lines().next().map(str::trim).map(str::to_string))
                    .filter(|s| !s.is_empty())
                    .unwrap_or_else(|| "kill_switch_file_present".to_string());
                return Some(first_line);
            }
        }
        None
    }
}

/// Maximum allowed on-disk byte size for an Alaya macro store JSON file (4 MiB).
pub const MAX_ALAYA_MACRO_FILE_BYTES: u64 = 4 * 1024 * 1024;

static ALAYA_TMP_SEQ: AtomicU64 = AtomicU64::new(0);

pub(super) fn current_epoch_secs() -> u64 {
    u64::try_from(crate::types::UtcTimestamp::now().timestamp()).unwrap_or(0)
}

/// Durable, atomic file-backed persistence for [`AlayaMacroStore`] (`v4.1.0` Phase 1).
///
/// Writes snapshots via unique temp-file (`0o600` on Unix) + `sync_all` + atomic rename,
/// enforces a bounded read cap ([`MAX_ALAYA_MACRO_FILE_BYTES`]), and validates loaded
/// snapshots fail-closed via [`AlayaMacroStore::from_snapshot`] so tampered or
/// destructive macros can never be loaded from disk.
#[derive(Debug, Clone)]
pub struct FileAlayaMacroStore {
    path: PathBuf,
}

impl FileAlayaMacroStore {
    /// Creates a file-backed Alaya macro store targeting `path`.
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self { path: path.into() }
    }

    /// Returns the underlying file path.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Loads and fail-closed validates an [`AlayaMacroStore`] from disk.
    ///
    /// Returns an empty store if the file does not exist yet. Rejects files exceeding
    /// [`MAX_ALAYA_MACRO_FILE_BYTES`] to prevent unbounded memory allocation.
    pub fn load(&self) -> Result<AlayaMacroStore, String> {
        if !self.path.exists() {
            return Ok(AlayaMacroStore::new());
        }
        let meta = std::fs::metadata(&self.path)
            .map_err(|e| format!("stat alaya macro store '{}': {e}", self.path.display()))?;
        if meta.len() > MAX_ALAYA_MACRO_FILE_BYTES {
            return Err(format!(
                "alaya macro store '{}' exceeds max size ({} > {} bytes)",
                self.path.display(),
                meta.len(),
                MAX_ALAYA_MACRO_FILE_BYTES
            ));
        }
        let f = File::open(&self.path)
            .map_err(|e| format!("open alaya macro store '{}': {e}", self.path.display()))?;
        let mut buf = Vec::new();
        f.take(MAX_ALAYA_MACRO_FILE_BYTES + 1)
            .read_to_end(&mut buf)
            .map_err(|e| format!("read alaya macro store '{}': {e}", self.path.display()))?;
        if buf.len() as u64 > MAX_ALAYA_MACRO_FILE_BYTES {
            return Err(format!(
                "alaya macro store '{}' exceeded max size ({} bytes) while reading",
                self.path.display(),
                MAX_ALAYA_MACRO_FILE_BYTES
            ));
        }
        let snap: AlayaMacroSnapshot = serde_json::from_slice(&buf)
            .map_err(|e| format!("parse alaya macro store '{}': {e}", self.path.display()))?;
        AlayaMacroStore::from_snapshot(snap).map_err(|e| {
            format!(
                "fail-closed validation rejected alaya macro store '{}': {e}",
                self.path.display()
            )
        })
    }

    /// Atomically persists `store` to disk (write unique temp file -> `sync_all` -> rename).
    pub fn save(&self, store: &AlayaMacroStore) -> Result<(), String> {
        if let Some(parent) = self.path.parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent).map_err(|e| {
                    format!("create alaya macro parent dir '{}': {e}", parent.display())
                })?;
            }
        }
        let snap = store.export_snapshot();
        let bytes = serde_json::to_vec_pretty(&snap)
            .map_err(|e| format!("serialize alaya macro snapshot: {e}"))?;
        let seq = ALAYA_TMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let mut tmp_os = self.path.as_os_str().to_os_string();
        tmp_os.push(format!(".tmp.{}.{seq}", std::process::id()));
        let tmp_path = PathBuf::from(tmp_os);
        {
            let mut f = File::create(&tmp_path)
                .map_err(|e| format!("create temp alaya file '{}': {e}", tmp_path.display()))?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                f.set_permissions(std::fs::Permissions::from_mode(0o600))
                    .map_err(|e| {
                        format!(
                            "set permissions on temp alaya file '{}': {e}",
                            tmp_path.display()
                        )
                    })?;
            }
            f.write_all(&bytes)
                .map_err(|e| format!("write temp alaya file '{}': {e}", tmp_path.display()))?;
            f.sync_all()
                .map_err(|e| format!("fsync temp alaya file '{}': {e}", tmp_path.display()))?;
        }
        std::fs::rename(&tmp_path, &self.path).map_err(|e| {
            let _ = std::fs::remove_file(&tmp_path);
            format!(
                "atomic rename alaya macro store '{}' -> '{}': {e}",
                tmp_path.display(),
                self.path.display()
            )
        })
    }
}
