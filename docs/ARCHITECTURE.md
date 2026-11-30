# Architecture

The Rust workspace has two crates. `crates/engine` provides domain types, project persistence, the shared renderer, coordinate mappings and job management. `crates/cli` maps flags and schemas onto the engine and owns stdout and exit status. Optional `spikes/` harnesses evaluate external development and vision backends in isolation. The production engine builds independently of the machine-learning runtimes.

## Project storage

A `.orp` directory contains `project.sqlite3` and `originals/`. SQLite is the source of truth. The format uses `application_id`, transactional `user_version` migrations, foreign keys and full synchronous commits. Copy imports publish and sync their original bytes by BLAKE3 hash before inserting any database references. If an import is interrupted after its file was published, the file can remain unreferenced. The database only commits references to complete files. Project creation publishes a fully initialized sibling directory via an atomic no-replacement rename. Copied asset paths are relative to the project. References use absolute paths, so their portability depends on the original files remaining at those paths. Copy or move a project while its writers are stopped.

`cache-v1/` is disposable. Each cache entry contains a digest and the native-endian linear RGBA floats at one stage. A stage key derives from the original bytes, renderer version, upstream key and absolute active operation parameters. Changing an operation preserves reusable upstream entries and yields new keys downstream where the computation changed. Corrupt or missing cache entries are recomputed. Reclaim space by removing the cache when no renders are active. R1 retains all revision and cache content until the cache is manually removed.

Revisions have immutable, versioned graphs. The current pointer and redo path are separate from each snapshot. Undo walks to a parent. Editing after undo clears the redo path for that photo, while the old branch remains in history. SQLite serializes edit commits. An optional expected revision provides compare-and-swap behavior. An optional request ID and argument digest are saved in the same transaction as the result or job submission.

## Color and rendering

JPEG, PNG and supported RGB/grayscale TIFF variants decode at their native sample depth. The pipeline applies EXIF orientation once. Embedded RGB and grayscale ICC profiles are transformed by Little CMS 2 with relative colorimetric intent. Untagged files use an sRGB assumption, including TIFF floats without a profile. PNG gamma/chromaticity tags, EXIF color-space hints, and CMYK ICC transforms are outside R1. Import fails for incompatible ICC profiles and unsupported sample layouts. TIFF reads its first image directory.

The working raster is float32 linear-light RGB in sRGB primaries with D65 white and premultiplied alpha. Exposure multiplies channels by `2^(EV × strength)`. Values beyond the display range can survive editing. Output clips to display sRGB and encodes 16-bit PNG or 8-bit JPEG with an embedded ICC profile. PNG unassociates alpha for encoding. JPEG composites over black. This describes a display-oriented working pipeline. Camera scene-referred behavior needs its own input contract.

Inspect and export use the same renderer. Integer crops copy the corresponding pixels. Subpixel crops and preview scaling use bilinear sampling at pixel centers in linear, premultiplied space. Native ROI renders evaluate the graph, then copy pixels from its full native grid. A lossless ROI matches the same pixel rectangle in a full PNG render. Comparison and contact sheets place images in a shared canvas and retain their individual transforms. Contact sheets label each cell with the stable photo short ID.

## Coordinates

Source-oriented coordinates describe continuous pixel edges in the original-resolution, upright source. The top-left edge is `(0, 0)` and x increases right, y down. The center of the top-left pixel is `(0.5, 0.5)`. Rectangles are half-open areas. Edge points on the far boundary can be mapped so callers can transform entire rectangles. Crops retain a source-coordinate window and a creation-stage index, transform ID and bounds. Crop containment allows for floating-point rounding at a shared edge with those bounds or with the current upstream image. A crop’s output width and height are its source extents rounded to nearest pixels, with a minimum of one per axis. The same source-coordinate system survives crop, ROI and inspection resize.

Each `Mapping` names its coordinate system and gives the artifact rectangle, corresponding source rectangle, photo UUID, revision UUID and a hash of the mapping geometry. Normalize a point within one rectangle and apply those fractions to the other. Coordinates for comparison and contact sheets are relative to the whole output canvas. Unmapped gaps and labels have no source position. R1 supports axis-aligned mappings. Future rotation, perspective and nonlinear geometry can add versioned transform descriptions without changing the external source-coordinate convention.

## Render jobs and recovery

Jobs pin revision UUIDs on submission. They run synchronously in the submitting process, and a second process can read or cancel them. A file lock excludes competing workers on the same job. Cancellation prevents output publication if it arrives before the prepared state.

The renderer stages a file next to the output, verifies its format, dimensions, bit depth and ICC profile, hashes and syncs it, records `prepared`, then links it atomically to a free destination. A prepared job can resume publication from its staged file. If the destination was linked just before an interruption, retry uses the staging link to confirm that the destination belongs to the job. A success requires the destination to match the staged content.

When retry starts a new attempt, it holds the job lock, removes the abandoned staging file if present, and syncs the output directory after removal. It then records the new attempt. Output volumes must support directory sync and hard links. Project files and existing outputs are protected by collision checks. Jobs retain their absolute output destinations when a project moves.

## R1 validation on Apple Silicon

The runs below used macOS 27.0.1, an Apple M1 Max with 32 GiB RAM, Rust 1.97.1, SQLite 3.51.1 and Little CMS 2.20. The CLI integration tests exercise all eight EXIF orientations, exact 16-bit PNG round trips, ROI pixel equality, nested subpixel crops that share an edge, resize mappings, history, conflict detection, JSON Schema and output collision handling. The engine tests also check ICC-tagged floating-point TIFF, including negative and above-white working samples, migrations, interrupted publication, canceled jobs and affected cache keys. A separate process-kill check interrupted a 363 MB copy after 1.56 MB. Reopening validated zero sources, and repeating the import with the same request ID committed one intact source. A separate release CLI check interrupted a 24 MP PNG export during encoding. `jobs retry` removed its partial file and published a 4000 × 6000 PNG on attempt two.

Use stable Rust and `jq` to repeat the release runs. The fixture script downloads and verifies upstream assets by SHA-256. Source fixtures and generated media live under the ignored `target/` directory. The independent agent run used the product guide, skill and public CLI. It rendered a crop and exposure edit, made another exposure change, undid it, reopened, then confirmed that a UUID-pinned export matched the pre-adjustment PNG byte for byte. It also exported the undone revision to JPEG by UUID and checked that the current revision stayed where undo had left it.

```sh
cargo build --release --locked
export PATH="$PWD/target/release:$PATH"
spikes/fetch-fixtures.sh target/r1-fixtures
examples/workflow.sh target/r1-fixtures/portrait.jpg target/r1-workflow
examples/benchmark-macos.sh target/r1-bench \
  target/r1-fixtures/people-24mp.jpg target/r1-fixtures/earth-45mp.jpg
```

| Source-oriented pixels | Copy import time / peak RSS | Cold PNG export time / peak RSS | Warm PNG export time / peak RSS |
| --- | ---: | ---: | ---: |
| 4000 × 6000 | 0.40 s / 0.51 GiB | 2.22 s / 0.96 GiB | 1.24 s / 0.82 GiB |
| 8256 × 5504 | 4.45 s / 0.81 GiB | 7.65 s / 1.63 GiB | 1.98 s / 1.51 GiB |

Each export applies +0.5 EV and writes full-resolution 16-bit RGBA PNG with embedded sRGB. Cold and warm outputs were byte-identical. The warm run reuses a persisted working-raster cache. Times and peak resident-set sizes are single-process measurements from macOS `/usr/bin/time -l`. The 24 MP JPEG exercised real EXIF orientation 8 and the 45 MP JPEG exercised an embedded ICC profile. Sources are [People photography, CC0](https://commons.wikimedia.org/wiki/File:People_photography.jpg) and [ISS060-E-85836, NASA public domain](https://commons.wikimedia.org/wiki/File:ISS060-E-85836_-_View_of_Earth.jpg). The workflow and point-prompt fixture is [Portrait (CreativeCommons), CC0](https://commons.wikimedia.org/wiki/File:Portrait_(CreativeCommons).jpg).

### RAW development

The signed Apple Silicon binary bundled with RawTherapee 5.13 ran directly from the extracted app bundle. The separate launcher expects `/Applications/RawTherapee.app`. The release publishes SHA-256 `795a32a688afa5b127dfd768c25c77649859ababa206352e865f6587c66c45a7` for the macOS archive and requires macOS 26 or newer on Apple Silicon. The probe uses the bundled `Contents/MacOS/rawtherapee-cli`, an explicit PP3 profile over the pinned release’s neutral defaults, and fresh config/cache directories for each development. The harness checks the RAW’s SHA-256 before and after, verifies 32-bit float samples and the ICC profile, then runs the OpenRetouch renderer twice and compares the resulting inspection PNGs byte for byte. [RawTherapee 5.13 release](https://www.rawtherapee.com/downloads/5.13/), [OpenRetouch PP3 profile](../spikes/rawtherapee-r1.pp3).

```sh
rt_cli=/absolute/path/to/RawTherapee.app/Contents/MacOS/rawtherapee-cli
spikes/raw-development.sh "$rt_cli" "$PWD/target/r1-fixtures/sony.SR2" target/r1-sony
spikes/raw-development.sh "$rt_cli" "$PWD/target/r1-fixtures/canon.CR3" target/r1-canon
python3 spikes/raw-orientation-fixture.py target/r1-fixtures/sony.SR2 target/r1-fixtures/sony-exif6.SR2
spikes/raw-development.sh "$rt_cli" "$PWD/target/r1-fixtures/sony-exif6.SR2" target/r1-sony-rotated
```

Real CCD/CMOS sensor sources from the Sony DSC-R1 (`SR2`) and Canon EOS R (`CR3`) produced 3916 × 2600 and 6734 × 4490 RGB TIFFs with the embedded `RTv4_sRGB` profile. Their OpenRetouch inspection pairs matched byte for byte. TIFF files carry an export timestamp. In the initial run with RawTherapee’s default threading, `tiffcmp` also found a low-order Canon float difference despite identical previews. With one OpenMP thread, the repeated Canon TIFFs matched on pixel samples and differed in the export timestamp. The rotation probe changed only the orientation tag on a scratch copy of the real Sony RAW. RawTherapee baked orientation 6 into a 2600 × 3916 TIFF tagged orientation 1, and OpenRetouch kept the upright pixels. The RAW fixtures are CC0. The TIFF intermediary is a developed, ICC-tagged image. Its float type makes no claim about scene-referred sensor data. The GPLv3 backend is invoked as an external executable. The repository carries the first-party harness and PP3. [CC0 RAW sample source](https://github.com/tellodaniel/revelraw-sample-raw-files/blob/main/README.md), [RawTherapee license](https://github.com/RawTherapee/RawTherapee/blob/dev/LICENSE).

### Local vision

The vision crate and Python landmark harness run only when requested. The Rust probes expect sRGB sample values. Export a full-resolution sRGB baseline from OpenRetouch before using a source in another profile. The model fetcher prints the download size and verifies the pinned files. Use an existing Python 3.12 interpreter with `uv` for the isolated landmark environment and the ONNX Runtime 1.24.4 CPU library. `LITERT_NO_DOWNLOAD=1` keeps the Rust binding from fetching optional accelerators during the build.

```sh
spikes/vision/fetch-models.sh target/r1-models
uv --no-managed-python venv --python 3.12 target/r1-vision-venv
uv pip install --python target/r1-vision-venv/bin/python \
  'mediapipe==0.10.35' 'pillow==12.2.0' 'onnxruntime==1.24.4'
models="$PWD/target/r1-models/models"
export LITERT_LIB_DIR="$PWD/target/r1-models/litert" LITERT_NO_DOWNLOAD=1
export CARGO_TARGET_DIR="$PWD/target/r1-vision-build"
RUSTFLAGS="-C link-arg=-Wl,-rpath,$LITERT_LIB_DIR" \
  cargo build --release --locked --manifest-path spikes/vision/Cargo.toml
vision="$CARGO_TARGET_DIR/release/openretouch-vision-spike"
export ORT_DYLIB_PATH=$(find "$PWD/target/r1-vision-venv" -name libonnxruntime.1.24.4.dylib -print -quit)
/usr/bin/time -l "$vision" semantic target/r1-fixtures/people-24mp.jpg \
  "$models/selfie-multiclass.tflite" target/r1-semantic
/usr/bin/time -l "$vision" sam2 target/r1-fixtures/people-24mp.jpg \
  "$models/vision_encoder.onnx" "$models/prompt_encoder_mask_decoder.onnx" \
  spikes/vision/people-prompts.json target/r1-boxes
/usr/bin/time -l "$vision" sam2 target/r1-fixtures/portrait.jpg \
  "$models/vision_encoder.onnx" "$models/prompt_encoder_mask_decoder.onnx" \
  spikes/vision/portrait-prompt.json target/r1-point
/usr/bin/time -l target/r1-vision-venv/bin/python spikes/vision/landmarks.py \
  target/r1-fixtures/front-portrait.jpg "$models/face.task" "$models/pose.task" target/r1-landmarks
```

- Native LiteRT Rust bindings 0.2.1 loaded Google LiteRT from LiteRT-LM v0.10.2. The XNNPACK CPU path ran the MediaPipe Selfie Multiclass model, using RGB resized to 256 × 256 and normalized with mean and scale 127.5. Class argmax and nearest-neighbor expansion produced source-pixel-aligned labels and all six classes on the 24 MP photo. Model execution took 139 ms with 0.33 GiB peak process RSS. The visual check showed class leakage along the image’s busy edges. [LiteRT Rust bindings](https://github.com/offbit-ai/LiteRT), [MediaPipe Image Segmenter](https://ai.google.dev/edge/mediapipe/solutions/vision/image_segmenter).
- Rust `ort` 2.0.0-rc.12 ran the Apache-2.0 SAM 2 Tiny ONNX export at revision `13811f1` on the CPU. The probe normalizes 1024 × 1024 RGB with ImageNet channel statistics, transforms source points and boxes onto that grid, selects the best-scoring candidate and maps the bilinear-interpolated mask logits back to source pixel centers. Encoding took about 1.14 s, each prompt decoded in 23–24 ms and peak process RSS was 1.17 GiB. The two box prompts returned masks with 3,202,661 and 3,156,629 foreground pixels and zero pixel overlap. The single positive point selected the subject’s hair. These are prompted masks, with manually supplied source prompts. [SAM 2 Tiny ONNX files](https://huggingface.co/onnx-community/sam2-hiera-tiny/tree/main/onnx).
- The MediaPipe Tasks 0.10.35 CPU runner exercised the official Face Landmarker and Pose Landmarker Lite bundles. Limiting the inference image to 1280 pixels on its long edge preserved the mapping `x × source_width`, `y × source_height` for normalized results. The 24 MP two-person photo yielded two poses of 33 landmarks, and face coverings caused zero face detections. The frontal CC0 portrait yielded 478 face landmarks and one 33-point pose at 0.41 GiB peak process RSS. The output JSON records the raw model z value alongside source-oriented x and y. [MediaPipe Tasks API](https://ai.google.dev/edge/api/mediapipe/python/mp/tasks/vision), [Portrait 2024, CC0](https://commons.wikimedia.org/wiki/File:Portrait_2024.jpg).

Use LiteRT CPU for semantic inference and ONNX Runtime CPU for SAM 2 as tested. The MediaPipe Tasks runner is the simplest validated option for the multi-stage landmark graphs. The spike uses external model files. The segmentation, FaceMesh and BlazePose model cards identify Apache-2.0, as do Meta’s SAM 2 weights and code. Verify notices for the exact MediaPipe `.task` bundles before any redistribution. The probes generate overlays and full-resolution masks. The production CLI reports vision editing as unavailable. [Selfie Multiclass model card](https://huggingface.co/litert-community/MediaPipe-ImageSegmenter-Selfie-Multiclass), [FaceMesh V2 model card](https://storage.googleapis.com/mediapipe-assets/Model%20Card%20MediaPipe%20Face%20Mesh%20V2.pdf), [BlazePose model card](https://storage.googleapis.com/mediapipe-assets/Model%20Card%20BlazePose%20GHUM%203D.pdf), [SAM 2 license](https://github.com/facebookresearch/sam2#license).
