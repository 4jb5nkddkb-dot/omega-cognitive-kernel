# 5-Minute Quickstart: Adaptive Guardrails for Your HTTP Service

> **Goal**: In 5 minutes, add **automatic, bounded throttling/retry/backoff** to any HTTP upstream (OpenAI, GitHub API, your own microservice) — with **hard safety bounds**, **error attribution**, and **Prometheus observability**.

---

## 🎯 What You'll Get
| Feature | What It Means |
|---------|---------------|
| **Auto-throttle** | Error rate ↑ → `max_concurrency` ↓ / `retry_backoff_ms` ↑ (bounded) |
| **Hard bounds** | `min ≤ param ≤ max`, single-step ≤ `max_step_delta` — **never violated** |
| **Error attribution** | Distinguishes *sensor noise* (ignored) vs *model/upstream overload* (acted on) |
| **Shadow → Active** | Validate safely in `shadow` mode (logs only), flip to `active` when confident |
| **Prometheus + Grafana** | `omega_adaptive_*` metrics + pre-built dashboard (`scope="..."` labels) |
| **Crash-safe persistence** | JSON/SQLite — restart and all state (version, bounds, proposals) restored |

---

## ⚡ 30-Second Install

```bash
# Python (3.10+)
pip install omega-cognitive-kernel

# Rust (Cargo.toml)
omega-cognitive-kernel = { version = "1.8", features = ["pyo3"] }
```

---

## 🐍 Python: 5-Minute Integration

### 1. Minimal Active Guard (single upstream)
```python
import omega_cognitive_kernel_python as ok

# 1️⃣ Create guard with hard bounds
guard = ok.AdaptiveGuard.active(
    baseline={"max_concurrency": 8.0, "retry_backoff_ms": 40.0},
    bounds={
        "max_concurrency": {"min": 1.0, "max": 12.0, "max_step_delta": 2.0},
        "retry_backoff_ms": {"min": 20.0, "max": 300.0, "max_step_delta": 40.0},
    },
    state_path="./omega-state.json",   # crash-safe persistence
)

# 2️⃣ Your HTTP call wrapper
def call_openai(payload):
    # ① Get current allowed params
    params = guard.propose_and_apply(
        candidate_params={"max_concurrency": 8.0},  # your desired
        clamp=True,                                # auto-clamp to bounds
    )
    concurrency = int(params["params"]["max_concurrency"])
    backoff_ms = int(params["params"]["retry_backoff_ms"])

    # ② Execute your HTTP call with these params
    try:
        resp = http_post("https://api.openai.com/v1/chat/completions",
                         json=payload,
                         timeout=backoff_ms / 1000,
                         max_connections=concurrency)
        error_rate = 0.0 if resp.ok else 1.0
    except Exception:
        error_rate = 1.0

    # ③ Feed outcome back → guard learns & adapts
    if params["applied"] and params["proposal_id"]:
        guard.record_outcome(
            params["proposal_id"],
            reward=1.0 - error_rate,
            error_delta=error_rate,
        )
    return resp
```

### 2. Start Safe with **Shadow Mode** (zero risk)
```python
# Same API, just change mode — logs proposals but NEVER mutates params
guard = ok.AdaptiveGuard.shadow(
    baseline={"max_concurrency": 8.0, "retry_backoff_ms": 40.0},
    bounds={...},
)
# Run real traffic for days — watch proposals in Grafana
# Flip to `active` when you're confident
```

### 3. Multi-Upstream with ScopedAdaptiveGuard (gateway pattern)
```python
mgr = ok.ScopedAdaptiveGuard("./omega-scopes")

# OpenAI: active, tight bounds
mgr.register("openai",
    {"max_concurrency": 8.0, "retry_backoff_ms": 40.0},
    mode="active",
    bounds={"max_concurrency": {"min": 1, "max": 12, "max_step_delta": 2}}
)

# GitHub API: shadow only (observe, never mutate)
mgr.register("github_api",
    {"max_concurrency": 6.0, "retry_backoff_ms": 50.0},
    mode="shadow",
)

# In your request router:
def route_request(upstream, payload):
    params = mgr.propose_and_apply(upstream, candidate_params={"max_concurrency": 8.0}, clamp=True)
    # ... execute with params["params"] ...
    if params["applied"]:
        mgr.record_outcome(upstream, params["proposal_id"], reward=0.9, error_delta=0.1)
```

---

## 🔥 Config Hot Reload (Rust only)

The `AdaptiveGuard` supports **hot reloading bounds from a TOML file** without restarting your service.

### 1. Create a bounds config file

```toml
# bounds.toml
[bounds.max_concurrency]
min = 1.0
max = 12.0
max_step_delta = 2.0

[bounds.retry_backoff_ms]
min = 20.0
max = 300.0
max_step_delta = 40.0
```

### 2. Load bounds from file

```rust
use omega_cognitive_kernel::adaptive::{AdaptiveGuard, AdaptiveMode};
use omega_cognitive_kernel::persist::FileStateStore;
use std::collections::BTreeMap;

let baseline = BTreeMap::from([
    ("max_concurrency".to_string(), 8.0),
    ("retry_backoff_ms".to_string(), 40.0),
]);

let mut guard = AdaptiveGuard::active(
    Box::new(FileStateStore::new("./omega-state.json")),
    baseline,
    None,  // bounds loaded from config file
)?;

// Hot reload from config file
reload_config("./bounds.toml")?;
```

### 3. Automatic file watching (requires `notify` feature)

```rust
// Enable with: omega-cognitive-kernel = { version = "1.8", features = ["notify"] }

// Start background watcher - returns a handle and wraps the guard
let watcher_handle = guard.watch_config("./bounds.toml")?;

// Continue using the guard through the handle
let guard_ref = watcher_handle.guard();
{
    let mut g = guard_ref.lock().unwrap();
    let params = g.propose_and_apply(Some(candidate), None, true)?;
    // ...
}

// Stop watcher and recover the guard when done
let guard = watcher_handle.stop()?;
```

### Key behaviors:

- **Atomic updates**: New bounds are validated before applying; on failure, old bounds are automatically restored
- **Fail-closed**: Invalid config (e.g., `min > max`) triggers rollback without mutating state
- **Debounced**: File watcher waits 500ms between events to avoid rapid reloads during writes
- **Crash-safe**: All bounds changes are persisted through the same `StateStore` transaction mechanism

> **Note**: Hot reload is currently only available in Rust. Python bindings will expose this in a future release.
