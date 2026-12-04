# Omega Cognitive Kernel v1.8.0

This minor release completes the M1 production-readiness milestone: OpenTelemetry OTLP/gRPC metric export, single-active HA leader lease election with automatic failover reconciliation, TOML configuration hot reload for `AdaptiveGuard`, and Prometheus/Grafana alerting & observability tooling.

## Highlights

- **OpenTelemetry OTLP/gRPC Exporter (M1-3, `#285`):** Adds optional `otel` feature (`opentelemetry`, `opentelemetry-otlp`, `tonic`) with `OtelExporter` and `init_otel()` in `src/telemetry/otel.rs`, reusing canonical `omega_adaptive_*` metric names and `scope` attributes, plus OTLP demo support in `examples/observability/gateway_metrics_server.py`.
- **Single-Active HA Leader Lease & Automatic Failover Reconcile (M1-4, `#286`):** Adds `LeaseManager` (`src/ha/lease.rs`) with pluggable `InMemoryLeaseBackend`, `EtcdLeaseBackend`, and `ConsulLeaseBackend`, plus `ScopedAdaptiveGuard::with_lease()` and automatic `reconcile()` on lease expiration or epoch takeover (`ha_lease_failover`).
- **Config Hot Reload & File Watching (M1-2, `f3a561d`, `#284`):** Adds `AdaptiveGuard::reload_config()` with atomic rollback and optional `notify`-backed `watch_config()` (`ConfigWatcherHandle`), plus `LeaseManager::reload_ttl_from_toml()`.
- **PrometheusRule Alerting & Observability Demo (M1-1, `f1dc9ed`, `#275`, `#276`):** Ships Kubernetes `PrometheusRule` alerts, input-signal Grafana correlation panels, and the live observability web demo (`examples/observability/index.html`).
- **Reliability Fixes (`a839f22`, `7ea497a`, `#284`):** Fixes external-loop `recover()` record selection, preserves `AdaptiveGuard` execution mappings across restarts, and eliminates the remaining production `.unwrap()` calls in `src/adaptive/guard.rs`.

## Validation

- Rust package version: `1.8.0`
- Python package version: `1.8.0`
- Rust MSRV: `1.89` (optional `gui` feature validated on Rust `1.95`)
- Python requirement: `>=3.10`
- `cargo fmt --all -- --check`
- `cargo metadata --locked --format-version 1`
- `cargo metadata --manifest-path bindings/python/Cargo.toml --locked --format-version 1`
- `python3 scripts/check-release-version.py v1.8.0`
- `python3 scripts/test-python-release-workflow.py`

## Distribution

- Rust crate: `omega-cognitive-kernel` (`1.8.0` on crates.io)
- Python package: `omega-cognitive-kernel` (`1.8.0` on PyPI, Linux/Windows/macOS wheels for CPython 3.10–3.15 + sdist with PEP 561 stubs)
- GitHub Releases: prebuilt Linux and Windows CLI/dashboard binaries attached to `v1.8.0`
