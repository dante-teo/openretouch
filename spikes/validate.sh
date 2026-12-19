#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/.."
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$PWD/target}"
cargo test --workspace --locked --tests
cargo test --manifest-path crates/vision/Cargo.toml --no-default-features --bin openretouch-upscale --locked
python3 -m unittest discover -s spikes/benchmark -p 'test_*.py'
cargo build --workspace --locked
python3 spikes/check-examples.py "$CARGO_TARGET_DIR/debug/openretouch"
