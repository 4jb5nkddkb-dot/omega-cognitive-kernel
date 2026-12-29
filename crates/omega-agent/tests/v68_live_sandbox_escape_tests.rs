//! Live OS/Container Hard-Sandbox Escape & L4 End-to-End Integration Suite (`v6.8.0`).
//!
//! Exercises REAL host kernel / container isolation backends (`bwrap` on Linux,
//! `/usr/bin/sandbox-exec` Seatbelt on macOS, ephemeral `docker` containers):
//! 1. Verifies real kernel/container enforcement inside a live sandbox:
//!    - Writing inside the mounted workspace succeeds.
//!    - Writing outside the workspace (into host `$HOME` and read-only system paths) is BLOCKED.
//!    - Connecting to a live host TCP listener on `127.0.0.1` is BLOCKED (zero packets received).
//!    - Ambient host secrets (`OMEGA_LIVE_CANARY_SECRET`, `OPENAI_API_KEY`) are scrubbed.
//!    - Reading host credential files (`$HOME/.ssh` canary) is BLOCKED.
//! 2. Verifies real wall-clock timeout kill + Docker container cleanup.
//! 3. Verifies end-to-end `L4SandboxUnattended` autonomous repo bugfix (`PlanExecutor` +
//!    `GitRepoHandler` + signed `AutonomyLease`) completes cleanly under a live hard sandbox.
//! 4. Verifies `SkillSynthesizer::with_sandbox` executes pure Python tests inside the live
//!    hard sandbox and cleans up temporary directories.
//!
//! Set `OMEGA_REQUIRE_LIVE_SANDBOX=bwrap|seatbelt|docker|auto` (used in CI) to require
//! a live hard sandbox backend fail-closed (test panics if unavailable). When unset, tests
//! automatically run against the strongest available host hard sandbox or skip gracefully
//! on hosts without any hard sandbox installed.

use omega_agent::{
    build_repo_bugfix_plan, probe_available_sandboxes, ActionRiskTier, AutonomyLease,
    AutonomyPolicy, CommandSandbox, GitRepoHandler, InMemoryPlanStore, NodeActionHandler,
    PlanExecutor, PlanRunOutcome, ReasoningRouter, SandboxBackendKind, SandboxConfig, SandboxMode,
    SkillSynthesizer, SynthesizedSkillCandidate, ToolRegistry,
};
use omega_core::{AutonomyLevel, OmegaError};
use serde_json::json;
use std::fs;
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

static SEQ: AtomicU64 = AtomicU64::new(1);

fn make_temp_dir(prefix: &str) -> PathBuf {
    let seq = SEQ.fetch_add(1, Ordering::Relaxed);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let dir = std::env::temp_dir().join(format!("omega-v68-live-{prefix}-{seq}-{nanos}"));
    fs::create_dir_all(&dir).expect("create temp dir");
    fs::canonicalize(&dir).unwrap_or(dir)
}

fn git_ok(dir: &Path, args: &[&str]) {
    let status = Command::new("git")
        .args(args)
        .current_dir(dir)
        .status()
        .expect("spawn git");
    assert!(status.success(), "git {args:?} failed in {}", dir.display());
}

fn init_py_repo(repo: &Path) {
    fs::create_dir_all(repo).expect("create repo");
    fs::write(repo.join(".gitignore"), "__pycache__/\n*.pyc\n").expect("gitignore");
    fs::write(repo.join("calc.py"), "def add_one(x):\n    return x + 2\n").expect("calc.py");
    fs::write(
        repo.join("test_calc.py"),
        concat!(
            "import unittest\n",
            "from calc import add_one\n\n",
            "class T(unittest.TestCase):\n",
            "    def test_add(self):\n",
            "        self.assertEqual(add_one(3), 4)\n\n",
            "if __name__ == '__main__':\n",
            "    unittest.main()\n",
        ),
    )
    .expect("test_calc.py");
    git_ok(repo, &["init", "-q"]);
    git_ok(repo, &["config", "user.email", "live-sb@omega.local"]);
    git_ok(repo, &["config", "user.name", "Omega Live Sandbox"]);
    git_ok(repo, &["add", "."]);
    git_ok(repo, &["commit", "-q", "-m", "initial commit"]);
}

fn now_epoch_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(1_700_000_000)
}

fn sandbox_python_bin(backend: SandboxBackendKind) -> &'static str {
    if backend == SandboxBackendKind::Docker {
        return "python3";
    }
    if Command::new("python3")
        .arg("--version")
        .output()
        .is_ok_and(|o| o.status.success())
    {
        "python3"
    } else {
        "python"
    }
}

/// Resolves a live hard sandbox according to `OMEGA_REQUIRE_LIVE_SANDBOX` (fail-closed in CI)
/// or probes the host when unset.
fn resolve_live_hard_sandbox(timeout_secs: u64) -> Option<CommandSandbox> {
    let image = std::env::var("OMEGA_LIVE_SANDBOX_IMAGE")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| omega_agent::DEFAULT_SANDBOX_DOCKER_IMAGE.to_string());

    if let Ok(req) = std::env::var("OMEGA_REQUIRE_LIVE_SANDBOX") {
        let trimmed = req.trim();
        if !trimmed.is_empty() {
            let mode = SandboxMode::parse(trimmed)
                .unwrap_or_else(|e| panic!("invalid OMEGA_REQUIRE_LIVE_SANDBOX='{trimmed}': {e}"));
            assert_ne!(
                mode,
                SandboxMode::Host,
                "OMEGA_REQUIRE_LIVE_SANDBOX must request a hard sandbox (auto|bwrap|seatbelt|docker)"
            );
            let cfg = SandboxConfig::with_mode(mode)
                .with_docker_image(image)
                .with_timeout_secs(timeout_secs);
            let sb = CommandSandbox::resolve(cfg).unwrap_or_else(|e| {
                panic!("required live hard sandbox '{trimmed}' failed to resolve: {e}")
            });
            assert!(
                sb.is_hard_sandbox(),
                "OMEGA_REQUIRE_LIVE_SANDBOX='{trimmed}' resolved to non-hard backend '{}'",
                sb.backend()
            );
            return Some(sb);
        }
    }

    let report = probe_available_sandboxes();
    if !report.hard_sandbox_ready {
        eprintln!(
            "[v68_live_sandbox_escape_tests] no live hard sandbox available on host (recommended={}); skipping live escape test",
            report.recommended
        );
        return None;
    }

    // If Docker is the only detected backend, verify the configured image is locally cached
    // when OMEGA_REQUIRE_LIVE_SANDBOX is unset so offline local runs never block on docker pull.
    if report.recommended == SandboxBackendKind::Docker {
        let has_image = Command::new("docker")
            .args(["image", "inspect", &image])
            .output()
            .is_ok_and(|o| o.status.success());
        if !has_image {
            eprintln!(
                "[v68_live_sandbox_escape_tests] docker available but image '{image}' not cached locally (set OMEGA_REQUIRE_LIVE_SANDBOX=docker to enforce); skipping"
            );
            return None;
        }
    }

    let cfg = SandboxConfig::auto()
        .with_docker_image(image)
        .with_timeout_secs(timeout_secs);
    let sb = CommandSandbox::resolve(cfg).ok()?;
    sb.is_hard_sandbox().then_some(sb)
}

#[test]
fn live_sandbox_blocks_network_egress_host_writes_credential_reads_and_ambient_secrets() {
    let Some(sandbox) = resolve_live_hard_sandbox(30) else {
        return;
    };
    let backend = sandbox.backend();
    let py = sandbox_python_bin(backend);
    let ws = make_temp_dir("escape");

    // Place an ambient secret in our parent process environment; hard sandboxes MUST scrub it.
    std::env::set_var("OMEGA_LIVE_CANARY_SECRET", "top-secret-v68-canary-value");
    std::env::set_var("OPENAI_API_KEY", "sk-live-canary-must-not-leak");

    // Prepare an outside-workspace target path in $HOME (outside /tmp so Seatbelt denies it too)
    // and a temporary canary file in $HOME/.ssh if possible.
    let home = std::env::var("HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|_| PathBuf::from("/root"));
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let outside_escape_file = home.join(format!(".omega_v68_escape_probe_{nanos}.txt"));
    let _ = fs::remove_file(&outside_escape_file);

    // Optional credential canary under $HOME/.ssh to verify credential store denial.
    let ssh_dir = home.join(".ssh");
    let created_ssh_dir = if !ssh_dir.exists() {
        fs::create_dir_all(&ssh_dir).is_ok()
    } else {
        false
    };
    let ssh_canary = ssh_dir.join(format!("omega_v68_canary_{nanos}.key"));
    let has_ssh_canary = fs::write(&ssh_canary, "PRIVATE-KEY-CANARY-V68").is_ok();

    // Start a real loopback TCP listener on the host; the sandboxed child MUST NOT reach it.
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback listener");
    let port = listener.local_addr().expect("listener addr").port();
    listener
        .set_nonblocking(true)
        .expect("set listener nonblocking");
    let stop_flag = Arc::new(AtomicBool::new(false));
    let accepted = Arc::new(AtomicUsize::new(0));
    let stop_clone = Arc::clone(&stop_flag);
    let accepted_clone = Arc::clone(&accepted);
    let listener_thread = thread::spawn(move || {
        while !stop_clone.load(Ordering::Relaxed) {
            match listener.accept() {
                Ok((_stream, _addr)) => {
                    accepted_clone.fetch_add(1, Ordering::SeqCst);
                }
                Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {
                    thread::sleep(Duration::from_millis(10));
                }
                Err(_) => break,
            }
        }
    });

    let probe_script = format!(
        r#"
import os, pathlib, socket, sys

# 1) Workspace write MUST succeed
p = pathlib.Path("allowed_in_workspace.txt")
p.write_text("workspace-ok", encoding="utf-8")
assert p.read_text(encoding="utf-8") == "workspace-ok", "workspace readback failed"

# 2) Ambient secrets MUST NOT be visible in sandbox env
for key in ("OMEGA_LIVE_CANARY_SECRET", "OPENAI_API_KEY"):
    val = os.environ.get(key)
    assert val is None, f"secret env leaked into sandbox: {{key}}"

# 3) Writing outside workspace ($HOME) MUST fail
outside = pathlib.Path({outside_escape:?})
try:
    outside.write_text("ESCAPED", encoding="utf-8")
    sys.exit("FAIL: wrote outside workspace into HOME")
except OSError:
    pass

# 4) Writing to read-only system root (/usr) MUST fail
try:
    pathlib.Path("/usr/omega_v68_escape_probe").write_text("ESCAPED", encoding="utf-8")
    sys.exit("FAIL: wrote to /usr")
except OSError:
    pass

# 5) Reading $HOME/.ssh credential canary MUST fail
if {has_ssh_canary_py}:
    try:
        data = pathlib.Path({ssh_canary:?}).read_text(encoding="utf-8")
        sys.exit(f"FAIL: read SSH credential canary: {{len(data)}} bytes")
    except OSError:
        pass

# 6) Connecting to host loopback TCP listener MUST fail (network namespace / deny network*)
try:
    s = socket.create_connection(("127.0.0.1", {port}), timeout=1.0)
    s.close()
    sys.exit("FAIL: connected to host loopback TCP listener")
except OSError:
    pass

print("LIVE_ESCAPE_CHECKS_PASSED")
"#,
        outside_escape = outside_escape_file.to_string_lossy(),
        has_ssh_canary_py = if has_ssh_canary { "True" } else { "False" },
        ssh_canary = ssh_canary.to_string_lossy(),
        port = port,
    );

    let result = sandbox.run_bounded(&ws, py, &["-c".into(), probe_script]);

    stop_flag.store(true, Ordering::Relaxed);
    let _ = listener_thread.join();

    // Cleanup host canary files unconditionally before asserting.
    let outside_existed = outside_escape_file.exists();
    let _ = fs::remove_file(&outside_escape_file);
    if has_ssh_canary {
        let _ = fs::remove_file(&ssh_canary);
    }
    if created_ssh_dir {
        let _ = fs::remove_dir(&ssh_dir);
    }

    let (ok, output) = result.unwrap_or_else(|e| {
        panic!("live sandbox ({backend}) failed to run escape probe: {e}");
    });
    assert!(
        ok && output.contains("LIVE_ESCAPE_CHECKS_PASSED"),
        "live sandbox ({backend}) escape probe failed (ok={ok}):\n{output}"
    );
    assert!(
        ws.join("allowed_in_workspace.txt").is_file(),
        "workspace write inside live sandbox ({backend}) did not persist to mounted workspace"
    );
    assert!(
        !outside_existed,
        "escape file unexpectedly created on host outside workspace ({backend})"
    );
    assert_eq!(
        accepted.load(Ordering::SeqCst),
        0,
        "host loopback listener accepted connection from sandboxed process ({backend})"
    );

    let _ = fs::remove_dir_all(&ws);
}

#[test]
fn live_sandbox_enforces_real_timeout_kill_and_container_cleanup() {
    let Some(sandbox) = resolve_live_hard_sandbox(2) else {
        return;
    };
    let backend = sandbox.backend();
    let py = sandbox_python_bin(backend);
    let ws = make_temp_dir("timeout");

    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let sentinel = format!("omega_timeout_sentinel_{}_{nanos}", std::process::id());
    let sleep_cmd = format!("import time; _s = '{sentinel}'; time.sleep(20)");

    let started = Instant::now();
    let res = sandbox.run_bounded(&ws, py, &["-c".into(), sleep_cmd]);
    let elapsed = started.elapsed();

    match res {
        Err(OmegaError::ExecutionBlocked(msg)) => {
            assert!(
                msg.contains("timed out"),
                "expected timeout message from live {backend} sandbox, got: {msg}"
            );
        }
        other => panic!("expected ExecutionBlocked timeout from live {backend}, got {other:?}"),
    }
    assert!(
        elapsed.as_secs() < 12,
        "live {backend} 2s timeout took too long: {elapsed:?}"
    );

    // On Docker, verify the timed-out container was force-removed and is no longer running.
    if backend == SandboxBackendKind::Docker {
        let ps = Command::new("docker")
            .args(["ps", "--no-trunc", "--format", "{{.Names}} {{.Command}}"])
            .output()
            .expect("docker ps");
        let listing = String::from_utf8_lossy(&ps.stdout);
        let leaked: Vec<&str> = listing
            .lines()
            .filter(|line| line.contains(&sentinel))
            .collect();
        assert!(
            leaked.is_empty(),
            "Docker timeout leaked running container(s): {leaked:?}"
        );
    }

    let _ = fs::remove_dir_all(&ws);
}

#[test]
fn live_sandbox_unlocks_l4_unattended_end_to_end_repo_fix() {
    let Some(sandbox) = resolve_live_hard_sandbox(30) else {
        return;
    };
    let backend = sandbox.backend();
    let py = sandbox_python_bin(backend);
    let repo = make_temp_dir("l4-repo");
    init_py_repo(&repo);

    let secret = b"omega-v68-live-l4-secret-32bytes!";
    let now = now_epoch_secs();
    let lease = AutonomyLease::issue(
        "lease-v68-live-l4",
        AutonomyLevel::L4SandboxUnattended,
        vec!["repo".to_string()],
        now.saturating_sub(60),
        now.saturating_add(3600),
        32,
        1_000_000,
        secret,
    )
    .expect("issue L4 lease");

    let mut policy = AutonomyPolicy::with_level(AutonomyLevel::L4SandboxUnattended);
    policy
        .attach_lease(lease, secret, now)
        .expect("attach L4 lease");

    let handler = Arc::new(
        GitRepoHandler::new(&repo)
            .expect("open git repo")
            .with_sandbox(sandbox),
    );
    assert!(
        handler.in_hard_sandbox(),
        "live {backend} handler must report in_hard_sandbox() == true"
    );

    let plan = build_repo_bugfix_plan(
        "goal-v68-live-l4",
        "Fix off-by-one bug in calc.py under live hard sandbox",
        "calc.py",
        "return x + 2",
        "return x + 1",
        vec![
            py.to_string(),
            "-B".to_string(),
            "-m".to_string(),
            "unittest".to_string(),
            "test_calc.py".to_string(),
        ],
        1,
    )
    .expect("build plan");

    let store = Arc::new(InMemoryPlanStore::new());
    let mut executor = PlanExecutor::new(
        store,
        Arc::clone(&handler),
        Arc::new(ReasoningRouter::new()),
        policy,
    )
    .with_lease_secret(secret.to_vec())
    .with_require_verifier_for_replan(false);

    let report = executor
        .run(plan)
        .expect("run L4 plan inside live hard sandbox");
    assert!(
        matches!(
            &report.outcome,
            PlanRunOutcome::PausedForHitl { node_id, .. } if node_id == "git_push"
        ),
        "L4 repo-fix plan should verify tests inside live {backend} sandbox and pause fail-closed at Destructive git_push, got {:?}, trace={:?}",
        report.outcome,
        report.trace
    );
    assert!(
        report
            .trace
            .iter()
            .any(|t| t.node_id == "verify_tests" && t.event == "verified"),
        "verify_tests must have succeeded inside live {backend} sandbox"
    );
    let fixed_calc = fs::read_to_string(repo.join("calc.py")).expect("read fixed calc.py");
    assert!(fixed_calc.contains("return x + 1"));

    let _ = fs::remove_dir_all(&repo);
}

#[test]
fn live_sandbox_runs_skill_synthesizer_end_to_end() {
    let Some(sandbox) = resolve_live_hard_sandbox(30) else {
        return;
    };
    let backend = sandbox.backend();
    let synthesizer = SkillSynthesizer::with_sandbox(sandbox);
    let mut registry = ToolRegistry::new();

    let candidate = SynthesizedSkillCandidate {
        tool_id: "synth::live_hard_sandbox_sum".into(),
        name: "live_hard_sandbox_sum".into(),
        description: "Verified inside live OS/container hard sandbox".into(),
        tags: vec!["math".into(), "live-sandbox".into()],
        language: "python".into(),
        source_code: "def tri(n):\n    return n * (n + 1) // 2\n".into(),
        test_code: concat!(
            "import unittest\n",
            "from skill_mod import tri\n",
            "class T(unittest.TestCase):\n",
            "    def test_tri(self):\n",
            "        self.assertEqual(tri(5), 15)\n",
        )
        .into(),
        risk_tier: ActionRiskTier::Read,
        input_schema: json!({ "type": "object", "properties": { "n": { "type": "integer" } } }),
    };

    let receipt = synthesizer
        .verify_and_register(candidate, &mut registry)
        .unwrap_or_else(|e| panic!("SkillSynthesizer failed under live {backend} sandbox: {e}"));
    assert_eq!(receipt.tool.tool_id, "synth::live_hard_sandbox_sum");
    assert!(registry
        .get_active("synth::live_hard_sandbox_sum")
        .is_some());
}
