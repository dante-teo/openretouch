#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/.."

usage() { echo 'usage: qualify.sh core|vision|raw [NEW_DIRECTORY]' >&2; exit 2; }
[[ $# == 1 || $# == 2 ]] || usage
suite=$1
case $suite in
  core) ;;
  raw) : "${OPENRETOUCH_RAWTHERAPEE:?set to the RawTherapee 5.13 CLI}" ;;
  vision) [[ $(uname -sm) == 'Darwin arm64' ]] || { echo 'Expected Apple Silicon' >&2; exit 2; } ;;
  *) usage ;;
esac

mkdir -p target
if [[ $# == 2 ]]; then
  work=$2
  mkdir -- "$work"
else
  work=$(mktemp -d "$PWD/target/qualification-$suite-XXXXXX")
fi
work=$(cd -- "$work" && pwd)
export CARGO_TARGET_DIR="$PWD/target"
cargo build --workspace --release --locked

if [[ $suite == raw ]]; then
  PATH="$CARGO_TARGET_DIR/release:$PATH" bash spikes/qualify-raw-matrix.sh "$work/report" target/raw-fixtures --fetch
  exit
fi

options=(--required-suite "$suite")
if [[ $suite == vision ]]; then
  python3 -m pip install 'mediapipe==0.10.35' 'onnxruntime==1.24.4'
  bash spikes/vision/fetch-models.sh "$work/vision-models"
  export LITERT_NO_DOWNLOAD=1 LITERT_LIB_DIR="$work/vision-models/litert"
  cargo build --manifest-path crates/vision/Cargo.toml --release --locked
  cargo test --manifest-path crates/vision/Cargo.toml --locked
  python3 - "$work" "$CARGO_TARGET_DIR/release/openretouch-vision" <<'PY'
import json
from pathlib import Path
import site
import sys

work = Path(sys.argv[1])
packages = Path(site.getsitepackages()[0])
models = work / 'vision-models'
config = {
    'worker': sys.argv[2],
    'models': models / 'models',
    'litert': models / 'litert/libLiteRt.dylib',
    'onnx': packages / 'onnxruntime/capi/libonnxruntime.1.24.4.dylib',
    'mediapipe': packages / 'mediapipe/tasks/c/libmediapipe.dylib',
    'provider': 'cpu',
}
(work / 'vision-config.json').write_text(json.dumps(config, default=str))
PY
  options+=(--vision-config "$work/vision-config.json")
fi
python3 spikes/benchmark/benchmark.py run "${options[@]}" \
  --cli "$CARGO_TARGET_DIR/release/openretouch" --fixtures target/photographic-fixtures --fetch \
  --output "$work/report"
