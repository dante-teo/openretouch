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

## Check Fast before a batch

Run this in the same environment and sandbox as the export. No project is required.

```sh
openretouch doctor --fast
```

The check lists missing local files together. Once configured, it sends a 16 × 16 opaque image through the export worker, checks the 32 × 32 result and removes the temporary files. It downloads nothing. A failed probe exits nonzero. Plain `doctor` skips inference.

With `--json`, read `.result.data` for the resolved worker, model and runtime paths, preferred provider and `tile_progress`. Older workers may pass with an unknown provider or no tile counts. A provider such as Core ML can still delegate operations to CPU. The probe tests one tile and cannot predict full-photo memory usage or delivery time.

### Troubleshoot the probe

| Observation | What to check |
| --- | --- |
| Missing files or `unset` | Check every listed path in the exporting shell. The worker defaults to the executable beside the CLI. The model must be the converted `.onnx` file. |
| ONNX Runtime initialization failed | Point `OPENRETOUCH_UPSCALE_RUNTIME` at the shared library for your OS and processor. The worker requires ONNX Runtime API 24 or newer. |
| Core ML reports `Failed to create a working directory` | Check that the exporting process can create directories at the reported path, including inside its sandbox. |
| Probe passes with `tile_progress: false` | Check whether `OPENRETOUCH_UPSCALE_WORKER` points to an older build. Update the worker with the CLI or unset the override to use the sibling executable. |

## Export

```sh
openretouch --project session.json export PHOTO_ID --upscale fast -o enlarged.png
```

The existing `nmkd-superscale-8x` spelling also works. In a terminal, Fast shows model loading, then completed tiles during inference. To [follow the export](upscale.md#follow-an-export) from a second terminal, find the job with `jobs list` and replace `JOB_ID` below.

```sh
openretouch --project session.json jobs list
openretouch --project session.json --json jobs show JOB_ID --live
```

If a batch already failed, [inspect its receipt and resume the affected photo](upscale.md#check-the-receipt-and-resume-a-photo) after fixing the cause.

## Adjust AI strength

For a softer result, try 60% on the whole photo.

```sh
openretouch --project session.json export PHOTO_ID --upscale nmkd-superscale-8x --upscale-strength 0.6 -o soft.png
```


## Protect skin or bring out fine detail

1. Save [upscale-editor.html](upscale-editor.html) locally and open it in a browser. Load a reference photo with the same orientation and crop as the export. For RAW files, use a rendered PNG or JPEG.
2. Select **Fast** for NMKD or **Quality** for Kandinsky ImageSR 2.0 Full 4B. For Quality, choose the [upscale level and creativity](upscale.md#quality-controls) first. Start at 60% globally. Drag an ellipse around a face and try 20% strength with 20% feather. Choose **+ Draw** for another region, such as embroidered fabric at 80%. Clear **Ellipse** for rectangular areas. Select a region from the menu to move it or resize it with the bottom-right handle.
3. Check coverage in **Strength map**. For an approximate blend preview, use **Add full AI export** with an export from the same mode at 100% global strength with no regions. For Quality, match the level and creativity too. Hide outlines to inspect edges. The browser uses a 1,600-pixel working view and sRGB. Check the final export at 100% zoom for fine texture and color.
4. Click **Save export settings** and run the following command from the directory containing the downloaded file, using the path to your own project.

```sh
openretouch --project session.json export PHOTO_ID --settings upscale.json -o portrait.png
```

The page processes photos locally and saves a new settings file. To keep an existing resize, profile or watermark, copy all upscale fields into your current settings. Opening a new reference clears the drawn regions.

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

Coordinates are fractions of the final image measured from the top left. Run `openretouch schema export-options` for the settings format.

## Output size

For a named size, pass a JSON file through `export --settings` or save the same options in an export preset. `resize` uses fit mode with NMKD.

```json
{
  "upscale": "nmkd_superscale_8x",
  "resize": { "max_long_edge": 3840 }
}
```
