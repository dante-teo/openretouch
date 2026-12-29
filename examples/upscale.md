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

## Compare strengths

With [Quality installed](#install-quality), run this once to compare 50%, 75% and 100% at the same zoom and coordinates.

```sh
openretouch --project session.json inspect upscale PHOTO_ID \
  --upscale-level 2 --upscale-creativity 3 --strengths 0.5,0.75,1 -o strengths
```

Open `strengths/index.html` locally. Drag either pane to pan both. Choose a fixed reference on the left, then click the strength buttons to change the right panel. **Save export settings** downloads `quality-settings.json`. Move it into the working directory and use it for the same photo and revision.

```sh
openretouch --project session.json export PHOTO_ID --settings quality-settings.json \
  -o chosen.jpg --review
```

The comparison uses the export’s linear-light blend before sharpening, watermarks, output profile conversion and encoding. [Review the delivered file](../docs/export-review.md) to see these final steps. If you pin points in a comparison, pass the downloaded notes to `export --review --reuse-regions`. Even a cropped preview saves full output coordinates.

For a quick PNG strip, give `-o` a new `.png` filename. `--roi` takes `x,y,width,height` in **output pixels** and crops the comparison after inference. Use two to eight distinct strengths between 0 and 1. Omitting `--strengths` selects `0.5,0.75,1`. Include `0` to see ordinary resizing. The command accepts `--settings` and retains regional overrides, so a fully overridden region can look identical at every global strength.

```sh
openretouch --project session.json inspect upscale PHOTO_ID --settings quality-settings.json \
  --strengths 0,0.5,0.75,1 --roi 100,100,256,192 -o detail.png
```

Each comparison runs inference at most once. Across commands, Quality reuses the unblended worker result when the rendered pixels, output size, level, Creativity and local model and runtime identifiers match. Changing the comparison crop, strength or regional blends can reuse the same result. A missing, corrupt or evicted entry triggers fresh inference. Read `.result.data.cache_hit` with `--json`. The cache shares OpenRetouch’s bounded local render storage. Set `OPENRETOUCH_CACHE_MIB=0` on the command to skip disk caching. The model installation is still required for a cache lookup.

## Follow an export

When stderr is a terminal, an interactive export or batch run shows updates like this one.

```text
Photo 3/5 · 279f4247 · Inference · 8/15 tiles · 01:42
```

This is the third photo in the saved plan. The current output has been running for 1 minute 42 seconds. The worker has finished 8 of its 15 inference tiles. Both Fast and the pinned Quality worker report these counts. **A full tile count only completes inference.** Compositing, encoding and publication can still take time.

Fast counts the 64 × 64 tiles in the image sent to the model, including partial tiles along the edges. For example, a 65 × 65 input spans two columns and two rows, so Fast reports four tiles regardless of the enlargement factor. Each tile counts only after inference and resampling succeed.

### Check a running batch from another terminal

Replace `BATCH_ID` with the ID returned by `batch plan`. Use the same project and cache directory as the export. Each command reads one snapshot.

```sh
openretouch --project session.json --json batch show BATCH_ID --live \
  | jq '.result.data | {status, progress}'
```

For a single output, take `job_id` from the progress record or find the job with `jobs list`.

```sh
openretouch --project session.json --json jobs show JOB_ID --live
```

| Observation | Interpretation |
| --- | --- |
| Tile counts are null | This is expected during `loading_model` and after inference. During `inference`, [older Fast workers](nmkd-upscale.md#troubleshoot-the-probe) and unrecognized Quality builds may show only the stage and elapsed time. |
| Time advances but the tile count stays the same | The export process is reporting while it waits. This alone cannot tell you whether inference is advancing. |
| `progress` is null | No live snapshot is available. This can happen between outputs, after completion, when the cache is unavailable, or after an interruption. |
| Saved status is `running` but snapshots have stopped | Check the exporting terminal and the cache location. If the process exited, inspect `batch show BATCH_ID --details` before using `batch resume BATCH_ID`. |

### Check the receipt and resume a photo

A batch command can exit successfully even when some exports failed. Check for `status: completed` in the batch receipt. For scripts, use `jq -e '.result.data.status == "completed"'` on the saved JSON response.

Human progress prints the output count, failed paths and reasons after each photo. To inspect the saved results later, omit `--live`.

```sh
openretouch --project session.json --json batch show BATCH_ID \
  | jq '.result.data | {status, completed_outputs, planned_outputs, incomplete_count, incomplete}'
```

The compact receipt lists up to 20 incomplete photos. Each entry includes a `short_id`. Look for `first_output_failure.path` and `first_output_failure.error.message` on an export failure, or `error.message` if the photo itself failed. For every output, page through `batch photos BATCH_ID` and match `outputs`, `export_jobs` and `output_errors` by index.

**A saved job ID alone does not count as a completed output.** The terminal and `completed_outputs` count a job only when its output has no recorded error. `batch show` reads the saved state. To check a file on disk now, use `jobs verify JOB_ID`.

When you resume, OpenRetouch checks previously successful files against their recorded checksums. For example, if you delete the only export in a one-photo, export-only batch, resuming reports `0/1 outputs` and `blocked`. The original job can still show `succeeded`. Resume preserves the job record and leaves a missing or changed file untouched.

- **Missing or changed file.** Restore the exact file at the recorded path if you have it. Otherwise, create a new export at a fresh path. A new export has its own job and does not repair the old receipt.
- **Fast setup failure.** Fix the reported dependency and [check the worker](nmkd-upscale.md#check-fast-before-a-batch) in the same environment.

After correcting the cause, replace `SHORT_ID` with the photo’s ID to resume just that photo using the saved plan. Omit `--photo SHORT_ID` to resume the whole batch.

```sh
openretouch --project session.json batch resume BATCH_ID --photo SHORT_ID
```

### Consume progress from a script

The default `--progress auto` stays quiet with `--json` or redirected stderr. Choose `human` to force terminal-style updates, `off` to suppress them, or `json` to write one JSON object per line to stderr. The separate `--json` flag keeps stdout to one final response.

```sh
openretouch --project session.json --json --progress json batch run BATCH_ID \
  >result.json 2>progress.jsonl
jq -c 'select(.stage == "inference" and .completed_tiles != null) | {photo_index, photo_count, completed_tiles, total_tiles}' progress.jsonl
jq '.result.data.status' result.json
```

The `jq` filter includes zero when the first tile is still running. A short export may finish several tiles before the first poll, so scripts should accept any starting count. To monitor all stages as they arrive, run `tail -f progress.jsonl` in another terminal.

Stream records contain the same fields as `.result.data.progress` in a live snapshot.

- Group updates by `job_id` and `attempt`. A retry may restart the count, and one photo may have several outputs. `batch_id` is null for a standalone export.
- `photo_id` identifies the image. `photo_index` starts at 1 and refers to its position among `photo_count` photos.
- `stage` can be `preparing`, `loading_model`, `inference`, `compositing`, `encoding` or `publishing`. Some exports skip stages. Read `completed_tiles` and `total_tiles` as absolute counts. Updates may repeat or skip intermediate counts.
- `elapsed_ms` measures the current output attempt. `updated_at` is the snapshot time in Unix milliseconds.

With `OPENRETOUCH_RENDER_PROFILE=1` and `--progress json`, profiling records share the stream. They have `"type":"render_profile"` and timing data in `profile`. Without JSON progress the benchmark prefix remains `openretouch.render_profile`.

## Settings and overrides

To reuse the [2× example](#quality-controls), save this JSON as `upscale.json` for `--settings` or use it as the `options` object in an export preset.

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
