#!/usr/bin/env bash
# Exercise a PNG round trip with ImageMagick as one optional external tool.
set -euo pipefail
if [[ $# != 3 ]]; then
  echo "Usage: $0 PHOTO NEW_DIRECTORY X,Y,WIDTH,HEIGHT" >&2
  exit 2
fi
source_photo=$1
output=$2
mkdir "$output"
project="$output/external.json"
IFS=, read -r x y width height <<< "$3"
cli() { "${OPENRETOUCH:-openretouch}" --project "$project" --json "$@"; }

cli project create --request-id create > "$output/project.json"
cli import "$source_photo" --request-id source > "$output/photo.json"
photo=$(jq -er '.result.data[0].short_id' "$output/photo.json")
revision=$(jq -er '.result.data[0].current_revision' "$output/photo.json")
jq -n --arg photo "$photo" --argjson x "$x" --argjson y "$y" --argjson width "$width" --argjson height "$height" \
  '{photo:$photo,crop:{$x,$y,$width,$height}}' > "$output/prepare.json"
cli external prepare "$output/prepare.json" --request-id prepare > "$output/prepared.json"
preparation=$(jq -er '.result.data.id' "$output/prepared.json")
input=$(jq -er '.result.data.manifest.image.path' "$output/prepared.json")

cli project extract-asset "$input" "$output/input.png" > /dev/null
magick "$output/input.png" -unsharp 0x1+0.4+0 "$output/alternative.png"

jq -n --arg preparation "$preparation" --arg path "$output/alternative.png" \
  '{$preparation,$path,label:"Local sharpening"}' > "$output/import.json"
cli external import "$output/import.json" --request-id alternative > "$output/candidate.json"
candidate=$(jq -er '.result.data.id' "$output/candidate.json")
cli external compare "$preparation" > "$output/comparison.json"
jq -n --arg preparation "$preparation" --arg candidate "$candidate" --arg expected_revision "$revision" \
  '{$preparation,$candidate,$expected_revision,blend:{feather_pixels:6}}' > "$output/apply.json"
cli external apply "$output/apply.json" --request-id apply > "$output/accepted.json"
cli export "$photo" -o "$output/accepted.png" --request-id export > "$output/export.json"
