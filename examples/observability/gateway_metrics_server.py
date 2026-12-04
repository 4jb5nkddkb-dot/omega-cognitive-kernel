"""Live Prometheus metrics demo server backed by ScopedAdaptiveGuard + AttributionTracker.

Runs a background traffic simulator cycling through healthy traffic, sensor noise bursts
(ignored by AttributionTracker), and upstream overload waves (bounded tightening on
`openai`, shadow-only logging on `github_api`), exposing `/metrics` for Prometheus/Grafana.

Usage:
    python3 examples/observability/gateway_metrics_server.py --port 9108
    python3 examples/observability/gateway_metrics_server.py --smoke-test
"""

from __future__ import annotations

import argparse
import threading
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

import omega_cognitive_kernel_python as ok
from prometheus_client import Gauge, generate_latest, CONTENT_TYPE_LATEST


# ──────────────────────────────────────────────────────────────────────
# Extra input-signal metrics (exposed on /metrics alongside omega_*)
# ──────────────────────────────────────────────────────────────────────
INPUT_ERROR_RATE = Gauge(
    "omega_gateway_error_rate",
    "Simulated upstream error rate per scope (0-1)",
    ["scope"],
)
INPUT_P99_LATENCY = Gauge(
    "omega_gateway_p99_latency_seconds",
    "Simulated upstream p99 latency per scope (seconds)",
    ["scope"],
)
INPUT_CONFIDENCE = Gauge(
    "omega_gateway_sensor_confidence",
    "Simulated sensor confidence per scope (0-1)",
    ["scope"],
)


class LiveGatewayDemo:
    """Thread-safe multi-route demo controller exposing Prometheus exposition text."""

    def __init__(self, state_dir: str | None = None) -> None:
        self.scoped = ok.ScopedAdaptiveGuard(state_dir)
        self.scoped.register(
            "openai",
            {"max_concurrency": 8.0, "retry_backoff_ms": 40.0},
            mode="active",
            bounds={
                "max_concurrency": {"min": 1.0, "max": 12.0, "max_step_delta": 2.0},
                "retry_backoff_ms": {"min": 20.0, "max": 300.0, "max_step_delta": 40.0},
            },
        )
        self.scoped.register(
            "github_api",
            {"max_concurrency": 6.0, "retry_backoff_ms": 50.0},
            mode="shadow",
        )
        self.trackers = {
            "openai": ok.AttributionTracker(
                min_sensor_confidence=0.50,
                healthy_error_threshold=0.35,
                enter_not_shan_streak=2,
                recover_shan_streak=3,
            ),
            "github_api": ok.AttributionTracker(
                min_sensor_confidence=0.50,
                healthy_error_threshold=0.35,
                enter_not_shan_streak=2,
                recover_shan_streak=3,
            ),
        }
        self._tick = 0

    def step_once(self) -> None:
        """Advance one deterministic wave tick across both routes."""
        phase = self._tick % 24
        self._tick += 1

        # Phase 0-7: healthy, 8-11: sensor noise burst, 12-17: upstream overload, 18-23: recovery
        if 8 <= phase <= 11:
            error, confidence = 0.88, 0.20  # sensor noise -> ignored
            p99 = 2.5
        elif 12 <= phase <= 17:
            error, confidence = 0.72, 0.95  # real model/upstream overload -> tighten
            p99 = 5.0
        else:
            error, confidence = 0.12, 0.95  # healthy / recovery
            p99 = 0.3

        for route in ("openai", "github_api"):
            # Expose input signals for Grafana correlation panel
            INPUT_ERROR_RATE.labels(scope=route).set(error)
            INPUT_P99_LATENCY.labels(scope=route).set(p99)
            INPUT_CONFIDENCE.labels(scope=route).set(confidence)

            snap = self.trackers[route].observe(error, sensor_confidence=confidence)
            cur = self.scoped.params(route)
            if snap["attribution"] == "model" and snap["regime"] == "not_shan":
                candidate = {
                    "max_concurrency": cur["max_concurrency"] * 0.75,
                    "retry_backoff_ms": cur["retry_backoff_ms"] + 30.0,
                }
                step = self.scoped.propose_and_apply(route, candidate, clamp=True)
                if step["applied"] and step["proposal_id"] is not None:
                    self.scoped.record_outcome(route, step["proposal_id"], reward=1.0 - error, error_delta=error)
            elif snap["attribution"] == "none" and snap["regime"] == "shan" and route == "openai":
                if cur["max_concurrency"] < 8.0 or cur["retry_backoff_ms"] > 40.0:
                    candidate = {
                        "max_concurrency": min(8.0, cur["max_concurrency"] + 1.0),
                        "retry_backoff_ms": max(40.0, cur["retry_backoff_ms"] - 20.0),
                    }
                    step = self.scoped.propose_and_apply(route, candidate, clamp=True)
                    if step["applied"] and step["proposal_id"] is not None:
                        self.scoped.record_outcome(route, step["proposal_id"], reward=0.85, error_delta=-0.1)

    def render_metrics(self) -> str:
        return self.scoped.to_prometheus_text()


def run_server(port: int, interval_secs: float, state_dir: str | None) -> None:
    demo = LiveGatewayDemo(state_dir=state_dir)
    demo.step_once()

    def loop() -> None:
        while True:
            time.sleep(interval_secs)
            demo.step_once()

    threading.Thread(target=loop, daemon=True).start()

    class Handler(BaseHTTPRequestHandler):
        def do_GET(self) -> None:  # noqa: N802
            if self.path == "/metrics":
                # Combine omega_cognitive_kernel metrics + our custom input-signal metrics
                omega_body = demo.render_metrics().encode("utf-8")
                custom_body = generate_latest()
                body = omega_body + b"\n" + custom_body
                self.send_response(200)
                self.send_header("Content-Type", CONTENT_TYPE_LATEST)
                self.send_header("Content-Length", str(len(body)))
                self.end_headers()
                self.wfile.write(body)
            elif self.path == "/health":
                self.send_response(200)
                self.end_headers()
                self.wfile.write(b"ok\n")
            else:
                self.send_response(404)
                self.end_headers()

        def log_message(self, format: str, *args: object) -> None:  # noqa: A002
            return

    server = ThreadingHTTPServer(("0.0.0.0", port), Handler)
    print(f"Omega Prometheus demo listening on http://0.0.0.0:{port}/metrics", flush=True)
    server.serve_forever()


def main() -> None:
    parser = argparse.ArgumentParser(description="Omega ScopedAdaptiveGuard Prometheus demo server")
    parser.add_argument("--port", type=int, default=9108)
    parser.add_argument("--interval", type=float, default=2.0)
    parser.add_argument("--state-dir", type=str, default=None)
    parser.add_argument("--smoke-test", action="store_true", help="Run 24 ticks and print metrics once")
    args = parser.parse_args()

    if args.smoke_test:
        demo = LiveGatewayDemo(state_dir=args.state_dir)
        for _ in range(16):
            demo.step_once()
        metrics = demo.render_metrics()
        assert 'scope="openai"' in metrics
        assert 'scope="github_api"' in metrics
        print(metrics)
        return

    run_server(args.port, args.interval, args.state_dir)


if __name__ == "__main__":
    main()
