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

## Adjust AI strength

For a softer result, try 60% on the whole photo.

```sh
openretouch --project session.json export PHOTO_ID --upscale nmkd-superscale-8x --upscale-strength 0.6 -o soft.png
```

The range is 0 to 1. Existing commands default to 1 (full NMKD). Zero uses ordinary resize at the same dimensions and skips inference unless a region needs AI. Intermediate strengths mix the ordinary resize and NMKD in linear light before sharpening. The CLI value overrides the global setting in a file or preset and keeps its regions.

## Protect skin or bring out fine detail

1. Save [upscale-editor.html](upscale-editor.html) locally and open it in a browser. Load a reference photo with the same orientation and crop as the export. For RAW files, use a rendered PNG or JPEG.
2. Select **Fast** for NMKD or **Quality** for SeedVR2. Start at 60% globally. Drag an ellipse around a face and try 20% strength with 20% feather. Choose **+ Draw** for another region, such as embroidered fabric at 80%. Clear **Ellipse** for rectangular areas. Select a region from the menu to move it or resize it with the bottom-right handle.
3. Check coverage in **Strength map**. For an approximate blend preview, use **Add full AI export** with a matching 100% image from the selected mode. Hide outlines to inspect edges. The browser uses a 1,600-pixel working view and sRGB. Check the final export at 100% zoom for fine texture and color.
4. Click **Save export settings** and run the following command from the directory containing the downloaded file, using the path to your own project.

```sh
openretouch --project session.json export PHOTO_ID --settings upscale.json -o portrait.png
```

The page processes photos locally and saves a new settings file. To keep an existing resize, profile or watermark, copy the three upscale fields into your current settings. Opening a new reference clears the drawn regions.

For scripted edits, this example uses 20% on the left half and 60% elsewhere.

```json
{
  "upscale": "nmkd_superscale_8x",
  "upscale_strength": 0.6,
  "upscale_regions": [
    { "x": 0, "y": 0, "width": 0.5, "height": 1, "strength": 0.2 }
  ]
}
```

Use up to 64 regions. Coordinates are fractions of the final image measured from the top left. Each box must fit inside the image. Add `"ellipse": true` to inscribe an ellipse. Optional `feather` ranges from 0 (hard edge) to 0.5 and fades inward relative to the shorter side. Later regions override earlier ones, blending with the previous strength at soft edges. Regions stay fixed in the frame when reused across photos.

## Output size

For a named size, pass a JSON file through `export --settings` or save the same options in an export preset. `resize` uses fit mode with NMKD.

```json
{
  "upscale": "nmkd_superscale_8x",
  "resize": { "max_long_edge": 3840 }
}
```

Inference prefers Core ML on macOS or CUDA on Linux when available in the selected ONNX Runtime. CPU inference remains available. The worker processes overlapping tiles. Large images can take substantially longer than regular resize. The model processes SDR sRGB, so upscaled RGB values are limited to the sRGB gamut. OpenRetouch scales the alpha channel separately and applies the selected output profile during export.
