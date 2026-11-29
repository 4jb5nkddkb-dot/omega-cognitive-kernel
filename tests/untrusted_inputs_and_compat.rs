use omega_cognitive_kernel::persist::{KernelSnapshot, CURRENT_SCHEMA_VERSION, MAX_SNAPSHOT_BYTES};

// Immutable output of KernelSnapshot::default().to_json() at the v0.10.0 tag
// (commit 3cd7994). Do not regenerate from the current type or extend this
// fixture when adding optional fields: it is the compatibility oracle.
const V0_10_0_DEFAULT_SNAPSHOT: &str = r#"
{
    "version": 6,
    "total_steps": 0,
    "biases": {},
    "constraints": {},
    "cas_total_steps": 0,
    "cas_avg_prediction_error": 0.0,
    "cas_adaptation_score": 0.0,
    "cognitive_effect": {
        "error_damping": 1.0,
        "action_preference": {},
        "min_uncertainty": 0.05,
        "explore_bonus": 0.0,
        "risk_tolerance": 0.45
    },
    "cases": [],
    "case_capacity": 256,
    "strategies": {},
    "active_modules": {},
    "patch_history": [],
    "l2_enabled": true,
    "l2_in_fixed_point": false,
    "l2_dwell_steps": 0,
    "l2_last_alignment_score": 0.0,
    "l2_commit_threshold": 0.82,
    "l2_commit_cooldown_steps": 5,
    "l2_commit_cooldown_remaining": 0,
    "l2_last_consequence_score": 0.0,
    "l2_defensive_mode": false,
    "l2_negative_consequence_streak": 0,
    "l2_stable_consequence_steps": 0,
    "l2_reward_change_score": 0.0,
    "l2_error_change_score": 0.0,
    "l2_awaiting_consequence": false,
    "l2_negative_reward_streak": 0,
    "l2_negative_reward_required": 3,
    "l2_detector_history": [],
    "l2_detector_window": 4,
    "l2_detector_pred_threshold": 0.58,
    "l2_detector_self_ref_threshold": 0.5,
    "l2_detector_cooldown_steps": 5,
    "l2_detector_cooldown_remaining": 0,
    "self_modify_enabled": false,
    "steps_since_last_patch": 100,
    "l2_rollback_effect": null,
    "last_l2_decision": null,
    "bandit_ucb": null,
    "bandit_config": {
        "min_dwell_steps": 3,
        "switch_margin": 0.05,
        "rollback_penalty": 0.35,
        "switch_cost": 0.02
    },
    "l1_previous_effect": null,
    "l1_pending_rollback": false,
    "l2_controller": {
        "gate_state": "DORMANT",
        "retire_requested": false,
        "feedback_settled": false,
        "trust": {
            "alpha": 0.0,
            "alpha_max": 0.35,
            "rise_rate": 0.08,
            "cooldown_steps": 3,
            "cooldown_remaining": 0
        },
        "experts": {
            "weights": [
                1.15,
                1.0,
                1.0,
                1.0
            ],
            "cumulative_reward": [
                0.0,
                0.0,
                0.0,
                0.0
            ],
            "last_probabilities": [
                0.25,
                0.25,
                0.25,
                0.25
            ],
            "forgetting": 0.97,
            "learning_rate": 0.35,
            "mixing": 0.05,
            "rounds": 0
        },
        "certificate": {
            "potential": 1.0,
            "predicted_potential": 1.0,
            "gamma": 0.05,
            "epsilon": 0.01,
            "lyapunov_veto": false
        },
        "cache": {
            "entries": [],
            "capacity": 16,
            "hit_threshold": 0.78,
            "clock": 0,
            "last_hit": false
        },
        "baseline_error": 0.0,
        "ema_error": 0.0,
        "ema_reward": 0.5,
        "baseline_reward": 0.5,
        "observations": 0,
        "error_margin": 0.04,
        "reward_drop_margin": 0.18,
        "rollback_wakeup": 2,
        "rollback_streak": 0,
        "calm_streak": 0,
        "calm_required": 3,
        "max_error_history": 16,
        "errors": [],
        "rewards": [],
        "window_rollbacks": 0,
        "window_total": 0,
        "beta_max": 2.0,
        "meta_cache_hit": false,
        "surprise_started": false,
        "cache_prepared": false,
        "cache_prepared_fingerprint": null,
        "surprise_fingerprint": null,
        "episode_start_residual": 1.0,
        "cached_this_episode": false,
        "entropy_sum": 0.0,
        "last_selected_expert": 0,
        "last_reward": 0.5,
        "residual": 1.0,
        "dayan_state": 0.0,
        "dayan_relaxation": 0.35,
        "residual_ema": 1.0,
        "previous_error": 0.0,
        "residual_slope": 0.0,
        "residual_control_gain": 0.25,
        "model_confidence": 0.0,
        "veto_count": 0,
        "cache_hits": 0,
        "best_residual": 1.0,
        "initial_residual": 1.0
    },
    "l2_pending_policy": {
        "prior": [
            0.5,
            0.5
        ],
        "beta": 0.0,
        "alpha": 0.0,
        "committed": false,
        "expert": 0,
        "expert_probabilities": [
            0.25,
            0.25,
            0.25,
            0.25
        ],
        "gate_state": "DORMANT",
        "confidence": 0.0,
        "spectral_weighting": false
    },
    "l2_applied_policy": {
        "prior": [
            0.5,
            0.5
        ],
        "beta": 0.0,
        "alpha": 0.0,
        "committed": false,
        "expert": 0,
        "expert_probabilities": [
            0.25,
            0.25,
            0.25,
            0.25
        ],
        "gate_state": "DORMANT",
        "confidence": 0.0,
        "spectral_weighting": false
    },
    "l2_pending_l1_rollback": false,
    "l2_last_reward": 0.5,
    "case_sample_counter": 0
}
"#;

#[test]
fn v0_10_0_snapshot_fixture_remains_loadable() {
    let snapshot = KernelSnapshot::from_json(V0_10_0_DEFAULT_SNAPSHOT)
        .expect("the frozen v0.10.0 snapshot must stay compatible");

    assert_eq!(snapshot.version, CURRENT_SCHEMA_VERSION);
    assert_eq!(snapshot.total_steps, 0);
    assert_eq!(snapshot.case_capacity, 256);
    assert_eq!(snapshot.cognitive_effect.risk_tolerance, 0.45);
    assert!(!snapshot.self_modify_enabled);
    assert!(!snapshot.l2_pending_policy.committed);
    assert_eq!(snapshot.case_sample_counter, 0);
}

#[test]
fn deterministic_untrusted_snapshot_corpus_errors_without_panicking() {
    let mut corpus = vec![
        String::new(),
        String::from(" "),
        String::from("{"),
        String::from("[]"),
        String::from("null"),
        String::from("\"snapshot\""),
        String::from(r#"{"version":6,"total_steps":-1}"#),
        String::from(r#"{"version":4294967296}"#),
        V0_10_0_DEFAULT_SNAPSHOT.replace("\"version\": 6", "\"version\": 99"),
        V0_10_0_DEFAULT_SNAPSHOT.replace("\"case_capacity\": 256", "\"case_capacity\": -1"),
        V0_10_0_DEFAULT_SNAPSHOT.replace("\"risk_tolerance\": 0.45", "\"risk_tolerance\": \"NaN\""),
    ];

    for payload in corpus.drain(..) {
        let result = std::panic::catch_unwind(|| KernelSnapshot::from_json(&payload));
        assert!(result.is_ok(), "snapshot parser panicked for {payload:?}");
        assert!(
            result.expect("checked above").is_err(),
            "accepted malformed or unsupported snapshot {payload:?}"
        );
    }
}

#[test]
fn oversized_untrusted_snapshot_is_rejected_before_json_parsing() {
    let oversized = String::from_utf8(vec![b' '; MAX_SNAPSHOT_BYTES as usize + 1])
        .expect("ASCII spaces are valid UTF-8");
    let error = KernelSnapshot::from_json(&oversized).expect_err("oversized input must fail");

    assert!(
        error.to_string().contains("byte limit"),
        "unexpected error: {error}"
    );
}
