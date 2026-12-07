#!/usr/bin/env python3
"""Convert and verify the published NMKD Superscale 8× checkpoint."""

import argparse
import hashlib
from pathlib import Path
from tempfile import TemporaryDirectory

import numpy as np
import onnxruntime as ort
import torch
from spandrel import ModelLoader


CHECKPOINT_SHA256 = "1fb44a906b9bc4dd89d6bf8d1d28e6cc59cc58c2a28251aa88c85a38e72c8507"


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("checkpoint", type=Path)
    parser.add_argument("output", type=Path)
    args = parser.parse_args()

    with args.checkpoint.open("rb") as checkpoint:
        if hashlib.file_digest(checkpoint, "sha256").hexdigest() != CHECKPOINT_SHA256:
            parser.error("the checkpoint SHA-256 does not match NMKD Superscale 8×")
        checkpoint.seek(0)
        weights = torch.load(checkpoint, map_location="cpu", weights_only=True)
    torch.set_num_threads(4)
    descriptor = ModelLoader().load_from_state_dict(weights)
    if (descriptor.architecture.id, descriptor.scale) != ("ESRGAN", 8):
        raise ValueError("expected an ESRGAN checkpoint with native 8× scale")
    model = descriptor.model.eval()
    generator = torch.Generator().manual_seed(0)
    example = torch.rand((1, 3, 16, 16), generator=generator)
    with TemporaryDirectory(dir=args.output.resolve().parent) as staging:
        candidate = Path(staging) / "model.onnx"
        with torch.inference_mode():
            torch.onnx.export(
                model,
                (example,),
                candidate,
                opset_version=17,
                dynamo=False,
                input_names=["rgb"],
                output_names=["upscaled"],
                dynamic_axes={
                    "rgb": {2: "height", 3: "width"},
                    "upscaled": {2: "height8", 3: "width8"},
                },
            )
            options = ort.SessionOptions()
            options.intra_op_num_threads = 4
            session = ort.InferenceSession(
                candidate, sess_options=options, providers=["CPUExecutionProvider"]
            )
            for height, width in [(16, 16), (9, 13)]:
                rgb = torch.rand((1, 3, height, width), generator=generator)
                expected = model(rgb).numpy()
                (actual,) = session.run(["upscaled"], {"rgb": rgb.numpy()})
                if actual.shape != (1, 3, 8 * height, 8 * width):
                    raise ValueError(f"unexpected ONNX output shape {actual.shape}")
                np.testing.assert_allclose(actual, expected, atol=3e-4, rtol=3e-4)
        candidate.replace(args.output)


if __name__ == "__main__":
    main()
