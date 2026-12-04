"""Zero-dependency async multi-upstream gateway middleware using Omega v1.7.0 primitives.

Combines:
  - `omega_cognitive_kernel_python.ScopedAdaptiveGuard` (per-upstream isolated bounds & state)
  - `omega_cognitive_kernel_python.AttributionTracker` (`sensor`/`model`/`input` + `shan`/`not_shan`)

Demonstrates:
  - Sensor faults (low telemetry confidence) never trigger false parameter tightening
  - Sustained model/upstream overload (`not_shan` + `model` attribution) smoothly tightens
    `max_concurrency` within `ParameterBound` limits and settles feedback
  - Aggregated `scope="..."` Prometheus exposition across all routes

Usage:
    python3 examples/python/async_gateway_middleware.py
"""

from __future__ import annotations

import asyncio
import tempfile
from pathlib import Path
from typing import Any

import omega_cognitive_kernel_python as ok


class AdaptiveGatewayMiddleware:
    """Async multi-upstream gateway middleware backed by ScopedAdaptiveGuard + AttributionTracker."""

    def __init__(self, state_dir: str | Path | None = None) -> None:
        self.scoped = ok.ScopedAdaptiveGuard(str(state_dir) if state_dir is not None else None)
        self._trackers: dict[str, ok.AttributionTracker] = {}

    def register_route(
        self,
        route: str,
        baseline: dict[str, float],
        *,
        mode: str = "active",
        bounds: dict[str, dict[str, float]] | None = None,
    ) -> None:
        self.scoped.register(route, baseline, mode=mode, bounds=bounds)
        self._trackers[route] = ok.AttributionTracker(
            min_sensor_confidence=0.50,
            healthy_error_threshold=0.35,
            enter_not_shan_streak=2,
            recover_shan_streak=3,
        )

    async def handle_outcome(
        self,
        route: str,
        *,
        error: float,
        sensor_confidence: float = 1.0,
        input_valid: bool = True,
    ) -> dict[str, Any]:
        """Classify a route outcome and tighten concurrency only on sustained `model` drift."""
        tracker = self._trackers[route]
        snap = tracker.observe(error, sensor_confidence=sensor_confidence, input_valid=input_valid)

        # Ignore sensor/input faults and single-step transient noise
        if snap["attribution"] != "model" or snap["regime"] != "not_shan":
            return {"route": route, "attribution": snap, "adapted": False, "params": self.scoped.params(route)}

        cur = self.scoped.params(route)
        candidate = dict(cur)
        candidate["max_concurrency"] = cur.get("max_concurrency", 4.0) * 0.75
        candidate["retry_backoff_ms"] = cur.get("retry_backoff_ms", 40.0) + 25.0

        step = self.scoped.propose_and_apply(route, candidate, clamp=True)
        if step["applied"] and step["proposal_id"] is not None:
            reward = max(-1.0, min(1.0, 1.0 - error))
            self.scoped.record_outcome(route, step["proposal_id"], reward=reward, error_delta=error)

        return {"route": route, "attribution": snap, "adapted": step["applied"], "params": step["params"]}

    def prometheus_metrics(self) -> str:
        return self.scoped.to_prometheus_text()


async def main() -> None:
    with tempfile.TemporaryDirectory() as tmp:
        gw = AdaptiveGatewayMiddleware(state_dir=tmp)
        gw.register_route(
            "openai",
            {"max_concurrency": 8.0, "retry_backoff_ms": 40.0},
            mode="active",
            bounds={
                "max_concurrency": {"min": 1.0, "max": 12.0, "max_step_delta": 2.0},
                "retry_backoff_ms": {"min": 20.0, "max": 300.0, "max_step_delta": 50.0},
            },
        )
        gw.register_route(
            "github_api",
            {"max_concurrency": 6.0, "retry_backoff_ms": 50.0},
            mode="shadow",
        )

        # 1. Sensor fault on openai (low confidence) -> ignored, no tightening
        r1 = await gw.handle_outcome("openai", error=0.90, sensor_confidence=0.20)
        assert r1["adapted"] is False
        assert r1["attribution"]["attribution"] == "sensor"

        # 2. Real model overload on openai (high confidence) -> enters not_shan & tightens
        r2 = await gw.handle_outcome("openai", error=0.75, sensor_confidence=0.95)
        assert r2["adapted"] is True
        assert r2["params"]["max_concurrency"] == 6.0

        # 3. Shadow route github_api logs without mutating
        await gw.handle_outcome("github_api", error=0.80, sensor_confidence=0.95)
        r3 = await gw.handle_outcome("github_api", error=0.80, sensor_confidence=0.95)
        assert r3["adapted"] is False
        assert r3["params"]["max_concurrency"] == 6.0

        print("openai:", r2["params"], "| github_api:", r3["params"])
        print(gw.prometheus_metrics())


if __name__ == "__main__":
    asyncio.run(main())
