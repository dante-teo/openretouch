#!/usr/bin/env bash
set -euo pipefail

if [[ $# -ne 3 ]]; then
  echo 'usage: raw-development.sh RAWTHERAPEE_CLI SOURCE_RAW NEW_DIRECTORY' >&2
  exit 2
fi
backend=$1
source_raw=$2
mkdir "$3"
work=$(cd "$3" && pwd)
profile=$(cd "$(dirname "$0")" && pwd)/rawtherapee-r1.pp3
# The 5.13 CLI prints help and returns 255 for its version flag.
mkdir -p "$work/probe/settings" "$work/probe/cache"
reported=$(RT_SETTINGS="$work/probe/settings" RT_CACHE="$work/probe/cache" "$backend" -v 2>&1 || true)
if [[ "$reported" != *'RawTherapee, version 5.13, command line.'* ]]; then
  echo 'this spike requires RawTherapee CLI 5.13' >&2
  exit 2
fi

initial_hash=$(shasum -a 256 "$source_raw")
for run in first second; do
  mkdir -p "$work/$run/settings" "$work/$run/cache"
  OMP_NUM_THREADS=1 OMP_DYNAMIC=FALSE RT_SETTINGS="$work/$run/settings" RT_CACHE="$work/$run/cache" \
    "$backend" -o "$work/$run/developed.tif" -p "$profile" -t -b32 -c "$source_raw"
  test -s "$work/$run/developed.tif"
done

test "$(shasum -a 256 "$source_raw")" = "$initial_hash"
project="$work/raw.orp"
openretouch --json --project "$project" project create
for run in first second; do
  imported=$(openretouch --json --project "$project" import "$work/$run/developed.tif")
  jq -e '.result.data[0].source | select(.sample_type == "float" and .bits_per_sample == 32 and .icc_description == "RTv4_sRGB") | del(.exif)' <<<"$imported"
  id=$(jq -er '.result.data[0].short_id' <<<"$imported")
  openretouch --json --project "$project" inspect image "$id" --revision original -o "$work/$run.png"
done
cmp "$work/first.png" "$work/second.png"
openretouch --json --project "$project" project validate
