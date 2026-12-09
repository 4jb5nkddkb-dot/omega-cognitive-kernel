"""3-line Python Gatekeeper example using `omega-cognitive-kernel` (PyPI).

Install:
    pip install omega-cognitive-kernel

Run:
    python3 examples/python/gatekeeper_3lines.py
"""

from __future__ import annotations

import omega_cognitive_kernel_python as ok

# 3 lines to put bounded Gatekeeper control in front of any Python parameter/API budget:
guard = ok.AdaptiveGuard(
    {"max_concurrency": 4.0, "timeout_ms": 5000.0},
    mode="active",
    bounds={"max_concurrency": {"min": 1.0, "max": 16.0, "max_step_delta": 2.0}},
)

if __name__ == "__main__":
    # 1) Normal bounded step (4 -> 6) passes:
    print("bounded:", guard.propose_and_apply({"max_concurrency": 6.0}))

    # 2) Runaway jump (6 -> 500) is blocked automatically:
    try:
        guard.propose_and_apply({"max_concurrency": 500.0})
    except Exception as exc:
        print("blocked runaway:", exc)

    # 3) Instant 1-call rollback back to baseline 4:
    print("rollback:", guard.recommend_recovery({"max_concurrency": 4.0}))
