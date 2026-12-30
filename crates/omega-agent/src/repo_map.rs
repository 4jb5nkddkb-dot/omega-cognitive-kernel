//! Zero-dependency multi-language repository symbol index and compact Repo Map (`v6.9.0`).
//!
//! Gives Stage 1 & Stage 2 `--goal` planners, CLI operators (`omega-agent repo-map`),
//! and Python SDK callers (`AgentRuntimeV6.build_repo_map`) a token-efficient architectural
//! overview of medium/large repositories without adding tree-sitter or regex dependencies.
//!
//! Supported languages:
//! - **Rust** (`.rs`): `fn`, `struct`, `enum`, `trait`, `impl`, `type`, `mod`, `const`, `use`
//! - **Python** (`.py`): `class`, `def`, `async def`, `import` / `from ... import`
//! - **JavaScript / TypeScript** (`.js`, `.mjs`, `.cjs`, `.jsx`, `.ts`, `.tsx`):
//!   `function`, `class`, `interface`, `type`, `export const`, `import` / `require`
//! - **Go** (`.go`): `func`, `type`, `import`
//!
//! Security invariants:
//! - Delegates all path enumeration and containment strictly to [`GitRepoHandler::list_files`]
//!   and [`GitRepoHandler::resolve_safe_path`] (rejecting `..`, symlinks, and `.git/`).
//! - Caps per-file read bytes, scanned file count, symbols per file, and rendered UTF-8 bytes.

use crate::repo_fix::GitRepoHandler;
use omega_core::{OmegaError, Result};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::Read;
use std::path::Path;

/// Default maximum files included in a rendered [`RepoMap`].
pub const DEFAULT_REPO_MAP_MAX_FILES: usize = 32;
/// Default maximum symbols listed per file in a [`RepoMap`].
pub const DEFAULT_REPO_MAP_MAX_SYMBOLS_PER_FILE: usize = 16;
/// Default maximum UTF-8 bytes for [`RepoMap::rendered`].
pub const DEFAULT_REPO_MAP_MAX_BYTES: usize = 8 * 1024;
/// Default maximum repository files scanned when building a [`RepoMap`].
pub const DEFAULT_REPO_MAP_MAX_SCAN_FILES: usize = 160;
/// Maximum bytes read from a single source file during symbol indexing.
const MAX_INDEX_SINGLE_FILE_BYTES: usize = 32 * 1024;
/// Maximum UTF-8 bytes kept for a single symbol signature line.
const MAX_SIGNATURE_BYTES: usize = 120;

/// Coarse category of an indexed source symbol.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RepoSymbolKind {
    /// Function or method definition.
    Function,
    /// Struct / record definition.
    Struct,
    /// Enumeration definition.
    Enum,
    /// Trait definition (Rust).
    Trait,
    /// Inherent or trait `impl` block (Rust).
    Impl,
    /// Class definition (Python / JS / TS).
    Class,
    /// Interface definition (TypeScript / Go).
    Interface,
    /// Type alias definition.
    TypeAlias,
    /// Submodule declaration.
    Module,
    /// Exported / public constant.
    Constant,
}

/// Single extracted symbol definition within a repository file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RepoSymbol {
    /// Symbol category.
    pub kind: RepoSymbolKind,
    /// Primary identifier name.
    pub name: String,
    /// 1-indexed line number in the file.
    pub line_number: usize,
    /// Compact single-line signature truncated safely on UTF-8 boundaries.
    pub signature: String,
}

/// Indexed summary for one repository source file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RepoFileSummary {
    /// Repository-relative POSIX path.
    pub relative_path: String,
    /// Detected language identifier (`rust`, `python`, `typescript`, `javascript`, `go`, `other`).
    pub language: String,
    /// Number of lines scanned in the bounded file prefix.
    pub line_count: usize,
    /// Extracted symbols (capped by `max_symbols_per_file`).
    pub symbols: Vec<RepoSymbol>,
    /// Extracted module/import references (deduplicated, capped).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub imports: Vec<String>,
    /// Count of other scanned files referencing this file's stem or symbols.
    pub inbound_refs: usize,
    /// Deterministic combined centrality + focus relevance score.
    pub score: usize,
}

/// Configuration options for [`build_repo_map`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RepoMapOptions {
    /// Optional repository-relative subdirectory scope (e.g., monorepo package path).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subdir: Option<String>,
    /// Optional focus query (e.g., user objective + failing test output) to boost matching files/symbols.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub focus_text: Option<String>,
    /// Maximum ranked files included in the rendered map (`1..=256`).
    #[serde(default = "default_max_files")]
    pub max_files: usize,
    /// Maximum symbols retained per file (`1..=64`).
    #[serde(default = "default_max_symbols_per_file")]
    pub max_symbols_per_file: usize,
    /// Maximum UTF-8 bytes in [`RepoMap::rendered`] (`512..=65536`).
    #[serde(default = "default_max_bytes")]
    pub max_bytes: usize,
    /// Maximum repository files scanned (`1..=512`).
    #[serde(default = "default_max_scan_files")]
    pub max_scan_files: usize,
}

const fn default_max_files() -> usize {
    DEFAULT_REPO_MAP_MAX_FILES
}

const fn default_max_symbols_per_file() -> usize {
    DEFAULT_REPO_MAP_MAX_SYMBOLS_PER_FILE
}

const fn default_max_bytes() -> usize {
    DEFAULT_REPO_MAP_MAX_BYTES
}

const fn default_max_scan_files() -> usize {
    DEFAULT_REPO_MAP_MAX_SCAN_FILES
}

impl Default for RepoMapOptions {
    fn default() -> Self {
        Self {
            subdir: None,
            focus_text: None,
            max_files: DEFAULT_REPO_MAP_MAX_FILES,
            max_symbols_per_file: DEFAULT_REPO_MAP_MAX_SYMBOLS_PER_FILE,
            max_bytes: DEFAULT_REPO_MAP_MAX_BYTES,
            max_scan_files: DEFAULT_REPO_MAP_MAX_SCAN_FILES,
        }
    }
}

/// Ranked multi-language repository symbol index and compact LLM-ready rendered overview.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RepoMap {
    /// Total repository files scanned within bounds.
    pub total_files_scanned: usize,
    /// Number of ranked files included in `entries` and `rendered`.
    pub files_included: usize,
    /// Total symbols represented across `entries`.
    pub total_symbols: usize,
    /// Ranked file summaries (highest score first).
    pub entries: Vec<RepoFileSummary>,
    /// Compact byte-bounded text representation suitable for CLI display or LLM prompts.
    pub rendered: String,
}

/// Builds a ranked, byte-bounded multi-language [`RepoMap`] for a Git repository.
pub fn build_repo_map(repo_root: &Path, options: &RepoMapOptions) -> Result<RepoMap> {
    let handler = GitRepoHandler::new(repo_root)?;
    build_repo_map_with_handler(&handler, options)
}

/// Builds a ranked, byte-bounded multi-language [`RepoMap`] using an existing [`GitRepoHandler`].
pub fn build_repo_map_with_handler(
    handler: &GitRepoHandler,
    options: &RepoMapOptions,
) -> Result<RepoMap> {
    let max_files = options.max_files.clamp(1, 256);
    let max_symbols_per_file = options.max_symbols_per_file.clamp(1, 64);
    let max_bytes = options.max_bytes.clamp(512, 64 * 1024);
    let max_scan_files = options.max_scan_files.clamp(1, 512);

    let all_files = handler.list_files(options.subdir.as_deref(), max_scan_files)?;
    let mut raw_entries: Vec<(RepoFileSummary, BTreeSet<String>)> = Vec::new();
    let mut symbol_owners: BTreeMap<String, Vec<usize>> = BTreeMap::new();
    let mut stem_owners: BTreeMap<String, Vec<usize>> = BTreeMap::new();

    for rel in &all_files {
        let Ok(safe_path) = handler.resolve_safe_path(rel) else {
            continue;
        };
        let Ok(content) = read_bounded_utf8(&safe_path, MAX_INDEX_SINGLE_FILE_BYTES) else {
            continue;
        };
        let lang = detect_language(rel);
        let line_count = content.lines().count();
        let (mut symbols, imports) = extract_symbols_and_imports(lang, &content);
        symbols.truncate(max_symbols_per_file);

        let idx = raw_entries.len();
        for sym in &symbols {
            if is_rankable_symbol(&sym.name) {
                symbol_owners
                    .entry(sym.name.to_ascii_lowercase())
                    .or_default()
                    .push(idx);
            }
        }
        if let Some(stem) = Path::new(rel).file_stem().and_then(|s| s.to_str()) {
            let lower = stem.to_ascii_lowercase();
            if is_rankable_symbol(&lower)
                && !matches!(lower.as_str(), "mod" | "lib" | "index" | "__init__")
            {
                stem_owners.entry(lower).or_default().push(idx);
            }
        }

        let tokens = extract_identifier_set(&content);
        raw_entries.push((
            RepoFileSummary {
                relative_path: rel.clone(),
                language: lang.to_string(),
                line_count,
                symbols,
                imports,
                inbound_refs: 0,
                score: 0,
            },
            tokens,
        ));
    }

    // Compute token document frequency so ubiquitous identifiers (e.g. `status`,
    // `open`, `step`) don't inflate cross-file inbound references in larger repos.
    let total_scanned = raw_entries.len();
    let max_doc_freq = (total_scanned * 3 / 10).max(5);
    let mut token_doc_freq: BTreeMap<&str, usize> = BTreeMap::new();
    for (_, tokens) in &raw_entries {
        for tok in tokens {
            *token_doc_freq.entry(tok.as_str()).or_insert(0) += 1;
        }
    }

    // Compute cross-file inbound reference counts deterministically.
    let mut inbound_counts = vec![0usize; total_scanned];
    for (src_idx, (summary, tokens)) in raw_entries.iter().enumerate() {
        let mut referenced_targets = BTreeSet::new();
        for tok in tokens {
            if total_scanned >= 10
                && token_doc_freq.get(tok.as_str()).copied().unwrap_or(0) > max_doc_freq
            {
                continue;
            }
            if let Some(owners) = symbol_owners.get(tok) {
                if owners.len() <= 3 {
                    for &owner_idx in owners {
                        if owner_idx != src_idx {
                            referenced_targets.insert(owner_idx);
                        }
                    }
                }
            }
            if let Some(owners) = stem_owners.get(tok) {
                if owners.len() <= 3 {
                    for &owner_idx in owners {
                        if owner_idx != src_idx {
                            referenced_targets.insert(owner_idx);
                        }
                    }
                }
            }
        }
        for imp in &summary.imports {
            for seg in imp
                .split(|c: char| !c.is_ascii_alphanumeric() && c != '_')
                .filter(|s| s.len() >= 3)
            {
                let lower = seg.to_ascii_lowercase();
                if let Some(owners) = stem_owners.get(&lower) {
                    if owners.len() <= 3 {
                        for &owner_idx in owners {
                            if owner_idx != src_idx {
                                referenced_targets.insert(owner_idx);
                            }
                        }
                    }
                }
            }
        }
        for target_idx in referenced_targets {
            inbound_counts[target_idx] = inbound_counts[target_idx].saturating_add(1);
        }
    }

    let focus_lower = options
        .focus_text
        .as_deref()
        .unwrap_or("")
        .to_ascii_lowercase();
    let focus_tokens: Vec<&str> = focus_lower
        .split(|c: char| !c.is_alphanumeric() && c != '_' && c != '-')
        .filter(|t| t.len() >= 3)
        .collect();

    let mut summaries: Vec<RepoFileSummary> = raw_entries
        .into_iter()
        .enumerate()
        .map(|(idx, (mut summary, _))| {
            summary.inbound_refs = inbound_counts[idx];
            // Cap raw centrality score so strong focus matches can reliably
            // bring target modules to the top even in large repositories.
            let mut score = summary.inbound_refs.min(30).saturating_mul(10);
            if !summary.symbols.is_empty() {
                score = score.saturating_add(summary.symbols.len().min(10));
            }
            if !focus_lower.is_empty() {
                let path_lower = summary.relative_path.to_ascii_lowercase();
                if focus_lower.contains(&path_lower) {
                    score = score.saturating_add(400);
                }
                if let Some(fname) = Path::new(&summary.relative_path)
                    .file_name()
                    .and_then(|n| n.to_str())
                {
                    let fname_lower = fname.to_ascii_lowercase();
                    if fname_lower.len() >= 3 && focus_lower.contains(&fname_lower) {
                        score = score.saturating_add(200);
                    }
                }
                let mut sym_token_hits = 0usize;
                for sym in &summary.symbols {
                    let sym_lower = sym.name.to_ascii_lowercase();
                    if is_rankable_symbol(&sym_lower) && focus_lower.contains(&sym_lower) {
                        score = score.saturating_add(120);
                    } else if sym_token_hits < 5
                        && focus_tokens.iter().any(|tok| sym_lower.contains(tok))
                    {
                        score = score.saturating_add(40);
                        sym_token_hits += 1;
                    }
                }
                for tok in &focus_tokens {
                    if path_lower.contains(tok) {
                        score = score.saturating_add(180);
                    }
                }
            }
            summary.score = score;
            summary
        })
        .collect();

    summaries.sort_by(|a, b| {
        b.score
            .cmp(&a.score)
            .then_with(|| b.inbound_refs.cmp(&a.inbound_refs))
            .then_with(|| a.relative_path.cmp(&b.relative_path))
    });
    summaries.truncate(max_files);

    let (included_entries, rendered) = render_repo_map(&summaries, max_bytes);
    let total_symbols: usize = included_entries.iter().map(|e| e.symbols.len()).sum();

    Ok(RepoMap {
        total_files_scanned: total_scanned,
        files_included: included_entries.len(),
        total_symbols,
        entries: included_entries,
        rendered,
    })
}

fn render_repo_map(
    summaries: &[RepoFileSummary],
    max_bytes: usize,
) -> (Vec<RepoFileSummary>, String) {
    let mut out = String::new();
    let mut included = Vec::new();

    for entry in summaries {
        let mut block = format!(
            "{} ({}, {}L, refs={}):\n",
            entry.relative_path, entry.language, entry.line_count, entry.inbound_refs
        );
        if entry.symbols.is_empty() {
            block.push_str("  (no indexed symbols)\n");
        } else {
            for sym in &entry.symbols {
                block.push_str(&format!("  L{}: {}\n", sym.line_number, sym.signature));
            }
        }

        if out.len().saturating_add(block.len()) > max_bytes {
            if out.is_empty() {
                let truncated = truncate_utf8_safe(&block, max_bytes);
                out.push_str(&truncated);
                included.push(entry.clone());
            }
            break;
        }
        out.push_str(&block);
        included.push(entry.clone());
    }

    (included, out)
}

fn detect_language(rel_path: &str) -> &'static str {
    let ext = Path::new(rel_path)
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase());
    match ext.as_deref() {
        Some("rs") => "rust",
        Some("py" | "pyi") => "python",
        Some("ts" | "tsx" | "mts" | "cts") => "typescript",
        Some("js" | "jsx" | "mjs" | "cjs") => "javascript",
        Some("go") => "go",
        _ => "other",
    }
}

fn is_rankable_symbol(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    if lower.len() < 3 {
        return false;
    }
    !matches!(
        lower.as_str(),
        "new"
            | "default"
            | "main"
            | "run"
            | "get"
            | "set"
            | "fmt"
            | "from"
            | "into"
            | "test"
            | "tests"
            | "self"
            | "init"
            | "__init__"
            | "error"
            | "result"
            | "value"
            | "data"
            | "config"
            | "options"
    )
}

fn extract_identifier_set(content: &str) -> BTreeSet<String> {
    let mut set = BTreeSet::new();
    for tok in content.split(|c: char| !c.is_ascii_alphanumeric() && c != '_') {
        if tok.len() >= 3 && tok.len() <= 64 {
            set.insert(tok.to_ascii_lowercase());
        }
    }
    set
}

fn extract_symbols_and_imports(lang: &str, content: &str) -> (Vec<RepoSymbol>, Vec<String>) {
    match lang {
        "rust" => extract_rust(content),
        "python" => extract_python(content),
        "typescript" | "javascript" => extract_js_ts(content),
        "go" => extract_go(content),
        _ => (Vec::new(), Vec::new()),
    }
}

fn extract_rust(content: &str) -> (Vec<RepoSymbol>, Vec<String>) {
    let mut symbols = Vec::new();
    let mut imports = BTreeSet::new();

    for (idx, raw_line) in content.lines().enumerate() {
        let line_no = idx + 1;
        let trimmed = raw_line.trim();
        if trimmed.is_empty() || trimmed.starts_with("//") || trimmed.starts_with("/*") {
            continue;
        }
        let code = strip_line_comment(trimmed, "//").trim();
        if code.is_empty() {
            continue;
        }

        if let Some(rest) = code
            .strip_prefix("use ")
            .or_else(|| code.strip_prefix("pub use "))
        {
            let cleaned = rest.trim_end_matches(';').trim();
            if !cleaned.is_empty() && imports.len() < 24 {
                imports.insert(truncate_utf8_safe(cleaned, 80));
            }
            continue;
        }

        let stripped = strip_rust_visibility(code);
        let stripped_async = stripped
            .strip_prefix("async ")
            .or_else(|| stripped.strip_prefix("const "))
            .or_else(|| stripped.strip_prefix("unsafe "))
            .unwrap_or(stripped);

        let parsed = if let Some(rest) = stripped_async.strip_prefix("fn ") {
            first_ident(rest).map(|n| (RepoSymbolKind::Function, n))
        } else if let Some(rest) = stripped.strip_prefix("struct ") {
            first_ident(rest).map(|n| (RepoSymbolKind::Struct, n))
        } else if let Some(rest) = stripped.strip_prefix("enum ") {
            first_ident(rest).map(|n| (RepoSymbolKind::Enum, n))
        } else if let Some(rest) = stripped.strip_prefix("trait ") {
            first_ident(rest).map(|n| (RepoSymbolKind::Trait, n))
        } else if let Some(rest) = stripped.strip_prefix("type ") {
            first_ident(rest).map(|n| (RepoSymbolKind::TypeAlias, n))
        } else if let Some(rest) = stripped.strip_prefix("mod ") {
            first_ident(rest).map(|n| (RepoSymbolKind::Module, n))
        } else if let Some(rest) = stripped.strip_prefix("const ") {
            // Only index public/top-level SCREAMING_CASE constants (skip `const fn` handled above).
            first_ident(rest)
                .filter(|n| n.chars().all(|c| !c.is_ascii_lowercase()))
                .map(|n| (RepoSymbolKind::Constant, n))
        } else if stripped.starts_with("impl ") || stripped.starts_with("impl<") {
            extract_rust_impl_target(stripped).map(|n| (RepoSymbolKind::Impl, n))
        } else {
            None
        };

        if let Some((kind, name)) = parsed {
            let sig = clean_signature(code, '{');
            symbols.push(RepoSymbol {
                kind,
                name,
                line_number: line_no,
                signature: sig,
            });
        }
    }

    (symbols, imports.into_iter().collect())
}

fn strip_rust_visibility(s: &str) -> &str {
    if let Some(rest) = s.strip_prefix("pub(") {
        if let Some(close) = rest.find(')') {
            return rest[close + 1..].trim_start();
        }
    }
    s.strip_prefix("pub ").map(str::trim_start).unwrap_or(s)
}

fn extract_rust_impl_target(s: &str) -> Option<String> {
    let before_brace = s.split('{').next().unwrap_or(s);
    let before_where = before_brace.split(" where").next().unwrap_or(before_brace);
    // Prefer the type after ` for ` if trait impl (`impl Trait for Type`), else last ident.
    let target = before_where
        .rsplit(" for ")
        .next()
        .unwrap_or(before_where)
        .trim();
    let without_generics = target.split('<').next().unwrap_or(target).trim();
    let last_seg = without_generics
        .rsplit("::")
        .next()
        .unwrap_or(without_generics);
    first_ident(last_seg)
}

fn extract_python(content: &str) -> (Vec<RepoSymbol>, Vec<String>) {
    let mut symbols = Vec::new();
    let mut imports = BTreeSet::new();

    for (idx, raw_line) in content.lines().enumerate() {
        let line_no = idx + 1;
        let indent = raw_line.len() - raw_line.trim_start_matches([' ', '\t']).len();
        let trimmed = raw_line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let code = strip_line_comment(trimmed, "#").trim();
        if code.is_empty() {
            continue;
        }

        if indent == 0 && (code.starts_with("import ") || code.starts_with("from ")) {
            if imports.len() < 24 {
                imports.insert(truncate_utf8_safe(code, 80));
            }
            continue;
        }

        // Skip deeply nested inner closures (> 4 spaces indent) to keep map focused on module/class APIs.
        if indent > 4 {
            continue;
        }

        let parsed = if let Some(rest) = code.strip_prefix("class ") {
            first_ident(rest).map(|n| (RepoSymbolKind::Class, n))
        } else if let Some(rest) = code.strip_prefix("async def ") {
            first_ident(rest).map(|n| (RepoSymbolKind::Function, n))
        } else if let Some(rest) = code.strip_prefix("def ") {
            first_ident(rest).map(|n| (RepoSymbolKind::Function, n))
        } else {
            None
        };

        if let Some((kind, name)) = parsed {
            let prefix = if indent > 0 { "  " } else { "" };
            let head = code
                .trim_end_matches("...")
                .trim()
                .trim_end_matches(':')
                .trim();
            let sig = format!("{prefix}{head}");
            symbols.push(RepoSymbol {
                kind,
                name,
                line_number: line_no,
                signature: truncate_utf8_safe(&sig, MAX_SIGNATURE_BYTES),
            });
        }
    }

    (symbols, imports.into_iter().collect())
}

fn extract_js_ts(content: &str) -> (Vec<RepoSymbol>, Vec<String>) {
    let mut symbols = Vec::new();
    let mut imports = BTreeSet::new();

    for (idx, raw_line) in content.lines().enumerate() {
        let line_no = idx + 1;
        let trimmed = raw_line.trim();
        if trimmed.is_empty() || trimmed.starts_with("//") || trimmed.starts_with("/*") {
            continue;
        }
        let code = strip_line_comment(trimmed, "//").trim();
        if code.is_empty() {
            continue;
        }

        if code.starts_with("import ") || code.contains("require(") {
            if imports.len() < 24 {
                imports.insert(truncate_utf8_safe(code.trim_end_matches(';'), 80));
            }
            if code.starts_with("import ") {
                continue;
            }
        }

        let no_export = code
            .strip_prefix("export default ")
            .or_else(|| code.strip_prefix("export declare "))
            .or_else(|| code.strip_prefix("export "))
            .or_else(|| code.strip_prefix("declare "))
            .unwrap_or(code);
        let no_async = no_export.strip_prefix("async ").unwrap_or(no_export);

        let parsed = if let Some(rest) = no_async.strip_prefix("function ") {
            first_ident(rest).map(|n| (RepoSymbolKind::Function, n))
        } else if let Some(rest) = no_export.strip_prefix("class ") {
            first_ident(rest).map(|n| (RepoSymbolKind::Class, n))
        } else if let Some(rest) = no_export.strip_prefix("interface ") {
            first_ident(rest).map(|n| (RepoSymbolKind::Interface, n))
        } else if let Some(rest) = no_export.strip_prefix("type ") {
            first_ident(rest).map(|n| (RepoSymbolKind::TypeAlias, n))
        } else if code.starts_with("export const ") {
            let rest = code.strip_prefix("export const ").unwrap_or("");
            first_ident(rest).map(|n| {
                let kind = if rest.contains("=>") {
                    RepoSymbolKind::Function
                } else {
                    RepoSymbolKind::Constant
                };
                (kind, n)
            })
        } else {
            None
        };

        if let Some((kind, name)) = parsed {
            let sig = clean_signature(code, '{');
            symbols.push(RepoSymbol {
                kind,
                name,
                line_number: line_no,
                signature: sig,
            });
        }
    }

    (symbols, imports.into_iter().collect())
}

fn extract_go(content: &str) -> (Vec<RepoSymbol>, Vec<String>) {
    let mut symbols = Vec::new();
    let mut imports = BTreeSet::new();

    for (idx, raw_line) in content.lines().enumerate() {
        let line_no = idx + 1;
        let trimmed = raw_line.trim();
        if trimmed.is_empty() || trimmed.starts_with("//") {
            continue;
        }
        let code = strip_line_comment(trimmed, "//").trim();
        if code.is_empty() {
            continue;
        }

        if let Some(rest) = code.strip_prefix("import ") {
            let cleaned = rest.trim_matches(['"', '(', ')']).trim();
            if !cleaned.is_empty() && imports.len() < 24 {
                imports.insert(truncate_utf8_safe(cleaned, 80));
            }
            continue;
        }

        let parsed = if let Some(rest) = code.strip_prefix("func ") {
            // Handle method receiver `func (r *Recv) Name(...)` or plain `func Name(...)`.
            let after_recv = if let Some(r) = rest.strip_prefix('(') {
                r.find(')').map(|pos| r[pos + 1..].trim_start())
            } else {
                Some(rest)
            };
            after_recv
                .and_then(first_ident)
                .map(|n| (RepoSymbolKind::Function, n))
        } else if let Some(rest) = code.strip_prefix("type ") {
            first_ident(rest).map(|n| {
                let kind = if rest.contains(" interface") {
                    RepoSymbolKind::Interface
                } else if rest.contains(" struct") {
                    RepoSymbolKind::Struct
                } else {
                    RepoSymbolKind::TypeAlias
                };
                (kind, n)
            })
        } else {
            None
        };

        if let Some((kind, name)) = parsed {
            let sig = clean_signature(code, '{');
            symbols.push(RepoSymbol {
                kind,
                name,
                line_number: line_no,
                signature: sig,
            });
        }
    }

    (symbols, imports.into_iter().collect())
}

fn strip_line_comment<'a>(s: &'a str, marker: &str) -> &'a str {
    // Simple quote-aware strip so URLs like `"https://..."` are preserved.
    let mut in_double = false;
    let mut in_single = false;
    let mut escaped = false;
    for (idx, ch) in s.char_indices() {
        if escaped {
            escaped = false;
            continue;
        }
        if ch == '\\' && (in_double || in_single) {
            escaped = true;
            continue;
        }
        if ch == '"' && !in_single {
            in_double = !in_double;
        } else if ch == '\'' && !in_double {
            in_single = !in_single;
        } else if !in_double && !in_single && s[idx..].starts_with(marker) {
            return &s[..idx];
        }
    }
    s
}

fn first_ident(s: &str) -> Option<String> {
    let trimmed = s.trim_start();
    let mut chars = trimmed.chars();
    let first = chars.next()?;
    if !(first.is_alphabetic() || first == '_' || first == '$') {
        return None;
    }
    let mut out = String::new();
    out.push(first);
    for ch in chars {
        if ch.is_alphanumeric() || ch == '_' || ch == '$' {
            out.push(ch);
        } else {
            break;
        }
    }
    Some(out)
}

fn clean_signature(code: &str, stop_char: char) -> String {
    let head = code.split(stop_char).next().unwrap_or(code).trim();
    truncate_utf8_safe(head, MAX_SIGNATURE_BYTES)
}

fn truncate_utf8_safe(s: &str, max_bytes: usize) -> String {
    if s.len() <= max_bytes {
        return s.to_string();
    }
    let ellipsis = "…";
    let cap = max_bytes.saturating_sub(ellipsis.len());
    let mut end = cap.min(s.len());
    while end > 0 && !s.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}{ellipsis}", &s[..end])
}

fn read_bounded_utf8(path: &Path, max_bytes: usize) -> Result<String> {
    let file = fs::File::open(path).map_err(|err| {
        OmegaError::Persist(format!("failed to open '{}': {err}", path.display()))
    })?;
    let mut buf = Vec::new();
    file.take(max_bytes as u64)
        .read_to_end(&mut buf)
        .map_err(|err| {
            OmegaError::Persist(format!("failed to read '{}': {err}", path.display()))
        })?;
    String::from_utf8(buf).map_err(|err| {
        OmegaError::Config(format!(
            "file '{}' is not valid UTF-8: {err}",
            path.display()
        ))
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Command;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::time::{SystemTime, UNIX_EPOCH};

    static MAP_SEQ: AtomicU64 = AtomicU64::new(1);

    fn make_temp_git_repo(prefix: &str, files: &[(&str, &str)]) -> std::path::PathBuf {
        let seq = MAP_SEQ.fetch_add(1, Ordering::Relaxed);
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let dir = std::env::temp_dir().join(format!("omega-repomap-{prefix}-{seq}-{nanos}"));
        fs::create_dir_all(&dir).expect("create repo dir");
        for (rel, body) in files {
            let p = dir.join(rel);
            if let Some(parent) = p.parent() {
                fs::create_dir_all(parent).expect("create parent");
            }
            fs::write(&p, body).expect("write file");
        }
        for args in [
            &["init", "-q"][..],
            &["config", "user.email", "map@omega.local"][..],
            &["config", "user.name", "Omega RepoMap"][..],
            &["add", "."][..],
            &["commit", "-q", "-m", "init"][..],
        ] {
            let st = Command::new("git")
                .args(args)
                .current_dir(&dir)
                .status()
                .expect("run git");
            assert!(st.success(), "git {args:?} failed");
        }
        dir
    }

    #[test]
    fn extracts_multilang_symbols_and_ranks_central_and_focused_files_first() {
        let repo = make_temp_git_repo(
            "multilang",
            &[
                (
                    "src/money.rs",
                    "pub struct MoneyCents(pub i64);\npub fn checked_debit(balance: u64, amount: u64) -> Option<u64> {\n    balance.checked_sub(amount)\n}\n",
                ),
                (
                    "src/ledger.rs",
                    "use crate::money::checked_debit;\npub fn transfer_with_fee(a: u64, b: u64) -> Option<u64> {\n    checked_debit(a, b)\n}\n",
                ),
                (
                    "py/invoice.py",
                    "from decimal import Decimal\nclass InvoiceCalculator:\n    def compute_tax_cents(self, net: int) -> int:\n        return net\n",
                ),
                (
                    "web/router.ts",
                    "import { normalizePath } from './norm';\nexport interface RouteMatch { ok: boolean; }\nexport function matchRoutePrefix(path: string): boolean { return true; }\n",
                ),
                (
                    "go/worker.go",
                    "package worker\nimport \"context\"\ntype JobQueue struct{}\nfunc (q *JobQueue) DispatchJob(id string) error { return nil }\n",
                ),
            ],
        );

        let map = build_repo_map(
            &repo,
            &RepoMapOptions {
                focus_text: Some("Fix checked_debit underflow in money.rs".into()),
                ..RepoMapOptions::default()
            },
        )
        .expect("build repo map");

        assert_eq!(map.total_files_scanned, 5);
        assert_eq!(map.files_included, 5);
        assert!(map.total_symbols >= 7);
        // `src/money.rs` is BOTH referenced by `src/ledger.rs` AND matches focus_text!
        assert_eq!(map.entries[0].relative_path, "src/money.rs");
        assert!(map.entries[0].inbound_refs >= 1);
        assert!(map.rendered.contains("checked_debit"));
        assert!(map.rendered.contains("InvoiceCalculator"));
        assert!(map.rendered.contains("matchRoutePrefix"));
        assert!(map.rendered.contains("DispatchJob"));

        let _ = fs::remove_dir_all(&repo);
    }

    #[test]
    fn enforces_byte_cap_utf8_safety_and_subdir_containment() {
        let repo = make_temp_git_repo(
            "bounds",
            &[
                (
                    "pkg_a/core.py",
                    "def 处理中文订单计算_alpha(参数: str) -> str:\n    return 参数\n",
                ),
                ("pkg_b/other.py", "def unrelated_beta():\n    return 1\n"),
            ],
        );

        let map = build_repo_map(
            &repo,
            &RepoMapOptions {
                subdir: Some("pkg_a".into()),
                max_bytes: 512,
                ..RepoMapOptions::default()
            },
        )
        .expect("scoped repo map");

        assert_eq!(map.files_included, 1);
        assert_eq!(map.entries[0].relative_path, "pkg_a/core.py");
        assert!(map.rendered.len() <= 512);
        assert!(map.rendered.contains("处理中文订单计算_alpha"));

        // Path traversal in subdir must fail closed.
        assert!(build_repo_map(
            &repo,
            &RepoMapOptions {
                subdir: Some("../etc".into()),
                ..RepoMapOptions::default()
            },
        )
        .is_err());

        let _ = fs::remove_dir_all(&repo);
    }
}
