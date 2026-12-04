"""Live Prometheus + optional OpenTelemetry OTLP/gRPC metrics demo server.

Backed by ScopedAdaptiveGuard + AttributionTracker. Runs a background traffic
simulator cycling through healthy traffic, sensor noise bursts (ignored by
AttributionTracker), and upstream overload waves (bounded tightening on
`openai`, shadow-only logging on `github_api`), exposing `/metrics` for
Prometheus/Grafana and optionally pushing canonical `omega_adaptive_*` metrics
over OTLP/gRPC to an OpenTelemetry Collector (Datadog/Elastic/Grafana Cloud).

Usage:
    python3 examples/observability/gateway_metrics_server.py --port 9108
    python3 examples/observability/gateway_metrics_server.py --otlp-endpoint http://127.0.0.1:4317
    python3 examples/observability/gateway_metrics_server.py --smoke-test
"""

from __future__ import annotations

import argparse
import os
import threading
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

import omega_cognitive_kernel_python as ok
from prometheus_client import CONTENT_TYPE_LATEST, Gauge, generate_latest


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


class OtlpMetricsBridge:
    """Optional OpenTelemetry OTLP/gRPC metrics exporter reusing M1-1 metric names.

    Requires `opentelemetry-sdk` and `opentelemetry-exporter-otlp-proto-grpc`
    when `--otlp-endpoint` or `OTEL_EXPORTER_OTLP_ENDPOINT` is provided.
    """

    def __init__(self, endpoint: str, service_name: str = "omega-gateway-demo") -> None:
        from opentelemetry.exporter.otlp.proto.grpc.metric_exporter import OTLPMetricExporter
        from opentelemetry.sdk.metrics import MeterProvider
        from opentelemetry.sdk.metrics.export import PeriodicExportingMetricReader
        from opentelemetry.sdk.resources import Resource

        exporter = OTLPMetricExporter(endpoint=endpoint, insecure=endpoint.startswith("http://"))
        reader = PeriodicExportingMetricReader(exporter, export_interval_millis=5000)
        self._provider = MeterProvider(
            resource=Resource.create({"service.name": service_name}),
            metric_readers=[reader],
        )
        meter = self._provider.get_meter("omega_cognitive_kernel")
        self._param_gauge = meter.create_gauge(
            "omega_adaptive_param",
            description="Current confirmed adaptive policy parameter value",
        )
        self._revision_gauge = meter.create_gauge(
            "omega_adaptive_revision",
            description="Monotonic adaptive state machine revision",
        )
        self._learning_gauge = meter.create_gauge(
            "omega_adaptive_learning_updates_total",
            description="Total settled learning feedback updates",
        )
        self._error_gauge = meter.create_gauge(
            "omega_gateway_error_rate",
            description="Simulated upstream error rate per scope (0-1)",
        )

    def record_tick(
        self,
        scope: str,
        params: dict[str, float],
        stats: dict[str, object],
        error_rate: float,
    ) -> None:
        for name, val in params.items():
            self._param_gauge.set(float(val), {"scope": scope, "name": name})
        self._revision_gauge.set(int(stats.get("revision", 0)), {"scope": scope})
        self._learning_gauge.set(int(stats.get("proposals_settled", 0)), {"scope": scope})
        self._error_gauge.set(float(error_rate), {"scope": scope})

    def shutdown(self) -> None:
        self._provider.shutdown()


class LiveGatewayDemo:
    """Thread-safe multi-route demo controller exposing Prometheus and OTLP metrics."""

    def __init__(
        self,
        state_dir: str | None = None,
        otlp_bridge: OtlpMetricsBridge | None = None,
    ) -> None:
        self.scoped = ok.ScopedAdaptiveGuard(state_dir)
        self.otlp_bridge = otlp_bridge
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

            if self.otlp_bridge is not None:
                self.otlp_bridge.record_tick(
                    route,
                    self.scoped.params(route),
                    self.scoped.stats(route),
                    error,
                )

    def render_metrics(self) -> str:
        return self.scoped.to_prometheus_text()


def maybe_build_otlp_bridge(endpoint: str | None, service_name: str) -> OtlpMetricsBridge | None:
    if not endpoint:
        return None
    try:
        bridge = OtlpMetricsBridge(endpoint=endpoint, service_name=service_name)
        print(f"OTLP/gRPC metrics export enabled -> {endpoint} (service={service_name})", flush=True)
        return bridge
    except ImportError as exc:
        print(
            f"OTLP export skipped ({exc}). Install optional deps: "
            "pip install opentelemetry-sdk opentelemetry-exporter-otlp-proto-grpc",
            flush=True,
        )
        return None


def run_server(
    port: int,
    interval_secs: float,
    state_dir: str | None,
    otlp_endpoint: str | None = None,
    service_name: str = "omega-gateway-demo",
) -> None:
    otlp_bridge = maybe_build_otlp_bridge(otlp_endpoint, service_name)
    demo = LiveGatewayDemo(state_dir=state_dir, otlp_bridge=otlp_bridge)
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
    try:
        server.serve_forever()
    finally:
        if otlp_bridge is not None:
            otlp_bridge.shutdown()


def main() -> None:
    parser = argparse.ArgumentParser(description="Omega ScopedAdaptiveGuard Prometheus + OTLP demo server")
    parser.add_argument("--port", type=int, default=9108)
    parser.add_argument("--interval", type=float, default=2.0)
    parser.add_argument("--state-dir", type=str, default=None)
    parser.add_argument(
        "--otlp-endpoint",
        type=str,
        default=os.environ.get("OTEL_EXPORTER_OTLP_ENDPOINT"),
        help="Optional OTLP/gRPC collector endpoint (e.g. http://127.0.0.1:4317)",
    )
    parser.add_argument("--service-name", type=str, default="omega-gateway-demo")
    parser.add_argument("--smoke-test", action="store_true", help="Run 16 ticks and print metrics once")
    args = parser.parse_args()

    if args.smoke_test:
        otlp_bridge = maybe_build_otlp_bridge(args.otlp_endpoint, args.service_name)
        demo = LiveGatewayDemo(state_dir=args.state_dir, otlp_bridge=otlp_bridge)
        for _ in range(16):
            demo.step_once()
        metrics = demo.render_metrics()
        assert 'scope="openai"' in metrics
        assert 'scope="github_api"' in metrics
        print(metrics)
        if otlp_bridge is not None:
            otlp_bridge.shutdown()
        return

    run_server(args.port, args.interval, args.state_dir, args.otlp_endpoint, args.service_name)


if __name__ == "__main__":
    main()
