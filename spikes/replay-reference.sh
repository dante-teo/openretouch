#!/usr/bin/env bash
# Only build a full commit from the candidate's own history.
set -euo pipefail
baseline=${1:-f4ee0c87e98b066499c3cc93a27ee37b28b04c38}
candidate=$(git rev-parse HEAD)
if [[ ! $baseline =~ ^[0-9a-f]{40}$ || $baseline == "$candidate" ]] ||
   [[ $(git cat-file -t "$baseline") != commit ]] ||
   ! git merge-base --is-ancestor "$baseline" "$candidate"; then
  echo 'Expected a full lowercase baseline commit SHA strictly preceding HEAD' >&2
  exit 2
fi
printf 'baseline=%s\ncandidate=%s\n' "$baseline" "$candidate"
