#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/.."
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$PWD/target}"
bash spikes/test.sh
cargo build --workspace --locked
python3 spikes/check-examples.py "$CARGO_TARGET_DIR/debug/openretouch"
