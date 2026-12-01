use omega_cognitive_kernel::adaptive::{
    run_adaptive_v1_preregistered_eval, AdaptiveEvalScenario, ADAPTIVE_EVAL_DISCOVERY_SEEDS,
    ADAPTIVE_EVAL_STABLE_SAFETY_FLOOR, ADAPTIVE_EVAL_VALIDATION_SEEDS,
};

#[test]
fn adaptive_v1_phase3_eval_is_deterministic_and_finite() {
    let first = run_adaptive_v1_preregistered_eval();
    let second = run_adaptive_v1_preregistered_eval();

    let first_json = serde_json::to_string(&first).unwrap();
    let second_json = serde_json::to_string(&second).unwrap();
    assert_eq!(
        first_json, second_json,
        "evaluation output must be byte-identical"
    );

    assert_eq!(first.discovery.seed_count, ADAPTIVE_EVAL_DISCOVERY_SEEDS);
    assert_eq!(first.validation.seed_count, ADAPTIVE_EVAL_VALIDATION_SEEDS);

    for set in [&first.discovery, &first.validation] {
        assert_eq!(set.scenarios.len(), 3);
        for row in &set.scenarios {
            assert!(row.shadow_mean_reward.is_finite());
            assert!(row.active_mean_reward.is_finite());
            assert!(row.mean_reward_delta.is_finite());
            assert!(row.t95_low.is_finite());
            assert!(row.t95_high.is_finite());
            assert!(row.t95_low <= row.mean_reward_delta + 1e-12);
            assert!(row.t95_high >= row.mean_reward_delta - 1e-12);
        }

        let shift = set
            .scenarios
            .iter()
            .find(|r| r.scenario == AdaptiveEvalScenario::RegimeShift)
            .unwrap();
        assert!(
            shift.active_settled_per_seed > 0.0,
            "active arm must apply and settle proposals during regime shift"
        );
        assert!(
            shift.t95_low > 0.0,
            "active arm must beat shadow on regime_shift external reward"
        );

        let stable = set
            .scenarios
            .iter()
            .find(|r| r.scenario == AdaptiveEvalScenario::Stable)
            .unwrap();
        assert!(
            stable.t95_low >= ADAPTIVE_EVAL_STABLE_SAFETY_FLOOR,
            "stable safety floor violated"
        );
    }

    assert!(first.regime_shift_gain_reproduced);
    assert!(first.stable_safety_passed);
    assert!(first.overall_passed);
}
