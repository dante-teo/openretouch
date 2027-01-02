#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/.."
if (($#)); then echo 'Usage: bash spikes/validate.sh' >&2; exit 2; fi
export CARGO_TARGET_DIR=${CARGO_TARGET_DIR:-"$PWD/target"}
export CARGO_BUILD_JOBS=${CARGO_BUILD_JOBS:-2}
python3 spikes/check_comments.py
cargo fmt --all --check
cargo fmt --manifest-path crates/vision/Cargo.toml --check
cargo clippy --locked --workspace --tests -- -D warnings
cargo clippy --manifest-path crates/vision/Cargo.toml --locked --no-default-features --tests -- -D warnings
python3 -m compileall -q spikes
python3 spikes/check-doc-links.py
CARGO_NET_OFFLINE=true bash spikes/test.sh
