#!/usr/bin/env bash
# Focused offline tests for CI entry points; no archives, models or builds.
set -euo pipefail
cd "$(dirname "$0")/.."
root=$PWD
mkdir -p target
work=$(mktemp -d "$root/target/guards.XXXXXXXX")
trap 'rm -rf "$work"' EXIT
reject() {
  if "$@" >"$work/log" 2>&1; then
    printf 'Unexpected success: %s\n' "$*" >&2
    exit 1
  fi
}

# Stub commit ancestry so this also works in shallow checkouts.
export candidate=aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa
export ancestor=bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb
cat > "$work/git" <<'STUB'
#!/usr/bin/env bash
case $1 in
  rev-parse) echo "$candidate" ;;
  cat-file) echo commit ;;
  merge-base) [[ $3 == "$ancestor" && $4 == "$candidate" ]] ;;
  *) exit 2 ;;
esac
STUB
chmod +x "$work/git"
export PATH="$work:$PATH"
pair=$(bash spikes/replay-reference.sh "$ancestor")
[[ $pair == "baseline=$ancestor"$'\n'"candidate=$candidate" ]]
reject bash spikes/replay-reference.sh HEAD~1
reject bash spikes/replay-reference.sh "$candidate"
reject bash spikes/replay-reference.sh cccccccccccccccccccccccccccccccccccccccc

cd "$work"
printf '#!/bin/sh\nexit 0\n' > openretouch
cat > openretouch-upscale <<'STUB'
#!/bin/sh
echo "$message" >&2
exit "$stub_exit"
STUB
chmod +x openretouch openretouch-upscale
export message='Error: "expected ONNX_RUNTIME MODEL INPUT OUTPUT WIDTH HEIGHT TARGET_WIDTH TARGET_HEIGHT"' stub_exit=1
bash "$root/spikes/check-archive.sh"
stub_exit=0 reject bash "$root/spikes/check-archive.sh"
stub_exit=126 reject bash "$root/spikes/check-archive.sh"
message='loader failed' reject bash "$root/spikes/check-archive.sh"
