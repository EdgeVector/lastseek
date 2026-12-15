#!/usr/bin/env bash
# Build the feature-complete LastSeek binary for product gates.
set -euo pipefail
cd "$(dirname "$0")/.."
if [ -f rust-toolchain.toml ]; then
  rustup toolchain install --profile minimal
fi
rustup component add rustfmt clippy 2>/dev/null || true
cargo build --locked --release --features neural --bin lastseek --example capture_sdk