# Export with NMKD Superscale 8×

Use NMKD for a full-photo export. OpenRetouch fits the result within 7,680 pixels on the longest edge and preserves the aspect ratio. A 1920 × 1080 export becomes 7680 × 4320. An image that already meets or exceeds the requested size uses the regular resize path.

## Install the local worker and model

Release archives install the worker beside the CLI. If you are building from the repository on macOS or Linux, build the worker separately and set its path.

```sh
cargo build --locked --release --manifest-path crates/vision/Cargo.toml \
  --no-default-features --bin openretouch-upscale
export OPENRETOUCH_UPSCALE_WORKER="$PWD/crates/vision/target/release/openretouch-upscale"
```

Install PyTorch 2.7, torchvision 0.22, Spandrel 0.4.1, ONNX 1.18, and ONNX Runtime 1.24.4 in a Python environment. The converter verifies the downloaded checkpoint's SHA-256, exports a dynamic ONNX model, and compares its output against PyTorch. Set the runtime path to the ONNX Runtime shared library for your machine, such as `libonnxruntime.so.1.24.4` on Linux or `libonnxruntime.1.24.4.dylib` on macOS.

```sh
mkdir -p target/nmkd
curl --fail --location \
  --output target/nmkd/8x_NMKD-Superscale_150000_G.pth \
  https://huggingface.co/uwg/upscaler/resolve/main/ESRGAN/8x_NMKD-Superscale_150000_G.pth
python spikes/vision/convert-nmkd.py \
  target/nmkd/8x_NMKD-Superscale_150000_G.pth target/nmkd/nmkd-superscale-8x.onnx
export OPENRETOUCH_UPSCALE_MODEL="$PWD/target/nmkd/nmkd-superscale-8x.onnx"
export OPENRETOUCH_UPSCALE_RUNTIME="/path/to/libonnxruntime.so.1.24.4"
```

## Export

```sh
openretouch --project session.json export PHOTO_ID --upscale nmkd-superscale-8x -o enlarged.png
```

For a named size, pass a JSON file through `export --settings` or save the same options in an export preset. `resize` uses fit mode with NMKD.

```json
{
  "upscale": "nmkd_superscale_8x",
  "resize": { "max_long_edge": 3840 }
}
```

Inference prefers Core ML on macOS or CUDA on Linux when available in the selected ONNX Runtime. CPU inference remains available. The worker processes overlapping tiles. Large images can take substantially longer than regular resize. The model processes SDR sRGB, so upscaled RGB values are limited to the sRGB gamut. OpenRetouch scales the alpha channel separately and applies the selected output profile during export.
