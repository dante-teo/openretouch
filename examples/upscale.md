# Fast and Quality upscaling

| Mode | Backend | Setup |
| --- | --- | --- |
| `fast` | NMKD Superscale 8× via ONNX Runtime | [Install the NMKD worker, model and runtime](nmkd-upscale.md) |
| `quality` | [Kandinsky ImageSR 2.0](https://huggingface.co/kandinskylab/Kandinsky-ImageSR-2.0) Full 4B BF16 | [Install Quality](#install-quality) |

**Upgrading from SeedVR2?** Install Kandinsky separately and set `OPENRETOUCH_KANDINSKY_DIR`. Quality no longer reads `OPENRETOUCH_SEEDVR2_DIR`. Existing Quality presets without a level now request 4× instead of 8×. Check the output dimensions and texture before reusing a preset across a batch.

## Quality controls

To double a photo’s dimensions and blend in 60% of the enhanced image, replace `PHOTO_ID` with the imported photo’s ID and run

```sh
openretouch --project session.json export PHOTO_ID --upscale quality \
  --upscale-level 2 --upscale-creativity 3 --upscale-strength 0.6 -o soft.png
```

| Flag | Values | Effect |
| --- | --- | --- |
| `--upscale-level` | 1, 2 or 4 (default 4) | Use 1 to enhance at the original size, 2 to double each dimension or 4 to quadruple it. |
| `--upscale-creativity` | Integers 0–8 (default 4) | Higher values give Kandinsky more freedom to invent detail. At 0 the model still runs. |
| `--upscale-strength` | 0–1 (CLI default 1) | Blend AI output with ordinary resizing. Set strength to 0 everywhere to skip inference while keeping the output size. |

For portraits, lower creativity if the model invents texture. If you like the detail in hair and fabric, use [regional strength](nmkd-upscale.md#protect-skin-or-bring-out-fine-detail) to reduce the effect just on skin.

Both modes use fit resizing and cap the long edge at 7,680 pixels. For example, a 3,000 × 2,000 photo at 4× produces 7,680 × 5,120 pixels. For Quality, the worker adjusts the input size to fit the selected factor. If the target is the same size or smaller, Fast and Quality at 2× or 4× skip inference. Quality at 1× still enhances the image.

## Settings and overrides

The same example works as an `--settings` file or as the `options` object in an export preset.

```json
{"upscale":"quality","upscale_level":2,"upscale_creativity":3,"upscale_strength":0.6}
```

The [local editor](upscale-editor.html) starts at 60% strength. Choose Quality, draw optional regions and click **Save export settings**. To try Fast with the same strength and regions, use the saved file twice.

```sh
openretouch --project session.json export PHOTO_ID --settings upscale.json -o quality.png
openretouch --project session.json export PHOTO_ID --settings upscale.json --upscale fast -o fast.png
```

CLI flags override values from `--settings` or `--preset`. Selecting `--upscale fast` drops inherited level and creativity for that export only. Passing either flag explicitly with Fast is an error. If you edit the JSON directly, remove `upscale_level` and `upscale_creativity` when changing `upscale` to `fast`.

## Install Quality

Install Python 3.12 and Git. Use native arm64 Python on Apple Silicon. Set the directory in your shell profile so exports can find the installation. Use only a trusted directory as the worker executes its Python interpreter.

```sh
export OPENRETOUCH_KANDINSKY_DIR="$HOME/.local/share/openretouch/kandinsky"
# From the source checkout
sh examples/setup-kandinsky.sh
# Or with a Homebrew build that includes Kandinsky
# sh "$(brew --prefix openretouch)/share/openretouch/examples/setup-kandinsky.sh"
```

Allow about 7.5 GiB for the model plus space for Python dependencies. The installer downloads the pinned [runtime](https://github.com/kandinskylab/kandinsky-image-sr) and full BF16 weights into a separate environment. Exports load local files. Quality selects CUDA, then Apple MPS, then CPU. CPU inference can be slow. On Linux install a compatible CUDA build of PyTorch in the worker environment for NVIDIA acceleration. Set `OPENRETOUCH_REQUIRE_GPU=1` to disallow CPU fallback. [Fast setup](nmkd-upscale.md) is separate.

## Compare two exports

Install both backends and set `PHOTO_ID` to the ID of a photo or crop with a long edge between 256 and 1,023 pixels. With this range, both modes run inference and produce a 1,024-pixel long edge at full strength.

```sh
printf '%s\n' '{"resize":{"max_long_edge":1024}}' > upscale-test.json
for mode in fast quality; do
    openretouch --project session.json export "$PHOTO_ID" \
        --settings upscale-test.json --upscale "$mode" -o "test-$mode.png"
done
```

Compare the same area at 100% zoom. Check fine textures, faces and lettering for invented detail before delivery.
