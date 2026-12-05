#!/usr/bin/env bash
set -euo pipefail

source_photo=${1:?usage: workflow.sh PHOTO NEW_DIRECTORY}
work=${2:?usage: workflow.sh PHOTO NEW_DIRECTORY}
mkdir "$work"
project="$work/session.json"
run() { openretouch --json --project "$project" "$@"; }

run project create
photo=$(run import "$source_photo" --request-id import-1)
short=$(jq -er '.result.data[0].short_id' <<<"$photo")
original=$(jq -er '.result.data[0].current_revision' <<<"$photo")
run inspect image "$short" --revision original -o "$work/original.png"
first=$(run op exposure "$short" --ev 0.5 --expect-revision "$original" --request-id edit-1)
edit=$(jq -er '.result.data.id' <<<"$first")
op=$(jq -er '.result.data.graph.operations[0].id' <<<"$first")
run inspect compare "$short" -o "$work/comparison.png"
second=$(run op update "$short" "$op" --ev 1 --expect-revision "$edit" --request-id edit-2)
latest=$(jq -er '.result.data.id' <<<"$second")
run history undo "$short" --expect-revision "$latest" --request-id undo-1
run project info
run project validate
run export "$short" --revision "$edit" -o "$work/final.jpg" --request-id export-1
