---
name: core-microbenchmarks
description: Build and validate dependency-light Rust microbenchmarks for core code paths. Use when adding or reviewing Cargo harness-free benchmark targets, fixed-sample timing, latency percentiles, throughput, or machine-readable benchmark output.
---

# Rust Core Microbenchmarks

Use this workflow for implementation-level measurements of Rust code paths, not for causal feature-effect studies. Keep the suite reproducible, inexpensive to run, and compatible with the crate's declared Rust version and feature model.

## Workflow

1. **Check project constraints.** Read `rust-version`, feature declarations, existing benches, CI commands, and benchmark documentation. Prefer the standard library and existing dependencies; do not add a benchmark dependency or change `Cargo.lock` unless the task explicitly permits it.
2. **Define representative cases.** Trace each case to the real public or internal API being measured. Keep deterministic input data and setup outside the timed region where possible. For stateful paths, reset or recreate state deliberately, or define stable/anomaly cases so earlier iterations do not silently change later work. Use `std::hint::black_box` where it is supported by the declared MSRV.
3. **Register a standalone target.** For a `std`-based benchmark in a crate that may build without `std`, register `[[bench]]` with `harness = false` and `required-features = ["std"]`. Implement timing with `std::time::Instant`; use explicit warm-up rounds, a fixed sample count, and a fixed iteration count per sample.
4. **Make measurement semantics explicit.** Record one elapsed duration per sample, calculate that sample's average time per operation, then report the mean and documented P50/P95 convention across sample means. Report throughput consistently as operations per second. Include case names and measurement settings in text and JSON output. Parse `--json` and account for Cargo's automatically supplied `--bench` argument; do not mistake that harness flag for a user option.
5. **Keep output machine-checkable.** Emit valid JSON with a stable schema and no extra human-readable lines in JSON mode. Include enough metadata to interpret the run, such as warm-up count, sample count, and iterations per sample. Use existing serialization support if available; otherwise keep any manual encoder limited to controlled fields and validate it with a standard JSON parser.
6. **Document and verify.** Add the exact `cargo bench --bench <name>` command to the relevant benchmark documentation. Run formatting, Clippy, applicable tests, and feature/portability checks, including `cargo check --no-default-features` when relevant. Run `cargo bench --bench <name> -- --json`, parse the output with a standard JSON parser, and assert the expected cases and finite, positive metric values. Check `git diff --check` and confirm the lockfile is unchanged when no dependencies were intended.

## Interpretation

Treat the output as a machine- and build-specific baseline, not proof of a user-visible speedup. Compare like-for-like builds and environments before making performance claims; report the compiler/profile and exact command when comparisons matter. Keep implementation microbenchmarks separate from paired or factorial experiments that estimate feature effects.
