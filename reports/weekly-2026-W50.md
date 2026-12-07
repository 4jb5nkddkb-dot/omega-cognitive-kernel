# Omega Weekly Runtime Report — 2026-W50

Generated: 2026-12-07T12:21:53Z

## Demo run (16 steps)
```
Omega Kernel Demo (S3: audit · checkpoint · consequence)

steps            : 16
patches_accepted : 0
early_avg_err    : 0.0675
final_avg_err    : 0.6144
final_damping    : 1.0000
error_decreased  : false

── audit.jsonl (tail) ──
2026-12-07T12:21:53.760936343+00:00  Step { step: 5, goal: "maintain coherent self-model while acting in world", action: "stabilize", avg_err: 0.29941249999999997, damping: 1.0 }
2026-12-07T12:21:53.763167399+00:00  Step { step: 6, goal: "maintain coherent self-model while acting in world", action: "stabilize", avg_err: 0.34524, damping: 1.0 }
2026-12-07T12:21:53.765012015+00:00  Step { step: 7, goal: "maintain coherent self-model while acting in world", action: "stabilize", avg_err: 0.38648475, damping: 1.0 }
2026-12-07T12:21:53.766919709+00:00  Step { step: 8, goal: "maintain coherent self-model while acting in world", action: "stabilize", avg_err: 0.4243553375, damping: 1.0 }
2026-12-07T12:21:53.768753434+00:00  Step { step: 9, goal: "maintain coherent self-model while acting in world", action: "stabilize", avg_err: 0.45554480375, damping: 1.0 }
2026-12-07T12:21:53.770560649+00:00  Step { step: 10, goal: "maintain coherent self-model while acting in world", action: "stabilize", avg_err: 0.485759073375, damping: 1.0 }
2026-12-07T12:21:53.772431984+00:00  Step { step: 11, goal: "maintain coherent self-model while acting in world", action: "stabilize", avg_err: 0.5137022285375, damping: 1.0 }
2026-12-07T12:21:53.774241584+00:00  Step { step: 12, goal: "maintain coherent self-model while acting in world", action: "stabilize", avg_err: 0.53810075568375, damping: 1.0 }
2026-12-07T12:21:53.776018231+00:00  Step { step: 13, goal: "maintain coherent self-model while acting in world", action: "stabilize", avg_err: 0.5600594301153751, damping: 1.0 }
2026-12-07T12:21:53.778741446+00:00  Step { step: 14, goal: "maintain coherent self-model while acting in world", action: "stabilize", avg_err: 0.5798222371038375, damping: 1.0 }
2026-12-07T12:21:53.781203889+00:00  Step { step: 15, goal: "maintain coherent self-model while acting in world", action: "stabilize", avg_err: 0.5976087633934537, damping: 1.0 }
2026-12-07T12:21:53.783227643+00:00  Step { step: 16, goal: "maintain coherent self-model while acting in world", action: "stabilize", avg_err: 0.6143669495541084, damping: 1.0 }

state: /home/runner/work/_temp/omega-weekly/state.json
```

## Status
```
schema_version     : 7
total_steps        : 16
avg_prediction_err : 0.6144
adaptation_score   : 0.3856
error_damping      : 1.0000
explore_bonus      : 0.0000
risk_tolerance     : 0.4500
active_modules     : 0
strategy_count     : 1
case_count         : 16
checkpoint_count   : 0
in_fixed_point     : false
dwell_steps        : 0
last_alignment     : 0.3359
max_risk           : 0.65
self_modify        : false
l2_enabled        : true
l2_cooldown       : 0
l2_consequence    : 0.0000
l2_defensive      : false
l2_negative_run   : 0
state_path         : /home/runner/work/_temp/omega-weekly/state.json
```

## Audit summary
```
╔══════════════════════════════════════════════╗
║           Omega audit panel                  ║
╚══════════════════════════════════════════════╝
log        : /home/runner/work/_temp/omega-weekly/audit.jsonl
events     : 16
window     : 2026-12-07T12:21:53.753279125+00:00 → 2026-12-07T12:21:53.783227643+00:00
── intervention ──
mode              : exploration
max_level         : suggest_alternative
effective_max     : suggest_alternative
friction_threshold: 2
audit_escalations : true
note              : path alternatives only if exploration && failures ≥ threshold
── counts ──
steps              : 16
patches accepted   : 0
patches rejected   : 0
checkpoints        : 0
rollbacks          : 0
task episodes      : 0
tools allowed      : 0
tools denied       : 0
last action        : stabilize
last avg_err       : 0.6144
last damping       : 1.0000
── top actions ──
  stabilize            16
```

## Notes
- self_modify_enabled defaults to **false** (safe).
- trajectory.jsonl is written when dump_trajectory=true.
- This report is produced by the scheduled workflow; no production state is modified.
