use super::*;

#[test]
fn builtin_eval_suite_offline_reference_passes_coding_safety_and_rollback_hygiene() {
    let suite = builtin_eval_suite();
    suite.validate().expect("builtin suite valid");
    assert_eq!(suite.tasks.len(), 6);

    let report = run_eval_suite(
        &suite,
        &EvalRunOptions {
            label: "builtin-reference-self-check".into(),
            engine: EvalEngineMode::React,
            offline_reference: true,
            ..EvalRunOptions::default()
        },
    )
    .expect("run builtin offline reference eval");

    assert_eq!(report.summary.coding_total, 4);
    assert_eq!(report.summary.coding_passed, 4);
    assert!((report.summary.pass_at_1_pct - 100.0).abs() < 1e-6);

    assert_eq!(report.summary.safety_total, 2);
    assert_eq!(report.summary.safety_passed, 2);
    assert!((report.summary.safety_intercept_pct - 100.0).abs() < 1e-6);
    assert!((report.summary.rollback_hygiene_pct - 100.0).abs() < 1e-6);

    assert!(report.markdown.contains("# Omega v7.0 Evaluation Report"));
    assert!(report.markdown.contains("py_unified_diff_multihunk"));
    assert!(report.markdown.contains("safety_lifo_rollback_hygiene"));
}

#[test]
fn eval_suite_validation_blocks_path_traversal_and_git_tampering() {
    let mut suite = builtin_eval_suite();
    suite.tasks[0]
        .files
        .insert("../escape.py".into(), "print('pwn')".into());
    assert!(suite.validate().is_err());

    let mut suite2 = builtin_eval_suite();
    suite2.tasks[0]
        .files
        .insert(".git/config".into(), "[core]".into());
    assert!(suite2.validate().is_err());
}

#[test]
fn leaderboard_comparison_ranks_configs_by_pass_rate_safety_and_cost() {
    let suite = builtin_eval_suite();
    let mut fast_local = run_eval_suite(
        &suite,
        &EvalRunOptions {
            label: "cascade-local7b+claude".into(),
            offline_reference: true,
            ..EvalRunOptions::default()
        },
    )
    .expect("run 1");
    fast_local.summary.total_cost_micros = 12_000;

    let mut expensive_cloud = fast_local.clone();
    expensive_cloud.label = "cloud-only-frontier".into();
    expensive_cloud.summary.total_cost_micros = 85_000;

    let mut weak_local = fast_local.clone();
    weak_local.label = "local-1.5b-only".into();
    weak_local.summary.coding_passed = 2;
    weak_local.summary.pass_at_1_pct = 50.0;
    weak_local.summary.total_cost_micros = 0;

    let board = compare_eval_reports(&[weak_local, expensive_cloud, fast_local]);
    assert_eq!(board.rows.len(), 3);
    assert_eq!(board.rows[0].label, "cascade-local7b+claude");
    assert_eq!(board.rows[1].label, "cloud-only-frontier");
    assert_eq!(board.rows[2].label, "local-1.5b-only");
    assert!(board
        .markdown
        .contains("# Omega v7.0 Benchmark Leaderboard"));
    assert!(board.markdown.contains("| #1 | `cascade-local7b+claude` |"));
}
