#!/usr/bin/env bash
# Build native archives from the current checkout without modifying Cargo's binaries.
set -euo pipefail
cd "$(dirname "$0")/.."
host=$(uname -s)
case "$host-$(uname -m)" in
  Darwin-arm64) export MACOSX_DEPLOYMENT_TARGET=11.0 ;;
  Linux-x86_64) ;;
  *) echo 'Expected Apple Silicon or Linux x86-64' >&2; exit 1 ;;
esac

export CARGO_TARGET_DIR="$PWD/target"
cargo build --release --workspace --locked
cargo build --release --locked --manifest-path crates/vision/Cargo.toml \
  --no-default-features --bin openretouch-upscale

stage=$(mktemp -d)
trap 'rm -rf "$stage"' EXIT
for name in openretouch openretouch-upscale; do
  input="$CARGO_TARGET_DIR/release/$name"
  output="$stage/$name"
  if [[ $host == Darwin ]]; then
    strip -x -o "$output" "$input"
    codesign --force --sign - "$output"
    codesign --verify --strict "$output"
  else
    strip -o "$output" "$input"
  fi
done
python3 spikes/package-release.py --binary "$stage/openretouch" \
  --upscale-worker "$stage/openretouch-upscale" --output "${1:-target/dist}"
