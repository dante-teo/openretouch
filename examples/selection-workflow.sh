#!/usr/bin/env bash
set -euo pipefail

source_photo=${1:?usage: selection-workflow.sh PHOTO NEW_DIRECTORY}
out=${2:?usage: selection-workflow.sh PHOTO NEW_DIRECTORY}
mkdir "$out"
project="$out/selection.orp"
cli() { openretouch --json --project "$project" "$@"; }

cli project create --request-id create > "$out/project.json"
cli import "$source_photo" --request-id import > "$out/photo.json"
photo=$(jq -r '.result.data[0].short_id' "$out/photo.json")
revision=$(jq -r '.result.data[0].current_revision' "$out/photo.json")
width=$(jq -r '.result.data[0].source.width' "$out/photo.json")
height=$(jq -r '.result.data[0].source.height' "$out/photo.json")

jq -n --arg rev "$revision" --argjson w "$width" --argjson h "$height" \
  '{expect_revision:$rev,definition:{type:"ellipse",rect:{x:($w*0.10),y:($h*0.10),width:($w*0.80),height:($h*0.80)}}}' > "$out/target.json"
jq -n --arg rev "$revision" --argjson w "$width" --argjson h "$height" \
  '{expect_revision:$rev,definition:{type:"rectangle",rect:{x:($w*0.45),y:($h*0.35),width:($w*0.10),height:($h*0.30)}}}' > "$out/protect.json"
cli masks resolve "$photo" "$out/target.json" --request-id target > "$out/target-mask.json"
cli masks resolve "$photo" "$out/protect.json" --request-id protect > "$out/protect-mask.json"
target=$(jq -r .result.data.mask.id "$out/target-mask.json")
protect=$(jq -r .result.data.mask.id "$out/protect-mask.json")

jq -n --arg target "$target" --arg protect "$protect" \
  '{type:"localized",parameters:{operator:"exposure",ev:0.35},masks:{target:$target,protections:[{mask:$protect,mode:"hard",strength:1}]}}' > "$out/local.json"
cli op add "$photo" --parameters "$out/local.json" --expect-revision "$revision" --request-id local > "$out/edit.json"
op=$(jq -r '.result.data.graph.operations[0].id' "$out/edit.json")
cli masks effective "$photo" "$op" --transparent -o "$out/effective.png" --request-id effective > "$out/effective.json"
cli inspect operation "$photo" "$op" -o "$out/compare.png" --request-id compare > "$out/compare.json"
cli project validate > "$out/validated.json"
