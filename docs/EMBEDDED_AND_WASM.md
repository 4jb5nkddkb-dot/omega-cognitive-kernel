# Embedded and WASM integration

This guide describes the portable library surface of Omega Cognitive Kernel and the checks that cover it. The crate's portable core is `no_std` plus `alloc`; the default `std`, `ureq`, and `toml` features expose host-oriented functionality and are not part of the embedded build. See the [Cargo feature definitions](../Cargo.toml) and the [integration feature guide](INTEGRATING.md#cargo-feature-boundaries).

## Embedded `no_std` core

This proposal raises the embedded `no_std` check to Rust 1.89 for the next release. Until accepted, main and already published versions remain at Rust 1.74. To test this proposal branch locally:

```sh
rustup target add --toolchain 1.89.0 thumbv7em-none-eabihf
cargo +1.89.0 check --locked --target thumbv7em-none-eabihf --no-default-features

rustup target add thumbv7em-none-eabihf
./scripts/test-no-std.sh
```

The first command compiles the crate's library for the embedded target with default features disabled. The script also builds the standalone `no_std + alloc + serde` probe and checks the core boundary on the active stable toolchain. The matching gates live in [`no-std.yml`](../.github/workflows/no-std.yml).

This is a library compile check, not a complete firmware. An application still supplies its target startup/linker setup, panic behavior, allocator for `alloc`, board drivers, and any hardware or clock integrations it needs. The no-default-features core does not include filesystem persistence, audit files, HTTP/network adapters, CLI, TOML configuration, or GUI modules. Without `std`, `UtcTimestamp::now()` has the documented Unix-epoch fallback.

## Browser-style WebAssembly

For `wasm32-unknown-unknown`, disable defaults to retain the portable core and explicitly enable the crate's `wasm` integration feature:

```sh
rustup target add wasm32-unknown-unknown
cargo check --locked --target wasm32-unknown-unknown --no-default-features --features wasm
```

The `wasm` feature enables the JavaScript backend for `getrandom`; it is an integration switch, not a replacement for `std` and not a promise that every optional host dependency or API is available in a browser. This compile gate checks the crate with this feature combination. It does not execute the module in a browser or validate browser bindings, packaging, permissions, or runtime behavior. The WASM checks are in [`ci.yml`](../.github/workflows/ci.yml); the separate WASI smoke test covers a different target and runtime path.

## What the bounded-memory test proves

Run the focused integration test with the library's default features disabled:

```sh
cargo test --locked --no-default-features --test no_std_bounded_memory
```

[`no_std_bounded_memory.rs`](../tests/no_std_bounded_memory.rs) repeatedly inserts trajectories into the public `CaseMemory` container and asserts that its observable entry count never exceeds its configured capacity. Cargo compiles the library with `--no-default-features`, but this is still an ordinary host integration test using the host test harness. It measures neither allocated bytes nor peak heap use, fragmentation, target-specific memory use, or a firmware's total memory. The embedded and WASM compile gates—not this test—provide target-compatibility evidence.

For the broader portability matrix and snapshot/runtime notes, see [host portability](HOST_PORTABILITY.md).
