//! Pure-Rust zero-dependency LSP 3.17 stdio JSON-RPC 2.0 client (`Content-Length` framed).
//!
//! Enforces strict security invariants:
//! - Spawns only validated executables directly via `std::process::Command` (no shell).
//! - Clears ambient environment variables (`env_clear()`) and forwards only [`ALLOWED_LSP_ENV_VARS`].
//! - Reads responses on a dedicated thread so every RPC honors a bounded wall-clock timeout.
//! - Confines every returned `file://` URI to `canonical_repo_root` (blocks `..`, symlinks, `.git/`).
//! - Sends graceful `shutdown` + `exit` and forcibly reaps the child in [`Drop`].

use super::refactor::{
    parse_hover_value, parse_prepare_rename_value, parse_workspace_edit_value,
    parse_workspace_symbols_value,
};
use super::types::{
    validate_rename_identifier, LspDiagnosticItem, LspDocumentSymbol, LspHoverInfo, LspLanguage,
    LspLocation, LspPosition, LspPrepareRenameResult, LspRange, LspServerSpec, LspWorkspaceEdit,
    LspWorkspaceSymbol, ALLOWED_LSP_ENV_VARS, MAX_LSP_MESSAGE_BYTES, MAX_LSP_RESULTS,
};
use omega_core::{OmegaError, Result};
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::path::{Component, Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{self, Receiver};
use std::thread;
use std::time::{Duration, Instant};

/// Encodes an absolute filesystem path into an RFC 8089 `file://` URI.
#[must_use]
pub fn path_to_file_uri(path: &Path) -> String {
    let raw = path.to_string_lossy().replace('\\', "/");
    let trimmed = raw.strip_prefix("//?/").unwrap_or(&raw);
    let mut out = String::from("file://");
    if !trimmed.starts_with('/') {
        out.push('/');
    }
    for byte in trimmed.as_bytes() {
        let ch = *byte as char;
        if ch.is_ascii_alphanumeric() || matches!(ch, '/' | '-' | '_' | '.' | '~' | ':') {
            out.push(ch);
        } else {
            out.push_str(&format!("%{:02X}", byte));
        }
    }
    out
}

/// Decodes a `file://` URI into a [`PathBuf`] and verifies canonical containment inside `canonical_repo_root`.
/// Returns `None` if the URI is non-file, escapes `canonical_repo_root`, or targets `.git/`.
#[must_use]
pub fn file_uri_to_repo_relative(uri: &str, canonical_repo_root: &Path) -> Option<String> {
    let rest = uri.strip_prefix("file://")?;
    let path_part = if let Some(after_local) = rest.strip_prefix("localhost/") {
        format!("/{after_local}")
    } else if rest.starts_with('/') {
        rest.to_string()
    } else {
        // Reject remote UNC / non-local hosts.
        return None;
    };
    let decoded = percent_decode(&path_part)?;
    // On Windows `file:///C:/foo` has a leading slash before drive letter.
    let normalized = if decoded.len() >= 3
        && decoded.as_bytes()[0] == b'/'
        && decoded.as_bytes()[1].is_ascii_alphabetic()
        && decoded.as_bytes()[2] == b':'
    {
        &decoded[1..]
    } else {
        &decoded
    };
    let candidate = PathBuf::from(normalized);
    let canonical = fs::canonicalize(&candidate).ok()?;
    let rel = canonical.strip_prefix(canonical_repo_root).ok()?;
    if rel.as_os_str().is_empty() {
        return None;
    }
    for comp in rel.components() {
        match comp {
            Component::Normal(seg) if seg == ".git" => return None,
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => return None,
            _ => {}
        }
    }
    Some(rel.to_string_lossy().replace('\\', "/"))
}

fn percent_decode(input: &str) -> Option<String> {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            if i + 2 >= bytes.len() {
                return None;
            }
            let hi = (bytes[i + 1] as char).to_digit(16)?;
            let lo = (bytes[i + 2] as char).to_digit(16)?;
            let b = ((hi << 4) | lo) as u8;
            if b == 0 {
                return None;
            }
            out.push(b);
            i += 3;
        } else {
            if bytes[i] == 0 {
                return None;
            }
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

/// Writes a single LSP `Content-Length`-framed JSON-RPC 2.0 message.
pub fn write_lsp_frame<W: Write>(writer: &mut W, msg: &Value) -> Result<()> {
    let body = serde_json::to_vec(msg)
        .map_err(|e| OmegaError::Config(format!("failed serializing LSP message: {e}")))?;
    if body.len() > MAX_LSP_MESSAGE_BYTES {
        return Err(OmegaError::ConstraintViolation(format!(
            "LSP outbound message exceeds MAX_LSP_MESSAGE_BYTES ({MAX_LSP_MESSAGE_BYTES})"
        )));
    }
    write!(writer, "Content-Length: {}\r\n\r\n", body.len())
        .and_then(|()| writer.write_all(&body))
        .and_then(|()| writer.flush())
        .map_err(|e| OmegaError::ExecutionBlocked(format!("LSP stdio write failed: {e}")))
}

/// Reads a single LSP `Content-Length`-framed JSON-RPC 2.0 message.
/// Returns `Ok(None)` on clean EOF.
pub fn read_lsp_frame<R: BufRead>(reader: &mut R) -> Result<Option<Value>> {
    let mut content_length: Option<usize> = None;
    let mut header_lines = 0usize;
    loop {
        let mut line = String::new();
        let n = reader
            .read_line(&mut line)
            .map_err(|e| OmegaError::ExecutionBlocked(format!("LSP header read failed: {e}")))?;
        if n == 0 {
            return Ok(None);
        }
        let trimmed = line.trim_end_matches(['\r', '\n']);
        if trimmed.is_empty() {
            if content_length.is_some() {
                break;
            }
            continue;
        }
        header_lines += 1;
        if header_lines > 32 {
            return Err(OmegaError::ConstraintViolation(
                "LSP frame exceeded max 32 header lines".into(),
            ));
        }
        if let Some((name, val)) = trimmed.split_once(':') {
            if name.trim().eq_ignore_ascii_case("content-length") {
                let parsed: usize = val.trim().parse().map_err(|_| {
                    OmegaError::ConstraintViolation(format!(
                        "invalid LSP Content-Length header: '{}'",
                        val.trim()
                    ))
                })?;
                if parsed == 0 || parsed > MAX_LSP_MESSAGE_BYTES {
                    return Err(OmegaError::ConstraintViolation(format!(
                        "LSP Content-Length {parsed} out of bounds (1..={MAX_LSP_MESSAGE_BYTES})"
                    )));
                }
                content_length = Some(parsed);
            }
        }
    }
    let len = content_length.ok_or_else(|| {
        OmegaError::ConstraintViolation("missing LSP Content-Length header".into())
    })?;
    let mut body = vec![0u8; len];
    reader
        .read_exact(&mut body)
        .map_err(|e| OmegaError::ExecutionBlocked(format!("LSP body read failed: {e}")))?;
    let val: Value = serde_json::from_slice(&body)
        .map_err(|e| OmegaError::ConstraintViolation(format!("invalid LSP JSON payload: {e}")))?;
    Ok(Some(val))
}

/// Active stdio LSP 3.17 client session pinned to a single canonical repository root.
pub struct LspStdioClient {
    canonical_root: PathBuf,
    spec: LspServerSpec,
    child: Option<Child>,
    stdin: Option<ChildStdin>,
    rx: Receiver<Result<Value>>,
    next_id: u64,
    opened_docs: BTreeSet<String>,
    cached_diagnostics: BTreeMap<String, Vec<LspDiagnosticItem>>,
    server_capabilities: Value,
}

impl std::fmt::Debug for LspStdioClient {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LspStdioClient")
            .field("canonical_root", &self.canonical_root)
            .field("program", &self.spec.program)
            .field("opened_docs", &self.opened_docs.len())
            .finish()
    }
}

impl Drop for LspStdioClient {
    fn drop(&mut self) {
        self.shutdown_internal();
    }
}

impl LspStdioClient {
    /// Spawns the configured LSP server with scrubbed environment and completes the `initialize` handshake.
    pub fn start(repo_root: &Path, spec: LspServerSpec) -> Result<Self> {
        spec.validate()?;
        let canonical_root = fs::canonicalize(repo_root).map_err(|e| {
            OmegaError::Config(format!(
                "LSP repo_root '{}' cannot be canonicalized: {e}",
                repo_root.display()
            ))
        })?;
        let mut cmd = Command::new(&spec.program);
        cmd.args(&spec.args)
            .current_dir(&canonical_root)
            .env_clear()
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        for var in ALLOWED_LSP_ENV_VARS {
            if let Ok(val) = std::env::var(var) {
                cmd.env(var, val);
            }
        }
        let mut child = cmd.spawn().map_err(|e| {
            OmegaError::ExecutionBlocked(format!(
                "failed to spawn LSP server '{}': {e}",
                spec.program
            ))
        })?;
        let stdin = child.stdin.take().ok_or_else(|| {
            OmegaError::ExecutionBlocked("LSP child process missing piped stdin".into())
        })?;
        let stdout = child.stdout.take().ok_or_else(|| {
            OmegaError::ExecutionBlocked("LSP child process missing piped stdout".into())
        })?;

        let (tx, rx) = mpsc::channel();
        thread::Builder::new()
            .name("omega-lsp-reader".into())
            .spawn(move || {
                let mut reader = BufReader::new(stdout);
                loop {
                    match read_lsp_frame(&mut reader) {
                        Ok(Some(msg)) => {
                            if tx.send(Ok(msg)).is_err() {
                                break;
                            }
                        }
                        Ok(None) => break,
                        Err(err) => {
                            let _ = tx.send(Err(err));
                            break;
                        }
                    }
                }
            })
            .map_err(|e| {
                OmegaError::ExecutionBlocked(format!("failed to spawn LSP reader thread: {e}"))
            })?;

        let mut client = Self {
            canonical_root,
            spec,
            child: Some(child),
            stdin: Some(stdin),
            rx,
            next_id: 1,
            opened_docs: BTreeSet::new(),
            cached_diagnostics: BTreeMap::new(),
            server_capabilities: Value::Null,
        };
        client.initialize()?;
        Ok(client)
    }

    /// Returns the raw `capabilities` JSON object advertised by the language server.
    #[must_use]
    pub fn server_capabilities(&self) -> &Value {
        &self.server_capabilities
    }

    fn initialize(&mut self) -> Result<()> {
        let root_uri = path_to_file_uri(&self.canonical_root);
        let root_name = self
            .canonical_root
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("workspace");
        let params = json!({
            "processId": std::process::id(),
            "clientInfo": { "name": "omega-cognitive-agent", "version": env!("CARGO_PKG_VERSION") },
            "rootUri": root_uri,
            "workspaceFolders": [{ "uri": root_uri, "name": root_name }],
            "capabilities": {
                "textDocument": {
                    "definition": { "linkSupport": true },
                    "references": {},
                    "hover": { "contentFormat": ["markdown", "plaintext"] },
                    "rename": { "prepareSupport": true },
                    "documentSymbol": { "hierarchicalDocumentSymbolSupport": true },
                    "publishDiagnostics": {},
                    "diagnostic": {}
                },
                "workspace": {
                    "symbol": {},
                    "workspaceEdit": { "documentChanges": true }
                }
            }
        });
        let result = self.send_request("initialize", params)?;
        self.server_capabilities = result.get("capabilities").cloned().unwrap_or(Value::Null);
        self.send_notification("initialized", json!({}))?;
        Ok(())
    }

    fn send_notification(&mut self, method: &str, params: Value) -> Result<()> {
        let stdin = self
            .stdin
            .as_mut()
            .ok_or_else(|| OmegaError::ExecutionBlocked("LSP session already shut down".into()))?;
        write_lsp_frame(
            stdin,
            &json!({
                "jsonrpc": "2.0",
                "method": method,
                "params": params,
            }),
        )
    }

    fn send_request(&mut self, method: &str, params: Value) -> Result<Value> {
        let id = self.next_id;
        self.next_id += 1;
        let stdin = self
            .stdin
            .as_mut()
            .ok_or_else(|| OmegaError::ExecutionBlocked("LSP session already shut down".into()))?;
        write_lsp_frame(
            stdin,
            &json!({
                "jsonrpc": "2.0",
                "id": id,
                "method": method,
                "params": params,
            }),
        )?;

        let timeout = Duration::from_millis(self.spec.timeout_ms.clamp(500, 60_000));
        let deadline = Instant::now() + timeout;
        loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return Err(OmegaError::ExecutionBlocked(format!(
                    "LSP request '{method}' timed out after {}ms",
                    self.spec.timeout_ms
                )));
            }
            let msg = match self.rx.recv_timeout(remaining) {
                Ok(Ok(val)) => val,
                Ok(Err(err)) => return Err(err),
                Err(mpsc::RecvTimeoutError::Timeout) => {
                    return Err(OmegaError::ExecutionBlocked(format!(
                        "LSP request '{method}' timed out after {}ms",
                        self.spec.timeout_ms
                    )));
                }
                Err(mpsc::RecvTimeoutError::Disconnected) => {
                    return Err(OmegaError::ExecutionBlocked(format!(
                        "LSP server exited before responding to '{method}'"
                    )));
                }
            };
            if let Some(resp_id) = msg.get("id").and_then(Value::as_u64) {
                // Server-to-client request (has both `id` and `method`): reply empty result to avoid deadlocks.
                if msg.get("method").is_some() {
                    if let Some(stdin) = self.stdin.as_mut() {
                        let _ = write_lsp_frame(
                            stdin,
                            &json!({ "jsonrpc": "2.0", "id": resp_id, "result": Value::Null }),
                        );
                    }
                    continue;
                }
                if resp_id == id {
                    if let Some(err) = msg.get("error") {
                        let message = err
                            .get("message")
                            .and_then(Value::as_str)
                            .unwrap_or("unknown LSP error");
                        let code = err.get("code").and_then(Value::as_i64).unwrap_or(-32000);
                        return Err(OmegaError::ExecutionBlocked(format!(
                            "LSP '{method}' error ({code}): {message}"
                        )));
                    }
                    return Ok(msg.get("result").cloned().unwrap_or(Value::Null));
                }
            } else {
                self.handle_notification(&msg);
            }
        }
    }

    fn handle_notification(&mut self, msg: &Value) {
        if msg.get("method").and_then(Value::as_str) == Some("textDocument/publishDiagnostics") {
            if let Some(params) = msg.get("params") {
                if let Some(uri) = params.get("uri").and_then(Value::as_str) {
                    if let Some(rel) = file_uri_to_repo_relative(uri, &self.canonical_root) {
                        let items = parse_diagnostics_array(
                            &rel,
                            params.get("diagnostics").and_then(Value::as_array),
                        );
                        self.cached_diagnostics.insert(rel, items);
                    }
                }
            }
        }
    }

    fn drain_pending_notifications(&mut self, wait_ms: u64) {
        let deadline = Instant::now() + Duration::from_millis(wait_ms);
        while Instant::now() < deadline {
            let rem = deadline.saturating_duration_since(Instant::now());
            match self.rx.recv_timeout(rem.min(Duration::from_millis(25))) {
                Ok(Ok(msg)) => {
                    if msg.get("id").is_none() {
                        self.handle_notification(&msg);
                    }
                }
                _ => break,
            }
        }
    }

    /// Safely resolves and opens a repository-relative file via `textDocument/didOpen`.
    pub fn ensure_open(&mut self, relative_path: &str) -> Result<String> {
        let abs = resolve_confined_file(&self.canonical_root, relative_path)?;
        let rel_norm = abs
            .strip_prefix(&self.canonical_root)
            .map_err(|_| OmegaError::SandboxRejection("path escaped repo_root".into()))?
            .to_string_lossy()
            .replace('\\', "/");
        let uri = path_to_file_uri(&abs);
        if self.opened_docs.contains(&rel_norm) {
            return Ok(uri);
        }
        let text = fs::read_to_string(&abs).map_err(|e| {
            OmegaError::Config(format!("failed to read '{relative_path}' for LSP: {e}"))
        })?;
        let lang_id = LspLanguage::infer_language_id_for_path(&rel_norm, self.spec.language);
        self.send_notification(
            "textDocument/didOpen",
            json!({
                "textDocument": {
                    "uri": uri,
                    "languageId": lang_id,
                    "version": 1,
                    "text": text,
                }
            }),
        )?;
        self.opened_docs.insert(rel_norm);
        Ok(uri)
    }

    /// Executes `textDocument/definition` at 0-based `(line, character)` and returns repo-confined locations.
    pub fn goto_definition(
        &mut self,
        relative_path: &str,
        line: u32,
        character: u32,
    ) -> Result<Vec<LspLocation>> {
        let uri = self.ensure_open(relative_path)?;
        let res = self.send_request(
            "textDocument/definition",
            json!({
                "textDocument": { "uri": uri },
                "position": { "line": line, "character": character }
            }),
        )?;
        Ok(parse_locations_value(&res, &self.canonical_root))
    }

    /// Executes `textDocument/references` at 0-based `(line, character)` and returns repo-confined locations.
    pub fn find_references(
        &mut self,
        relative_path: &str,
        line: u32,
        character: u32,
        include_declaration: bool,
    ) -> Result<Vec<LspLocation>> {
        let uri = self.ensure_open(relative_path)?;
        let res = self.send_request(
            "textDocument/references",
            json!({
                "textDocument": { "uri": uri },
                "position": { "line": line, "character": character },
                "context": { "includeDeclaration": include_declaration }
            }),
        )?;
        Ok(parse_locations_value(&res, &self.canonical_root))
    }

    /// Executes `textDocument/documentSymbol` and flattens hierarchical or flat symbols into bounded entries.
    pub fn document_symbols(&mut self, relative_path: &str) -> Result<Vec<LspDocumentSymbol>> {
        let uri = self.ensure_open(relative_path)?;
        let res = self.send_request(
            "textDocument/documentSymbol",
            json!({ "textDocument": { "uri": uri } }),
        )?;
        let mut out = Vec::new();
        if let Some(arr) = res.as_array() {
            collect_document_symbols(arr, relative_path, &self.canonical_root, &mut out);
        }
        out.truncate(MAX_LSP_RESULTS);
        Ok(out)
    }

    /// Queries pull diagnostics (`textDocument/diagnostic`) and falls back to pushed `publishDiagnostics`.
    pub fn diagnostics(&mut self, relative_path: &str) -> Result<Vec<LspDiagnosticItem>> {
        let uri = self.ensure_open(relative_path)?;
        let rel_norm = file_uri_to_repo_relative(&uri, &self.canonical_root)
            .unwrap_or_else(|| relative_path.replace('\\', "/"));
        if let Ok(res) = self.send_request(
            "textDocument/diagnostic",
            json!({ "textDocument": { "uri": uri } }),
        ) {
            if let Some(items) = res.get("items").and_then(Value::as_array) {
                return Ok(parse_diagnostics_array(&rel_norm, Some(items)));
            }
        }
        self.drain_pending_notifications(80);
        Ok(self
            .cached_diagnostics
            .get(&rel_norm)
            .cloned()
            .unwrap_or_default())
    }

    /// Executes `textDocument/hover` at 0-based `(line, character)` and returns bounded hover text.
    pub fn hover(
        &mut self,
        relative_path: &str,
        line: u32,
        character: u32,
    ) -> Result<Option<LspHoverInfo>> {
        let uri = self.ensure_open(relative_path)?;
        let res = self.send_request(
            "textDocument/hover",
            json!({
                "textDocument": { "uri": uri },
                "position": { "line": line, "character": character }
            }),
        )?;
        Ok(parse_hover_value(relative_path, &res))
    }

    /// Executes `textDocument/prepareRename` at 0-based `(line, character)` to validate renameability.
    pub fn prepare_rename(
        &mut self,
        relative_path: &str,
        line: u32,
        character: u32,
    ) -> Result<Option<LspPrepareRenameResult>> {
        let uri = self.ensure_open(relative_path)?;
        let res = self.send_request(
            "textDocument/prepareRename",
            json!({
                "textDocument": { "uri": uri },
                "position": { "line": line, "character": character }
            }),
        )?;
        Ok(parse_prepare_rename_value(&res))
    }

    /// Executes `textDocument/rename` and returns a strictly repo-confined [`LspWorkspaceEdit`].
    pub fn rename(
        &mut self,
        relative_path: &str,
        line: u32,
        character: u32,
        new_name: &str,
    ) -> Result<LspWorkspaceEdit> {
        validate_rename_identifier(new_name)?;
        let uri = self.ensure_open(relative_path)?;
        let res = self.send_request(
            "textDocument/rename",
            json!({
                "textDocument": { "uri": uri },
                "position": { "line": line, "character": character },
                "newName": new_name
            }),
        )?;
        parse_workspace_edit_value(&res, &self.canonical_root)
    }

    /// Executes `workspace/symbol` and returns strictly repo-confined symbols matching `query`.
    pub fn workspace_symbols(&mut self, query: &str) -> Result<Vec<LspWorkspaceSymbol>> {
        let res = self.send_request("workspace/symbol", json!({ "query": query }))?;
        Ok(parse_workspace_symbols_value(&res, &self.canonical_root))
    }

    /// Gracefully shuts down and reaps the underlying LSP server subprocess.
    pub fn shutdown(mut self) {
        self.shutdown_internal();
    }

    fn shutdown_internal(&mut self) {
        if self.stdin.is_some() {
            let _ = self.send_request("shutdown", Value::Null);
            let _ = self.send_notification("exit", Value::Null);
            self.stdin.take();
        }
        if let Some(mut child) = self.child.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

fn resolve_confined_file(canonical_root: &Path, relative_path: &str) -> Result<PathBuf> {
    let rel = Path::new(relative_path);
    if relative_path.trim().is_empty() || rel.is_absolute() {
        return Err(OmegaError::SandboxRejection(format!(
            "LSP path '{relative_path}' must be non-empty and repository-relative"
        )));
    }
    for comp in rel.components() {
        match comp {
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                return Err(OmegaError::SandboxRejection(format!(
                    "LSP path '{relative_path}' attempts path traversal"
                )));
            }
            Component::Normal(seg) if seg == ".git" => {
                return Err(OmegaError::SandboxRejection(
                    "LSP access to .git/ is forbidden".into(),
                ));
            }
            _ => {}
        }
    }
    let abs = fs::canonicalize(canonical_root.join(rel)).map_err(|e| {
        OmegaError::Config(format!(
            "LSP file '{relative_path}' not found or unreadable: {e}"
        ))
    })?;
    if !abs.starts_with(canonical_root) {
        return Err(OmegaError::SandboxRejection(format!(
            "LSP file '{relative_path}' escapes repository root via symlink"
        )));
    }
    Ok(abs)
}

pub(super) fn parse_range(v: &Value) -> Option<LspRange> {
    let s = v.get("start")?;
    let e = v.get("end")?;
    Some(LspRange {
        start: LspPosition {
            line: s.get("line")?.as_u64()? as u32,
            character: s.get("character")?.as_u64()? as u32,
        },
        end: LspPosition {
            line: e.get("line")?.as_u64()? as u32,
            character: e.get("character")?.as_u64()? as u32,
        },
    })
}

fn read_line_preview(canonical_root: &Path, rel: &str, zero_based_line: u32) -> Option<String> {
    let text = fs::read_to_string(canonical_root.join(rel)).ok()?;
    text.lines()
        .nth(zero_based_line as usize)
        .map(|s| s.trim().chars().take(160).collect())
}

fn parse_single_location(item: &Value, canonical_root: &Path) -> Option<LspLocation> {
    let (uri, range_val) = if let Some(uri) = item.get("uri").and_then(Value::as_str) {
        (uri, item.get("range")?)
    } else {
        let uri = item.get("targetUri").and_then(Value::as_str)?;
        let r = item
            .get("targetSelectionRange")
            .or_else(|| item.get("targetRange"))?;
        (uri, r)
    };
    let rel = file_uri_to_repo_relative(uri, canonical_root)?;
    let range = parse_range(range_val)?;
    let preview = read_line_preview(canonical_root, &rel, range.start.line);
    Some(LspLocation {
        relative_path: rel,
        range,
        preview,
    })
}

fn parse_locations_value(val: &Value, canonical_root: &Path) -> Vec<LspLocation> {
    let mut out = Vec::new();
    match val {
        Value::Array(items) => {
            for item in items {
                if out.len() >= MAX_LSP_RESULTS {
                    break;
                }
                if let Some(loc) = parse_single_location(item, canonical_root) {
                    out.push(loc);
                }
            }
        }
        Value::Object(_) => {
            if let Some(loc) = parse_single_location(val, canonical_root) {
                out.push(loc);
            }
        }
        _ => {}
    }
    out
}

pub(super) fn symbol_kind_label(kind_num: u64) -> &'static str {
    match kind_num {
        1 => "file",
        2 => "module",
        3 => "namespace",
        5 => "class",
        6 => "method",
        7 => "property",
        8 => "field",
        9 => "constructor",
        10 => "enum",
        11 => "interface",
        12 => "function",
        13 => "variable",
        14 => "constant",
        23 => "struct",
        _ => "symbol",
    }
}

fn collect_document_symbols(
    arr: &[Value],
    default_rel: &str,
    canonical_root: &Path,
    out: &mut Vec<LspDocumentSymbol>,
) {
    for item in arr {
        if out.len() >= MAX_LSP_RESULTS {
            break;
        }
        let Some(name) = item.get("name").and_then(Value::as_str) else {
            continue;
        };
        let kind = item
            .get("kind")
            .and_then(Value::as_u64)
            .map(symbol_kind_label)
            .unwrap_or("symbol")
            .to_string();
        let detail = item
            .get("detail")
            .and_then(Value::as_str)
            .map(ToString::to_string);
        if let Some(range) = item
            .get("selectionRange")
            .or_else(|| item.get("range"))
            .and_then(parse_range)
        {
            out.push(LspDocumentSymbol {
                name: name.to_string(),
                kind,
                relative_path: default_rel.replace('\\', "/"),
                range,
                detail,
            });
            if let Some(children) = item.get("children").and_then(Value::as_array) {
                collect_document_symbols(children, default_rel, canonical_root, out);
            }
        } else if let Some(loc) = item
            .get("location")
            .and_then(|l| parse_single_location(l, canonical_root))
        {
            out.push(LspDocumentSymbol {
                name: name.to_string(),
                kind,
                relative_path: loc.relative_path,
                range: loc.range,
                detail,
            });
        }
    }
}

fn parse_diagnostics_array(rel_path: &str, items: Option<&Vec<Value>>) -> Vec<LspDiagnosticItem> {
    let mut out = Vec::new();
    let Some(arr) = items else {
        return out;
    };
    for item in arr.iter().take(MAX_LSP_RESULTS) {
        let Some(message) = item.get("message").and_then(Value::as_str) else {
            continue;
        };
        let Some(range) = item.get("range").and_then(parse_range) else {
            continue;
        };
        let severity = match item.get("severity").and_then(Value::as_u64).unwrap_or(1) {
            1 => "error",
            2 => "warning",
            3 => "information",
            _ => "hint",
        }
        .to_string();
        let code = item.get("code").and_then(|c| {
            c.as_str()
                .map(ToString::to_string)
                .or_else(|| c.as_i64().map(|n| n.to_string()))
        });
        out.push(LspDiagnosticItem {
            relative_path: rel_path.to_string(),
            severity,
            message: message.chars().take(512).collect(),
            code,
            range,
        });
    }
    out
}
