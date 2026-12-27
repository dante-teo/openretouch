"""Bridge OpenRetouch premultiplied sRGB and Kandinsky ImageSR 2.0 Full 4B."""
import json
import os
from concurrent.futures import ThreadPoolExecutor
from importlib.metadata import distribution, PackageNotFoundError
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

progress = Path(output).with_suffix(".progress")


def report(done=None, total=None):
    try:
        temporary = progress.with_suffix(".tmp")
        temporary.write_text(json.dumps([done, total]))
        temporary.replace(progress)
    except OSError:
        pass


def completed(event, done, total):
    event.synchronize()
    report(done, total)


def observe_tiles(pipeline, observer):
    try:
        source_info = distribution("kandinsky-image-sr").read_text("direct_url.json")
        commit = json.loads(source_info or "{}").get("vcs_info", {}).get("commit_id")
    except (PackageNotFoundError, ValueError, OSError, AttributeError):
        return
    if commit != "f8119222e190be41486adda7c5153751c198ff39":
        return
    predictions = getattr(pipeline, "_tile_predictions", None)
    if not callable(predictions):
        return

    def observed(chunks, *args, **kwargs):
        batches = list(chunks)
        total = sum(map(len, batches))
        done = 0
        report(0, total)
        for chunk, prediction in predictions(iter(batches), *args, **kwargs):
            yield chunk, prediction
            done += len(chunk)
            if device == "cpu":
                report(done, total)
                continue
            try:
                event = getattr(torch, device).Event()
                event.record()
                observer.submit(completed, event, done, total)
            except (AttributeError, RuntimeError, TypeError, NotImplementedError):
                continue
        final_tiles[:] = [done, total]

    pipeline._tile_predictions = observed


final_tiles = []
report()
with ThreadPoolExecutor(max_workers=1) as observer, torch.inference_mode():
    observe_tiles(pipe, observer)
    result = pipe(image, upscale_factor=factor, creativity=int(creativity)).images[0]
if final_tiles:
    report(*final_tiles)
image = result.convert("RGB").resize((tw, th), Image.Resampling.LANCZOS)
coverage = Image.fromarray(alpha[:, :, 0]).resize((tw, th), Image.Resampling.BILINEAR)
with Path(output).open("wb") as stream:
    for top in range(0, th, 128):
        box = (0, top, tw, min(top + 128, th))
        a = np.asarray(coverage.crop(box))[:, :, None]
        color = np.asarray(image.crop(box), dtype=np.float32) / 255
        np.concatenate((color * a, a), axis=2).tofile(stream)
