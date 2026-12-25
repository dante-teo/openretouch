#!/bin/sh
set -eu
root=${OPENRETOUCH_KANDINSKY_DIR:-"$HOME/.local/share/openretouch/kandinsky"}
runtime=f8119222e190be41486adda7c5153751c198ff39
python3.12 -m venv "$root/.venv"
python="$root/.venv/bin/python"
"$python" -m pip install "kandinsky-image-sr @ git+https://github.com/kandinskylab/kandinsky-image-sr.git@$runtime"
"$python" -I - "$root/model" <<'PY'
import sys
from huggingface_hub import snapshot_download
from kandinsky_image_sr import KandinskyImageSRPipeline

snapshot_download(
    "kandinskylab/Kandinsky-ImageSR-2.0",
    revision="44f95143faaac940723baba66e82ad01e8f0cba7",
    local_dir=sys.argv[1],
    allow_patterns=["model_index.json", "*/config.json", "*/*.safetensors", "*/*.index.json", "scheduler/*.json"],
)
PY
echo "Quality backend installed in $root"
