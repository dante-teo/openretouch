#!/usr/bin/env bash
set -euo pipefail

if [[ $# -ne 3 ]]; then
  echo 'usage: benchmark-macos.sh NEW_DIRECTORY 24MP_JPEG 45MP_JPEG' >&2
  exit 2
fi
work=$1
shift
mkdir "$work"
openretouch doctor
for source in "$@"; do
  name=$(basename "$source" .jpg)
  project="$work/$name.orp"
  output="$work/$name"
  run() { openretouch --json --project "$project" "$@"; }
  measured() { /usr/bin/time -l openretouch --json --project "$project" "$@"; }
  run project create >/dev/null
  photo=$(measured import "$source" 2>"$output-import.time")
  id=$(jq -er '.result.data[0].short_id' <<<"$photo")
  jq -r '.result.data[0].source | "\(.width)×\(.height) EXIF \(.exif_orientation) \(.interpretation)"' <<<"$photo"
  run op exposure "$id" --ev 0.5 >/dev/null
  measured export "$id" -o "$output-cold.png" 2>"$output-cold.time" >"$output-cold.json"
  measured export "$id" -o "$output-warm.png" 2>"$output-warm.time" >"$output-warm.json"
  cmp "$output-cold.png" "$output-warm.png"
  for phase in import cold warm; do
    printf '%s %s\n' "$name" "$phase"
    sed -n '1p; /maximum resident set size/p' "$output-$phase.time"
  done
done
