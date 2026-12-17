#!/usr/bin/env bash
# Run from the freshly extracted archive root.
set -euo pipefail
./openretouch --version
./openretouch --json doctor
status=0
diagnostic=$(./openretouch-upscale 2>&1) || status=$?
if [[ $status != 1 || $diagnostic != 'Error: "expected ONNX_RUNTIME MODEL INPUT OUTPUT WIDTH HEIGHT TARGET_WIDTH TARGET_HEIGHT"' ]]; then
  printf 'Unexpected upscale startup (exit %s): %s\n' "$status" "$diagnostic" >&2
  exit 1
fi
