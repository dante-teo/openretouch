"""Bridge OpenRetouch premultiplied sRGB and Kandinsky ImageSR 2.0 Full 4B."""
import os
import sys
from pathlib import Path

import numpy as np
import torch
from kandinsky_image_sr import KandinskyImageSRPipeline
from PIL import Image

model, level, creativity, source, output = sys.argv[1:6]
factor = int(level)
w, h, tw, th = map(int, sys.argv[6:])
if torch.cuda.is_available():
    device = "cuda"
elif torch.backends.mps.is_available():
    device = "mps"
elif os.environ.get("OPENRETOUCH_REQUIRE_GPU") == "1":
    sys.exit("Quality requires CUDA or MPS when OPENRETOUCH_REQUIRE_GPU=1")
else:
    device = "cpu"

rgba = np.memmap(source, dtype=np.float32, mode="r", shape=(h, w, 4))
alpha = rgba[:, :, 3:4]
rgb = np.zeros((h, w, 3), dtype=np.float32)
np.divide(rgba[:, :, :3], alpha, out=rgb, where=alpha > 0)
image = Image.fromarray((rgb.clip(0, 1) * 255).round().astype("uint8"))
del rgb

size = ((tw + factor - 1) // factor, (th + factor - 1) // factor)
if size != image.size:
    image = image.resize(size, Image.Resampling.LANCZOS)
pipe = KandinskyImageSRPipeline.from_pretrained(
    model, dtype=torch.bfloat16, local_files_only=True,
).to(device)
with torch.inference_mode():
    result = pipe(image, upscale_factor=factor, creativity=int(creativity)).images[0]
image = result.convert("RGB").resize((tw, th), Image.Resampling.LANCZOS)
coverage = Image.fromarray(alpha[:, :, 0]).resize((tw, th), Image.Resampling.BILINEAR)
with Path(output).open("wb") as stream:
    for top in range(0, th, 128):
        box = (0, top, tw, min(top + 128, th))
        a = np.asarray(coverage.crop(box))[:, :, None]
        color = np.asarray(image.crop(box), dtype=np.float32) / 255
        np.concatenate((color * a, a), axis=2).tofile(stream)
