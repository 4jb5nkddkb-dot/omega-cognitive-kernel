"""Multi-upstream / multi-route namespace manager (`ScopedAdaptiveGuard`).

Demonstrates the Rust-core-backed `omega_cognitive_kernel_python.ScopedAdaptiveGuard`,
isolating independent `AdaptiveGuard` instances per upstream route or tool scope
(e.g., `openai`, `github_api`, `search_tool`) inside a shared state directory,
supporting per-scope safety bounds (`set_bounds`), unified status inspection,
and aggregated Prometheus exposition with `scope="..."` labels.

Usage:
    python3 examples/python/scoped_adaptive_guard.py
"""

from __future__ import annotations

import tempfile

import omega_cognitive_kernel_python as ok

# Re-exported directly from the Rust core PyO3 module for backward compatibility.
ScopedAdaptiveGuard = ok.ScopedAdaptiveGuard


def main() -> None:
    with tempfile.TemporaryDirectory() as tmp:
        mgr = ScopedAdaptiveGuard(tmp)
        llm = mgr.register(
            "openai",
            {"max_concurrency": 4.0, "retry_backoff_ms": 50.0},
            mode="active",
            bounds={"max_concurrency": {"min": 1.0, "max": 8.0, "max_step_delta": 2.0}},
        )
        gh = mgr.register(
            "github_api",
            {"max_concurrency": 6.0, "retry_backoff_ms": 40.0},
            mode="shadow",
        )
        step = llm.propose_and_apply({"max_concurrency": 2.0, "retry_backoff_ms": 80.0})
        llm.record_outcome(step["proposal_id"], reward=0.85)
        gh.propose_and_apply({"max_concurrency": 3.0, "retry_backoff_ms": 60.0})

        print("Scopes:", mgr.scopes())
        print(mgr.to_prometheus_text())


if __name__ == "__main__":
    main()
