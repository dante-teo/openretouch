#!/usr/bin/env bash
set -euo pipefail

work=${1:?usage: fetch-r3-fixtures.sh NEW_DIRECTORY}
mkdir "$work"
fetch() {
  local name=$1 checksum=$2 url=$3
  curl -fLSs --retry 2 -A 'OpenRetouch validation (github.com/dante-teo/openretouch)' "$url" -o "$work/$name"
  printf '%s  %s\n' "$checksum" "$work/$name" | shasum -a 256 -c
}
commons=https://upload.wikimedia.org/wikipedia/commons
fetch people-24mp.jpg fa353e8de9f50b3c73e7192230a06fd75537e66a86ca7a813d3226248178c6cc "$commons/8/85/People_photography.jpg"
fetch daphne-huber-45mp.jpg 8d70d21183e939197ec8c656bf0fcf98fba94b7e088ad6d4e2a2d06a38cb9052 "$commons/b/b2/Daphne_Huber_Portrait.jpg"
fetch darey-45mp.jpg dff067198f9c8a2a703470e748bdee3e85737a2897886d227537651eaf1603a1 "$commons/c/ca/Darey_Portrait_8825.jpg"
fetch rear-dress.jpg 0b9f7726f34ba54356ca149914e1e5305e172c891ba218d0a4db22b0668d3d93 "$commons/0/0c/A_nice_red_Jump_dress_%28Titanic_inspiration%29_back_view.jpg"
