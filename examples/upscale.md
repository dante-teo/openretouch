# Fast and Quality upscaling

Use one mode per export. Omitting `--upscale` keeps ordinary export behavior unless the preset or settings select a mode.

| Mode | Backend | Setup |
| --- | --- | --- |
| `fast` | NMKD Superscale 8× via ONNX Runtime | [Install the NMKD worker, model and runtime](nmkd-upscale.md) |
| `quality` | SeedVR2 3B FP16 with tiled VAE and seed 42 | Follow the steps below |

## Strength and regions

Use `--upscale-strength 0.6` for 60% AI contribution in either mode. Existing exports default to 100%. Zero keeps the same size with ordinary resampling.

```sh
openretouch --project session.json export PHOTO_ID --upscale quality --upscale-strength 0.6 -o soft.png
open "$(brew --prefix openretouch)/share/openretouch/examples/upscale-editor.html"
```

The local editor defaults to Quality. Draw feathered regions, save settings and pass them to `export PHOTO_ID --settings upscale.json -o portrait.png`. See [regional editing and preview](nmkd-upscale.md#protect-skin-or-bring-out-fine-detail).

## Apple Silicon setup

Use native arm64 Python 3.12 and Git. Homebrew users can install Quality after upgrading OpenRetouch.

```sh
brew install python@3.12
export OPENRETOUCH_SEEDVR2_DIR="$HOME/.local/share/openretouch/seedvr2"
sh "$(brew --prefix openretouch)/share/openretouch/examples/setup-seedvr2.sh"
```

For a source build, use a current Rust toolchain from the repository root. The installer checks PyTorch MPS availability on macOS and downloads about 7.3 GB of model weights plus dependencies. It installs the [SeedVR2 runner](https://github.com/numz/ComfyUI-SeedVR2_VideoUpscaler) in a separate directory and verifies both model files. Review the upstream code and model licenses before distribution.

```sh
cargo build --release --locked -p openretouch
export OPENRETOUCH_SEEDVR2_DIR="$HOME/.local/share/openretouch/seedvr2"
sh examples/setup-seedvr2.sh
```

Keep the export line in your shell profile for future sessions. Only point it at a trusted installation. The CLI runs Python code from this directory. The Linux runner can use CUDA or CPU. CPU inference can take several minutes even on small crops.

## GPU selection

Quality uses PyTorch MPS on Apple Silicon and the first visible CUDA device on Linux. Use a CUDA-enabled PyTorch build with compatible NVIDIA drivers. Fast prefers the Core ML provider with CPU and GPU compute units on macOS and the CUDA provider on Linux. Install an ONNX Runtime build with the matching provider and point `OPENRETOUCH_UPSCALE_RUNTIME` to its shared library. For NVIDIA, install matching CUDA and cuDNN libraries too. Rebuild the Fast worker when upgrading from the CPU-only version.

Set `export OPENRETOUCH_REQUIRE_GPU=1` to fail if Quality cannot find a GPU backend or Fast cannot register the GPU provider. ONNX Runtime and Core ML can still schedule individual operations on CPU. Check Activity Monitor’s GPU History or `nvidia-smi` during inference to see actual usage. Without that setting, CPU-only runtimes work on Linux. These workers support macOS and Linux.

## Compare two exports

Use a small photo and start with a 1024-pixel long edge to limit unified memory use. Set PHOTO_ID to the imported photo ID and install both backends before comparing.

```sh
printf '%s\n' '{"resize":{"max_long_edge":1024}}' > upscale-test.json
for mode in fast quality; do
    time openretouch --project session.json export "$PHOTO_ID" \
        --settings upscale-test.json --upscale "$mode" -o "test-$mode.png"
done
```

Both modes preserve aspect ratio, require fit resizing and cap output at 8× and 7,680 pixels on the longest edge. Without a smaller requested size, exports use that maximum. Inputs already at or above the requested size skip inference. Large Quality exports can exceed available memory or the one-hour worker timeout. Each export loads the model anew.

Preset and settings JSON accept `"upscale":"quality"` or `"upscale":"fast"`. Fast still serializes as `nmkd_superscale_8x` and the legacy CLI spelling `--upscale nmkd-superscale-8x` remains valid. An explicit CLI mode overrides the saved mode.

Quality passes an 8-bit SDR sRGB image to SeedVR2 and resizes alpha separately. Inspect fine details and faces for generated features before delivery. The original photograph stays untouched.
