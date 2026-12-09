# Omega Gatekeeper — Python Channel (3-Line Quickstart)

Use the same Rust-backed Gatekeeper engine directly inside any Python service, FastAPI endpoint, or AI script—without running a separate proxy process.

## Install

```bash
pip install omega-cognitive-kernel
```

## 3-Line Gatekeeper

```python
import omega_cognitive_kernel_python as ok

guard = ok.AdaptiveGuard(
    {"max_concurrency": 4.0, "timeout_ms": 5000.0},
    mode="active",
    bounds={"max_concurrency": {"min": 1.0, "max": 16.0, "max_step_delta": 2.0}},
)
```

- **Safe by default:** Use `mode="shadow"` to log and validate changes without applying them; switch to `mode="active"` to enforce hard bounds.
- **Runaway protection:** Calling `guard.propose_and_apply({"max_concurrency": 500.0})` rejects the out-of-bounds jump immediately (or clamps when `clamp=True`).
- **1-call rollback:** `guard.recommend_recovery({"max_concurrency": 4.0})` produces a recovery snapshot back to your baseline.

Run the full working script:

```bash
python3 examples/python/gatekeeper_3lines.py
```

For multi-route isolation (`openai`, `github_api`, etc.) with Prometheus metrics, see [`examples/python/scoped_adaptive_guard.py`](../examples/python/scoped_adaptive_guard.py).
