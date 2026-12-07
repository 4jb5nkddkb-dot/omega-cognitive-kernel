# Omega Cognitive Kernel v1.8.3 Release Notes

`v1.8.3` is a metadata and licensing alignment release adopting the standard Rust ecosystem dual license (**`MIT OR Apache-2.0`**) across GitHub, crates.io, and PyPI, with zero runtime or API behavior changes from `v1.8.2`.

## What Changed

- **Dual-License (`MIT OR Apache-2.0`):**
  - Renamed `LICENSE` to `LICENSE-MIT` and added the official Apache License, Version 2.0 (`LICENSE-APACHE`).
  - Updated `NOTICE` to reference `MIT OR Apache-2.0` while preserving trademark and open-core terms.
  - Aligned `Cargo.toml`, `bindings/python/Cargo.toml`, `bindings/python/pyproject.toml` (including the OSI Apache Software License classifier), `.claude-plugin/plugin.json`, `README.md`, and `CHANGELOG.md` to `1.8.3` and `MIT OR Apache-2.0`.

## Upgrade

- **Rust:** `omega-cognitive-kernel = "1.8.3"`
- **Python:** `pip install --upgrade omega-cognitive-kernel==1.8.3`
