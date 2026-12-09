#!/usr/bin/env bash
set -euo pipefail

# Build core omega-cognitive-kernel for wasm32-unknown-unknown (used by Cloudflare Pages / Workers).
rustup target add wasm32-unknown-unknown >/dev/null 2>&1 || true
cargo build --target wasm32-unknown-unknown --no-default-features --release --locked
echo "Built WASM core at target/wasm32-unknown-unknown/release/omega_cognitive_kernel.wasm"
