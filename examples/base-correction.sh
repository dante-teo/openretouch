#!/usr/bin/env bash
set -euo pipefail

if [[ $# -ne 4 ]]; then
  echo 'usage: base-correction.sh NEW_DIRECTORY CAMERA_RAW DISPLAY_PHOTO REFERENCE_PHOTO' >&2
  exit 2
fi

work=$1
raw=$2
display=$3
reference=$4
mkdir "$work"
project="$work/correction.json"
run() { openretouch --json --project "$project" "$@"; }
id() { jq -er "$1"; }

run project create --request-id create
imports=$(run import "$raw" "$display" --request-id import)
raw_id=$(id '.result.data[0].short_id' <<<"$imports")
display_id=$(id '.result.data[1].short_id' <<<"$imports")
raw_rev=$(id '.result.data[0].current_revision' <<<"$imports")
run inspect image "$raw_id" --revision original --max-edge 1000 -o "$work/raw-baseline.png"

printf '%s\n' '{"exposure_ev":0.2,"highlight_recovery":true}' > "$work/raw.json"
developed=$(run raw develop "$raw_id" --settings "$work/raw.json" --expect-revision "$raw_rev" --request-id develop)
raw_rev=$(id '.result.data.id' <<<"$developed")
run op exposure "$raw_id" --ev 0.15 --expect-revision "$raw_rev" --request-id raw-exposure

printf '%s\n' '{"type":"photographic","parameters":{"operator":"tone","highlights":-0.12,"shadows":0.10}}' > "$work/tone.json"
tone=$(run op add "$raw_id" --parameters "$work/tone.json" --request-id raw-tone)
tone_id=$(id '.result.data.graph.operations[-1].id' <<<"$tone")
printf '%s\n' '{"type":"photographic","parameters":{"operator":"color","vibrance":0.08}}' > "$work/color.json"
color=$(run op add "$raw_id" --parameters "$work/color.json" --request-id raw-color)
color_id=$(id '.result.data.graph.operations[-1].id' <<<"$color")
printf '%s\n' '{"type":"geometry","parameters":{"aspect":"4:5"}}' > "$work/geometry.json"
run op add "$raw_id" --parameters "$work/geometry.json" --request-id raw-composition

ref=$(run references import "$reference" --request-id ref-import)
ref_id=$(id '.result.data.id' <<<"$ref")
jq -n --arg id "$ref_id" '{type:"reference",id:$id}' > "$work/ref.json"
sample=$(run samples save "Reference baseline" --input "$work/ref.json" --space oklab --request-id ref-baseline)
sample_id=$(id '.result.data.id' <<<"$sample")
jq -n --arg id "$sample_id" '{reference:$id,tone:0.12,chroma:0.15}' > "$work/match.json"
run samples match "$display_id" --settings "$work/match.json" --request-id display-match

preset=$(run presets create "Base correction" "$raw_id" --operations "$tone_id,$color_id" --request-id preset-create)
preset_id=$(id '.result.data.id' <<<"$preset")
run presets export "$preset_id" -o "$work/base-preset.json"
synced=$(run presets apply "$preset_id" "$display_id" --request-id display-preset)
display_rev=$(id '.result.data[0].id' <<<"$synced")

run inspect compare "$raw_id" -o "$work/raw-review.png" --max-edge 1000
run inspect clipping "$display_id" -o "$work/display-clipping.png" --max-edge 1000
run inspect contact "$raw_id,$display_id" --sort capture-time -o "$work/contact.png"
run project validate
raw_rev=$(run photos show "$raw_id" | id '.result.data.current_revision')
run export "$raw_id" --revision "$raw_rev" -o "$work/raw-final.tiff" --profile display-p3 --metadata camera
run export "$display_id" --revision "$display_rev" -o "$work/display-final.jpg" --quality 94 --metadata copyright
