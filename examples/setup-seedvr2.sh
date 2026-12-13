#!/bin/sh
# Install the optional Quality backend outside the OpenRetouch checkout.
set -eu
root=${OPENRETOUCH_SEEDVR2_DIR:-"$HOME/.local/share/openretouch/seedvr2"}
revision=f7362118d67db1045f4374428a0f5c814c7d0b7a
if [ ! -d "$root/.git" ]; then
    git clone https://github.com/numz/ComfyUI-SeedVR2_VideoUpscaler.git "$root"
    git -C "$root" checkout --detach "$revision"
fi
if [ "$(git -C "$root" rev-parse HEAD)" != "$revision" ]; then
    echo "Choose an empty OPENRETOUCH_SEEDVR2_DIR to install the tested revision." >&2
    exit 1
fi
python3.12 -m venv "$root/.venv"
python="$root/.venv/bin/python"
"$python" -m pip install -r "$root/requirements.txt" pillow
if [ "$(uname -s)" = Darwin ]; then
    "$python" -c 'import torch, sys; sys.exit(0 if torch.backends.mps.is_available() else "MPS unavailable. Check macOS and arm64 Python.")'
fi
weights="$root/models/SeedVR2"
mkdir -p "$weights"
download_weight() {
    name=$1
    checksum=$2
    if [ -f "$weights/$name" ]; then
        echo "$checksum  $weights/$name" | shasum -a 256 -c -
        return
    fi
    curl -fL --retry 3 "https://huggingface.co/numz/SeedVR2_comfyUI/resolve/main/$name" -o "$weights/$name.part"
    echo "$checksum  $weights/$name.part" | shasum -a 256 -c -
    mv "$weights/$name.part" "$weights/$name"
}
download_weight seedvr2_ema_3b_fp16.safetensors 2fd0e03a3dad24e07086750360727ca437de4ecd456f769856e960ae93e2b304
download_weight ema_vae_fp16.safetensors 20678548f420d98d26f11442d3528f8b8c94e57ee046ef93dbb7633da8612ca1
echo "Quality backend installed in $root"
