#!/usr/bin/env bash
set -euo pipefail

source_photo=${1:?usage: selection-workflow.sh PHOTO NEW_DIRECTORY}
out=${2:?usage: selection-workflow.sh PHOTO NEW_DIRECTORY}
case "$out" in
  /*) ;;
  *) out="$PWD/$out" ;;
esac
mkdir -- "$out"
project="$out/selection.json"
cli() { openretouch --json --project "$project" "$@"; }

cli project create --request-id create > "$out/project.json"
cli import --request-id import -- "$source_photo" > "$out/photo.json"
photo=$(jq -er '.result.data[0].short_id' "$out/photo.json")
revision=$(jq -er '.result.data[0].current_revision' "$out/photo.json")

jq --arg photo "$photo" --arg revision "$revision" '
  .result.data[0].source as {$width, $height}
  | {
      mode: "atomic",
      targets: [{
        photo: $photo,
        expect_revision: $revision,
        steps: [
          {
            type: "selection",
            name: "target",
            definition: {
              type: "ellipse",
              rect: {
                x: ($width * 0.10), y: ($height * 0.10),
                width: ($width * 0.80), height: ($height * 0.80)
              }
            }
          },
          {
            type: "selection",
            name: "protection",
            definition: {
              type: "rectangle",
              rect: {
                x: ($width * 0.45), y: ($height * 0.35),
                width: ($width * 0.10), height: ($height * 0.30)
              }
            }
          },
          {
            type: "edit",
            name: "local-exposure",
            masks: {
              target: {result: "target"},
              protections: [{mask: {result: "protection"}, mode: "hard", strength: 1}]
            },
            edit: {
              action: "add",
              adjustment: {type: "photographic", parameters: {operator: "exposure", ev: 0.35}}
            }
          }
        ]
      }]
    }
' "$out/photo.json" > "$out/edit-request.json"

cli op apply "$out/edit-request.json" --request-id local > "$out/edit.json"
if ! op=$(jq -er --arg photo "$photo" --arg revision "$revision" '
  select(.status == "ok")
  | .result.data
  | select(.mode == "atomic" and .completed_steps == 3 and .failed_steps == 0)
  | [.photos[] | select(.short_id == $photo and .previous_revision == $revision)
      | .steps[] | select(.name == "local-exposure" and .status == "operation")
      | .operation | strings | select(length > 0)]
  | select(length == 1)
  | .[0]
' "$out/edit.json"); then
  printf 'The receipt does not confirm the local exposure edit. See %s.\n' "$out/edit.json" >&2
  exit 1
fi

cli masks effective "$photo" "$op" --transparent -o "$out/effective.png" --request-id effective > "$out/effective.json"
cli inspect operation "$photo" "$op" -o "$out/compare.png" --request-id compare > "$out/compare.json"
cli project validate > "$out/validated.json"
