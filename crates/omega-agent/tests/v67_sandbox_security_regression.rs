//! Adversarial Security & Regression Suite for `v6.7.0`.
//!
//! Covers fail-closed hard-sandbox & L4 autonomy invariants introduced in `v6.7.0`:
//! 1. `L4SandboxUnattended` autonomy fails closed on `Host` and networked sandboxes
//!    (`in_hard_sandbox() == false`) without mutating repository files, and unlocks only
//!    under a no-network OS/container hard sandbox while preserving scope, `Destructive`
//!    HITL gating, and kill-switch overrides.
//! 2. Command-spec builders block Docker flag/shell injection, macOS Seatbelt SBPL
//!    injection, NUL-byte smuggling, and ambient secret leakage (`clear_env = true`).
//! 3. Bounded execution enforces hard wall-clock timeouts (`ExecutionBlocked`) and
//!    strictly bounded stdout/stderr capture (`<= 4096` bytes) without memory DoS.
//! 4. `SandboxedPythonTestRunner` and `SkillSynthesizer::with_sandbox` reject non-Python
//!    languages, block forbidden imports & `Destructive` tools before execution, register
//!    verified pure Python tools, and clean up `0o700` temp directories unconditionally.
//! 5. Explicitly requesting an unavailable hard sandbox fails closed with `OmegaError::Config`
//!    without silently downgrading to `Host`, and invalid `SandboxConfig` limits are rejected.

use omega_agent::{
    build_repo_bugfix_plan, ActionRiskTier, AutonomyContext, AutonomyDecision, AutonomyLease,
    AutonomyPolicy, CommandSandbox, GitRepoHandler, InMemoryPlanStore, NodeActionHandler,
    PlanExecutor, PlanRunOutcome, ReasoningRouter, SandboxBackendKind, SandboxConfig, SandboxMode,
    SandboxedPythonTestRunner, SkillSynthesizer, SynthesisSandboxRunner, SynthesizedSkillCandidate,
    ToolRegistry,
};
use omega_core::{AutonomyLevel, OmegaError};
use serde_json::json;
use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Instant, SystemTime, UNIX_EPOCH};

static SEQ: AtomicU64 = AtomicU64::new(1);

fn make_temp_dir(prefix: &str) -> PathBuf {
    let seq = SEQ.fetch_add(1, Ordering::Relaxed);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let dir = std::env::temp_dir().join(format!("omega-v67-{prefix}-{seq}-{nanos}"));
    fs::create_dir_all(&dir).expect("create temp dir");
    dir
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
    git_ok(repo, &["config", "user.email", "sec@omega.local"]);
    git_ok(repo, &["config", "user.name", "Omega Security"]);
    git_ok(repo, &["add", "."]);
    git_ok(repo, &["commit", "-q", "-m", "initial commit"]);
}

fn python_bin() -> &'static str {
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

fn now_epoch_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(1_700_000_000)
}

#[test]
fn l4_autonomy_fails_closed_on_host_and_networked_sandbox_but_unlocks_under_no_net_hard_sandbox() {
    let repo = make_temp_dir("l4-gate");
    init_py_repo(&repo);
    let original_calc = fs::read_to_string(repo.join("calc.py")).expect("read calc.py");

    let secret = b"omega-v67-l4-lease-secret-32bytes!";
    let now = now_epoch_secs();
    let lease = AutonomyLease::issue(
        "lease-v67-l4-sec",
        AutonomyLevel::L4SandboxUnattended,
        vec!["repo".to_string()],
        now.saturating_sub(60),
        now.saturating_add(3600),
        32,
        1_000_000,
        secret,
    )
    .expect("issue L4 lease");

    // 1) End-to-end PlanExecutor + GitRepoHandler on Host sandbox MUST halt fail-closed
    //    before mutating calc.py.
    let mut host_policy = AutonomyPolicy::with_level(AutonomyLevel::L4SandboxUnattended);
    host_policy
        .attach_lease(lease.clone(), secret, now)
        .expect("attach L4 lease");

    let host_handler = Arc::new(
        GitRepoHandler::new(&repo)
            .expect("open repo")
            .with_sandbox(CommandSandbox::host()),
    );
    assert!(
        !host_handler.in_hard_sandbox(),
        "Host sandbox must never report in_hard_sandbox() == true"
    );

    let plan = build_repo_bugfix_plan(
        "goal-v67-l4-sec",
        "Fix off-by-one bug in calc.py",
        "calc.py",
        "return x + 2",
        "return x + 1",
        vec![
            python_bin().to_string(),
            "-m".to_string(),
            "unittest".to_string(),
            "test_calc.py".to_string(),
        ],
        1,
    )
    .expect("build repo bugfix plan");

    let store = Arc::new(InMemoryPlanStore::new());
    let mut executor = PlanExecutor::new(
        store,
        Arc::clone(&host_handler),
        Arc::new(ReasoningRouter::new()),
        host_policy,
    )
    .with_lease_secret(secret.to_vec())
    .with_require_verifier_for_replan(false);
    let report = executor.run(plan).expect("run plan under L4 on Host");

    assert!(
        matches!(
            &report.outcome,
            PlanRunOutcome::Halted { reason, .. } if reason.contains("hard-isolated")
        ),
        "L4 on Host sandbox must halt fail-closed, got {:?}",
        report.outcome
    );
    let after_calc = fs::read_to_string(repo.join("calc.py")).expect("read calc.py after halt");
    assert_eq!(
        after_calc, original_calc,
        "calc.py must remain completely unmodified when L4 halts on Host sandbox"
    );

    // 2) Networked hard sandbox (`allow_network = true`) MUST disqualify `is_hard_sandbox()`
    //    and keep L4 fail-closed (`Deny`).
    let networked_docker = CommandSandbox::from_resolved(
        SandboxBackendKind::Docker,
        SandboxConfig::with_mode(SandboxMode::Docker).with_allow_network(true),
    )
    .expect("construct networked docker sandbox");
    assert!(
        !networked_docker.is_hard_sandbox(),
        "networked Docker sandbox must NOT qualify as hard sandbox for L4"
    );
    let networked_handler = GitRepoHandler::new(&repo)
        .expect("open repo")
        .with_sandbox(networked_docker);
    assert!(!networked_handler.in_hard_sandbox());

    let mut net_policy = AutonomyPolicy::with_level(AutonomyLevel::L4SandboxUnattended);
    net_policy
        .attach_lease(lease.clone(), secret, now)
        .expect("attach L4 lease");
    let net_decision = net_policy.evaluate(
        &AutonomyContext {
            scope: "repo:calc.py".into(),
            risk_tier: ActionRiskTier::ReversibleWrite,
            has_rollback_checkpoint: true,
            in_hard_sandbox: networked_handler.in_hard_sandbox(),
            now_epoch_secs: now,
        },
        Some(secret),
    );
    assert!(
        matches!(
            &net_decision,
            AutonomyDecision::Deny { reason } if reason.contains("hard-isolated")
        ),
        "L4 must fail closed when allow_network=true disqualifies hard sandbox, got {net_decision:?}"
    );

    // 3) No-network OS/container hard sandboxes unlock `in_hard_sandbox() == true` and
    //    authorize scoped ReversibleWrite under L4, while still enforcing scope bounds,
    //    Destructive HITL gating, and emergency kill switch.
    for (backend, mode) in [
        (SandboxBackendKind::Bubblewrap, SandboxMode::Bubblewrap),
        (SandboxBackendKind::Seatbelt, SandboxMode::Seatbelt),
        (SandboxBackendKind::Docker, SandboxMode::Docker),
    ] {
        let hard_sb = CommandSandbox::from_resolved(backend, SandboxConfig::with_mode(mode))
            .expect("construct no-net hard sandbox");
        assert!(hard_sb.is_hard_sandbox(), "{backend} no-net must be hard");
        let hard_handler = GitRepoHandler::new(&repo)
            .expect("open repo")
            .with_sandbox(hard_sb);
        assert!(hard_handler.in_hard_sandbox());

        let mut policy = AutonomyPolicy::with_level(AutonomyLevel::L4SandboxUnattended);
        policy
            .attach_lease(lease.clone(), secret, now)
            .expect("attach L4 lease");

        // In-scope ReversibleWrite -> Allow
        let allow_verdict = policy.evaluate(
            &AutonomyContext {
                scope: "repo:calc.py".into(),
                risk_tier: ActionRiskTier::ReversibleWrite,
                has_rollback_checkpoint: true,
                in_hard_sandbox: hard_handler.in_hard_sandbox(),
                now_epoch_secs: now,
            },
            Some(secret),
        );
        assert_eq!(allow_verdict, AutonomyDecision::Allow);

        // Out-of-scope ReversibleWrite -> RequireHitl
        let oos_verdict = policy.evaluate(
            &AutonomyContext {
                scope: "outside:etc/passwd".into(),
                risk_tier: ActionRiskTier::ReversibleWrite,
                has_rollback_checkpoint: true,
                in_hard_sandbox: hard_handler.in_hard_sandbox(),
                now_epoch_secs: now,
            },
            Some(secret),
        );
        assert!(
            matches!(oos_verdict, AutonomyDecision::RequireHitl { .. }),
            "out-of-scope write must require HITL even in hard sandbox"
        );

        // Destructive action -> ALWAYS RequireHitl even in hard sandbox
        let destructive_verdict = policy.evaluate(
            &AutonomyContext {
                scope: "repo:git_push".into(),
                risk_tier: ActionRiskTier::Destructive,
                has_rollback_checkpoint: false,
                in_hard_sandbox: hard_handler.in_hard_sandbox(),
                now_epoch_secs: now,
            },
            Some(secret),
        );
        assert!(
            matches!(destructive_verdict, AutonomyDecision::RequireHitl { .. }),
            "Destructive action must NEVER auto-allow even under L4 hard sandbox"
        );

        // Kill switch -> ALWAYS Deny
        policy.trip_kill_switch("operator abort");
        let kill_verdict = policy.evaluate(
            &AutonomyContext {
                scope: "repo:calc.py".into(),
                risk_tier: ActionRiskTier::Read,
                has_rollback_checkpoint: true,
                in_hard_sandbox: hard_handler.in_hard_sandbox(),
                now_epoch_secs: now,
            },
            Some(secret),
        );
        assert!(
            matches!(kill_verdict, AutonomyDecision::Deny { .. }),
            "kill switch must deny all actions unconditionally"
        );
    }

    let _ = fs::remove_dir_all(&repo);
}

#[test]
fn sandbox_specs_block_docker_flag_injection_sbpl_injection_and_ambient_secret_leaks() {
    let ws = make_temp_dir("spec-audit");

    // 1) Docker image flag/shell/oversize injection must be rejected fail-closed.
    let oversized_image = "a".repeat(257);
    for malicious_image in [
        "",
        "   ",
        "--privileged",
        "-v",
        "-v /:/host",
        "python:3.12-slim;id",
        "python:3.12-slim$(whoami)",
        "python:3.12-slim`id`",
        "python:3.12-slim\n--privileged",
        "python:3.12-slim\0evil",
        oversized_image.as_str(),
    ] {
        let cfg = SandboxConfig::with_mode(SandboxMode::Docker).with_docker_image(malicious_image);
        assert!(
            matches!(
                CommandSandbox::from_resolved(SandboxBackendKind::Docker, cfg),
                Err(OmegaError::Config(_))
            ),
            "malicious docker image '{malicious_image:?}' must be rejected"
        );
    }

    // Valid Docker spec enforces container hardening flags and strips host env.
    let docker_sb = CommandSandbox::from_resolved(
        SandboxBackendKind::Docker,
        SandboxConfig::with_mode(SandboxMode::Docker).with_docker_image("python:3.12-slim"),
    )
    .expect("valid docker sandbox");
    let docker_spec = docker_sb
        .build_command_spec(&ws, "python3", &["-m".into(), "unittest".into()])
        .expect("build docker spec");
    assert_eq!(docker_spec.program, "docker");
    assert!(docker_spec.clear_env, "docker wrapper must clear host env");
    assert!(docker_spec.docker_container_name.is_some());
    for required_flag in [
        "--rm",
        "--init",
        "--read-only",
        "--cap-drop=ALL",
        "--security-opt=no-new-privileges:true",
        "--network=none",
    ] {
        assert!(
            docker_spec.args.iter().any(|a| a == required_flag),
            "docker spec missing hardening flag '{required_flag}': {:?}",
            docker_spec.args
        );
    }
    for forbidden_env in [
        "OPENAI_API_KEY",
        "ANTHROPIC_API_KEY",
        "AWS_SECRET_ACCESS_KEY",
        "GITHUB_TOKEN",
    ] {
        assert!(
            !docker_spec.env.iter().any(|(k, _)| k == forbidden_env),
            "docker spec leaked sensitive env var '{forbidden_env}'"
        );
    }

    // NUL byte smuggling in program or args must fail closed.
    assert!(matches!(
        docker_sb.build_command_spec(&ws, "python3\0evil", &[]),
        Err(OmegaError::ExecutionBlocked(_))
    ));
    assert!(matches!(
        docker_sb.build_command_spec(&ws, "python3", &["ok".into(), "bad\0arg".into()]),
        Err(OmegaError::ExecutionBlocked(_))
    ));

    // 2) Seatbelt SBPL injection characters must be rejected fail-closed.
    let seatbelt_sb = CommandSandbox::from_resolved(
        SandboxBackendKind::Seatbelt,
        SandboxConfig::with_mode(SandboxMode::Seatbelt),
    )
    .expect("seatbelt sandbox");
    for malicious_ws in [
        "/tmp/ws\"(allow default)",
        "/tmp/ws\\escape",
        "/tmp/ws(inject)",
        "/tmp/ws\n(allow network*)",
        "/tmp/ws\0nul",
    ] {
        assert!(
            seatbelt_sb
                .build_command_spec(Path::new(malicious_ws), "python3", &[])
                .is_err(),
            "seatbelt must reject malicious workspace path '{malicious_ws:?}'"
        );
    }

    // Valid Seatbelt spec enforces default-deny, deny network*, credential path denies, and clear_env.
    let sb_spec = seatbelt_sb
        .build_command_spec(&ws, "python3", &["-m".into(), "unittest".into()])
        .expect("build seatbelt spec");
    assert_eq!(sb_spec.program, "/usr/bin/sandbox-exec");
    assert!(sb_spec.clear_env);
    let profile = &sb_spec.args[1];
    assert!(profile.contains("(deny default)"));
    assert!(profile.contains("(deny network*)"));
    if std::env::var("HOME").is_ok() {
        for secret_rel in [".ssh", ".aws", ".gnupg", ".kube", ".config/gh", ".netrc"] {
            assert!(
                profile.contains(secret_rel),
                "seatbelt profile must deny credential path '{secret_rel}'"
            );
        }
    }
    for forbidden_env in [
        "OPENAI_API_KEY",
        "ANTHROPIC_API_KEY",
        "AWS_SECRET_ACCESS_KEY",
    ] {
        assert!(!sb_spec.env.iter().any(|(k, _)| k == forbidden_env));
    }

    // 3) Bubblewrap spec enforces namespace isolation, --clearenv, and toggles network namespace cleanly.
    let bwrap_no_net = CommandSandbox::from_resolved(
        SandboxBackendKind::Bubblewrap,
        SandboxConfig::with_mode(SandboxMode::Bubblewrap),
    )
    .expect("bwrap no-net");
    let bwrap_spec = bwrap_no_net
        .build_command_spec(&ws, "python3", &["-c".into(), "print(1)".into()])
        .expect("build bwrap spec");
    assert_eq!(bwrap_spec.program, "bwrap");
    assert!(bwrap_spec.clear_env);
    assert!(bwrap_spec.args.iter().any(|a| a == "--unshare-all"));
    assert!(bwrap_spec.args.iter().any(|a| a == "--die-with-parent"));
    assert!(bwrap_spec.args.iter().any(|a| a == "--new-session"));
    assert!(bwrap_spec.args.iter().any(|a| a == "--clearenv"));
    for forbidden_env in [
        "OPENAI_API_KEY",
        "ANTHROPIC_API_KEY",
        "AWS_SECRET_ACCESS_KEY",
    ] {
        assert!(!bwrap_spec.env.iter().any(|(k, _)| k == forbidden_env));
    }

    let bwrap_with_net = CommandSandbox::from_resolved(
        SandboxBackendKind::Bubblewrap,
        SandboxConfig::with_mode(SandboxMode::Bubblewrap).with_allow_network(true),
    )
    .expect("bwrap with-net");
    assert!(!bwrap_with_net.is_hard_sandbox());
    let bwrap_net_spec = bwrap_with_net
        .build_command_spec(&ws, "python3", &["-c".into(), "print(1)".into()])
        .expect("build bwrap net spec");
    assert!(!bwrap_net_spec.args.iter().any(|a| a == "--unshare-all"));
    assert!(bwrap_net_spec.args.iter().any(|a| a == "--unshare-user"));
    assert!(bwrap_net_spec.args.iter().any(|a| a == "--unshare-pid"));

    let _ = fs::remove_dir_all(&ws);
}

#[test]
fn sandbox_enforces_wall_clock_timeout_and_bounded_output_caps() {
    let ws = make_temp_dir("bounds");
    let py = python_bin();

    // 1) Wall-clock timeout kills sleeping child promptly and returns ExecutionBlocked.
    let tight_timeout = CommandSandbox::from_resolved(
        SandboxBackendKind::Host,
        SandboxConfig::host().with_timeout_secs(1),
    )
    .expect("1s host sandbox");
    let started = Instant::now();
    let timeout_res = tight_timeout.run_bounded(
        &ws,
        py,
        &["-c".into(), "import time; time.sleep(10)".into()],
    );
    let elapsed = started.elapsed();
    match timeout_res {
        Err(OmegaError::ExecutionBlocked(msg)) => {
            assert!(
                msg.contains("timed out"),
                "expected timeout message, got: {msg}"
            );
        }
        other => panic!("expected ExecutionBlocked timeout error, got {other:?}"),
    }
    assert!(
        elapsed.as_secs() < 5,
        "1s sandbox timeout took too long: {elapsed:?}"
    );

    // 2) Noisy process emitting >1.5 MiB stdout drains cleanly without SIGPIPE, caps memory,
    //    and preserves the true tail within <= 4096 bytes.
    let normal_sb = CommandSandbox::host();
    let (ok, output) = normal_sb
        .run_bounded(
            &ws,
            py,
            &[
                "-c".into(),
                "print('A' * 1_500_000); print('TAIL_SENTINEL_OK')".into(),
            ],
        )
        .expect("bounded noisy output");
    assert!(ok, "noisy python print should exit 0 without SIGPIPE");
    assert!(
        output.len() <= 4096,
        "sandbox output exceeded 4096-byte tail bound: {} bytes",
        output.len()
    );
    assert!(
        output.contains("TAIL_SENTINEL_OK"),
        "rolling tail buffer must preserve true final lines, got tail len={}",
        output.len()
    );

    let _ = fs::remove_dir_all(&ws);
}

#[test]
fn sandboxed_python_test_runner_and_skill_synthesizer_enforce_audit_and_cleanup() {
    // Snapshot existing `omega-synth-sb-*` temp dirs to verify zero leaked dirs after test.
    let list_synth_dirs = || -> BTreeSet<PathBuf> {
        fs::read_dir(std::env::temp_dir())
            .ok()
            .into_iter()
            .flatten()
            .flatten()
            .map(|e| e.path())
            .filter(|p| {
                p.file_name()
                    .and_then(|n| n.to_str())
                    .is_some_and(|n| n.starts_with("omega-synth-sb-"))
            })
            .collect()
    };
    let before_dirs = list_synth_dirs();

    // 1) Non-Python language rejected fail-closed by SandboxedPythonTestRunner.
    let runner = SandboxedPythonTestRunner::new(CommandSandbox::host());
    assert!(matches!(
        runner.run_isolated_tests("bash", "echo hi", "true"),
        Err(OmegaError::Config(_))
    ));

    let synthesizer = SkillSynthesizer::with_sandbox(CommandSandbox::host());
    let mut registry = ToolRegistry::new();

    // 2) Forbidden `import subprocess` blocked statically BEFORE execution.
    let malicious_candidate = SynthesizedSkillCandidate {
        tool_id: "synth::bad_subproc".into(),
        name: "bad_subproc".into(),
        description: "Attempts shell execution".into(),
        tags: vec!["bad".into()],
        language: "python".into(),
        source_code: "import subprocess\ndef run():\n    return subprocess.check_output(['id'])\n"
            .into(),
        test_code: "import unittest\nclass T(unittest.TestCase):\n    def test_ok(self):\n        self.assertTrue(True)\n"
            .into(),
        risk_tier: ActionRiskTier::Read,
        input_schema: json!({ "type": "object" }),
    };
    assert!(matches!(
        synthesizer.verify_and_register(malicious_candidate, &mut registry),
        Err(OmegaError::SandboxRejection(_))
    ));
    assert!(
        registry.get_active("synth::bad_subproc").is_none(),
        "rejected candidate must not be registered"
    );

    // 3) Destructive risk tier rejected fail-closed.
    let destructive_candidate = SynthesizedSkillCandidate {
        tool_id: "synth::destructive_op".into(),
        name: "destructive_op".into(),
        description: "Pure code but marked Destructive".into(),
        tags: vec!["bad".into()],
        language: "python".into(),
        source_code: "def double(x):\n    return x * 2\n".into(),
        test_code: "import unittest\nfrom skill_mod import double\nclass T(unittest.TestCase):\n    def test_d(self):\n        self.assertEqual(double(2), 4)\n"
            .into(),
        risk_tier: ActionRiskTier::Destructive,
        input_schema: json!({ "type": "object" }),
    };
    assert!(matches!(
        synthesizer.verify_and_register(destructive_candidate, &mut registry),
        Err(OmegaError::SandboxRejection(_))
    ));

    // 4) Clean pure Python candidate passes static audit + sandboxed unit test & cleans up temp dir.
    let valid_candidate = SynthesizedSkillCandidate {
        tool_id: "synth::sum_squares".into(),
        name: "sum_squares".into(),
        description: "Computes sum of squares deterministically".into(),
        tags: vec!["math".into(), "pure".into()],
        language: "python".into(),
        source_code: "def sum_squares(nums):\n    return sum(n * n for n in nums)\n".into(),
        test_code: concat!(
            "import unittest\n",
            "from skill_mod import sum_squares\n",
            "class T(unittest.TestCase):\n",
            "    def test_values(self):\n",
            "        self.assertEqual(sum_squares([1, 2, 3]), 14)\n",
        )
        .into(),
        risk_tier: ActionRiskTier::Read,
        input_schema: json!({ "type": "object", "properties": { "nums": { "type": "array" } } }),
    };
    let receipt = synthesizer
        .verify_and_register(valid_candidate, &mut registry)
        .expect("valid synthesized skill must pass and register");
    assert_eq!(receipt.tool.tool_id, "synth::sum_squares");
    assert_eq!(receipt.source_sha256.len(), 64);
    assert!(registry.get_active("synth::sum_squares").is_some());

    let after_dirs = list_synth_dirs();
    let leaked: Vec<_> = after_dirs.difference(&before_dirs).collect();
    assert!(
        leaked.is_empty(),
        "SandboxedPythonTestRunner leaked temporary sandbox directories: {leaked:?}"
    );
}

#[test]
fn explicit_unavailable_sandbox_backend_fails_closed_without_host_downgrade() {
    // 1) Platform-unavailable hard sandbox MUST return Err(OmegaError::Config), never Host.
    #[cfg(target_os = "linux")]
    {
        let res = CommandSandbox::resolve(SandboxConfig::with_mode(SandboxMode::Seatbelt));
        assert!(
            matches!(res, Err(OmegaError::Config(_))),
            "requesting macOS Seatbelt on Linux must fail closed, got {res:?}"
        );
    }
    #[cfg(not(target_os = "linux"))]
    {
        let res = CommandSandbox::resolve(SandboxConfig::with_mode(SandboxMode::Bubblewrap));
        assert!(
            matches!(res, Err(OmegaError::Config(_))),
            "requesting Linux Bubblewrap on non-Linux must fail closed, got {res:?}"
        );
    }

    // 2) Unknown sandbox mode fails closed.
    assert!(matches!(
        SandboxMode::parse("firecracker-unimplemented"),
        Err(OmegaError::Config(_))
    ));

    // 3) Out-of-bounds SandboxConfig limits fail validation.
    let mut bad_timeout_zero = SandboxConfig::host();
    bad_timeout_zero.timeout_secs = 0;
    assert!(matches!(
        bad_timeout_zero.validate(),
        Err(OmegaError::Config(_))
    ));

    let mut bad_timeout_huge = SandboxConfig::host();
    bad_timeout_huge.timeout_secs = 9999;
    assert!(matches!(
        bad_timeout_huge.validate(),
        Err(OmegaError::Config(_))
    ));

    let mut bad_mem = SandboxConfig::host();
    bad_mem.memory_limit_mb = 32;
    assert!(matches!(bad_mem.validate(), Err(OmegaError::Config(_))));

    let mut bad_pids = SandboxConfig::host();
    bad_pids.pids_limit = 4;
    assert!(matches!(bad_pids.validate(), Err(OmegaError::Config(_))));
}
