use super::*;
use crate::reasoning::{ReasoningBackend, ReasoningResponse};
use std::process::Command;
use std::sync::Mutex;

struct ScriptedBackend {
    name: String,
    responses: Mutex<Vec<Result<String>>>,
}

impl ScriptedBackend {
    fn new(name: &str, responses: Vec<Result<String>>) -> Self {
        Self {
            name: name.to_string(),
            responses: Mutex::new(responses),
        }
    }
}

impl ReasoningBackend for ScriptedBackend {
    fn backend_name(&self) -> &str {
        &self.name
    }

    fn complete(&self, _req: &ReasoningRequest) -> Result<ReasoningResponse> {
        let mut guard = self.responses.lock().unwrap();
        let next = if guard.is_empty() {
            Ok(r#"{"thought":"done","tool":"finish","args":{"summary":"fallback"}}"#.into())
        } else {
            guard.remove(0)
        };
        let content = next?;
        Ok(ReasoningResponse {
            content,
            tokens_used: 60,
            cost_micros: 100,
        })
    }
}

fn init_buggy_py_repo(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "omega-react-{tag}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0)
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    assert!(Command::new("git")
        .args(["init", "-q"])
        .current_dir(&dir)
        .status()
        .unwrap()
        .success());
    fs::write(dir.join("AGENTS.md"), "# Rules\nKeep math pure.\n").unwrap();
    fs::write(dir.join("calc.py"), "def add(a, b):\n    return a - b\n").unwrap();
    fs::write(
        dir.join("test_calc.py"),
        "from calc import add\nassert add(2, 3) == 5, f'got {add(2, 3)}'\nprint('PASS')\n",
    )
    .unwrap();
    dir
}

#[test]
fn react_loop_explores_on_fast_escalates_to_planner_and_verifies_fix() {
    let repo = init_buggy_py_repo("cascade-ok");
    let mut opts = ReactFixOptions {
        objective: "Fix add() in calc.py".into(),
        test_command: vec!["python3".into(), "-B".into(), "test_calc.py".into()],
        max_turns: 6,
        cascade_escalate_after_failures: 1,
        ..ReactFixOptions::default()
    };
    opts.base.level = AutonomyLevel::L2BoundedReversible;

    // First test: fast reads calc.py then fails on bad path -> escalates to Planner -> patches -> finishes!
    let fast2 = Arc::new(ScriptedBackend::new(
        "local-fast",
        vec![
            Ok(
                r#"{"thought":"read","tool":"read_file","args":{"relative_path":"calc.py"}}"#
                    .into(),
            ),
            Ok(
                r#"{"thought":"missing","tool":"read_file","args":{"relative_path":"nope.py"}}"#
                    .into(),
            ),
        ],
    ));
    let planner2 = Arc::new(ScriptedBackend::new(
        "cloud-planner",
        vec![
            Ok(r#"{"thought":"patch","tool":"apply_patch","args":{"relative_path":"calc.py","search":"return a - b","replace":"return a + b"}}"#.into()),
            Ok(r#"{"thought":"done","tool":"finish","args":{"summary":"Fixed add() operator"}}"#.into()),
        ],
    ));
    let mut router2 = ReasoningRouter::new();
    router2.register_backend(ReasoningRole::Fast, fast2);
    router2.register_backend(ReasoningRole::Planner, planner2);

    let report = run_repo_fix_react_with_router(
        &repo,
        &opts,
        Arc::new(router2),
        &RepoFixRunHooks::default(),
    )
    .expect("react run");
    assert!(matches!(report.outcome, ReactRunOutcome::Completed { .. }));
    assert!(report.final_test_passed);
    assert_eq!(report.fast_tier_calls, 2);
    assert_eq!(report.planner_tier_calls, 2);
    assert_eq!(report.escalations_to_planner, 1);
    assert_eq!(report.rollbacks_performed, 0);
    assert_eq!(report.loaded_instructions, vec!["AGENTS.md".to_string()]);
    assert!(fs::read_to_string(repo.join("calc.py"))
        .unwrap()
        .contains("return a + b"));

    let _ = fs::remove_dir_all(&repo);
}

#[test]
fn react_loop_rolls_back_all_writes_in_lifo_order_when_tests_still_fail() {
    let repo = init_buggy_py_repo("lifo-rollback");
    let planner = Arc::new(ScriptedBackend::new(
        "cloud-planner",
        vec![
            Ok(r#"{"thought":"create helper","tool":"create_file","args":{"relative_path":"helper.py","content":"X = 1\n"}}"#.into()),
            Ok(r#"{"thought":"bad patch","tool":"apply_patch","args":{"relative_path":"calc.py","search":"return a - b","replace":"return a * b"}}"#.into()),
            Ok(r#"{"thought":"try finish","tool":"finish","args":{"summary":"wrong fix"}}"#.into()),
        ],
    ));
    let mut router = ReasoningRouter::new();
    router.register_backend(ReasoningRole::Fast, Arc::clone(&planner) as _);
    router.register_backend(ReasoningRole::Planner, planner);

    let opts = ReactFixOptions {
        objective: "Fix add()".into(),
        test_command: vec!["python3".into(), "-B".into(), "test_calc.py".into()],
        max_turns: 3,
        ..ReactFixOptions::default()
    };
    let report =
        run_repo_fix_react_with_router(&repo, &opts, Arc::new(router), &RepoFixRunHooks::default())
            .expect("react run");
    assert!(matches!(report.outcome, ReactRunOutcome::Failed { .. }));
    assert!(!report.final_test_passed);
    assert_eq!(report.rollbacks_performed, 2);
    assert!(report.files_modified.is_empty());
    assert!(!repo.join("helper.py").exists());
    assert!(fs::read_to_string(repo.join("calc.py"))
        .unwrap()
        .contains("return a - b"));

    let _ = fs::remove_dir_all(&repo);
}

#[test]
fn react_loop_blocks_writes_under_l0_observe_fail_closed() {
    let repo = init_buggy_py_repo("l0-block");
    let planner = Arc::new(ScriptedBackend::new(
        "cloud-planner",
        vec![Ok(
            r#"{"thought":"try edit","tool":"apply_patch","args":{"relative_path":"calc.py","search":"return a - b","replace":"return a + b"}}"#
                .into(),
        )],
    ));
    let mut router = ReasoningRouter::new();
    router.register_backend(ReasoningRole::Fast, Arc::clone(&planner) as _);
    router.register_backend(ReasoningRole::Planner, planner);

    let mut opts = ReactFixOptions {
        objective: "Fix add()".into(),
        test_command: vec!["python3".into(), "-B".into(), "test_calc.py".into()],
        max_turns: 3,
        ..ReactFixOptions::default()
    };
    opts.base.level = AutonomyLevel::L0Observe;

    let report =
        run_repo_fix_react_with_router(&repo, &opts, Arc::new(router), &RepoFixRunHooks::default())
            .expect("react run");
    assert!(matches!(report.outcome, ReactRunOutcome::Halted { .. }));
    assert!(fs::read_to_string(repo.join("calc.py"))
        .unwrap()
        .contains("return a - b"));

    let _ = fs::remove_dir_all(&repo);
}
