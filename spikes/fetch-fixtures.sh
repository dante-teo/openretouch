#!/usr/bin/env bash
set -euo pipefail

work=${1:?usage: fetch-fixtures.sh NEW_DIRECTORY}
mkdir "$work"
cd "$work"
fetch() {
  local name=$1 sha=$2 url=$3
  printf 'Fetching %s\n' "$name" >&2
  curl -fLSs --retry 2 -A 'OpenRetouch validation (github.com/dante-teo/openretouch)' "$url" -o "$name"
  printf '%s  %s\n' "$sha" "$name" | shasum -a 256 -c
}
commons=https://upload.wikimedia.org/wikipedia/commons
revelraw=https://github.com/tellodaniel/revelraw-sample-raw-files/releases/download/v1
fetch people-24mp.jpg fa353e8de9f50b3c73e7192230a06fd75537e66a86ca7a813d3226248178c6cc "$commons/8/85/People_photography.jpg"
fetch portrait.jpg d237bbf13f886b69a376aad00836403dafdb8a6be0062dc98a50e1a6c7b32a48 "$commons/5/56/Portrait_%28CreativeCommons%29.jpg"
fetch front-portrait.jpg 50b3f431675b55d53fefa13451d734af13988c43585a5236c39b2644a47a4f07 "$commons/8/8a/Portrait_2024.jpg"
fetch earth-45mp.jpg 0f39be3465c911c0a502e3abd375e7bf3281cb200cf6d725a6f456d3a71f9c25 "$commons/e/ef/ISS060-E-85836_-_View_of_Earth.jpg"
fetch sony.SR2 921c5f2513dd1671a9089e73fc778fc3573bc4cb70a3a555d0414661d0e62274 "$revelraw/Sony-DSC-R1.SR2"
fetch canon.CR3 cfd118af4477ef37538eb953421572a7a5c80694e59764049223107cc0c9ae83 "$revelraw/Canon-EOS-R.CR3"
