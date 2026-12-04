# Live Prometheus & Grafana Observability Stack

Launch a self-contained demo stack showing `ScopedAdaptiveGuard` + `AttributionTracker` live in Grafana:

- **`openai` scope (`active`)**: ignores sensor noise bursts (low confidence), smoothly tightens `max_concurrency` and raises `retry_backoff_ms` within `ParameterBound` limits during overload waves, and recovers cleanly afterward.
- **`github_api` scope (`shadow`)**: logs proposals without mutating confirmed parameters.

## 1-Command Launch

```bash
cd examples/observability
docker compose up
```

Then open:
- **Grafana dashboard (no login required):** `http://localhost:3000`
- **Prometheus UI:** `http://localhost:9090`
- **Raw `/metrics` endpoint:** `http://localhost:9108/metrics`

## Local Smoke Test (No Docker Required)

```bash
python3 examples/observability/gateway_metrics_server.py --smoke-test
```
