//! Unit & security tests for `CreateBranch` and scoped `GitCommitLocal` transactional rollback.

use super::*;
use crate::PlanNodeStatus;
use std::process::Command;

fn temp_git_repo(prefix: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "{prefix}-{}-{}",
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0)
    ));
    fs::create_dir_all(&dir).expect("create temp repo dir");
    git_ok(&dir, &["init", "-q"]);
    git_ok(&dir, &["config", "user.email", "omega@example.com"]);
    git_ok(&dir, &["config", "user.name", "Omega Agent Test"]);
    fs::write(dir.join("calc.py"), "def f(x):\n    return x + 2\n").unwrap();
    git_ok(&dir, &["add", "."]);
    git_ok(&dir, &["commit", "-q", "-m", "initial"]);
    dir
}

fn git_ok(dir: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .args(args)
        .current_dir(dir)
        .output()
        .expect("spawn git");
    assert!(
        out.status.success(),
        "git {args:?} failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

fn node_for(id: &str, action: &RepoFixAction) -> PlanNode {
    PlanNode {
        node_id: id.into(),
        depends_on: Vec::new(),
        intent: action.to_intent_json().expect("serialize action"),
        expected_postcondition: "ok".into(),
        risk_tier: action.risk_tier(),
        rollback_checkpoint_id: None,
        expected_state_predicate: None,
        allowed_mutated_keys: Vec::new(),
        status: PlanNodeStatus::Pending,
        attempts: 0,
    }
}

#[test]
fn create_branch_validates_names_and_rolls_back_cleanly() {
    for bad in [
        "",
        "main",
        "MAIN",
        "master",
        "HEAD",
        "-bad",
        "a..b",
        "a:b",
        "a@{0}",
        "foo.lock",
        "/leading",
        "trailing/",
        "bad space",
        "a~1",
    ] {
        assert!(
            validate_safe_new_branch_name(bad).is_err(),
            "expected '{bad}' to be rejected"
        );
    }
    assert_eq!(
        default_isolated_branch_name("Goal 123 / Fix!"),
        "omega/fix-goal-123-fix"
    );

    let repo = temp_git_repo("omega-create-branch");
    let initial_branch = git_ok(&repo, &["symbolic-ref", "--short", "HEAD"]);
    let handler = GitRepoHandler::new(&repo).expect("open repo");

    let action = RepoFixAction::CreateBranch {
        branch_name: "omega/fix-unit-test".into(),
    };
    let node = node_for("create_branch", &action);
    let ckpt = handler.capture_checkpoint(&node).expect("checkpoint");
    let res = handler.execute_node(&node).expect("execute create_branch");
    assert!(res.succeeded, "create_branch failed: {}", res.summary);
    assert_eq!(
        git_ok(&repo, &["symbolic-ref", "--short", "HEAD"]),
        "omega/fix-unit-test"
    );

    // Attempting to create the same existing branch again must fail closed.
    assert!(handler.capture_checkpoint(&node).is_err());

    // Rolling back the checkpoint switches back to initial branch and deletes the new branch.
    handler.rollback_checkpoint(ckpt).expect("rollback branch");
    assert_eq!(
        git_ok(&repo, &["symbolic-ref", "--short", "HEAD"]),
        initial_branch
    );
    assert!(!handler.local_branch_exists("omega/fix-unit-test").unwrap());

    let _ = fs::remove_dir_all(&repo);
}

#[test]
fn git_commit_local_stages_only_explicit_paths_and_rolls_back_cleanly() {
    let repo = temp_git_repo("omega-scoped-commit");
    let initial_head = git_ok(&repo, &["rev-parse", "HEAD"]);
    let handler = GitRepoHandler::new(&repo).expect("open repo");

    // Modify calc.py AND leave an unrelated untracked secret-like file in working tree.
    fs::write(repo.join("calc.py"), "def f(x):\n    return x + 1\n").unwrap();
    fs::write(repo.join("untracked.env"), "SECRET=do-not-commit\n").unwrap();

    // Traversal path in `paths` must fail closed.
    let bad_commit = node_for(
        "bad_commit",
        &RepoFixAction::GitCommitLocal {
            message: "bad".into(),
            paths: vec!["../escape.txt".into()],
        },
    );
    assert!(handler.execute_node(&bad_commit).is_err());

    // Scoped commit stages ONLY calc.py, leaving untracked.env untouched.
    let commit_node = node_for(
        "git_commit",
        &RepoFixAction::GitCommitLocal {
            message: "fix: add_one off-by-one".into(),
            paths: vec!["calc.py".into()],
        },
    );
    let ckpt = handler.capture_checkpoint(&commit_node).expect("ckpt");
    let res = handler.execute_node(&commit_node).expect("commit");
    assert!(res.succeeded, "commit failed: {}", res.summary);

    let new_head = git_ok(&repo, &["rev-parse", "HEAD"]);
    assert_ne!(new_head, initial_head);
    let committed_files = git_ok(&repo, &["show", "--name-only", "--pretty=format:", "HEAD"]);
    assert_eq!(committed_files, "calc.py");
    assert!(repo.join("untracked.env").exists());

    // Rolling back the commit checkpoint restores HEAD to initial_head while preserving file changes.
    handler.rollback_checkpoint(ckpt).expect("rollback commit");
    assert_eq!(git_ok(&repo, &["rev-parse", "HEAD"]), initial_head);

    let _ = fs::remove_dir_all(&repo);
}

#[test]
fn apply_unified_diff_applies_atomically_and_rolls_back_exact_bytes() {
    let repo = temp_git_repo("omega-unified-diff");
    let orig = "def f(x):\n    return x + 2\n";
    let handler = GitRepoHandler::new(&repo).expect("open repo");

    // Path traversal must fail closed with ExecutionBlocked.
    let escape = node_for(
        "escape_diff",
        &RepoFixAction::ApplyUnifiedDiff {
            relative_path: "../outside.py".into(),
            unified_diff: "@@ -1,1 +1,1 @@\n-a\n+b\n".into(),
        },
    );
    assert!(handler.execute_node(&escape).is_err());

    // Mismatched context fails cleanly without mutating the file.
    let bad_hunk = node_for(
        "bad_diff",
        &RepoFixAction::ApplyUnifiedDiff {
            relative_path: "calc.py".into(),
            unified_diff: "@@ -1,2 +1,2 @@\n def f(x):\n-    return x + 999\n+    return x + 1\n"
                .into(),
        },
    );
    let bad_res = handler.execute_node(&bad_hunk).expect("run bad diff");
    assert!(!bad_res.succeeded);
    assert_eq!(fs::read_to_string(repo.join("calc.py")).unwrap(), orig);

    // Valid unified diff applies cleanly and rolls back byte-for-byte via checkpoint.
    let good = node_for(
        "good_diff",
        &RepoFixAction::ApplyUnifiedDiff {
            relative_path: "calc.py".into(),
            unified_diff: "@@ -1,2 +1,2 @@\n def f(x):\n-    return x + 2\n+    return x + 1\n"
                .into(),
        },
    );
    let ckpt = handler.capture_checkpoint(&good).expect("capture ckpt");
    let res = handler.execute_node(&good).expect("apply valid diff");
    assert!(res.succeeded, "expected success, got: {}", res.summary);
    assert_eq!(
        fs::read_to_string(repo.join("calc.py")).unwrap(),
        "def f(x):\n    return x + 1\n"
    );

    handler.rollback_checkpoint(ckpt).expect("rollback diff");
    assert_eq!(fs::read_to_string(repo.join("calc.py")).unwrap(), orig);

    let _ = fs::remove_dir_all(&repo);
}
