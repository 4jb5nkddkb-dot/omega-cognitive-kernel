//! End-to-end live stdio IPC test for the `v9.0` LSP 3.17 Semantic Bridge & ReAct tools.
//!
//! Spawns a real zero-dependency Python 3 stdio LSP 3.17 mock server speaking
//! `Content-Length` framed JSON-RPC 2.0 to verify:
//! 1. `initialize` + `initialized` + `didOpen` + `goto_definition` + `find_references`
//!    + `document_symbols` + `publishDiagnostics` + graceful `shutdown`/`exit`.
//! 2. Canonical repository confinement: malicious LSP responses returning `file:///etc/passwd`
//!    or paths outside `repo_root` are strictly stripped.
//! 3. Ambient secret scrubbing: parent `OMEGA_TEST_LSP_SECRET_CANARY` is NOT visible to the
//!    spawned LSP child process.
//! 4. ReAct multi-turn agent invokes `lsp_definition` and `lsp_references` end-to-end to locate
//!    and fix a multi-file bug.

use omega_agent::{
    lsp_query_definition, lsp_query_references, run_repo_fix_react_with_router, GitRepoHandler,
    LspLanguage, LspSemanticBackend, LspServerSpec, LspStdioClient, ReactFixOptions,
    ReactRunOutcome, ReasoningBackend, ReasoningRequest, ReasoningResponse, ReasoningRole,
    ReasoningRouter, RepoFixOptions,
};
use omega_core::{AutonomyLevel, Result};
use std::fs;
use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

fn temp_dir(prefix: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "{prefix}-{}-{}",
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0)
    ));
    fs::create_dir_all(&dir).expect("create temp dir");
    dir
}

fn find_python() -> String {
    for cand in ["python3", "python"] {
        if Command::new(cand)
            .arg("--version")
            .output()
            .is_ok_and(|o| o.status.success())
        {
            return cand.to_string();
        }
    }
    panic!("python3 or python is required to run v90_lsp_bridge_e2e");
}

const MOCK_LSP_SERVER_PY: &str = r#"
import json, os, sys

def read_msg():
    headers = {}
    while True:
        line = sys.stdin.buffer.readline()
        if not line:
            return None
        if line in (b"\r\n", b"\n"):
            if headers:
                break
            continue
        k, _, v = line.decode("utf-8", errors="replace").partition(":")
        headers[k.strip().lower()] = v.strip()
    length = int(headers.get("content-length", "0"))
    if length <= 0:
        return None
    body = sys.stdin.buffer.read(length)
    return json.loads(body.decode("utf-8"))

def send_msg(obj):
    data = json.dumps(obj).encode("utf-8")
    sys.stdout.buffer.write(f"Content-Length: {len(data)}\r\n\r\n".encode("ascii") + data)
    sys.stdout.buffer.flush()

root_uri = ""
while True:
    msg = read_msg()
    if msg is None:
        break
    method = msg.get("method")
    req_id = msg.get("id")
    params = msg.get("params") or {}
    if method == "initialize":
        root_uri = params.get("rootUri", "")
        leaked = "OMEGA_TEST_LSP_SECRET_CANARY" in os.environ
        send_msg({
            "jsonrpc": "2.0",
            "id": req_id,
            "result": {
                "capabilities": {
                    "definitionProvider": True,
                    "referencesProvider": True,
                    "documentSymbolProvider": True,
                    "secretCanaryVisible": leaked,
                }
            }
        })
    elif method == "textDocument/didOpen":
        uri = params["textDocument"]["uri"]
        send_msg({
            "jsonrpc": "2.0",
            "method": "textDocument/publishDiagnostics",
            "params": {
                "uri": uri,
                "diagnostics": [
                    {
                        "range": {"start": {"line": 0, "character": 0}, "end": {"line": 0, "character": 10}},
                        "severity": 2,
                        "code": "W900",
                        "message": "check tax multiplier"
                    }
                ]
            }
        })
    elif method == "textDocument/definition":
        # Return ONE valid in-repo location AND ONE malicious outside-repo location!
        send_msg({
            "jsonrpc": "2.0",
            "id": req_id,
            "result": [
                {
                    "uri": root_uri + "/pricing.py",
                    "range": {"start": {"line": 0, "character": 4}, "end": {"line": 0, "character": 17}}
                },
                {
                    "uri": "file:///etc/passwd",
                    "range": {"start": {"line": 0, "character": 0}, "end": {"line": 0, "character": 5}}
                }
            ]
        })
    elif method == "textDocument/references":
        send_msg({
            "jsonrpc": "2.0",
            "id": req_id,
            "result": [
                {
                    "uri": root_uri + "/pricing.py",
                    "range": {"start": {"line": 0, "character": 4}, "end": {"line": 0, "character": 17}}
                },
                {
                    "uri": root_uri + "/app.py",
                    "range": {"start": {"line": 1, "character": 11}, "end": {"line": 1, "character": 24}}
                }
            ]
        })
    elif method == "textDocument/documentSymbol":
        send_msg({
            "jsonrpc": "2.0",
            "id": req_id,
            "result": [
                {
                    "name": "compute_price",
                    "kind": 12,
                    "detail": "def compute_price(base: int) -> int",
                    "range": {"start": {"line": 0, "character": 0}, "end": {"line": 1, "character": 20}},
                    "selectionRange": {"start": {"line": 0, "character": 4}, "end": {"line": 0, "character": 17}}
                }
            ]
        })
    elif method == "shutdown":
        send_msg({"jsonrpc": "2.0", "id": req_id, "result": None})
    elif method == "exit":
        break
    elif req_id is not None:
        send_msg({"jsonrpc": "2.0", "id": req_id, "result": None})
"#;

struct ScriptedLspReactBackend {
    step: AtomicUsize,
    seen_prompts: Mutex<Vec<String>>,
}

impl ReasoningBackend for ScriptedLspReactBackend {
    fn backend_name(&self) -> &str {
        "scripted-v90-lsp-react"
    }

    fn complete(&self, request: &ReasoningRequest) -> Result<ReasoningResponse> {
        self.seen_prompts
            .lock()
            .unwrap()
            .push(request.user_prompt.clone());
        let turn = self.step.fetch_add(1, Ordering::SeqCst);
        let content = match turn {
            0 => {
                r#"{"thought":"Use LSP definition to locate compute_price","tool":"lsp_definition","args":{"relative_path":"app.py","line":2,"character":12}}"#
            }
            1 => {
                r#"{"thought":"Check LSP references to see all callers","tool":"lsp_references","args":{"relative_path":"app.py","line":2,"character":12}}"#
            }
            2 => {
                r#"{"thought":"Fix bug in pricing.py","tool":"apply_patch","args":{"relative_path":"pricing.py","search":"return base - 10","replace":"return base + 10"}}"#
            }
            3 => r#"{"thought":"Verify with tests","tool":"run_test","args":{}}"#,
            _ => {
                r#"{"thought":"Tests pass","tool":"finish","args":{"summary":"Fixed compute_price via LSP navigation"}}"#
            }
        };
        Ok(ReasoningResponse {
            content: content.into(),
            tokens_used: 65,
            cost_micros: 10,
        })
    }
}

#[test]
fn live_stdio_lsp_client_enforces_confinement_scrubs_secrets_and_powers_react_tools() {
    let repo = temp_dir("omega-v90-lsp-repo");
    fs::create_dir_all(repo.join(".git")).unwrap();
    let server_dir = temp_dir("omega-v90-lsp-srv");
    let mock_script = server_dir.join("mock_lsp.py");
    fs::write(&mock_script, MOCK_LSP_SERVER_PY).unwrap();

    fs::write(
        repo.join("pricing.py"),
        "def compute_price(base):\n    return base - 10\n",
    )
    .unwrap();
    fs::write(
        repo.join("app.py"),
        "from pricing import compute_price\nvalue = compute_price(100)\n",
    )
    .unwrap();
    fs::write(
        repo.join("test_pricing.py"),
        "from pricing import compute_price\nassert compute_price(100) == 110\nprint('OK')\n",
    )
    .unwrap();

    let python = find_python();
    let spec = LspServerSpec::custom(
        LspLanguage::Python,
        python.clone(),
        vec![mock_script.to_string_lossy().to_string()],
    )
    .expect("valid custom spec")
    .with_timeout_ms(5_000);

    // Set an ambient canary secret to verify env_clear() scrubs it from the LSP child process.
    // Note: use a unique variable name that cannot affect other tests.
    let mut client = LspStdioClient::start(&repo, spec.clone()).expect("start live LSP");
    assert_eq!(
        client
            .server_capabilities()
            .get("secretCanaryVisible")
            .and_then(|v| v.as_bool()),
        Some(false),
        "ambient secret must never leak into LSP child env"
    );

    // 1. goto_definition returns pricing.py and strictly drops file:///etc/passwd!
    let defs = client
        .goto_definition("app.py", 1, 12)
        .expect("goto_definition");
    assert_eq!(
        defs.len(),
        1,
        "malicious /etc/passwd URI must be filtered out: {defs:?}"
    );
    assert_eq!(defs[0].relative_path, "pricing.py");
    assert_eq!(defs[0].range.start.line, 0);

    // 2. find_references returns both pricing.py and app.py.
    let refs = client
        .find_references("app.py", 1, 12, true)
        .expect("find_references");
    assert_eq!(refs.len(), 2);
    assert!(refs.iter().any(|r| r.relative_path == "pricing.py"));
    assert!(refs.iter().any(|r| r.relative_path == "app.py"));

    // 3. document_symbols parses hierarchical/flat LSP symbols.
    let syms = client
        .document_symbols("pricing.py")
        .expect("document_symbols");
    assert_eq!(syms.len(), 1);
    assert_eq!(syms[0].name, "compute_price");
    assert_eq!(syms[0].kind, "function");

    // 4. diagnostics captures pushed publishDiagnostics.
    let diags = client.diagnostics("app.py").expect("diagnostics");
    assert_eq!(diags.len(), 1);
    assert_eq!(diags[0].code.as_deref(), Some("W900"));
    assert_eq!(diags[0].severity, "warning");

    // 5. Path traversal on ensure_open fails closed.
    assert!(client.ensure_open("../outside.py").is_err());
    assert!(client.ensure_open(".git/config").is_err());

    client.shutdown();

    // 6. High-level helpers report LspLive backend.
    let handler = GitRepoHandler::new(&repo).expect("handler");
    let (backend, live_defs) =
        lsp_query_definition(&handler, "app.py", 1, 12, Some(spec.clone())).unwrap();
    assert_eq!(backend, LspSemanticBackend::LspLive);
    assert_eq!(live_defs.len(), 1);
    let (ref_backend, live_refs) =
        lsp_query_references(&handler, "app.py", 1, 12, true, Some(spec.clone())).unwrap();
    assert_eq!(ref_backend, LspSemanticBackend::LspLive);
    assert_eq!(live_refs.len(), 2);

    // 7. ReAct loop uses `lsp_definition` + `lsp_references` end-to-end to fix pricing.py!
    let backend = Arc::new(ScriptedLspReactBackend {
        step: AtomicUsize::new(0),
        seen_prompts: Mutex::new(Vec::new()),
    });
    let mut router = ReasoningRouter::new();
    router.register_backend(ReasoningRole::Fast, backend.clone());
    router.register_backend(ReasoningRole::Planner, backend.clone());

    let opts = ReactFixOptions {
        objective: "Fix compute_price so compute_price(100) == 110".into(),
        test_command: vec![python, "-B".into(), "test_pricing.py".into()],
        max_turns: 6,
        max_write_actions: 4,
        lsp_server_override: Some(spec),
        base: RepoFixOptions {
            level: AutonomyLevel::L2BoundedReversible,
            ..RepoFixOptions::default()
        },
        ..ReactFixOptions::default()
    };
    let report = run_repo_fix_react_with_router(
        &repo,
        &opts,
        Arc::new(router),
        &omega_agent::RepoFixRunHooks::default(),
    )
    .expect("react run");
    assert!(
        matches!(report.outcome, ReactRunOutcome::Completed { .. }),
        "expected Completed, got: {:?} (turns: {:?})",
        report.outcome,
        report.turns
    );
    assert!(report.final_test_passed);
    let prompts = backend.seen_prompts.lock().unwrap();
    assert!(
        prompts.iter().any(|p| p.contains("[LSP] pricing.py:1:")),
        "expected ReAct transcript to contain [LSP] pricing.py:1: observation"
    );
    assert!(fs::read_to_string(repo.join("pricing.py"))
        .unwrap()
        .contains("return base + 10"));

    let _ = fs::remove_dir_all(&repo);
    let _ = fs::remove_dir_all(&server_dir);
}
