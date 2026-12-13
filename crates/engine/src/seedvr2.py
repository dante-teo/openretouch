"""Bridge the OpenRetouch premultiplied sRGB raster and SeedVR2's image CLI."""
import os
import runpy
import sys
from pathlib import Path

import numpy as np
from PIL import Image

root, source, output = map(Path, sys.argv[1:4])
w, h, tw, th = map(int, sys.argv[4:])
weights = root / "models" / "SeedVR2"
dit = "seedvr2_ema_3b_fp16.safetensors"
for name in (dit, "ema_vae_fp16.safetensors"):
    if not (weights / name).is_file():
        sys.exit(f"Missing SeedVR2 weights at {weights / name}")

if sys.platform == "darwin":
    # Keep memory limits enabled on machines with shared GPU memory.
    os.environ.setdefault("PYTORCH_MPS_HIGH_WATERMARK_RATIO", "1.7")
    os.environ.setdefault("PYTORCH_MPS_LOW_WATERMARK_RATIO", "1.4")

import torch

device_args = []
if sys.platform == "darwin":
    if not torch.backends.mps.is_available():
        sys.exit("Quality mode requires an MPS-enabled PyTorch installation on macOS")

elif torch.cuda.is_available():
    device_args = ["--cuda_device", "0"]
elif os.environ.get("OPENRETOUCH_REQUIRE_GPU") == "1":
    sys.exit("Quality needs a CUDA-enabled PyTorch installation and a compatible GPU")
else:
    # safetensors requires "cpu" instead of the runner's indexed "cpu:0".
    device_args = ["--dit_offload_device", "cpu", "--vae_offload_device", "cpu"]

src = source.with_suffix(".png")
dst = output.with_suffix(".png")
rgba = np.memmap(source, dtype=np.float32, mode="r", shape=(h, w, 4))
alpha = rgba[:, :, 3:4]
rgb = np.zeros((h, w, 3), dtype=np.float32)
np.divide(rgba[:, :, :3], alpha, out=rgb, where=alpha > 0)
Image.fromarray((rgb.clip(0, 1) * 255).round().astype("uint8")).save(src)
del rgb

# Run in this worker so cancelling the export also stops inference.
sys.path.insert(0, str(root))
sys.argv = [
    str(root / "inference_cli.py"), str(src), "--output", str(dst),
    "--model_dir", str(weights), "--dit_model", dit, "--batch_size", "1",
    "--resolution", str(min(tw, th)), "--max_resolution", str(max(tw, th)),
    "--seed", "42", "--vae_encode_tiled", "--vae_decode_tiled",
    *device_args,
]
try:
    runpy.run_path(sys.argv[0], run_name="__main__")
except SystemExit as exc:
    if exc.code:
        raise

# Correct model rounding and scale coverage independently of generated RGB.
with Image.open(dst) as result:
    image = result.convert("RGB").resize((tw, th), Image.Resampling.LANCZOS)
coverage = Image.fromarray(alpha[:, :, 0]).resize((tw, th), Image.Resampling.BILINEAR)
with output.open("wb") as stream:
    for top in range(0, th, 128):
        box = (0, top, tw, min(top + 128, th))
        a = np.asarray(coverage.crop(box))[:, :, None]
        color = np.asarray(image.crop(box), dtype=np.float32) / 255
        np.concatenate((color * a, a), axis=2).tofile(stream)
