//! Cross-session, model-agnostic long-term memory engine combining plain Markdown knowledge
//! archives (with optional `Vault` encryption), SQLite FTS5 full-text recall, a pluggable
//! [`VectorIndex`] slot, and post-task consolidation with importance decay.

use crate::error::{OmegaError, Result};
use crate::safety::Vault;
use crate::types::UtcTimestamp;
use crate::{new_uuid, now_utc};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use uuid::Uuid;

/// A single cross-session long-term memory record independent of any LLM vendor.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MemoryEntry {
    /// Stable unique identifier.
    pub entry_id: Uuid,
    /// Optional causal trace identifier of the task that produced this memory.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub trace_id: Option<Uuid>,
    /// Logical namespace (e.g. `"default"`, `"ops"`, `"daily-brief"`).
    pub namespace: String,
    /// Concise human-readable title.
    pub title: String,
    /// Full textual body stored in Markdown / SQLite FTS5.
    pub content: String,
    /// Free-form tags for grouping and filtering.
    #[serde(default)]
    pub tags: Vec<String>,
    /// Normalized importance weight in `0.0..=1.0`, decayed during consolidation.
    pub importance: f64,
    /// UTC creation timestamp.
    pub created_at: UtcTimestamp,
    /// UTC last-updated timestamp.
    pub updated_at: UtcTimestamp,
}

impl MemoryEntry {
    /// Create a new [`MemoryEntry`] with clamped importance (`0.0..=1.0`) and current UTC timestamps.
    pub fn new(
        namespace: impl Into<String>,
        title: impl Into<String>,
        content: impl Into<String>,
        tags: Vec<String>,
        importance: f64,
    ) -> Self {
        let now = now_utc();
        let clamped = if importance.is_finite() {
            importance.clamp(0.0, 1.0)
        } else {
            0.5
        };
        Self {
            entry_id: new_uuid(),
            trace_id: None,
            namespace: namespace.into(),
            title: title.into(),
            content: content.into(),
            tags,
            importance: clamped,
            created_at: now,
            updated_at: now,
        }
    }

    /// Attach a causal `trace_id` to this memory entry.
    pub fn with_trace(mut self, trace_id: Uuid) -> Self {
        self.trace_id = Some(trace_id);
        self
    }
}

/// Recall query submitted to a [`MemoryProvider`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemoryQuery {
    /// Natural-language or keyword search text.
    pub query: String,
    /// Optional namespace filter.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub namespace: Option<String>,
    /// Maximum number of hits to return.
    pub limit: usize,
}

impl MemoryQuery {
    /// Construct a query across all namespaces with default limit `10`.
    pub fn new(query: impl Into<String>) -> Self {
        Self {
            query: query.into(),
            namespace: None,
            limit: 10,
        }
    }
}

/// Ranked result returned by [`MemoryProvider::recall`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MemoryHit {
    /// Matched memory record.
    pub entry: MemoryEntry,
    /// Relevance score (higher is more relevant).
    pub score: f64,
}

/// Summary returned by [`MemoryProvider::consolidate`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConsolidationReport {
    /// Number of entries whose importance weight was decayed.
    pub decayed: usize,
    /// Number of low-importance entries pruned below `min_importance`.
    pub pruned: usize,
}

/// Model-agnostic long-term memory backend interface.
pub trait MemoryProvider: Send + Sync {
    /// Persist a memory entry and return its `entry_id`.
    fn store(&self, entry: MemoryEntry) -> Result<Uuid>;

    /// Retrieve up to `query.limit` ranked memory hits matching `query`.
    fn recall(&self, query: &MemoryQuery) -> Result<Vec<MemoryHit>>;

    /// Look up a specific memory entry by `entry_id`.
    fn get(&self, entry_id: Uuid) -> Result<Option<MemoryEntry>>;

    /// Apply post-task consolidation: multiply all importance weights by `decay_factor` (`0.0..=1.0`)
    /// and prune entries falling strictly below `min_importance`.
    fn consolidate(&self, decay_factor: f64, min_importance: f64) -> Result<ConsolidationReport>;
}

/// Optional pluggable vector-similarity index slot (zero external vector DB dependency by default).
pub trait VectorIndex: Send + Sync {
    /// Insert or replace the dense embedding for `entry_id`.
    fn upsert(&self, entry_id: Uuid, embedding: &[f32]) -> Result<()>;

    /// Return up to `top_k` `(entry_id, similarity)` pairs ordered by descending similarity.
    fn search(&self, query_embedding: &[f32], top_k: usize) -> Result<Vec<(Uuid, f32)>>;

    /// Remove `entry_id` from the index if present.
    fn remove(&self, entry_id: Uuid) -> Result<()>;
}

/// Pure-Rust in-memory cosine-similarity [`VectorIndex`] requiring zero external dependencies.
#[derive(Debug, Default)]
pub struct InMemoryVectorIndex {
    vectors: Mutex<BTreeMap<Uuid, Vec<f32>>>,
}

impl InMemoryVectorIndex {
    /// Create an empty in-memory vector index.
    pub fn new() -> Self {
        Self::default()
    }
}

fn cosine_similarity(a: &[f32], b: &[f32]) -> f32 {
    if a.len() != b.len() || a.is_empty() {
        return 0.0;
    }
    let mut dot = 0.0f32;
    let mut norm_a = 0.0f32;
    let mut norm_b = 0.0f32;
    for (x, y) in a.iter().zip(b.iter()) {
        dot += x * y;
        norm_a += x * x;
        norm_b += y * y;
    }
    let denom = norm_a.sqrt() * norm_b.sqrt();
    if denom == 0.0 || !denom.is_finite() {
        0.0
    } else {
        dot / denom
    }
}

impl VectorIndex for InMemoryVectorIndex {
    fn upsert(&self, entry_id: Uuid, embedding: &[f32]) -> Result<()> {
        if embedding.is_empty() || embedding.iter().any(|v| !v.is_finite()) {
            return Err(OmegaError::Memory(
                "embedding must be non-empty and contain only finite values".into(),
            ));
        }
        let mut guard = self
            .vectors
            .lock()
            .map_err(|_| OmegaError::Memory("vector index lock poisoned".into()))?;
        guard.insert(entry_id, embedding.to_vec());
        Ok(())
    }

    fn search(&self, query_embedding: &[f32], top_k: usize) -> Result<Vec<(Uuid, f32)>> {
        if query_embedding.is_empty() || top_k == 0 {
            return Ok(Vec::new());
        }
        let guard = self
            .vectors
            .lock()
            .map_err(|_| OmegaError::Memory("vector index lock poisoned".into()))?;
        let mut scored: Vec<(Uuid, f32)> = guard
            .iter()
            .map(|(id, vec)| (*id, cosine_similarity(query_embedding, vec)))
            .collect();
        scored.sort_by(|a, b| b.1.total_cmp(&a.1));
        scored.truncate(top_k);
        Ok(scored)
    }

    fn remove(&self, entry_id: Uuid) -> Result<()> {
        let mut guard = self
            .vectors
            .lock()
            .map_err(|_| OmegaError::Memory("vector index lock poisoned".into()))?;
        guard.remove(&entry_id);
        Ok(())
    }
}

fn sanitize_namespace(ns: &str) -> Result<String> {
    let trimmed = ns.trim();
    if trimmed.is_empty() {
        return Err(OmegaError::Memory(
            "memory namespace must not be empty".into(),
        ));
    }
    if !trimmed
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
    {
        return Err(OmegaError::Memory(format!(
            "memory namespace '{trimmed}' must contain only ASCII alphanumeric, '-', or '_'"
        )));
    }
    Ok(trimmed.to_string())
}

fn tokenize(text: &str) -> BTreeSet<String> {
    text.split(|c: char| !c.is_alphanumeric() && c != '_' && c != '-')
        .filter(|tok| !tok.is_empty())
        .map(str::to_lowercase)
        .collect()
}

fn render_markdown_entry(entry: &MemoryEntry) -> Result<String> {
    let meta = serde_json::to_string_pretty(entry)
        .map_err(|error| OmegaError::Memory(format!("serialize memory metadata: {error}")))?;
    Ok(format!(
        "<!-- omega-memory-json\n{meta}\n-->\n# {}\n\n{}\n",
        entry.title, entry.content
    ))
}

fn parse_markdown_entry(raw: &str) -> Result<MemoryEntry> {
    let start_marker = "<!-- omega-memory-json\n";
    let end_marker = "\n-->";
    let start = raw
        .find(start_marker)
        .ok_or_else(|| OmegaError::Memory("missing omega-memory-json header".into()))?
        + start_marker.len();
    let end = raw[start..]
        .find(end_marker)
        .ok_or_else(|| OmegaError::Memory("unterminated omega-memory-json header".into()))?
        + start;
    serde_json::from_str(&raw[start..end])
        .map_err(|error| OmegaError::Memory(format!("parse memory metadata JSON: {error}")))
}

/// Plain-text Markdown knowledge store with optional `XChaCha20-Poly1305` [`Vault`] encryption.
pub struct MarkdownMemoryStore {
    root_dir: PathBuf,
    vault: Option<Vault>,
    io_lock: Mutex<()>,
}

impl std::fmt::Debug for MarkdownMemoryStore {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MarkdownMemoryStore")
            .field("root_dir", &self.root_dir)
            .field("encrypted", &self.vault.is_some())
            .finish()
    }
}

impl MarkdownMemoryStore {
    /// Open or create a plain-text Markdown memory archive rooted at `root_dir`.
    pub fn open(root_dir: impl AsRef<Path>) -> Result<Self> {
        let root_dir = root_dir.as_ref().to_path_buf();
        crate::private_fs::create_dir_all(&root_dir)
            .map_err(|error| OmegaError::Memory(format!("create memory dir: {error}")))?;
        Ok(Self {
            root_dir,
            vault: None,
            io_lock: Mutex::new(()),
        })
    }

    /// Open or create an encrypted Markdown memory archive sealed with `key` (`XChaCha20-Poly1305`).
    pub fn open_encrypted(root_dir: impl AsRef<Path>, vault: Vault) -> Result<Self> {
        let mut store = Self::open(root_dir)?;
        store.vault = Some(vault);
        Ok(store)
    }

    fn entry_path(&self, namespace: &str, entry_id: Uuid) -> Result<PathBuf> {
        let safe_ns = sanitize_namespace(namespace)?;
        let ext = if self.vault.is_some() {
            "md.vault"
        } else {
            "md"
        };
        Ok(self
            .root_dir
            .join(safe_ns)
            .join(format!("{entry_id}.{ext}")))
    }

    fn write_entry_file(&self, entry: &MemoryEntry) -> Result<()> {
        let path = self.entry_path(&entry.namespace, entry.entry_id)?;
        if let Some(parent) = path.parent() {
            crate::private_fs::create_dir_all(parent)
                .map_err(|error| OmegaError::Memory(format!("create namespace dir: {error}")))?;
        }
        let markdown = render_markdown_entry(entry)?;
        let bytes = if let Some(vault) = &self.vault {
            vault.seal(markdown.as_bytes())?
        } else {
            markdown.into_bytes()
        };
        crate::private_fs::write_atomic(&path, &bytes)
            .map_err(|error| OmegaError::Memory(format!("write memory file: {error}")))?;
        Ok(())
    }

    fn read_entry_file(&self, path: &Path) -> Result<MemoryEntry> {
        let bytes = std::fs::read(path)
            .map_err(|error| OmegaError::Memory(format!("read memory file: {error}")))?;
        let plain = if let Some(vault) = &self.vault {
            let decrypted = vault.open(&bytes)?;
            String::from_utf8(decrypted)
                .map_err(|error| OmegaError::Memory(format!("decode decrypted memory: {error}")))?
        } else {
            String::from_utf8(bytes)
                .map_err(|error| OmegaError::Memory(format!("decode memory utf8: {error}")))?
        };
        parse_markdown_entry(&plain)
    }

    fn list_all_files(&self, namespace_filter: Option<&str>) -> Result<Vec<PathBuf>> {
        let mut files = Vec::new();
        let expected_suffix = if self.vault.is_some() {
            ".md.vault"
        } else {
            ".md"
        };
        let dirs: Vec<PathBuf> = if let Some(ns) = namespace_filter {
            let safe = sanitize_namespace(ns)?;
            let dir = self.root_dir.join(safe);
            if dir.exists() {
                vec![dir]
            } else {
                Vec::new()
            }
        } else {
            let mut found = Vec::new();
            for entry in std::fs::read_dir(&self.root_dir)
                .map_err(|error| OmegaError::Memory(format!("read memory root: {error}")))?
            {
                let path = entry
                    .map_err(|error| OmegaError::Memory(format!("read dir entry: {error}")))?
                    .path();
                if path.is_dir() {
                    found.push(path);
                }
            }
            found
        };

        for dir in dirs {
            for entry in std::fs::read_dir(&dir)
                .map_err(|error| OmegaError::Memory(format!("read namespace dir: {error}")))?
            {
                let path = entry
                    .map_err(|error| OmegaError::Memory(format!("read file entry: {error}")))?
                    .path();
                if let Some(name) = path.file_name().and_then(|s| s.to_str()) {
                    if name.ends_with(expected_suffix) {
                        files.push(path);
                    }
                }
            }
        }
        Ok(files)
    }
}

impl MemoryProvider for MarkdownMemoryStore {
    fn store(&self, mut entry: MemoryEntry) -> Result<Uuid> {
        let _guard = self
            .io_lock
            .lock()
            .map_err(|_| OmegaError::Memory("markdown memory lock poisoned".into()))?;
        entry.namespace = sanitize_namespace(&entry.namespace)?;
        entry.updated_at = now_utc();
        self.write_entry_file(&entry)?;
        Ok(entry.entry_id)
    }

    fn recall(&self, query: &MemoryQuery) -> Result<Vec<MemoryHit>> {
        let _guard = self
            .io_lock
            .lock()
            .map_err(|_| OmegaError::Memory("markdown memory lock poisoned".into()))?;
        if query.limit == 0 {
            return Ok(Vec::new());
        }
        let q_tokens = tokenize(&query.query);
        let files = self.list_all_files(query.namespace.as_deref())?;
        let mut hits = Vec::new();

        for path in files {
            let entry = self.read_entry_file(&path)?;
            let doc_text = format!("{} {} {}", entry.title, entry.content, entry.tags.join(" "));
            let doc_tokens = tokenize(&doc_text);
            let overlap = if q_tokens.is_empty() {
                1usize
            } else {
                q_tokens.intersection(&doc_tokens).count()
            };
            if overlap == 0 {
                continue;
            }
            let score = (overlap as f64) * (0.5 + entry.importance);
            hits.push(MemoryHit { entry, score });
        }

        hits.sort_by(|a, b| b.score.total_cmp(&a.score));
        hits.truncate(query.limit);
        Ok(hits)
    }

    fn get(&self, entry_id: Uuid) -> Result<Option<MemoryEntry>> {
        let _guard = self
            .io_lock
            .lock()
            .map_err(|_| OmegaError::Memory("markdown memory lock poisoned".into()))?;
        let files = self.list_all_files(None)?;
        for path in files {
            let entry = self.read_entry_file(&path)?;
            if entry.entry_id == entry_id {
                return Ok(Some(entry));
            }
        }
        Ok(None)
    }

    fn consolidate(&self, decay_factor: f64, min_importance: f64) -> Result<ConsolidationReport> {
        if !decay_factor.is_finite() || !(0.0..=1.0).contains(&decay_factor) {
            return Err(OmegaError::Config(
                "decay_factor must be finite and within 0.0..=1.0".into(),
            ));
        }
        if !min_importance.is_finite() || !(0.0..=1.0).contains(&min_importance) {
            return Err(OmegaError::Config(
                "min_importance must be finite and within 0.0..=1.0".into(),
            ));
        }
        let _guard = self
            .io_lock
            .lock()
            .map_err(|_| OmegaError::Memory("markdown memory lock poisoned".into()))?;
        let files = self.list_all_files(None)?;
        let mut report = ConsolidationReport::default();

        for path in files {
            let mut entry = self.read_entry_file(&path)?;
            entry.importance = (entry.importance * decay_factor).clamp(0.0, 1.0);
            entry.updated_at = now_utc();
            if entry.importance < min_importance {
                std::fs::remove_file(&path)
                    .map_err(|error| OmegaError::Memory(format!("prune memory file: {error}")))?;
                report.pruned += 1;
            } else {
                self.write_entry_file(&entry)?;
                report.decayed += 1;
            }
        }
        Ok(report)
    }
}

/// SQLite FTS5-indexed cross-session [`MemoryProvider`] with optional Markdown archive mirroring.
#[cfg(feature = "sqlite")]
#[derive(Debug)]
pub struct SqliteMemoryStore {
    connection: Mutex<rusqlite::Connection>,
    markdown_mirror: Option<MarkdownMemoryStore>,
    fts5_enabled: bool,
}

#[cfg(feature = "sqlite")]
const MIN_SQLITE_VERSION_NUMBER: i32 = 3_054_000;

#[cfg(feature = "sqlite")]
fn sqlite_memory_error(context: &str, error: impl std::fmt::Display) -> OmegaError {
    OmegaError::Memory(format!("SQLite memory store failed to {context}: {error}"))
}

#[cfg(feature = "sqlite")]
impl SqliteMemoryStore {
    /// Open or create a WAL-backed SQLite FTS5 memory store at `path`.
    pub fn open(path: impl AsRef<Path>) -> Result<Self> {
        Self::ensure_sqlite_version()?;
        let path = path.as_ref();
        if let Some(parent) = path
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty())
        {
            crate::private_fs::create_dir_all(parent)
                .map_err(|error| sqlite_memory_error("create directory", error))?;
        }
        if !path.exists() {
            match crate::private_fs::open_options()
                .write(true)
                .create_new(true)
                .open(path)
            {
                Ok(file) => drop(file),
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
                Err(error) => return Err(sqlite_memory_error("create database file", error)),
            }
        }
        let conn = rusqlite::Connection::open(path)
            .map_err(|error| sqlite_memory_error("open database", error))?;
        Self::from_connection(conn, true)
    }

    /// Create an ephemeral in-memory SQLite FTS5 store for tests.
    pub fn open_in_memory() -> Result<Self> {
        Self::ensure_sqlite_version()?;
        let conn = rusqlite::Connection::open_in_memory()
            .map_err(|error| sqlite_memory_error("open in-memory database", error))?;
        Self::from_connection(conn, false)
    }

    /// Attach a [`MarkdownMemoryStore`] so every stored entry is mirrored as Markdown (optionally encrypted).
    pub fn with_markdown_mirror(mut self, mirror: MarkdownMemoryStore) -> Self {
        self.markdown_mirror = Some(mirror);
        self
    }

    /// Returns `true` when the linked SQLite library supports FTS5 full-text search.
    /// When linked against a system SQLite built without `-DSQLITE_ENABLE_FTS5`, the store
    /// transparently falls back to tokenized lexical scoring over `omega_memory_entries`.
    pub fn fts5_enabled(&self) -> bool {
        self.fts5_enabled
    }

    fn ensure_sqlite_version() -> Result<()> {
        let version_number = rusqlite::version_number();
        if version_number < MIN_SQLITE_VERSION_NUMBER {
            return Err(OmegaError::Memory(format!(
                "SqliteMemoryStore requires SQLite 3.54.0 or newer; linked SQLite is {} ({version_number})",
                rusqlite::version()
            )));
        }
        Ok(())
    }

    fn from_connection(conn: rusqlite::Connection, use_wal: bool) -> Result<Self> {
        conn.busy_timeout(crate::persist::DEFAULT_SQLITE_BUSY_TIMEOUT)
            .map_err(|error| sqlite_memory_error("configure busy timeout", error))?;
        if use_wal {
            let mode: String = conn
                .query_row("PRAGMA journal_mode = WAL", [], |row| row.get(0))
                .map_err(|error| sqlite_memory_error("enable WAL mode", error))?;
            if !mode.eq_ignore_ascii_case("wal") {
                return Err(OmegaError::Memory(format!(
                    "SQLite memory store refused WAL mode (reported {mode})"
                )));
            }
        }
        conn.execute_batch(
            "PRAGMA synchronous = FULL;
             CREATE TABLE IF NOT EXISTS omega_memory_entries (
                 entry_id TEXT PRIMARY KEY,
                 trace_id TEXT,
                 namespace TEXT NOT NULL,
                 title TEXT NOT NULL,
                 content TEXT NOT NULL,
                 tags_json TEXT NOT NULL,
                 importance REAL NOT NULL,
                 created_at TEXT NOT NULL,
                 updated_at TEXT NOT NULL
             );",
        )
        .map_err(|error| sqlite_memory_error("initialize schema", error))?;

        let fts5_enabled = match conn.execute_batch(
            "CREATE VIRTUAL TABLE IF NOT EXISTS omega_memory_fts USING fts5(
                 entry_id UNINDEXED,
                 namespace,
                 title,
                 content,
                 tags
             );",
        ) {
            Ok(()) => true,
            Err(error)
                if error
                    .to_string()
                    .to_ascii_lowercase()
                    .contains("no such module: fts5") =>
            {
                false
            }
            Err(error) => return Err(sqlite_memory_error("initialize FTS5 schema", error)),
        };

        Ok(Self {
            connection: Mutex::new(conn),
            markdown_mirror: None,
            fts5_enabled,
        })
    }

    fn row_to_entry(row: &rusqlite::Row<'_>) -> Result<MemoryEntry> {
        let entry_id_str: String = row
            .get(0)
            .map_err(|error| sqlite_memory_error("read entry_id", error))?;
        let trace_id_str: Option<String> = row
            .get(1)
            .map_err(|error| sqlite_memory_error("read trace_id", error))?;
        let namespace: String = row
            .get(2)
            .map_err(|error| sqlite_memory_error("read namespace", error))?;
        let title: String = row
            .get(3)
            .map_err(|error| sqlite_memory_error("read title", error))?;
        let content: String = row
            .get(4)
            .map_err(|error| sqlite_memory_error("read content", error))?;
        let tags_json: String = row
            .get(5)
            .map_err(|error| sqlite_memory_error("read tags_json", error))?;
        let importance: f64 = row
            .get(6)
            .map_err(|error| sqlite_memory_error("read importance", error))?;
        let created_at_str: String = row
            .get(7)
            .map_err(|error| sqlite_memory_error("read created_at", error))?;
        let updated_at_str: String = row
            .get(8)
            .map_err(|error| sqlite_memory_error("read updated_at", error))?;

        let entry_id = Uuid::parse_str(&entry_id_str)
            .map_err(|error| sqlite_memory_error("parse entry_id", error))?;
        let trace_id = trace_id_str
            .as_deref()
            .map(Uuid::parse_str)
            .transpose()
            .map_err(|error| sqlite_memory_error("parse trace_id", error))?;
        let tags: Vec<String> = serde_json::from_str(&tags_json)
            .map_err(|error| sqlite_memory_error("parse tags_json", error))?;
        let created_at = UtcTimestamp::from_rfc3339(&created_at_str)
            .map_err(|error| sqlite_memory_error("parse created_at", error))?;
        let updated_at = UtcTimestamp::from_rfc3339(&updated_at_str)
            .map_err(|error| sqlite_memory_error("parse updated_at", error))?;

        Ok(MemoryEntry {
            entry_id,
            trace_id,
            namespace,
            title,
            content,
            tags,
            importance,
            created_at,
            updated_at,
        })
    }
}

#[cfg(feature = "sqlite")]
fn sanitize_fts5_query(raw: &str) -> String {
    let tokens: Vec<String> = raw
        .split(|c: char| !c.is_alphanumeric() && c != '_')
        .filter(|tok| !tok.is_empty())
        .map(|tok| format!("\"{tok}\""))
        .collect();
    tokens.join(" OR ")
}

#[cfg(feature = "sqlite")]
impl MemoryProvider for SqliteMemoryStore {
    fn store(&self, mut entry: MemoryEntry) -> Result<Uuid> {
        entry.namespace = sanitize_namespace(&entry.namespace)?;
        entry.updated_at = now_utc();
        let tags_json = serde_json::to_string(&entry.tags)
            .map_err(|error| sqlite_memory_error("serialize tags", error))?;
        let tags_joined = entry.tags.join(" ");

        let mut conn = self
            .connection
            .lock()
            .map_err(|_| OmegaError::Memory("SQLite memory lock poisoned".into()))?;
        let tx = conn
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
            .map_err(|error| sqlite_memory_error("begin store tx", error))?;

        let id_str = entry.entry_id.to_string();
        tx.execute(
            "INSERT OR REPLACE INTO omega_memory_entries (
                 entry_id, trace_id, namespace, title, content, tags_json,
                 importance, created_at, updated_at
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
            rusqlite::params![
                id_str,
                entry.trace_id.map(|id| id.to_string()),
                entry.namespace,
                entry.title,
                entry.content,
                tags_json,
                entry.importance,
                entry.created_at.to_rfc3339(),
                entry.updated_at.to_rfc3339(),
            ],
        )
        .map_err(|error| sqlite_memory_error("upsert entry", error))?;

        if self.fts5_enabled {
            tx.execute(
                "DELETE FROM omega_memory_fts WHERE entry_id = ?1",
                rusqlite::params![id_str],
            )
            .map_err(|error| sqlite_memory_error("clear stale fts row", error))?;

            tx.execute(
                "INSERT INTO omega_memory_fts (entry_id, namespace, title, content, tags)
                 VALUES (?1, ?2, ?3, ?4, ?5)",
                rusqlite::params![
                    id_str,
                    entry.namespace,
                    entry.title,
                    entry.content,
                    tags_joined,
                ],
            )
            .map_err(|error| sqlite_memory_error("insert fts row", error))?;
        }

        tx.commit()
            .map_err(|error| sqlite_memory_error("commit store tx", error))?;
        drop(conn);

        if let Some(mirror) = &self.markdown_mirror {
            mirror.store(entry.clone())?;
        }
        Ok(entry.entry_id)
    }

    fn recall(&self, query: &MemoryQuery) -> Result<Vec<MemoryHit>> {
        if query.limit == 0 {
            return Ok(Vec::new());
        }
        let fts_query = sanitize_fts5_query(&query.query);
        let limit_i64 = i64::try_from(query.limit).unwrap_or(i64::MAX);
        let conn = self
            .connection
            .lock()
            .map_err(|_| OmegaError::Memory("SQLite memory lock poisoned".into()))?;

        let mut hits = Vec::new();
        if fts_query.is_empty() {
            let mut stmt = conn
                .prepare(
                    "SELECT entry_id, trace_id, namespace, title, content, tags_json,
                            importance, created_at, updated_at
                     FROM omega_memory_entries
                     WHERE (?1 IS NULL OR namespace = ?1)
                     ORDER BY importance DESC, updated_at DESC
                     LIMIT ?2",
                )
                .map_err(|error| sqlite_memory_error("prepare fallback recall", error))?;
            let rows = stmt
                .query_map(rusqlite::params![query.namespace, limit_i64], |row| {
                    Ok(Self::row_to_entry(row))
                })
                .map_err(|error| sqlite_memory_error("execute fallback recall", error))?;
            for item in rows {
                let entry = item.map_err(|error| sqlite_memory_error("read row", error))??;
                let score = entry.importance;
                hits.push(MemoryHit { entry, score });
            }
            return Ok(hits);
        }

        if !self.fts5_enabled {
            let q_tokens = tokenize(&query.query);
            let mut stmt = conn
                .prepare(
                    "SELECT entry_id, trace_id, namespace, title, content, tags_json,
                            importance, created_at, updated_at
                     FROM omega_memory_entries
                     WHERE (?1 IS NULL OR namespace = ?1)",
                )
                .map_err(|error| sqlite_memory_error("prepare lexical recall", error))?;
            let rows = stmt
                .query_map(rusqlite::params![query.namespace], |row| {
                    Ok(Self::row_to_entry(row))
                })
                .map_err(|error| sqlite_memory_error("execute lexical recall", error))?;
            for item in rows {
                let entry = item.map_err(|error| sqlite_memory_error("read row", error))??;
                let doc_text =
                    format!("{} {} {}", entry.title, entry.content, entry.tags.join(" "));
                let doc_tokens = tokenize(&doc_text);
                let overlap = q_tokens.intersection(&doc_tokens).count();
                if overlap == 0 {
                    continue;
                }
                let score = (overlap as f64) * (0.5 + entry.importance);
                hits.push(MemoryHit { entry, score });
            }
            hits.sort_by(|a, b| b.score.total_cmp(&a.score));
            hits.truncate(query.limit);
            return Ok(hits);
        }

        let mut stmt = conn
            .prepare(
                "SELECT e.entry_id, e.trace_id, e.namespace, e.title, e.content, e.tags_json,
                        e.importance, e.created_at, e.updated_at, bm25(omega_memory_fts) AS rank
                 FROM omega_memory_fts
                 JOIN omega_memory_entries e ON e.entry_id = omega_memory_fts.entry_id
                 WHERE omega_memory_fts MATCH ?1
                   AND (?2 IS NULL OR e.namespace = ?2)
                 ORDER BY (rank - e.importance) ASC
                 LIMIT ?3",
            )
            .map_err(|error| sqlite_memory_error("prepare fts recall", error))?;

        let rows = stmt
            .query_map(
                rusqlite::params![fts_query, query.namespace, limit_i64],
                |row| {
                    let entry = Self::row_to_entry(row);
                    let rank: f64 = row.get(9).unwrap_or(0.0);
                    Ok((entry, rank))
                },
            )
            .map_err(|error| sqlite_memory_error("execute fts recall", error))?;

        for item in rows {
            let (entry_res, rank) =
                item.map_err(|error| sqlite_memory_error("read fts row", error))?;
            let entry = entry_res?;
            // SQLite bm25() returns lower (more negative) values for better matches; invert to positive score.
            let score = (-rank).max(0.0) + entry.importance;
            hits.push(MemoryHit { entry, score });
        }
        Ok(hits)
    }

    fn get(&self, entry_id: Uuid) -> Result<Option<MemoryEntry>> {
        use rusqlite::OptionalExtension;
        let conn = self
            .connection
            .lock()
            .map_err(|_| OmegaError::Memory("SQLite memory lock poisoned".into()))?;
        let row = conn
            .query_row(
                "SELECT entry_id, trace_id, namespace, title, content, tags_json,
                        importance, created_at, updated_at
                 FROM omega_memory_entries
                 WHERE entry_id = ?1",
                rusqlite::params![entry_id.to_string()],
                |row| Ok(Self::row_to_entry(row)),
            )
            .optional()
            .map_err(|error| sqlite_memory_error("get entry", error))?;
        row.transpose()
    }

    fn consolidate(&self, decay_factor: f64, min_importance: f64) -> Result<ConsolidationReport> {
        if !decay_factor.is_finite() || !(0.0..=1.0).contains(&decay_factor) {
            return Err(OmegaError::Config(
                "decay_factor must be finite and within 0.0..=1.0".into(),
            ));
        }
        if !min_importance.is_finite() || !(0.0..=1.0).contains(&min_importance) {
            return Err(OmegaError::Config(
                "min_importance must be finite and within 0.0..=1.0".into(),
            ));
        }
        let updated_at = now_utc().to_rfc3339();
        let mut conn = self
            .connection
            .lock()
            .map_err(|_| OmegaError::Memory("SQLite memory lock poisoned".into()))?;
        let tx = conn
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
            .map_err(|error| sqlite_memory_error("begin consolidate tx", error))?;

        tx.execute(
            "UPDATE omega_memory_entries
             SET importance = importance * ?1, updated_at = ?2",
            rusqlite::params![decay_factor, updated_at],
        )
        .map_err(|error| sqlite_memory_error("decay importance", error))?;

        if self.fts5_enabled {
            let _ = tx
                .execute(
                    "DELETE FROM omega_memory_fts
                     WHERE entry_id IN (
                         SELECT entry_id FROM omega_memory_entries WHERE importance < ?1
                     )",
                    rusqlite::params![min_importance],
                )
                .map_err(|error| sqlite_memory_error("prune fts rows", error))?;
        }

        let pruned = tx
            .execute(
                "DELETE FROM omega_memory_entries WHERE importance < ?1",
                rusqlite::params![min_importance],
            )
            .map_err(|error| sqlite_memory_error("prune entries", error))?;

        let remaining: i64 = tx
            .query_row("SELECT COUNT(*) FROM omega_memory_entries", [], |row| {
                row.get(0)
            })
            .map_err(|error| sqlite_memory_error("count remaining entries", error))?;

        tx.commit()
            .map_err(|error| sqlite_memory_error("commit consolidate tx", error))?;
        drop(conn);

        if let Some(mirror) = &self.markdown_mirror {
            let _ = mirror.consolidate(decay_factor, min_importance)?;
        }

        Ok(ConsolidationReport {
            decayed: usize::try_from(remaining).unwrap_or(0),
            pruned,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn markdown_memory_store_supports_plain_encrypted_and_consolidation() {
        let dir = std::env::temp_dir().join(format!("omega_md_mem_{}", new_uuid()));
        let _ = std::fs::remove_dir_all(&dir);

        let vault = Vault::from_secret("omega-test-secret-key-2026", b"omega-mem-salt", 10_000)
            .expect("create vault");
        let store = MarkdownMemoryStore::open_encrypted(&dir, vault).expect("open encrypted");

        let e1 = MemoryEntry::new(
            "ops",
            "Oracle Cloud Firewall",
            "Keep inbound ports closed behind Cloudflare Tunnel.",
            vec!["network".into(), "security".into()],
            0.9,
        );
        let e2 = MemoryEntry::new(
            "ops",
            "Temp Note",
            "Ephemeral scratchpad note.",
            vec!["scratch".into()],
            0.1,
        );
        let id1 = store.store(e1).expect("store e1");
        let id2 = store.store(e2).expect("store e2");

        let hits = store
            .recall(&MemoryQuery::new("Cloudflare Tunnel"))
            .expect("recall");
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].entry.entry_id, id1);

        // Consolidate with 0.5 decay and 0.2 floor: e2 (0.05) pruned, e1 (0.45) retained.
        let report = store.consolidate(0.5, 0.2).expect("consolidate");
        assert_eq!(report.pruned, 1);
        assert_eq!(report.decayed, 1);
        assert!(store.get(id1).expect("get e1").is_some());
        assert!(store.get(id2).expect("get e2").is_none());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn in_memory_vector_index_ranks_by_cosine_similarity() {
        let idx = InMemoryVectorIndex::new();
        let a = new_uuid();
        let b = new_uuid();
        idx.upsert(a, &[1.0, 0.0, 0.0]).expect("upsert a");
        idx.upsert(b, &[0.0, 1.0, 0.0]).expect("upsert b");

        let top = idx.search(&[0.9, 0.1, 0.0], 1).expect("search");
        assert_eq!(top.len(), 1);
        assert_eq!(top[0].0, a);
    }

    #[cfg(feature = "sqlite")]
    #[test]
    fn sqlite_fts5_memory_store_recalls_and_consolidates() {
        let store = SqliteMemoryStore::open_in_memory().expect("open fts5 store");
        let e1 = MemoryEntry::new(
            "kernel",
            "Adaptive Valve Tuning",
            "Tighten max_calls_per_minute on upstream 429 spikes.",
            vec!["mcp".into(), "valve".into()],
            0.85,
        );
        let e2 = MemoryEntry::new(
            "kernel",
            "Stale Note",
            "Temporary log snippet.",
            vec!["temp".into()],
            0.15,
        );
        let id1 = store.store(e1).expect("store e1");
        let id2 = store.store(e2).expect("store e2");

        let hits = store
            .recall(&MemoryQuery::new("upstream 429 valve"))
            .expect("fts5 recall");
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].entry.entry_id, id1);

        let report = store.consolidate(0.5, 0.2).expect("consolidate");
        assert_eq!(report.pruned, 1);
        assert_eq!(report.decayed, 1);
        assert!(store.get(id1).expect("get e1").is_some());
        assert!(store.get(id2).expect("get e2").is_none());
    }

    #[cfg(feature = "sqlite")]
    #[test]
    fn sqlite_lexical_fallback_works_without_fts5() {
        let mut store = SqliteMemoryStore::open_in_memory().expect("open store");
        store.fts5_enabled = false;
        assert!(!store.fts5_enabled());

        let e1 = MemoryEntry::new(
            "ops",
            "Systemd Cgroups Guard",
            "Enforce MemoryMax and CPUQuota for daemon isolation.",
            vec!["linux".into(), "cgroups".into()],
            0.9,
        );
        let e2 = MemoryEntry::new(
            "ops",
            "Unrelated Entry",
            "Nothing about isolation here.",
            vec!["misc".into()],
            0.1,
        );
        let id1 = store.store(e1).expect("store e1");
        let id2 = store.store(e2).expect("store e2");

        let hits = store
            .recall(&MemoryQuery::new("MemoryMax cgroups"))
            .expect("fallback recall");
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].entry.entry_id, id1);

        let report = store.consolidate(0.5, 0.2).expect("consolidate");
        assert_eq!(report.pruned, 1);
        assert_eq!(report.decayed, 1);
        assert!(store.get(id1).expect("get e1").is_some());
        assert!(store.get(id2).expect("get e2").is_none());
    }
}
