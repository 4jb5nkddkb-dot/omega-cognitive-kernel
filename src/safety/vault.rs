#[allow(unused_imports)]
use crate::prelude::*;

use std::fs;
#[cfg(any(unix, windows))]
use std::fs::OpenOptions;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

use chacha20poly1305::aead::{Aead, KeyInit, Payload};
use chacha20poly1305::{XChaCha20Poly1305, XNonce};

use crate::error::{OmegaError, Result};

use super::crypto::{ct_eq, hmac_sha256, pbkdf2_hmac_sha256};

const VAULT_MAGIC: &[u8; 8] = b"OMEGAVLT";
const LEGACY_VERSION: u8 = 1;
const V2_VERSION: u8 = 2;
const CURRENT_VERSION: u8 = 3;
const VERSION_HEADER_LEN: usize = 8 + 1;
const XNONCE_LEN: usize = 24;
const V2_HEADER_LEN: usize = VERSION_HEADER_LEN + XNONCE_LEN;
const V3_ITERATIONS_LEN: usize = 4;
const V3_SALT_LEN: usize = 16;
const V3_SALT_START: usize = VERSION_HEADER_LEN + V3_ITERATIONS_LEN;
const V3_NONCE_START: usize = V3_SALT_START + V3_SALT_LEN;
const V3_HEADER_LEN: usize = V3_NONCE_START + XNONCE_LEN;
const LEGACY_NONCE_LEN: usize = 16;
const LEGACY_HEADER_LEN: usize = VERSION_HEADER_LEN + LEGACY_NONCE_LEN;
const LEGACY_TAG_LEN: usize = 32;
const AEAD_TAG_LEN: usize = 16;

/// Legacy PBKDF2 floor preserved for decrypting version-1 and version-2 blobs.
const LEGACY_MIN_KDF_ITERATIONS: u32 = 10_000;
/// Minimum PBKDF2-HMAC-SHA256 iterations accepted for version-3 blobs.
pub const MIN_V3_KDF_ITERATIONS: u32 = 100_000;
/// Default PBKDF2-HMAC-SHA256 iterations used when sealing version-3 blobs.
pub const DEFAULT_V3_KDF_ITERATIONS: u32 = 210_000;
/// Maximum PBKDF2-HMAC-SHA256 iterations accepted for version-3 blobs (bounds KDF CPU work).
pub const MAX_V3_KDF_ITERATIONS: u32 = 2_000_000;

fn zeroize_bytes(bytes: &mut [u8]) {
    for b in bytes.iter_mut() {
        *b = 0;
    }
    core::hint::black_box(bytes);
}

#[derive(Clone)]
struct LegacyKeys {
    v2_aead_key: [u8; 32],
    v1_enc_key: [u8; 32],
    v1_mac_key: [u8; 32],
}

impl Drop for LegacyKeys {
    fn drop(&mut self) {
        zeroize_bytes(&mut self.v2_aead_key);
        zeroize_bytes(&mut self.v1_enc_key);
        zeroize_bytes(&mut self.v1_mac_key);
    }
}

#[derive(Clone)]
struct V3KeySlot {
    salt: [u8; V3_SALT_LEN],
    iterations: u32,
    aead_key: [u8; 32],
}

impl Drop for V3KeySlot {
    fn drop(&mut self) {
        zeroize_bytes(&mut self.aead_key);
    }
}

/// Authenticated encrypted storage for Vault payloads.
///
/// New blobs use XChaCha20-Poly1305 (format version 3) with a CSPRNG salt,
/// domain-separated PBKDF2-HMAC-SHA256 (>= 100,000 iterations, default 210,000),
/// and a per-blob random nonce, all authenticated as AAD. Version-1 and
/// version-2 blobs are accepted for read-only migration.
pub struct Vault {
    secret: Vec<u8>,
    domain_salt: Vec<u8>,
    legacy_iterations: u32,
    v3_iterations: u32,
    write_slot: OnceLock<V3KeySlot>,
    last_read_slot: Mutex<Option<V3KeySlot>>,
    legacy_keys: OnceLock<LegacyKeys>,
}

impl std::fmt::Debug for Vault {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Vault")
            .field("version", &CURRENT_VERSION)
            .field("v3_iterations", &self.v3_iterations)
            .finish_non_exhaustive()
    }
}

impl Clone for Vault {
    fn clone(&self) -> Self {
        let write_slot = OnceLock::new();
        if let Some(slot) = self.write_slot.get() {
            let _ = write_slot.set(slot.clone());
        }
        let cached_read = self
            .last_read_slot
            .lock()
            .ok()
            .and_then(|guard| guard.clone());
        let legacy_keys = OnceLock::new();
        if let Some(keys) = self.legacy_keys.get() {
            let _ = legacy_keys.set(keys.clone());
        }
        Self {
            secret: self.secret.clone(),
            domain_salt: self.domain_salt.clone(),
            legacy_iterations: self.legacy_iterations,
            v3_iterations: self.v3_iterations,
            write_slot,
            last_read_slot: Mutex::new(cached_read),
            legacy_keys,
        }
    }
}

impl Drop for Vault {
    fn drop(&mut self) {
        zeroize_bytes(&mut self.secret);
    }
}

impl Vault {
    /// Creates a value from secret.
    ///
    /// `salt` acts as the domain-separation context (and legacy v1/v2 salt).
    /// Newly sealed v3 blobs combine `salt` with a CSPRNG per-vault random salt
    /// and at least [`MIN_V3_KDF_ITERATIONS`] PBKDF2-HMAC-SHA256 iterations
    /// (defaulting to [`DEFAULT_V3_KDF_ITERATIONS`] when `iterations` is below
    /// that floor). Legacy v1/v2 blobs remain readable using `iterations.max(10_000)`.
    pub fn from_secret(secret: &str, salt: &[u8], iterations: u32) -> Result<Self> {
        if secret.len() < 16 {
            return Err(OmegaError::Config(
                "vault secret must be at least 16 bytes".into(),
            ));
        }
        if iterations > MAX_V3_KDF_ITERATIONS {
            return Err(OmegaError::Config(format!(
                "vault KDF iterations exceed maximum ({MAX_V3_KDF_ITERATIONS})"
            )));
        }
        let legacy_iterations = iterations.max(LEGACY_MIN_KDF_ITERATIONS);
        let v3_iterations = if iterations >= MIN_V3_KDF_ITERATIONS {
            iterations
        } else {
            DEFAULT_V3_KDF_ITERATIONS
        };
        Ok(Self {
            secret: secret.as_bytes().to_vec(),
            domain_salt: salt.to_vec(),
            legacy_iterations,
            v3_iterations,
            write_slot: OnceLock::new(),
            last_read_slot: Mutex::new(None),
            legacy_keys: OnceLock::new(),
        })
    }

    fn legacy_keys(&self) -> &LegacyKeys {
        self.legacy_keys.get_or_init(|| {
            let mut master =
                pbkdf2_hmac_sha256(&self.secret, &self.domain_salt, self.legacy_iterations);
            let v2_aead_key = hmac_sha256(&master, b"omega-vault-aead-xchacha20poly1305-v2");
            let v1_enc_key = hmac_sha256(&master, b"omega-vault-enc-v1");
            let v1_mac_key = hmac_sha256(&master, b"omega-vault-mac-v1");
            zeroize_bytes(&mut master);
            LegacyKeys {
                v2_aead_key,
                v1_enc_key,
                v1_mac_key,
            }
        })
    }

    fn derive_v3_key(&self, blob_salt: &[u8; V3_SALT_LEN], iterations: u32) -> [u8; 32] {
        let mut kdf_salt = Vec::with_capacity(self.domain_salt.len() + 1 + blob_salt.len());
        kdf_salt.extend_from_slice(&self.domain_salt);
        kdf_salt.push(0x00);
        kdf_salt.extend_from_slice(blob_salt);
        let mut master = pbkdf2_hmac_sha256(&self.secret, &kdf_salt, iterations);
        let aead_key = hmac_sha256(&master, b"omega-vault-aead-xchacha20poly1305-v3");
        zeroize_bytes(&mut master);
        aead_key
    }

    fn write_slot(&self) -> Result<V3KeySlot> {
        if let Some(existing) = self.write_slot.get() {
            return Ok(existing.clone());
        }
        let mut salt = [0u8; V3_SALT_LEN];
        getrandom::getrandom(&mut salt).map_err(|error| {
            OmegaError::Persist(format!("vault salt generation failed: {error}"))
        })?;
        let aead_key = self.derive_v3_key(&salt, self.v3_iterations);
        let fresh = V3KeySlot {
            salt,
            iterations: self.v3_iterations,
            aead_key,
        };
        let _ = self.write_slot.set(fresh.clone());
        Ok(self.write_slot.get().cloned().unwrap_or(fresh))
    }

    /// Encrypts plaintext and returns a version-3 blob containing its KDF
    /// parameters, random salt, and random nonce. Both salt and nonce are
    /// generated by the operating system CSPRNG and never supplied by the caller.
    pub fn seal(&self, plaintext: &[u8]) -> Result<Vec<u8>> {
        let slot = self.write_slot()?;
        let mut nonce = [0u8; XNONCE_LEN];
        getrandom::getrandom(&mut nonce).map_err(|error| {
            OmegaError::Persist(format!("vault nonce generation failed: {error}"))
        })?;

        let mut header = Vec::with_capacity(V3_HEADER_LEN);
        header.extend_from_slice(VAULT_MAGIC);
        header.push(CURRENT_VERSION);
        header.extend_from_slice(&slot.iterations.to_be_bytes());
        header.extend_from_slice(&slot.salt);
        header.extend_from_slice(&nonce);

        let cipher = XChaCha20Poly1305::new_from_slice(&slot.aead_key)
            .map_err(|_| OmegaError::Persist("invalid vault encryption key".into()))?;
        let ciphertext = cipher
            .encrypt(
                (&nonce).into(),
                Payload {
                    msg: plaintext,
                    aad: &header,
                },
            )
            .map_err(|_| OmegaError::Persist("vault encryption failed".into()))?;

        header.extend_from_slice(&ciphertext);
        Ok(header)
    }

    /// Opens a version-3 blob or a legacy version-1 / version-2 blob.
    ///
    /// Versions 1 and 2 are read-only compatibility support for migration. All
    /// calls to `seal` and `save_sealed` produce version 3.
    pub fn open(&self, blob: &[u8]) -> Result<Vec<u8>> {
        if blob.len() < VERSION_HEADER_LEN {
            return Err(OmegaError::Persist("vault blob truncated".into()));
        }
        if &blob[..8] != VAULT_MAGIC {
            return Err(OmegaError::Persist("invalid vault header".into()));
        }

        match blob[8] {
            LEGACY_VERSION => self.open_legacy_v1(blob),
            V2_VERSION => self.open_v2(blob),
            CURRENT_VERSION => self.open_v3(blob),
            _ => Err(OmegaError::Persist("unsupported vault version".into())),
        }
    }

    fn open_v3(&self, blob: &[u8]) -> Result<Vec<u8>> {
        if blob.len() < V3_HEADER_LEN + AEAD_TAG_LEN {
            return Err(OmegaError::Persist("vault blob truncated".into()));
        }
        let iter_bytes: [u8; 4] = blob[VERSION_HEADER_LEN..V3_SALT_START]
            .try_into()
            .map_err(|_| OmegaError::Persist("invalid vault KDF iteration header".into()))?;
        let iterations = u32::from_be_bytes(iter_bytes);
        if !(MIN_V3_KDF_ITERATIONS..=MAX_V3_KDF_ITERATIONS).contains(&iterations) {
            return Err(OmegaError::Persist(format!(
                "unsupported vault KDF iteration count: {iterations}"
            )));
        }
        let salt: [u8; V3_SALT_LEN] = blob[V3_SALT_START..V3_NONCE_START]
            .try_into()
            .map_err(|_| OmegaError::Persist("invalid vault salt length".into()))?;
        let nonce = <&XNonce>::try_from(&blob[V3_NONCE_START..V3_HEADER_LEN])
            .map_err(|_| OmegaError::Persist("invalid vault nonce length".into()))?;

        let (mut aead_key, from_cache) = if let Some(slot) = self
            .write_slot
            .get()
            .filter(|s| s.salt == salt && s.iterations == iterations)
        {
            (slot.aead_key, true)
        } else if let Some(slot) = self
            .last_read_slot
            .lock()
            .ok()
            .and_then(|g| g.clone())
            .filter(|s| s.salt == salt && s.iterations == iterations)
        {
            (slot.aead_key, true)
        } else {
            (self.derive_v3_key(&salt, iterations), false)
        };

        let cipher = XChaCha20Poly1305::new_from_slice(&aead_key)
            .map_err(|_| OmegaError::Persist("invalid vault encryption key".into()))?;
        let result = cipher
            .decrypt(
                nonce,
                Payload {
                    msg: &blob[V3_HEADER_LEN..],
                    aad: &blob[..V3_HEADER_LEN],
                },
            )
            .map_err(|_| OmegaError::Persist("vault AEAD authentication failed".into()));

        if result.is_ok() && !from_cache {
            if let Ok(mut guard) = self.last_read_slot.lock() {
                *guard = Some(V3KeySlot {
                    salt,
                    iterations,
                    aead_key,
                });
            }
        }
        zeroize_bytes(&mut aead_key);
        result
    }

    fn open_v2(&self, blob: &[u8]) -> Result<Vec<u8>> {
        if blob.len() < V2_HEADER_LEN + AEAD_TAG_LEN {
            return Err(OmegaError::Persist("vault blob truncated".into()));
        }
        let nonce = <&XNonce>::try_from(&blob[VERSION_HEADER_LEN..V2_HEADER_LEN])
            .map_err(|_| OmegaError::Persist("invalid vault nonce length".into()))?;
        let cipher = XChaCha20Poly1305::new_from_slice(&self.legacy_keys().v2_aead_key)
            .map_err(|_| OmegaError::Persist("invalid vault encryption key".into()))?;
        cipher
            .decrypt(
                nonce,
                Payload {
                    msg: &blob[V2_HEADER_LEN..],
                    aad: &blob[..V2_HEADER_LEN],
                },
            )
            .map_err(|_| OmegaError::Persist("vault AEAD authentication failed".into()))
    }

    fn open_legacy_v1(&self, blob: &[u8]) -> Result<Vec<u8>> {
        if blob.len() < LEGACY_HEADER_LEN + LEGACY_TAG_LEN {
            return Err(OmegaError::Persist("legacy vault blob truncated".into()));
        }
        let split = blob.len() - LEGACY_TAG_LEN;
        let (body, tag) = blob.split_at(split);
        let expected_tag = hmac_sha256(&self.legacy_keys().v1_mac_key, body);
        if !ct_eq(tag, &expected_tag) {
            return Err(OmegaError::Persist(
                "legacy vault MAC verification failed".into(),
            ));
        }

        let nonce: &[u8; LEGACY_NONCE_LEN] = body[VERSION_HEADER_LEN..LEGACY_HEADER_LEN]
            .try_into()
            .map_err(|_| OmegaError::Persist("invalid legacy vault nonce length".into()))?;
        Ok(self.legacy_keystream_xor(nonce, &body[LEGACY_HEADER_LEN..]))
    }

    // Kept only for decrypting authenticated v1 blobs. New encryption must use
    // the AEAD implementation above.
    fn legacy_keystream_xor(&self, nonce: &[u8; LEGACY_NONCE_LEN], data: &[u8]) -> Vec<u8> {
        let legacy_enc_key = &self.legacy_keys().v1_enc_key;
        let mut out = Vec::with_capacity(data.len());
        let mut counter: u32 = 0;
        for chunk in data.chunks(32) {
            let mut input = [0u8; LEGACY_NONCE_LEN + 4];
            input[..LEGACY_NONCE_LEN].copy_from_slice(nonce);
            input[LEGACY_NONCE_LEN..].copy_from_slice(&counter.to_be_bytes());
            let block = hmac_sha256(legacy_enc_key, &input);
            for (byte, key_byte) in chunk.iter().zip(block.iter()) {
                out.push(*byte ^ *key_byte);
            }
            counter = counter.wrapping_add(1);
        }
        out
    }

    /// Saves sealed.
    pub fn save_sealed(&self, path: &Path, plaintext: &[u8]) -> Result<()> {
        let blob = self.seal(plaintext)?;
        write_blob_atomically(path, &blob)
    }

    /// Loads sealed.
    pub fn load_sealed(&self, path: &Path) -> Result<Vec<u8>> {
        let blob = fs::read(path).map_err(|e| OmegaError::Persist(e.to_string()))?;
        self.open(&blob)
    }
}

fn sync_parent_dir(parent: &Path) -> Result<()> {
    #[cfg(unix)]
    {
        let dir = fs::File::open(parent)
            .map_err(|e| OmegaError::Persist(format!("vault directory open: {e}")))?;
        dir.sync_all()
            .map_err(|e| OmegaError::Persist(format!("vault directory sync: {e}")))?;
    }
    #[cfg(not(unix))]
    {
        let _ = parent;
    }
    Ok(())
}

fn write_blob_atomically(path: &Path, blob: &[u8]) -> Result<()> {
    write_blob_atomically_with(path, blob, |from, to| fs::rename(from, to))
}

fn write_blob_atomically_with<F>(path: &Path, blob: &[u8], replace: F) -> Result<()>
where
    F: FnOnce(&Path, &Path) -> std::io::Result<()>,
{
    let parent = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    crate::private_fs::create_dir_all(parent)
        .map_err(|e| OmegaError::Persist(format!("vault directory create: {e}")))?;
    let file_name = path
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or_else(|| OmegaError::Persist(format!("invalid vault path: {}", path.display())))?;
    let temp_path = parent.join(format!(".{file_name}.{}.tmp", crate::new_uuid()));

    let result = (|| -> Result<()> {
        use std::io::Write;
        let mut file = crate::private_fs::open_options()
            .write(true)
            .create_new(true)
            .open(&temp_path)
            .map_err(|e| OmegaError::Persist(format!("vault temp create: {e}")))?;
        file.write_all(blob)
            .and_then(|()| file.sync_all())
            .map_err(|e| OmegaError::Persist(format!("vault temp write: {e}")))?;
        replace(&temp_path, path)
            .map_err(|e| OmegaError::Persist(format!("vault atomic replace: {e}")))?;
        sync_parent_dir(parent)?;
        Ok(())
    })();
    if result.is_err() {
        let _ = fs::remove_file(&temp_path);
    }
    result
}

/// A cross-process advisory lock on a stable lock-file path.
///
/// Cooperating processes must lock the same path. The file is intentionally
/// retained after the guard is dropped; the operating system releases the
/// advisory lock when its handle closes or the owning process terminates.
#[derive(Debug)]
pub struct StorageLock {
    #[cfg(any(unix, windows))]
    _file: std::fs::File,
}

impl StorageLock {
    /// Performs acquire for this type.
    pub fn acquire(lock_path: impl Into<PathBuf>) -> Result<Self> {
        let lock_path = lock_path.into();
        if let Some(parent) = lock_path
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty())
        {
            fs::create_dir_all(parent).map_err(|e| OmegaError::Persist(e.to_string()))?;
        }

        #[cfg(any(unix, windows))]
        {
            use fs2::FileExt;

            let file = OpenOptions::new()
                .read(true)
                .write(true)
                .create(true)
                .truncate(false)
                .open(&lock_path)
                .map_err(|e| OmegaError::Persist(format!("storage lock open failed: {e}")))?;
            match file.try_lock_exclusive() {
                Ok(()) => Ok(Self { _file: file }),
                Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => Err(
                    OmegaError::ExecutionBlocked(format!("storage lock busy: {error}")),
                ),
                Err(error) => Err(OmegaError::Persist(format!(
                    "storage lock acquire failed: {error}"
                ))),
            }
        }

        #[cfg(not(any(unix, windows)))]
        {
            let _ = lock_path;
            Err(OmegaError::ExecutionBlocked(
                "storage locking is unsupported on this platform".into(),
            ))
        }
    }
}

impl Drop for StorageLock {
    fn drop(&mut self) {
        #[cfg(any(unix, windows))]
        {
            let _ = fs2::FileExt::unlock(&self._file);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    static NEXT_TEMP_FILE: AtomicU64 = AtomicU64::new(0);

    fn test_secret() -> String {
        ["super", "-secret", "-passphrase", "-", &2026.to_string()].concat()
    }

    fn test_wrong_secret() -> String {
        ["wrong", "-secret", "-passphrase", "-", &2026.to_string()].concat()
    }

    fn test_salt(parts: &[&str]) -> Vec<u8> {
        parts.concat().into_bytes()
    }

    fn temp_path(label: &str) -> PathBuf {
        let sequence = NEXT_TEMP_FILE.fetch_add(1, Ordering::Relaxed);
        std::env::temp_dir().join(format!(
            "omega-vault-{label}-{}-{sequence}.bin",
            std::process::id()
        ))
    }

    #[cfg(any(unix, windows))]
    struct StorageLockChild(std::process::Child);

    #[cfg(any(unix, windows))]
    impl Drop for StorageLockChild {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }

    #[cfg(any(unix, windows))]
    fn spawn_storage_lock_child(mode: &str, path: &Path) -> StorageLockChild {
        use std::process::{Command, Stdio};

        let child = Command::new(std::env::current_exe().expect("test executable path"))
            .args(["storage_lock_process_child", "--nocapture"])
            .env("OMEGA_STORAGE_LOCK_CHILD_MODE", mode)
            .env("OMEGA_STORAGE_LOCK_PATH", path)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("spawn storage-lock child process");
        StorageLockChild(child)
    }

    #[cfg(any(unix, windows))]
    fn wait_for_lock_child(child: &mut StorageLockChild) {
        use std::io::BufRead as _;

        let stdout = child.0.stdout.as_mut().expect("child stdout");
        let mut reader = std::io::BufReader::new(stdout);
        let mut line = String::new();
        loop {
            line.clear();
            let bytes = reader.read_line(&mut line).expect("read child output");
            assert_ne!(
                bytes, 0,
                "lock-holder child exited before acquiring the lock"
            );
            if line.contains("LOCK_HELD") {
                return;
            }
        }
    }

    #[cfg(any(unix, windows))]
    fn try_storage_lock_in_child(path: &Path) -> bool {
        use std::process::{Command, Stdio};

        let output = Command::new(std::env::current_exe().expect("test executable path"))
            .args(["storage_lock_process_child", "--nocapture"])
            .env("OMEGA_STORAGE_LOCK_CHILD_MODE", "try")
            .env("OMEGA_STORAGE_LOCK_PATH", path)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .output()
            .expect("run storage-lock contender process");
        assert!(
            output.status.success(),
            "contender process failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        let stdout = String::from_utf8_lossy(&output.stdout);
        if stdout.contains("LOCK_ACQUIRED") {
            true
        } else if stdout.contains("LOCK_BUSY") {
            false
        } else {
            panic!("contender did not report its lock result: {stdout}");
        }
    }

    #[cfg(any(unix, windows))]
    #[test]
    fn storage_lock_process_child() {
        use std::io::Write as _;

        let Ok(mode) = std::env::var("OMEGA_STORAGE_LOCK_CHILD_MODE") else {
            return;
        };
        let path = std::env::var_os("OMEGA_STORAGE_LOCK_PATH")
            .map(PathBuf::from)
            .expect("storage-lock child path");
        match mode.as_str() {
            "hold" => {
                let _guard = StorageLock::acquire(path).expect("child acquires lock");
                println!("LOCK_HELD");
                std::io::stdout().flush().expect("flush ready signal");
                loop {
                    std::thread::sleep(std::time::Duration::from_secs(60));
                }
            }
            "try" => match StorageLock::acquire(path) {
                Ok(_guard) => println!("LOCK_ACQUIRED"),
                Err(error) if error.to_string().contains("storage lock busy") => {
                    println!("LOCK_BUSY")
                }
                Err(error) => panic!("unexpected lock error: {error}"),
            },
            other => panic!("unknown storage-lock child mode: {other}"),
        }
    }

    #[test]
    fn vault_roundtrip_and_tamper_detection() {
        let secret = test_secret();
        let salt = test_salt(&["omega", "-", "salt"]);
        let vault = Vault::from_secret(&secret, &salt, 10_000).expect("vault init");
        let blob = vault.seal(b"omega-state-payload").expect("seal");
        assert_eq!(blob[8], CURRENT_VERSION);
        let stored_iters = u32::from_be_bytes(
            blob[VERSION_HEADER_LEN..V3_SALT_START]
                .try_into()
                .expect("iters"),
        );
        assert_eq!(stored_iters, DEFAULT_V3_KDF_ITERATIONS);
        assert_eq!(vault.open(&blob).expect("open"), b"omega-state-payload");

        // Flip ciphertext byte.
        let mut tampered_ct = blob.clone();
        tampered_ct[V3_HEADER_LEN] ^= 0x01;
        assert!(vault.open(&tampered_ct).is_err());

        // Flip salt byte (header is authenticated as AAD and changes KDF input).
        let mut tampered_salt = blob.clone();
        tampered_salt[V3_SALT_START] ^= 0x01;
        assert!(vault.open(&tampered_salt).is_err());

        // Flip nonce byte.
        let mut tampered_nonce = blob.clone();
        tampered_nonce[V3_NONCE_START] ^= 0x01;
        assert!(vault.open(&tampered_nonce).is_err());
    }

    #[test]
    fn repeated_writes_generate_distinct_nonces() {
        let secret = test_secret();
        let salt = test_salt(&["omega", "-", "salt"]);
        let vault = Vault::from_secret(&secret, &salt, 10_000).expect("vault init");
        let first_path = temp_path("write-a");
        let second_path = temp_path("write-b");

        vault
            .save_sealed(&first_path, b"same plaintext")
            .expect("first write");
        vault
            .save_sealed(&second_path, b"same plaintext")
            .expect("second write");
        let first = fs::read(&first_path).expect("read first blob");
        let second = fs::read(&second_path).expect("read second blob");

        assert_ne!(
            &first[V3_NONCE_START..V3_HEADER_LEN],
            &second[V3_NONCE_START..V3_HEADER_LEN]
        );
        assert_ne!(first, second);
        assert_eq!(vault.open(&first).expect("open first"), b"same plaintext");
        assert_eq!(vault.open(&second).expect("open second"), b"same plaintext");

        let _ = fs::remove_file(first_path);
        let _ = fs::remove_file(second_path);
    }

    #[test]
    fn v3_cross_instance_domain_separation_and_debug_redaction() {
        fn assert_send_sync<T: Send + Sync>() {}
        assert_send_sync::<Vault>();

        let secret = test_secret();
        let domain_a = test_salt(&["domain", "-", "a"]);
        let domain_b = test_salt(&["domain", "-", "b"]);
        let writer =
            Vault::from_secret(&secret, &domain_a, MIN_V3_KDF_ITERATIONS).expect("writer init");
        let reader = Vault::from_secret(&secret, &domain_a, 10_000).expect("reader init");
        let other_domain =
            Vault::from_secret(&secret, &domain_b, 10_000).expect("other domain init");
        let wrong_secret_value = test_wrong_secret();
        let wrong_secret =
            Vault::from_secret(&wrong_secret_value, &domain_a, 10_000).expect("wrong secret init");

        let dbg = format!("{writer:?}");
        assert!(!dbg.contains(&secret), "Debug output must redact secret");

        let blob_a = writer.seal(b"cross-instance payload").expect("seal a");
        let blob_b = reader.seal(b"cross-instance payload").expect("seal b");
        // Separate Vault instances must draw distinct random 16-byte salts.
        assert_ne!(
            &blob_a[V3_SALT_START..V3_NONCE_START],
            &blob_b[V3_SALT_START..V3_NONCE_START]
        );

        assert_eq!(
            reader.open(&blob_a).expect("reader opens writer blob"),
            b"cross-instance payload"
        );
        // Second open exercises the verified read cache.
        assert_eq!(
            reader.open(&blob_a).expect("cached read opens writer blob"),
            b"cross-instance payload"
        );
        assert!(other_domain.open(&blob_a).is_err());
        assert!(wrong_secret.open(&blob_a).is_err());
    }

    #[test]
    fn v3_rejects_out_of_bounds_kdf_iterations() {
        assert!(Vault::from_secret(
            &test_secret(),
            &test_salt(&["omega", "-", "salt"]),
            MAX_V3_KDF_ITERATIONS + 1
        )
        .is_err());

        let vault = Vault::from_secret(
            &test_secret(),
            &test_salt(&["omega", "-", "salt"]),
            MIN_V3_KDF_ITERATIONS,
        )
        .expect("vault init");
        let blob = vault.seal(b"bounded-kdf").expect("seal");

        let mut below_min = blob.clone();
        below_min[VERSION_HEADER_LEN..V3_SALT_START]
            .copy_from_slice(&(MIN_V3_KDF_ITERATIONS - 1).to_be_bytes());
        assert!(vault.open(&below_min).is_err());

        let mut above_max = blob;
        above_max[VERSION_HEADER_LEN..V3_SALT_START]
            .copy_from_slice(&(MAX_V3_KDF_ITERATIONS + 1).to_be_bytes());
        assert!(vault.open(&above_max).is_err());
    }

    #[test]
    fn failed_atomic_replace_preserves_previous_vault_blob() {
        let vault = Vault::from_secret(&test_secret(), &test_salt(&["omega", "-", "salt"]), 10_000)
            .expect("vault init");
        let path = temp_path("atomic-preserve");
        vault
            .save_sealed(&path, b"previous encrypted state")
            .expect("initial save");
        let previous_blob = fs::read(&path).expect("read previous blob");

        let error = write_blob_atomically_with(&path, b"replacement blob", |_, _| {
            Err(std::io::Error::other("injected replace failure"))
        })
        .unwrap_err();

        assert!(error.to_string().contains("atomic replace"), "{error}");
        assert_eq!(
            fs::read(&path).expect("previous blob remains"),
            previous_blob
        );
        assert_eq!(
            vault
                .load_sealed(&path)
                .expect("previous blob still decrypts"),
            b"previous encrypted state"
        );
        let prefix = format!(
            ".{}.",
            path.file_name().expect("file name").to_string_lossy()
        );
        assert!(
            fs::read_dir(path.parent().unwrap_or_else(|| Path::new(".")))
                .expect("read temp directory")
                .filter_map(std::result::Result::ok)
                .all(|entry| !entry.file_name().to_string_lossy().starts_with(&prefix))
        );
        let _ = fs::remove_file(path);
    }

    #[test]
    fn legacy_v1_blob_can_be_read_and_migrated_by_saving_as_v3() {
        let secret = test_secret();
        let salt = test_salt(&["omega", "-", "salt"]);
        let vault = Vault::from_secret(&secret, &salt, 10_000).expect("vault init");
        let plaintext = b"legacy omega state";
        // Fixed v1 fixture generated by the pre-AEAD Vault format.
        let old_blob = [
            0x4f, 0x4d, 0x45, 0x47, 0x41, 0x56, 0x4c, 0x54, 0x01, 0x07, 0x07, 0x07, 0x07, 0x07,
            0x07, 0x07, 0x07, 0x07, 0x07, 0x07, 0x07, 0x07, 0x07, 0x07, 0x07, 0x55, 0xe7, 0xc5,
            0x7b, 0xf9, 0xa7, 0x6d, 0xcf, 0x59, 0x48, 0x49, 0xe3, 0x21, 0x93, 0x6f, 0x71, 0x10,
            0xb0, 0x2c, 0xe6, 0x44, 0xf8, 0x79, 0x30, 0xf4, 0xc9, 0xad, 0x9a, 0xdf, 0x84, 0x78,
            0xa3, 0x14, 0xe2, 0xf8, 0x1c, 0xe5, 0x4c, 0xeb, 0x6b, 0x21, 0x66, 0xb1, 0xe7, 0x9f,
            0x4f, 0xa9, 0x1f, 0xcf, 0x62,
        ];
        assert_eq!(old_blob[8], LEGACY_VERSION);
        assert_eq!(vault.open(&old_blob).expect("open legacy"), plaintext);

        let path = temp_path("migration-v1");
        fs::write(&path, old_blob).expect("write legacy blob");
        let migrated_plaintext = vault.load_sealed(&path).expect("read legacy blob");
        vault
            .save_sealed(&path, &migrated_plaintext)
            .expect("write migrated blob");
        let migrated_blob = fs::read(&path).expect("read migrated blob");
        assert_eq!(migrated_blob[8], CURRENT_VERSION);
        assert_eq!(vault.load_sealed(&path).expect("open migrated"), plaintext);
        let _ = fs::remove_file(path);
    }

    #[test]
    fn legacy_v2_blob_can_be_read_and_migrated_by_saving_as_v3() {
        let secret = test_secret();
        let salt = test_salt(&["omega", "-", "salt"]);
        let plaintext = b"legacy v2 omega state";

        // Construct a genuine v2 blob using the legacy fixed-salt 10k PBKDF2 scheme.
        let master = pbkdf2_hmac_sha256(secret.as_bytes(), &salt, LEGACY_MIN_KDF_ITERATIONS);
        let v2_key = hmac_sha256(&master, b"omega-vault-aead-xchacha20poly1305-v2");
        let nonce: [u8; XNONCE_LEN] =
            std::array::from_fn(|index| (index as u8).wrapping_mul(3).wrapping_add(1));
        let mut v2_blob = Vec::with_capacity(V2_HEADER_LEN);
        v2_blob.extend_from_slice(VAULT_MAGIC);
        v2_blob.push(V2_VERSION);
        v2_blob.extend_from_slice(&nonce);
        let cipher = XChaCha20Poly1305::new_from_slice(&v2_key).expect("v2 cipher");
        let ct = cipher
            .encrypt(
                (&nonce).into(),
                Payload {
                    msg: plaintext,
                    aad: &v2_blob,
                },
            )
            .expect("v2 encrypt");
        v2_blob.extend_from_slice(&ct);

        let vault = Vault::from_secret(&secret, &salt, 10_000).expect("vault init");
        assert_eq!(v2_blob[8], V2_VERSION);
        assert_eq!(vault.open(&v2_blob).expect("open v2"), plaintext);

        let path = temp_path("migration-v2");
        fs::write(&path, &v2_blob).expect("write v2 blob");
        let loaded = vault.load_sealed(&path).expect("load v2");
        vault.save_sealed(&path, &loaded).expect("save as v3");
        let migrated = fs::read(&path).expect("read migrated");
        assert_eq!(migrated[8], CURRENT_VERSION);

        // A brand-new Vault instance must also open the migrated v3 blob.
        let fresh_vault = Vault::from_secret(&secret, &salt, 10_000).expect("fresh vault");
        assert_eq!(
            fresh_vault.load_sealed(&path).expect("fresh open v3"),
            plaintext
        );
        let _ = fs::remove_file(path);
    }

    #[cfg(any(unix, windows))]
    #[test]
    fn storage_lock_excludes_live_process_and_recovers_after_termination() {
        let path = temp_path("storage-lock-process");
        let mut holder = spawn_storage_lock_child("hold", &path);
        wait_for_lock_child(&mut holder);

        let blocked_while_alive = !try_storage_lock_in_child(&path);
        let kill_result = holder.0.kill();
        let exit_status = holder.0.wait().expect("wait for killed lock holder");

        assert!(kill_result.is_ok(), "forcefully terminate lock holder");
        assert!(
            !exit_status.success(),
            "lock holder should not exit normally and run Rust destructors"
        );
        assert!(
            blocked_while_alive,
            "live owner must exclude another process"
        );
        assert!(
            try_storage_lock_in_child(&path),
            "a new process should acquire the lock after its former owner is killed"
        );
        let _ = fs::remove_file(path);
    }

    #[cfg(any(unix, windows))]
    #[test]
    fn storage_lock_prevents_concurrent_acquire() {
        let path = temp_path("storage-lock");

        let guard = StorageLock::acquire(&path).expect("first acquire");
        assert!(StorageLock::acquire(&path).is_err());
        drop(guard);
        let recovered = StorageLock::acquire(&path).expect("reacquire after drop");
        drop(recovered);
        let _ = fs::remove_file(&path);
    }
}
