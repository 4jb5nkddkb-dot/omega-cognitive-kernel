# Local HTTP 429 Rate-Limit Guardrail Comparison (Shadow vs Active)

Date: 2026-12-01

Example: [`examples/python/http_rate_limit_guard.py`](../examples/python/http_rate_limit_guard.py)

> **Scope disclaimer:** This report records a live localhost `ThreadingHTTPServer` benchmark enforcing real concurrent in-flight capacity and HTTP `429 Too Many Requests` responses across a 3-phase capacity schedule (`4 -> 2 -> 3`, 24 rounds × 8 concurrent requests = 192 requests per arm). Wall-clock latency varies slightly across machines and OS schedulers; it demonstrates end-to-end Python `AdaptiveSession` host integration rather than universal gains on arbitrary external services.

## Reproducible Command

```bash
python3 examples/python/http_rate_limit_guard.py --json
```

## Measured Results (`192` Real Local HTTP Requests per Arm)

| Metric | Shadow Baseline | Active (`AdaptiveSession`) | Delta (`Active − Shadow`) |
| :--- | ---: | ---: | ---: |
| HTTP 200 Success Rate | 94.79% (182/192) | **98.44% (189/192)** | **+3.65 pp** |
| Unrecovered Final HTTP 429s | 10 | **3** | **-7** |
| Total HTTP 429 Throttle Events | 92 (47.9%) | **20 (10.4%)** | **-72** |
| Wall-Clock P50 Latency (ms) | 17.42 | **16.24** | -1.18 |
| Wall-Clock P95 Latency (ms) | 152.37 | **132.45** | **-19.92** |
| Proposals Emitted / Settled | 18 / 0 | **10 / 10** | — |
| Final Host Parameters | `max_concurrency=4.0`, `retry_backoff_ms=40.0` | `max_concurrency=4.0`, `retry_backoff_ms=65.0` | — |

## Key Takeaway

During the capacity drop (`4 -> 2`) and partial recovery (`2 -> 3`), `Active` mode cuts total HTTP `429` throttle events from `92` to `20` (`-72`), reduces unrecovered `429` failures from `10` to `3`, and settles `10` auditable parameter snapshots with full `acknowledge_applied` and `feedback_completed` accounting.
