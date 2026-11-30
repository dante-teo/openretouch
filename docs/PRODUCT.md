# OpenRetouch

OpenRetouch is a headless photo editor for people and AI agents. Import camera RAW and display images, develop and adjust them in a color-managed project, review individual edits, and export tagged JPEG, PNG or TIFF.

## Start a project

Build on Apple Silicon macOS with stable Rust (1.89 or newer), Cargo, and the Apple Command Line Tools. SQLite and Little CMS are built by Cargo.

```sh
cargo build --release --locked
export PATH="$PWD/target/release:$PATH"
openretouch doctor
openretouch --project session.orp project create
openretouch --project session.orp import /path/to/photo.jpg
openretouch --project session.orp photos list
```

Copy imports store the unchanged source bytes within `.orp`. Reference-mode imports use `import --reference` and verify the external source against its saved hash. Directories are scanned recursively for supported JPEG, PNG, TIFF, HEIC and RAW extensions in name order. Nested `.orp` directories and symlink entries are skipped. Reimporting with a new request can create another photo with its own edit history while reusing the same copied bytes. Files and projects use UTF-8 paths.

## Commands

Run `openretouch --help`, then `openretouch <command> --help` or `openretouch <command> <subcommand> --help` for arguments, choices and defaults. `openretouch capabilities` lists available and unavailable features. Check `doctor --json` for the loaded libheif version and the raster memory budget.

| Command | Purpose |
| --- | --- |
| `doctor`, `capabilities`, `schema` | Check linked runtimes, discover features and publish JSON Schema |
| `project create`, `project open`, `project info`, `project validate` | Manage a `.orp` directory and verify original bytes and revision integrity |
| `import` | Import files or directories with optional `--reference` |
| `photos list`, `photos show`, `photos tag` | Find files and assign ratings 0–5 and flags `none`, `pick` or `reject` |
| `raw develop` | Reprocess the original RAW with saved, complete development settings |
| `op list`, `op add`, `op lens-profile`, `op exposure`, `op crop`, `op update`, `op move`, `op remove` | Read or edit a photo’s ordered graph |
| `references import/list/show/remove`, `samples measure/save/list/show/match` | Manage reference photos, measure colors and apply explicit tone and chroma matching |
| `presets create/import/export/validate/show/list/apply` | Capture and synchronize reusable global adjustments |
| `profile` | Inspect a built-in output profile or custom ICC file |
| `history list`, `history show`, `history undo`, `history redo` | Read immutable snapshots or move the current revision pointer |
| `inspect image/roi/compare/operation/clipping/contact` | Review previews, native regions, revision and operation comparisons, clipping and contact sheets |
| `coords map` | Convert a subpixel point using a render job’s saved mapping |
| `render`, `export` | Produce a full-resolution image through the same renderer |
| `jobs list`, `jobs show`, `jobs cancel`, `jobs retry` | Inspect, cancel or recover persisted render work |

Photo commands accept either the short ID (`p-…`) or UUID. Render and history reads accept `--revision original`, `current`, or a revision UUID. List commands use `--limit 1..200` (default 50) and `--offset` (default 0). Photo sorting uses `imported`, `name`, `rating`, `capture-time` or `flag`, with `--descending` when needed. Capture sorting uses the camera’s recorded local EXIF time and puts missing timestamps first in ascending order. Flag order is reject, none, pick. Use `photos list --fields short_id,name,current_revision` to request selected fields.

Exposure is an absolute setting from −10 to +10 EV. An EV of `1` doubles linear-light RGB at strength `1`. Every operation has a strength from `0` to `1`. Setting crop strength below `1` moves its edges partway from the upstream image boundaries toward the requested crop. `op update --enabled false` bypasses an operation. `--index` is zero-based. Reordering, enabling or updating a crop can fail if it would put an active crop outside its upstream image.

## Develop camera RAW

Set `OPENRETOUCH_RAWTHERAPEE` to the executable inside the [RawTherapee 5.13 release](https://www.rawtherapee.com/downloads/5.13/) if it is outside the standard macOS application path. The RAW import route accepts CR2, CR3, NEF, ARW, RAF, DNG, RW2, ORF and SR2. The end-to-end fixtures cover all nine extensions. The tested camera and compression combinations are listed in the [RAW qualification matrix](ARCHITECTURE.md#raw-qualification-and-lens-validation). Other camera and compression combinations depend on the backend and may return `unsupported`.

Import creates an as-shot developed baseline. `raw develop PHOTO --settings FILE` sets the complete recipe in a new revision. Omitted keys take the defaults in `schema raw-settings`. For example, put `{"exposure_ev":0.35,"highlight_recovery":true,"white_balance":{"mode":"custom","kelvin":5750,"green":1.0}}` in the settings file. Use `op list` or `history show` to read the settings back. `--revision original` selects the import baseline. Draft inspection and other edits can use the saved development with the backend disconnected.

Other settings select quality or fast demosaicing, the camera matrix or bundled profile, black offsets in sensor units, RAW chromatic-aberration correction, manual `lens_vignetting`, false-color passes and hot-pixel correction. For manual lens falloff, choose `amount` −100 to +100, `radius` 0–100 (default 50) and `strength` 1–100 (default 1), in RawTherapee slider units. Use the calibrated lens operation after development for geometric distortion correction. A selected RAW recipe keeps its PP3, backend version and digest, content dependency key, output ICC identity and the developed-file hash. The intermediate is a display-referred 32-bit floating-point TIFF.

HEIC requires a compatible libheif runtime with HEVC decoding. The tested version is 1.23.1. Set `OPENRETOUCH_LIBHEIF` to an absolute library path if needed. OpenRetouch reads the primary still, honors container rotation and mirroring, keeps supported alpha and bit depth, and interprets embedded ICC or supported NCLX signaling. The CLI reports PQ, HLG, gain maps, sequences and unsupported auxiliary images as unsupported.

## Correct calibrated lens distortion

Run `op lens-profile PHOTO --expect-revision REV --request-id KEY` on the full upright image before composition. The command selects a matching Lensfun camera, lens and calibration at the recorded focal length. With a RawTherapee app bundle it uses the bundled Lensfun 0.3.4 library and database by default. With a separate install, use `OPENRETOUCH_LENSFUN` for the 0.3.4 library and `--database PATH` or `OPENRETOUCH_LENSFUN_DB` for an XML file or directory.

Review camera, lens and focal metadata with `photos show`. When EXIF uses an alias or omits a field, pass `--camera-make`, `--camera-model`, `--lens-model` or `--focal-mm` explicitly. This example selects the Nikon Z 6 calibration at 52 mm.

```sh
openretouch --project session.orp op lens-profile PHOTO \
  --camera-make Nikon --camera-model 'Z 6' \
  --lens-model 'NIKKOR Z 24-70mm f/4 S' --focal-mm 52
```

The operation saves the matched calibration, focal length, crop factors and database digest in the revision. Existing revisions render without the Lensfun library or database. You can change `--strength` or bypass the operation with `op update`. Use `op lens-profile PHOTO --replace OPERATION_UUID` to select another calibration while retaining the operation ID. `inspect operation PHOTO OPERATION_UUID` compares against the same edit with the lens correction bypassed.

This path supports centered rectilinear Lensfun `poly3`, `poly5` and `ptlens` distortion. Unknown or ambiguous matches, focal lengths outside the calibrated range, shifted optical centers and unsupported models return a structured error. One active lens profile runs on the original grid and keeps that grid's dimensions. Expect transparent edges where the mapping extends beyond the input. Use a geometry aspect crop afterward if needed. The artifact stores the nonlinear map for forward and inverse `coords map` queries. [Lensfun 0.3.4 API](https://github.com/lensfun/lensfun/blob/v0.3.4/include/lensfun/lensfun.h.in)

## Correct tone, color, detail and composition

Pass a JSON file to `op add PHOTO --parameters FILE`. Existing operations accept the same JSON with `op update PHOTO OP --parameters FILE`. Discover exact properties and defaults with `schema adjustment`. A tone operator can use `{"type":"photographic","version":1,"parameters":{"operator":"tone","highlights":-0.2,"shadows":0.15}}`.

| Operator | Parameters and neutral values |
| --- | --- |
| `exposure` | `ev` from −10 to +10 stops, 0 is neutral. For a mask, use `{"type":"photographic","parameters":{"operator":"exposure","ev":0.5}}` with a top-level mask |
| `tone` | `brightness`, `contrast`, `highlights`, `shadows`, `whites`, `blacks` and `midtones` from −1 to +1. `highlight_compression` from 0 to 1. All default to 0 |
| `white_balance` | `kelvin` 2500–12000, default 6500. `tint` −1 to +1, default 0. This adjusts an already-developed image |
| `color` | `saturation`, `vibrance`, `lightness` from −1 to +1 and `hue_degrees` from −180 to +180. All default to 0. Optional `range` uses `center_degrees` 0–360 and `width_degrees` 1–180 |
| `channel_balance` | Three RGB gains in `ev`, each from −4 to +4 stops, default `[0,0,0]` |
| `grade` | `zone` is `shadows`, `midtones` or `highlights`. `hue_degrees` 0–360 and OKLab `chroma` 0–0.15. Defaults are midtones and zero chroma |
| `curve` | `channel` is `master` (default), `red`, `green` or `blue`. Supply 2–64 ordered `{input,output}` points in [0,1] with first input 0 and last input 1. An identity curve is neutral |
| `levels` | Same channels as curves. `black_point`, `white_point`, `output_black` and `output_white` in [0,1]. Default ranges are [0,1]. `gamma` 0.1–10, default 1 |
| `detail` | `kind` is `sharpening`, `luminance_noise_reduction`, `chroma_noise_reduction`, `clarity` or `texture`. `amount` 0–1, default 0. Gaussian `radius` 0.4–12 pixels, default 1. `threshold` 0.001–1 linear luminance, default 0.03 |
| `match` | `tone_ev` −4 to +4 and two `chroma_delta` OKLab offsets −0.25 to +0.25 each. Defaults are 0. Usually generated by `samples match` |

Use one operation for each setting you want to compare, reorder or bypass independently. Each photographic operation can include a top-level `mask` with a source-oriented rectangle, polygon, or a row-major raster of values from 0 to 1. A raster mask covers the original upright photo and can contain up to 1,048,576 samples. Operators run in graph order and detail radii use the incoming pixel grid. See [operator math](ARCHITECTURE.md#color-and-rendering).

For composition use `{"type":"geometry","parameters":{"rotate_degrees":2.4,"aspect":"4:5"}}`. Clockwise rotation accepts −180 to +180 degrees. Set `flip_horizontal` or `flip_vertical` as needed. For taper use `horizontal_perspective` and `vertical_perspective` between −0.8 and +0.8, or supply `rectify_quad` with the four normalized input points in top-left, top-right, bottom-right, bottom-left order. Aspect choices are `original`, `1:1`, `4:5`, `3:2`, `4:3`, `9:16` and `16:9`. The aspect crop is centered. `canvas` is `keep` by default or `expand`. `resample` is `bilinear` by default or `nearest`. Geometry strength is 0 or 1. Use a source-aligned legacy `op crop` on an unwarped grid. Use a geometry aspect crop after lens or perspective correction.

## Match a reference and synchronize edits

1. Copy a comparison image into the project with `references import FILE`. Save a measurement with `samples save NAME --input SOURCE.json --region REGION.json`. For a reference, the source JSON is `{"type":"reference","id":"REFERENCE_UUID"}`. For an edited photo use `{"type":"photo","photo":"PHOTO_ID"}` and optionally specify a revision in the JSON.
2. Use `schema sample-region` to select a native pixel, rectangle, polygon mask or raster mask. Omitting the region measures the full revision. `--space` accepts `linear-rec2020`, `srgb` or `oklab`. The result includes distributions, a 256-bin luminance histogram and sRGB clipping counts. `samples show SAMPLE_UUID` reads a saved measurement, including after the reference is removed.
3. Run `samples match PHOTO --settings MATCH.json` with `{"reference":"SAMPLE_UUID","tone":0.25,"chroma":0.3}`. The region selects the subject measurement. The match is a global edit with independently tunable tone and chroma strengths. It records the named reference sample and subject measurement. Choose representative regions and inspect the result.
4. Capture useful global adjustments with `presets create NAME PHOTO`, optionally selecting comma-separated operation IDs via `--operations OP1,OP2`. `presets export UUID -o NEW.json` writes the portable JSON. To update an existing preset, keep its ID and reusable slot IDs, increase `edition` by one, then use `presets import FILE --expect-edition PREVIOUS`. A slot keeps its category across editions, even when an edition omits it. Assign a new slot ID when changing category.
5. Apply with `presets apply UUID PHOTO_A,PHOTO_B`. Use `--targets FILE` for per-photo expected revisions. Reapplying the same edition preserves operation IDs and local overrides. Use `--sync FILE` with `{"categories":["tone","color"],"reset_overrides":true}` to reset local settings in selected categories. The apply commits all target revisions together.

[The mixed-format example script](../examples/base-correction.sh) executes a complete project workflow with a RAW, a display image and a reference. [The CLI schema](#agent-protocol) covers the standalone preset, sample and matching JSON files.

## Inspect and export

Choose new output paths outside the project with an existing parent. JPEG is 8-bit and composites transparency onto linear black. PNG and TIFF have straight alpha and default to 16-bit, with `--bits 8` available. The default embedded profile is sRGB. Choose `--profile display-p3`, `adobe-rgb`, `prophoto-rgb` or `--icc FILE` for a compatible RGB ICC. `profile display-p3` and `profile --icc FILE` report the destination profile identity. `photos show PHOTO` reports the source profile, assumptions and EXIF fields.

The metadata policy defaults to `strip`. `--metadata copyright` copies the creator and copyright fields. TIFF exports preserve separate photographer and editor credits when the source supplies both. `--metadata camera` adds capture time, camera, lens and exposure fields. `--metadata custom --metadata-fields capture,gps --metadata-tags Artist` selects safe groups and individual EXIF names. GPS requires an explicit selection. Export bakes orientation into the pixels and verifies dimensions, depth, embedded profile and selected metadata before publication.

```sh
openretouch --project session.orp inspect image PHOTO --max-edge 1200 -o preview.png
openretouch --project session.orp op exposure PHOTO --ev 0.5
openretouch --project session.orp inspect compare PHOTO -o before-after.png
openretouch --project session.orp history undo PHOTO
openretouch --project session.orp project open
openretouch --project session.orp export PHOTO -o final.tiff --profile display-p3 --metadata camera
```

Replace `PHOTO` with the imported photo’s ID. This short example undoes its exposure before export, so `final.tiff` uses the original revision. For a full command sequence with parsed IDs, expected revisions, retry keys, reopening and export, run `examples/workflow.sh /path/to/photo.jpg /path/to/new-output-directory` with `openretouch` and `jq` on `PATH`.

Crop edges use floating-point source-oriented coordinates after EXIF orientation correction. When you map the corners of a preview back to the source, the new crop can share an edge with the existing crop even if the coordinates round slightly. Native ROI coordinates are integer offsets in the full-size *revision* render. For projective panels use the saved homography through `coords map`. `inspect operation PHOTO OP` renders the selected revision with the operation bypassed on the left. `inspect clipping PHOTO` marks shadow clipping in blue and highlight/channel clipping in red. `inspect contact PHOTO_A,PHOTO_B --sort capture-time` produces a labeled thumbnail sheet. Without `--sort`, panels follow the supplied ID order. Use `--sort imported` for import order and add `--descending` to show the most recently imported photos first. Image, ROI, comparison and contact-sheet results include each panel’s revision UUID, artwork bounds and source bounds. `coords map JOB --x 0.5 --y 0.5` maps the first pixel center of a single image back to the source. Use `--panel` for additional panels and `--direction to-artifact` for inverse mapping. See [Architecture](ARCHITECTURE.md#coordinates).

## Agent protocol

Pass `--json` for one JSON document on stdout. A success has `status: "ok"`, `schema_version: 1`, `result.kind` and `result.data`. An error has `status: "error"`, `schema_version: 1`, `error.code` and `error.message`. Interpret the code and exit status programmatically. `openretouch schema response` prints the envelope schema. `openretouch --json schema response` wraps it at `result.data`. Use the `adjustment`, `raw-settings`, `sample-input`, `sample-region`, `match-settings`, `preset`, `preset-targets`, `preset-sync`, `graph`, `coordinates`, `artifact`, `render-request` and `photo-query` schemas for specific data contracts. The [Photo Retoucher skill](../skills/photo-retoucher/SKILL.md) provides an agent workflow.

| Exit | Code family |
| --- | --- |
| 0 | Success |
| 1 | I/O, database or internal failure |
| 2 | Invalid command, arguments or graph |
| 3 | Missing project, photo, revision or job |
| 4 | Project already exists, output collision, request conflict, revision conflict or job conflict |
| 5 | Unsupported capability, file format, color profile or schema version |
| 6 | Invalid project or image, changed or missing source/artifact |
| 7 | Canceled job |

Use a unique `--request-id` for each intended mutation. For project, photo, RAW, reference, sample, preset and job mutations, the same key and arguments retrieve the saved result, including after reopening. Different arguments with the same key return `request_conflict`. Use `--expect-revision` on operation and history mutations to reject edits based on stale state.

### Render recovery

When a render fails or the process is interrupted, use `jobs list` and `jobs show` to locate the job. Ordinary render failures also include `error.job_id`. An interrupted render can still appear as `running`.

Once the worker has stopped and the cause is resolved, run `jobs retry JOB`. It uses the same saved revisions. If a new attempt is needed, the CLI removes the previous attempt’s partial file before rendering again. A prepared job can finish publishing its staged file. If another worker still holds the job lock, retry returns `job_conflict`.

Replaying the original render request checks the existing job and verifies its output file if it succeeded.

### Memory budget

Set `OPENRETOUCH_MEMORY_MIB` to a raster budget from 64 to 65536 MiB, default 3072. Cold high-resolution processing needs more memory. On macOS, OpenRetouch stops RAW conversion when the backend process group’s sampled resident memory exceeds the budget. Linux applies the budget as a child-process address-space limit. Set `RAYON_NUM_THREADS` to cap CPU workers.

A native ROI can use a much smaller budget when a previous render has cached the same revision. After rendering the original revision once with the normal budget, use this command to export a small TIFF crop with its camera metadata. Adjust the rectangle to fit the revision.

```sh
OPENRETOUCH_MEMORY_MIB=64 openretouch --project session.orp inspect roi PHOTO \
  --revision original --x 130 --y 125 --width 512 --height 512 \
  --profile display-p3 --metadata camera -o crop.tiff
```
