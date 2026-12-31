//! End-to-end tests for `v7.1` Track C structured diagnostics (`run_diagnostics`) &
//! cross-file symbol reference lookup (`symbol_refs`) inside the controlled ReAct loop.

use omega_agent::{
    run_repo_fix_react_with_router, ReactFixOptions, ReactRunOutcome, ReasoningBackend,
    ReasoningRequest, ReasoningResponse, ReasoningRole, ReasoningRouter, RepoFixRunHooks,
};
use omega_core::Result;
use std::fs;
use std::path::Path;
use std::process::Command;
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

struct ScriptedBackend {
    turns: Mutex<Vec<String>>,
    seen_prompts: Arc<Mutex<Vec<String>>>,
}

impl ReasoningBackend for ScriptedBackend {
    fn backend_name(&self) -> &str {
        "scripted-v71-track-c"
    }

    fn complete(&self, req: &ReasoningRequest) -> Result<ReasoningResponse> {
        self.seen_prompts
            .lock()
            .unwrap()
            .push(req.user_prompt.clone());
        let mut guard = self.turns.lock().unwrap();
        let content = if guard.is_empty() {
            r#"{"thought":"done","tool":"finish","args":{"summary":"done"}}"#.to_string()
        } else {
            guard.remove(0)
        };
        Ok(ReasoningResponse {
            content,
            tokens_used: 90,
            cost_micros: 0,
        })
    }
}

fn init_temp_repo(tag: &str) -> std::path::PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let dir = std::env::temp_dir().join(format!("omega-v71c-{tag}-{}-{nanos}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    for args in [
        &["init", "-q"][..],
        &["config", "user.email", "v71c@omega.local"][..],
        &["config", "user.name", "Omega v71c"][..],
    ] {
        assert!(Command::new("git")
            .args(args)
            .current_dir(&dir)
            .status()
            .unwrap()
            .success());
    }
    dir
}

fn commit_all(dir: &Path) {
    assert!(Command::new("git")
        .args(["add", "-A"])
        .current_dir(dir)
        .status()
        .unwrap()
        .success());
    assert!(Command::new("git")
        .args(["commit", "-q", "-m", "baseline"])
        .current_dir(dir)
        .status()
        .unwrap()
        .success());
}

#[test]
fn react_uses_run_diagnostics_and_symbol_refs_to_locate_and_fix_multifile_bug() {
    let repo = init_temp_repo("diag-refs");
    fs::create_dir_all(repo.join("billing")).unwrap();
    fs::write(repo.join("billing/__init__.py"), "").unwrap();
    fs::write(
        repo.join("billing/fee.py"),
        "def compute_fee_bps(amount: int, bps: int) -> int:\n    return (amount * bps) // 1000\n",
    )
    .unwrap();
    fs::write(
        repo.join("billing/total.py"),
        "from billing.fee import compute_fee_bps\n\ndef net_after_fee(amount: int, bps: int) -> int:\n    return amount - compute_fee_bps(amount, bps)\n",
    )
    .unwrap();
    fs::write(
        repo.join("test_billing.py"),
        "from billing.total import net_after_fee\nassert net_after_fee(10000, 250) == 9750\nprint('OK')\n",
    )
    .unwrap();
    commit_all(&repo);

    let seen = Arc::new(Mutex::new(Vec::new()));
    let backend = Arc::new(ScriptedBackend {
        turns: Mutex::new(vec![
            r#"{"thought":"run structured diagnostics first","tool":"run_diagnostics","args":{}}"#.into(),
            r#"{"thought":"locate compute_fee_bps definitions and refs","tool":"symbol_refs","args":{"symbol":"compute_fee_bps"}}"#.into(),
            r#"{"thought":"patch divisor","tool":"apply_patch","args":{"relative_path":"billing/fee.py","search":"// 1000","replace":"// 10000"}}"#.into(),
            r#"{"thought":"finish verified fix","tool":"finish","args":{"summary":"Fixed compute_fee_bps using run_diagnostics and symbol_refs"}}"#.into(),
        ]),
        seen_prompts: Arc::clone(&seen),
    });
    let mut router = ReasoningRouter::new();
    router.register_backend(ReasoningRole::Fast, Arc::clone(&backend) as _);
    router.register_backend(ReasoningRole::Planner, backend);

    let opts = ReactFixOptions {
        objective: "Fix net_after_fee basis points bug.".into(),
        test_command: vec!["python3".into(), "-B".into(), "test_billing.py".into()],
        max_turns: 6,
        ..ReactFixOptions::default()
    };
    let report =
        run_repo_fix_react_with_router(&repo, &opts, Arc::new(router), &RepoFixRunHooks::default())
            .expect("react run");
    assert!(matches!(report.outcome, ReactRunOutcome::Completed { .. }));
    assert!(report.final_test_passed);

    // Verify turn 2 saw structured diagnostics JSON & turn 3 saw [DEF]/[REF] lines!
    let prompts = seen.lock().unwrap();
    assert!(prompts[1].contains("\"passed\":false"));
    assert!(prompts[1].contains("test_billing.py"));
    assert!(prompts[2].contains("[DEF] billing/fee.py:1:"));
    assert!(prompts[2].contains("[REF] billing/total.py:"));

    let _ = fs::remove_dir_all(&repo);
}
