# Integrating Omega Cognitive Kernel

Practical guide for embedding the kernel in another process or service.

Target source version: **v0.6.0**. See [crates.io](https://crates.io/crates/omega-cognitive-kernel) for the latest published release.

**Recommended first run:** [examples/README.md](../examples/README.md) → `cargo run --example drop_inbox_loop` then open the dashboard.

---

## 1. Add the dependency

For the published package, use `cargo add omega-cognitive-kernel`. Its registry version may not match this source tree or expose its newest APIs. To integrate this checkout, use a path dependency:

```toml
# Cargo.toml
[dependencies]
omega-cognitive-kernel = { path = "/path/to/omega-cognitive-kernel" }
```

For a remote source dependency, pin a verified full commit with `{ git = "https://github.com/4jb5nkddkb-dot/omega-cognitive-kernel", rev = "<full-commit-sha>" }`. Do not assume a source version already has a matching Git tag or registry release.

## Cargo feature boundaries

The default feature set is `std`, `cli`, `ureq`, and `toml`. These features cover the standard host runtime and its synchronous HTTP and TOML integrations; they do not enable the asynchronous client stack or GUI dependencies.

| Feature | Role and boundary |
| --- | --- |
| `std` | Enables standard-library support and the host-facing APIs for persistence, configuration, audit, and the product `Kernel`. With `default-features = false`, the crate is `no_std` and keeps its core types and algorithms available through `alloc`; `UtcTimestamp::now()` then returns the Unix epoch because there is no system clock. |
| `sqlite` | Adds the optional `SqliteStateStore` and links to system SQLite rather than bundling it. The linked library must be SQLite 3.54.0 or newer; this feature does not affect `no_std` builds. |
| `sqlite-bundled` | Enables `sqlite` with `rusqlite/bundled` so `libsqlite3-sys` compiles a bundled SQLite (>= 3.54.0) without requiring system SQLite development libraries; does not affect `no_std` builds. |
| `toml` | Adds the TOML parser. The file-based `config_toml` module requires both `std` and `toml`; this feature is included by default. |
| `ureq` | Adds the synchronous HTTP transport used by the built-in HTTP adapters and tool gate. It is included by default and is independent of the async `reqwest` path. |
| `wasm` | Enables `getrandom`'s JavaScript backend for browser-style `wasm32-unknown-unknown` targets. It is a target integration switch, not a replacement for `std` and not a guarantee that every optional dependency supports every WASM target. |
| `async` | Adds asynchronous adapter/runtime dependencies (`tokio` and `futures`) and includes the async HTTP transport (`reqwest`). Use it when the host needs async I/O; it is not part of the default feature set. |
| `reqwest` | Adds the optional async HTTP transport. Enable it directly only when using an async HTTP adapter; it is also enabled by `async`. |
| `gui` | Adds the `eframe`, `egui`, and `rfd` desktop UI dependencies and implies `toml`. The dashboard binary additionally requires `std`. |
| `msrv` | Focused `std` subset used by the Rust `1.89` minimum-toolchain CI job (earlier `v0.14.x` releases supported Rust `1.74`). |
| `docsrs` | Internal documentation-build marker for rendering feature availability with `doc_cfg`; applications normally should not enable it. |

To use only the portable core, set `default-features = false`. Add `std` when the application needs filesystem-backed state or the product `Kernel`; add `toml`, `ureq`, `async`/`reqwest`, or `gui` only for the corresponding integration.

---

## 2. Minimal embed

```rust
use omega_cognitive_kernel::Kernel;

fn main() -> omega_cognitive_kernel::Result<()> {
    let mut k = Kernel::open(Some("./agent-state.json"))?;
    let report = k.run("keep prediction error under control", 10)?;
    println!(
        "err {:.3} → {:.3} decreased={}",
        report.early_avg_err, report.final_avg_err, report.error_decreased
    );
    k.save()?;
    Ok(())
}
```

For optional SQLite persistence, enable the `sqlite` feature and pass the store
to `Kernel::open_with_store`:

This feature requires the system SQLite development library and headers at
build time. Ensure the library found by `pkg-config`, vcpkg, or your platform's
linker configuration is version 3.54.0 or newer; otherwise, both store
constructors return an error before opening or creating a database. If the
library is not discoverable automatically, set `SQLITE3_LIB_DIR` and
`SQLITE3_INCLUDE_DIR` for the build.

```toml
omega-cognitive-kernel = { path = "/path/to/omega-cognitive-kernel", features = ["sqlite"] }
```

```rust
use omega_cognitive_kernel::{persist::SqliteStateStore, Kernel};

let store = SqliteStateStore::open("./agent-state.sqlite")?;
let mut k = Kernel::open_with_store(Box::new(store))?;
```

---

## 3. Config file

```toml
state_path = "./agent-state.json"
autosave = true
auto_checkpoint_on_patch = true
self_modify_enabled = false
dump_trajectory = true
error_threshold = 0.30
min_steps_between_patches = 3
max_risk = 0.65
default_goal = "stabilize under load"

[privacy]
redact_user_content = true
```

The privacy table is optional; old configuration files keep the legacy `false` default. Redaction affects known goal/task/checkpoint-label text written by the configured kernel. See [persistence privacy and file permissions](./persistence-privacy.md) for the full recording scope, paths, Unix modes, Windows ACL behavior, and limitations.

```rust
use omega_cognitive_kernel::Kernel;

let mut k = Kernel::from_config_path("omega.toml")?;
```

`from_config_path` applies the TOML settings and loads the snapshot if the
configured state file already exists. `Kernel::open(Some(path))` has the same
resume-if-present behavior for a direct state path. When using custom adapters,
construct the kernel with `cfg.resolved_state_path()`, apply the config, then
call `load()` when that state path exists; the `drop_inbox_loop` example shows
this pattern.

---

## 4. Event stream (KernelEvent)

`KernelEvent` is a type alias of `AuditEvent`. Two complementary ways to consume it:

### 4a. In-process hook (same process as the kernel)

```rust
use omega_cognitive_kernel::{AuditEvent, Kernel};

let mut k = Kernel::open(Some("./agent-state.json"))?;
k.set_event_hook(|ev: &AuditEvent| {
    match ev {
        AuditEvent::Step { action, avg_err, .. } => {
            println!("step action={action} err={avg_err:.3}");
        }
        AuditEvent::PatchAccepted { damping, .. } => {
            println!("patch accepted damping={damping:.2}");
        }
        _ => {}
    }
});
// ... run steps ...
k.clear_event_hook();
```

### 4b. File tail (another process / language / long-lived reader)

```rust
use omega_cognitive_kernel::AuditLog;

let log = AuditLog::beside_state(std::path::Path::new("./agent-state.json"));
let mut cursor = log.byte_len()?;
loop {
    let (rows, next) = log.poll_after(cursor)?;
    for r in rows {
        println!("{} {:?}", r.ts, r.event);
    }
    cursor = next;
    std::thread::sleep(std::time::Duration::from_millis(200));
}
```

CLI equivalent: `omega-kernel audit-poll --offset N`.

Runnable demo covering both paths:

```bash
cargo run --example event_hook_poll
```

Offline trajectory summary (no world re-exec):

```rust
let sum = k.replay_trajectory(20)?;
println!("rows={} patches={}", sum.rows, sum.patches);
```

---

## 5. Status export

```rust
let st = k.status(); // KernelStatus (serde)
```

CLI:

```bash
omega-kernel status           # human text
omega-kernel status --json    # machine-readable
```

Localhost HTTP demo: `cargo run --example audit_http_shim` → `GET /status`.

### Public map types (v0.11.0 Phase 2)

Public Rust fields and adapter method signatures that accept or return string-keyed maps use `BTreeMap` from `alloc`. When migrating an adapter from a `hashbrown::HashMap` signature, change the signature and the map values you pass to it to `std::collections::BTreeMap`:

```rust
use std::collections::BTreeMap;
use omega_cognitive_kernel::l0::predictor::Predictor;

struct MyPredictor;

impl Predictor for MyPredictor {
    fn predict(
        &self,
        observations: &[omega_cognitive_kernel::types::Observation],
        memory_ctx: &BTreeMap<String, serde_json::Value>,
    ) -> omega_cognitive_kernel::Result<Vec<omega_cognitive_kernel::types::Prediction>> {
        // Build predictions from observations and memory_ctx.
        let _ = (observations, memory_ctx);
        Ok(Vec::new())
    }
}
```

The map keys iterate in sorted order. Snapshot field names and values remain the same, so existing state files do not need a schema migration.

---

## 6. Operator strategy weight nudge

```rust
// Returns false if the strategy name is unknown.
let ok = k.set_strategy_weight("explore", 1.25);
```

CLI: `omega-kernel strategy-weight explore 1.25`  
Dashboard Strategies tab also exposes `+` / `−` / reset controls. See [DASHBOARD.md](./DASHBOARD.md).

---

## 7. Real observe / act adapters

| Type | Role |
|------|------|
| `Observer` | Feed world state each step |
| `Executor` | Apply chosen actions |
| Built-ins | `FileObserver`, `DirSnapshotObserver`, `HttpObserver`, `LoggingExecutor`, `SandboxedExecutor`, `ToolGateExecutor` |

### 7a. Async adapters (requires `async` feature)

| Type | Role |
|------|------|
| `AsyncObserver` | Async version of `Observer` for non-blocking I/O |
| `AsyncExecutor` | Async version of `Executor` for non-blocking action execution |
| Built-ins | `AsyncFileObserver`, `AsyncDirSnapshotObserver`, `AsyncHttpObserver`, `AsyncLoggingExecutor` |
| Adapters | `AsyncObserverAdapter<O>`, `AsyncExecutorAdapter<E>` — wrap any sync impl |

Full list and quick-start path: [examples/README.md](../examples/README.md).

### 7b. Quick-start: async observers

```bash
# Async file/directory/HTTP observers demo
cargo run --example async_observer_demo --features async

# With HTTP support (requires reqwest feature)
cargo run --example async_observer_demo --features "async,reqwest"
```

### 7c. Quick-start: async executors

```bash
# Async executors & logging demo
cargo run --example async_executor_demo --features async
```

### 7d. Bridging sync → async

Any synchronous `Observer` or `Executor` can be used in an async context
by wrapping it with the provided adapters:

```rust
use omega_cognitive_kernel::{
    AsyncObserverAdapter, AsyncExecutorAdapter,
    FileObserver, SandboxedExecutor,
};

// Sync observer → async
let sync_observer = FileObserver::new("sensor.json");
let async_observer = AsyncObserverAdapter::new(sync_observer);

// Sync executor → async
let sync_executor = SandboxedExecutor::new(vec!["observe".into()]);
let async_executor = AsyncExecutorAdapter::new(sync_executor);
// Or simply: let async_executor: AsyncExecutorAdapter<_> = sync_executor.into();
```

The adapters run the blocking call on a tokio thread pool (`spawn_blocking`),
so they integrate seamlessly with async runtimes without blocking the event loop.

---

## 8. Safety contract

- Runtime policy surface is **`RuleEffect` only**
- L0 actions should stay on a **whitelist**
- Prefer **`self_modify_enabled = false`** until deliberate experiments
- Use **checkpoint** / **rollback**; inspect **audit** and **replay**

---

## 9. Persistence layout

- `state.json` — schema-versioned snapshot
- `audit.jsonl` — event stream (`KernelEvent`)
- `trajectory.jsonl` — optional step dump
- `checkpoints/` — rollback snapshots

---

## 10. Further reading

- [PRODUCT.md](./PRODUCT.md)
- [DASHBOARD.md](./DASHBOARD.md)
- [PORTABILITY.md](./PORTABILITY.md)
- [examples/README.md](../examples/README.md)
- [Archived API_0.5.md](./archive/API_0.5.md)
- [Archived ROADMAP_0.5.md](./archive/ROADMAP_0.5.md)
- [ARCHITECTURE.md](../ARCHITECTURE.md)
- [NOTICE](../NOTICE) — trademark / open-core boundary
- [CRATES_IO.md](./CRATES_IO.md)
