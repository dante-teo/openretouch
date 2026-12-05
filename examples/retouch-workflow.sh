#!/usr/bin/env bash
set -euo pipefail

source_photo=${1:?usage: retouch-workflow.sh PHOTO NEW_DIRECTORY TARGET_X TARGET_Y DONOR_X DONOR_Y}
out=${2:?provide a new output directory}
x=${3:?provide the inspected target x coordinate}
y=${4:?provide the inspected target y coordinate}
donor_x=${5:?provide the inspected donor x coordinate}
donor_y=${6:?provide the inspected donor y coordinate}
mkdir "$out"
project="$out/portrait.json"
cli() { openretouch --json --project "$project" "$@"; }

cli project create --request-id create > "$out/project.json"
cli import "$source_photo" --request-id import > "$out/photo.json"
photo=$(jq -r '.result.data[0].short_id' "$out/photo.json")
revision=$(jq -r '.result.data[0].current_revision' "$out/photo.json")

jq -n --argjson x "$x" --argjson y "$y" --argjson dx "$donor_x" --argjson dy "$donor_y" '{
  type:"retouch",
  parameters:{tool:"heal",source:{type:"input"},strokes:[
    {stroke:{id:"4b949476-660b-48d1-a06c-06ba4e8f1080",path:[{x:$x,y:$y}],brush:{radius:7,hardness:0.55}},
     donor:{type:"point",point:{x:$dx,y:$dy}}}
  ]}
}' > "$out/heal.json"

cli op add "$photo" --parameters "$out/heal.json" --expect-revision "$revision" --request-id heal > "$out/edit.json"
operation=$(jq -r '.result.data.graph.operations[0].id' "$out/edit.json")
edited=$(jq -r '.result.data.id' "$out/edit.json")
cli retouch report "$photo" "$operation" --revision "$edited" > "$out/report.json"
cli retouch inspect "$photo" "$operation" --revision "$edited" -o "$out/heal-compare.png" --request-id compare > "$out/compare.json"
cli retouch inspect "$photo" "$operation" --revision "$edited" --view effect -o "$out/heal-effect.png" --request-id effect > "$out/effect.json"
cli project validate > "$out/validated.json"
