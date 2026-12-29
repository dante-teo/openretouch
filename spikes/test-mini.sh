#!/bin/bash
set -euo pipefail
cd "$(dirname "$0")/.."
mini=crates/engine/src/external/portrait/mini
cv=target/mini-v4/install
work=$(mktemp -d target/mini-v4/test.XXXXXX)
trap 'rm -f "$work/check"; rmdir "$work"' EXIT
clang++ -O3 -std=c++20 -I"$mini" -I"$cv/include/opencv4" spikes/test-mini.cpp \
    -L"$cv/lib" -L"$cv/lib/opencv4/3rdparty" -lopencv_photo -lopencv_imgproc \
    -lopencv_core -lzlib -framework Accelerate -o "$work/check"
"$work/check" "$mini/asdrefine-mini-v4.asrf"
