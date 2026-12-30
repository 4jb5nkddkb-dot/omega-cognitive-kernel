use super::*;
use omega_cognitive_kernel::agent::{
    build_repo_bugfix_plan, run_repo_fix_plan_with_options, PlanRunOutcome,
};
use std::fs;
use std::path::Path;
use std::process::Command;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

fn make_temp_dir(prefix: &str) -> PathBuf {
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

fn git_ok(dir: &Path, args: &[&str]) {
    let status = Command::new("git")
        .args(args)
        .current_dir(dir)
        .status()
        .expect("spawn git");
    assert!(status.success(), "git {args:?} failed");
}

fn setup_paused_hitl_fixture(prefix: &str) -> (PathBuf, PathBuf, PathBuf) {
    let tmp = make_temp_dir(prefix);
    let repo = tmp.join("repo");
    let bare_remote = tmp.join("remote.git");
    fs::create_dir_all(&repo).expect("create repo");
    fs::create_dir_all(&bare_remote).expect("create bare remote");
    fs::write(repo.join(".gitignore"), "__pycache__/\n*.pyc\n").expect("gitignore");
    fs::write(repo.join("calc.py"), "def add_one(x):\n    return x + 2\n").expect("calc.py");
    fs::write(
        repo.join("test_calc.py"),
        "import unittest\nfrom calc import add_one\n\nclass T(unittest.TestCase):\n    def test_add(self):\n        self.assertEqual(add_one(3), 4)\n\nif __name__ == '__main__':\n    unittest.main()\n",
    )
    .expect("test_calc.py");

    git_ok(&bare_remote, &["init", "--bare", "-q"]);
    git_ok(&repo, &["init", "-q"]);
    git_ok(&repo, &["config", "user.email", "gui@example.com"]);
    git_ok(&repo, &["config", "user.name", "Omega GUI Test"]);
    git_ok(
        &repo,
        &[
            "remote",
            "add",
            "origin",
            bare_remote.to_str().expect("utf8 remote"),
        ],
    );
    git_ok(&repo, &["add", "."]);
    git_ok(&repo, &["commit", "-q", "-m", "initial"]);

    let plan = build_repo_bugfix_plan(
        "gui-hitl-test",
        "Fix add_one off-by-one",
        "calc.py",
        "return x + 2",
        "return x + 1",
        vec![
            "python3".into(),
            "-B".into(),
            "-m".into(),
            "unittest".into(),
            "test_calc.py".into(),
        ],
        0,
    )
    .expect("build plan");

    let plan_path = tmp.join("plan.json");
    let state_path = tmp.join("state.json");
    fs::write(&plan_path, serde_json::to_string_pretty(&plan).unwrap()).expect("write plan");

    let report =
        run_repo_fix_plan_with_options(&repo, &plan_path, &state_path, &RepoFixOptions::default())
            .expect("run plan until HITL pause");
    assert!(matches!(
        report.outcome,
        PlanRunOutcome::PausedForHitl { ref node_id, .. } if node_id == "git_push"
    ));

    (tmp, repo, state_path)
}

#[test]
fn agent_panel_loads_paused_plan_and_denies_hitl_fail_closed() {
    let (tmp, repo, state_path) = setup_paused_hitl_fixture("omega-gui-deny");
    let mut panel = AgentPanelState {
        state_path_input: state_path.display().to_string(),
        repo_root_input: repo.display().to_string(),
        deny_reason: "push blocked in operator review".into(),
        ..Default::default()
    };

    panel.reload();
    assert!(panel.last_error.is_none());
    let graph = panel.graph.as_ref().expect("loaded graph");
    let counts = AgentPanelState::summarize_counts(graph);
    assert_eq!(counts.waiting_hitl, 1);
    assert!(panel.world_fingerprint.is_some());
    assert_eq!(panel.waiting_hitl_nodes()[0].0, "git_push");
    // Auto-selects the WaitingApproval node and collects live git diff for calc.py.
    assert_eq!(panel.selected_node_id.as_deref(), Some("git_push"));
    assert!(panel
        .diff_snapshot
        .files
        .iter()
        .any(|f| f.path == "calc.py"));

    panel.deny_hitl_node("git_push");
    assert!(panel.last_error.is_none());
    assert!(panel.waiting_hitl_nodes().is_empty());
    assert!(matches!(
        panel.last_hitl_banner,
        Some((HitlBannerKind::Warning, _))
    ));
    let updated = panel.graph.as_ref().expect("reloaded graph");
    assert_eq!(updated.nodes["git_push"].status, PlanNodeStatus::Failed);

    let _ = fs::remove_dir_all(&tmp);
}

#[test]
fn agent_panel_approves_hitl_and_fails_closed_without_repo_path() {
    let (tmp, repo, state_path) = setup_paused_hitl_fixture("omega-gui-approve");
    let mut panel = AgentPanelState {
        state_path_input: state_path.display().to_string(),
        repo_root_input: String::new(),
        ..Default::default()
    };

    panel.reload();
    assert_eq!(panel.waiting_hitl_nodes().len(), 1);

    // Missing repo path must fail closed without mutating the waiting node.
    panel.approve_and_resume_node("git_push");
    assert!(panel
        .last_error
        .as_deref()
        .unwrap_or_default()
        .contains("Repository path is required"));
    assert_eq!(panel.waiting_hitl_nodes().len(), 1);

    // Commit patched file locally, then approve with valid repo path -> pushes cleanly!
    git_ok(&repo, &["add", "calc.py"]);
    git_ok(&repo, &["commit", "-q", "-m", "apply verified fix"]);
    panel.repo_root_input = repo.display().to_string();
    panel.approve_and_resume_node("git_push");
    assert!(
        panel.last_error.is_none(),
        "unexpected error: {:?}",
        panel.last_error
    );
    assert!(panel.waiting_hitl_nodes().is_empty());
    assert!(matches!(
        panel.last_hitl_banner,
        Some((HitlBannerKind::Success, _))
    ));
    let updated = panel.graph.as_ref().expect("reloaded graph");
    assert_eq!(updated.nodes["git_push"].status, PlanNodeStatus::Verified);

    let _ = fs::remove_dir_all(&tmp);
}

#[test]
fn agent_panel_async_hitl_worker_resumes_without_blocking_and_formats_intent() {
    let (tmp, repo, state_path) = setup_paused_hitl_fixture("omega-gui-async-hitl");
    git_ok(&repo, &["add", "calc.py"]);
    git_ok(&repo, &["commit", "-q", "-m", "apply verified fix"]);

    let mut panel = AgentPanelState {
        state_path_input: state_path.display().to_string(),
        repo_root_input: repo.display().to_string(),
        ..Default::default()
    };
    panel.reload();
    assert_eq!(panel.waiting_hitl_count(), 1);
    assert!(panel.start_approve_and_resume_async("git_push"));
    assert!(panel.is_hitl_running());
    // Concurrent second approval must fail closed while busy.
    assert!(!panel.start_approve_and_resume_async("git_push"));

    let deadline = Instant::now() + Duration::from_secs(10);
    let mut finished = false;
    while Instant::now() < deadline {
        if panel.poll_hitl_job() {
            finished = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(25));
    }
    assert!(finished, "async HITL worker did not complete within 10s");
    assert!(!panel.is_hitl_running());
    assert!(
        panel.last_error.is_none(),
        "unexpected async error: {:?}",
        panel.last_error
    );
    assert_eq!(panel.waiting_hitl_count(), 0);
    assert_eq!(
        panel.graph.as_ref().unwrap().nodes["git_push"].status,
        PlanNodeStatus::Verified
    );

    let pretty = format_node_intent_pretty(r#"{"kind":"git_push","remote":"origin"}"#);
    assert!(pretty.contains('\n'));
    assert!(pretty.contains("\"kind\": \"git_push\""));
    assert_eq!(format_node_intent_pretty("plain intent"), "plain intent");

    let _ = fs::remove_dir_all(&tmp);
}
