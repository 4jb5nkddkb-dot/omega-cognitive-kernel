# Omega Cognitive Kernel / Omega MCP Guard v2.0.0 Upgrade Guide

## Upgrading from v1.8.x to v2.0.0

### Rust Crate

```toml
[dependencies]
omega-cognitive-kernel = "2.0.0"
```

### Python Bindings

```bash
pip install --upgrade omega-cognitive-kernel==2.0.0
```

### Prebuilt Binary

Download `omega-kernel` from [GitHub Releases v2.0.0](https://github.com/4jb5nkddkb-dot/omega-cognitive-kernel/releases/tag/v2.0.0).

## Backward Compatibility & Migration Notes

- **Core Rust & Python APIs:** All `v1.8.x` `Kernel`, `AdaptiveGuard`, `ScopedAdaptiveGuard`, `LeaseManager`, and `AttributionTracker` APIs remain backward-compatible.
- **Dual License:** Continues under `MIT OR Apache-2.0` (adopted in `v1.8.3`).
- **`mcp-serve` Defaults:** Existing `--baseline-json` / `--bounds-json` flags continue to work identically; `--template <api-gateway|agent-tools|strict-safe>` is purely additive, and `--mode shadow` remains the default.
- **New `mcp-proxy`, `mcp-policy`, `mcp-audit`, `mcp-view` Subcommands:** Additive CLI subcommands; existing JSONL audit logs without `team`/`project`/`env`/`caller_subject` fields deserialize seamlessly with safe defaults (`default/default/dev`).
