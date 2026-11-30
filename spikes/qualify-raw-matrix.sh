#!/usr/bin/env bash
set -euo pipefail

if [[ $# -lt 2 || $# -gt 3 || ( $# -eq 3 && $3 != '--fetch' ) ]]; then
  echo 'usage: qualify-raw-matrix.sh NEW_OUTPUT_DIRECTORY FIXTURE_DIRECTORY [--fetch]' >&2
  exit 2
fi
: "${OPENRETOUCH_RAWTHERAPEE:?set OPENRETOUCH_RAWTHERAPEE to the RawTherapee 5.13 CLI}"
work=$1
fixtures=$2
download=${3:-}
mkdir "$work"
mkdir -p "$fixtures"
fixtures=$(cd "$fixtures" && pwd)
work=$(cd "$work" && pwd)
project="$work/matrix.orp"
run() { openretouch --json --project "$project" "$@"; }
run project create > "$work/project.json"
printf '%s\n' '{"exposure_ev":0.4,"highlight_recovery":true,"hot_pixel_filter":true}' > "$work/settings.json"
printf 'Fixture\tWidth\tHeight\tPhoto ID\n'

while read -r hash width height name; do
  file="$fixtures/$name"
  if [[ ! -f "$file" && $download == '--fetch' ]]; then
    printf 'Downloading public-domain RAW fixture %s\n' "$name" >&2
    curl -fLSs --retry 2 --max-time 120 \
      "https://github.com/tellodaniel/revelraw-sample-raw-files/releases/download/v1/$name" \
      -o "$file.partial"
    printf '%s  %s\n' "$hash" "$file.partial" | shasum -a 256 -c >&2
    mv "$file.partial" "$file"
  fi
  printf '%s  %s\n' "$hash" "$file" | shasum -a 256 -c >&2
  run import --reference "$file" --request-id "import-$name" > "$work/$name-import.json"
  id=$(jq -er --argjson w "$width" --argjson h "$height" '
    .result.data[0]
    | select(.source.width == $w and .source.height == $h and .source.bits_per_sample == 32
        and .source.sample_type == "float" and .source.icc_description == "RTv4_sRGB"
        and .source.color_domain == "display_referred" and .raw_baseline.backend_version == "5.13")
    | .short_id' "$work/$name-import.json")
  rev=$(jq -er '.result.data[0].current_revision' "$work/$name-import.json")
  baseline=$(jq -er '.result.data[0].raw_baseline.dependency_blake3' "$work/$name-import.json")
  run inspect image "$id" --revision original --max-edge 480 -o "$work/$name-before.png" >/dev/null
  run raw develop "$id" --settings "$work/settings.json" --expect-revision "$rev" --request-id "develop-$name" > "$work/$name-develop.json"
  jq -e --arg baseline "$baseline" '.result.data.graph.raw_develop | .dependency_blake3 != $baseline and .settings.exposure_ev == 0.4' "$work/$name-develop.json" >/dev/null
  OPENRETOUCH_RAWTHERAPEE=/unavailable run raw develop "$id" --settings "$work/settings.json" --expect-revision "$rev" --request-id "develop-$name" > "$work/$name-replay.json"
  cmp "$work/$name-develop.json" "$work/$name-replay.json"
  OPENRETOUCH_RAWTHERAPEE=/unavailable run inspect image "$id" --max-edge 480 -o "$work/$name-after.png" >/dev/null
  if cmp -s "$work/$name-before.png" "$work/$name-after.png"; then
    printf 'RAW exposure change had no effect for %s\n' "$name" >&2
    exit 1
  fi
  printf '%s  %s\n' "$hash" "$file" | shasum -a 256 -c >&2
  printf '%s\t%s\t%s\t%s\n' "$name" "$width" "$height" "$id"
done <<'MATRIX'
02b23f9cc6dc4c99fb39aa4d1f65ac227804d06461ac1bd0f842aa2f3beb8fe4 6732 4492 Canon-5D-Mark-IV.CR2
cfd118af4477ef37538eb953421572a7a5c80694e59764049223107cc0c9ae83 6734 4490 Canon-EOS-R.CR3
871836938ffa695f4c41765ddb107c2703ce755f7f3ced7e10f9e04746f1734e 6232 4156 Fujifilm-X-T4.RAF
8ca94584578b35a422744c1a610174ce37df0691588edfdecaec3111b3fbbb02 6056 4032 Nikon-Z6.NEF
bf2eef6becc0851e48231617c3e2eac27a2cdb44c75b93035c561d837952c18b 5212 3904 OM-System-OM-1.ORF
cfb015a89d7af92306328868e6d87ac7974c427612608016821dfb336e8e3faa 5200 3896 Panasonic-G9.RW2
05513ee72f7cac4165534c9f64995412084f414a033c80c473c79fd94154292e 6012 4016 Ricoh-GR-III.DNG
921c5f2513dd1671a9089e73fc778fc3573bc4cb70a3a555d0414661d0e62274 3916 2600 Sony-DSC-R1.SR2
250784580ea527442c09004417bb0eead484f2bf3ee8f9121a776ac65bb50d0f 6016 4016 Sony-a7III.ARW
MATRIX
run project validate > "$work/validation.json"
jq -e '.result.data | .checked_sources == 9 and .checked_revisions == 18' "$work/validation.json" >/dev/null
