# Python API deprecation plan (`AgentRuntimeV6`–`AgentRuntimeV9`)

Evaluation P2 noted that the Python bindings keep one facade class per
major version (`AgentRuntimeV6` … `AgentRuntimeV10`), which grows the
maintenance surface. This document is the deprecation plan for the older
facades.

## Status

| Class | Status | Replacement |
|---|---|---|
| `AgentRuntimeV10` | **Current** — use for new code | — |
| `AgentRuntimeV9` | Deprecated | `AgentRuntimeV10` |
| `AgentRuntimeV8` | Deprecated | `AgentRuntimeV10` |
| `AgentRuntimeV7` | Deprecated | `AgentRuntimeV10` |
| `AgentRuntimeV6` | Deprecated | `AgentRuntimeV10` |

## Behaviour

- Constructing `AgentRuntimeV6`, `AgentRuntimeV7`, `AgentRuntimeV8`, or
  `AgentRuntimeV9` emits a Python `DeprecationWarning` pointing at this
  document. Importing the classes does not warn.
- The deprecated classes keep working unchanged (same signatures, same
  state files, same semantics) throughout the current major line. No
  behaviour change is bundled with the warning.
- Removal is scheduled for a future **major** release, announced in
  `CHANGELOG.md` with migration notes at least one minor release ahead
  (per the release cadence in `RELEASING.md`).

## Migration

1. Replace `AgentRuntimeV6`…`AgentRuntimeV9` construction with
   `AgentRuntimeV10`. The V10 facade covers the LSP, federated-audit,
   OpenTelemetry/Prometheus, and fleet surfaces added by V8–V10; check
   `bindings/python/omega_cognitive_kernel_python.pyi` for the current
   method list before migrating (a few generation-specific helpers have
   no V10 equivalent yet — open an issue rather than pinning to a
   deprecated facade).
2. Run your test suite with `python -W error::DeprecationWarning` to
   surface any remaining legacy construction sites.
3. State directories created by older facades (for example
   `AgentRuntimeV6`'s `.omega-runtime/hybrid_memory.json`) are not
   auto-migrated; reuse the same `state_dir`/`store_path` with the new
   class where the underlying Rust types are shared, or start a fresh
   directory and re-seed memory deliberately.

## Related unification

Risk-tier labels (`read`, `click_safe`, `reversible_write`,
`destructive`) are now parsed by the single canonical implementation in
`omega-core` (`omega_core::parse_risk_tier`); the legacy desktop label
`input` remains accepted and maps to `reversible_write`.
