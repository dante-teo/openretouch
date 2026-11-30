# OpenRetouch

OpenRetouch is a headless photo editor for people and AI agents. Import camera RAW and display images, develop and adjust them in a color-managed project, review individual edits, and export tagged JPEG, PNG or TIFF.

## Product principle

Prefer built-in operations when they are sufficient. Provide fine-grained primitives when higher-level operations are insufficient. Allow externally processed results to be integrated non-destructively when native capabilities cannot fulfill the user's requirements. Never make the limitations of the software the limitations of the agent.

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
| `vision models`, `install`, `check`, `analyze`, `overlay` | Inspect and run explicitly installed local CPU vision models |
| `subjects show`, `bind-role`, `bind-region`, `correct-laterality` | Review subject evidence and record per-photo confirmations |
| `masks resolve`, `show`, `list`, `export`, `overlay`, `effective`, `contact` | Resolve, inspect and export persistent soft masks |
| `external prepare/import/show/list/compare/decide/apply/inspect/evidence` | Exchange image files with external tools and review or apply editable patches |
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

## Select and protect a local area

Selection recipes use upright source pixel coordinates. The center of the first pixel is `(0.5, 0.5)`. A recipe can produce a new immutable mask or amend an existing recipe. Each resolved asset has a separate ID. Saved edits refer to the exact mask used. To restore earlier coverage, attach the earlier mask ID or navigate to an earlier edit revision.

Read `schema resolve-selection`, `schema selection-definition`, and `schema local-mask` for fields and legal ranges. Create a rectangle by saving this as `target.json`.

```json
{"definition":{"type":"rectangle","rect":{"x":200,"y":300,"width":600,"height":450}}}
```

```sh
openretouch --json --project session.orp masks resolve PHOTO target.json --request-id target-1
openretouch --json --project session.orp masks show MASK_UUID
openretouch --json --project session.orp masks overlay MASK_UUID --roi 200,300,512,400 -o selection.png
openretouch --json --project session.orp masks export MASK_UUID --roi 200,300,512,400 -o coverage.png
```

Save the ID at `result.data.mask.id`. Pass `expect_revision` and a distinct request ID for each mutation. A recipe amendment uses `"amend":{"id":"RECIPE_UUID","version":1}`, where `version` is the current recipe version. Keep the saved recipe and mask IDs for reopening and review.

| Recipe type | What it selects |
| --- | --- |
| `rectangle`, `ellipse` | A rectangle in source pixels using `rect` |
| `polygon`, `bezier` | A closed freeform outline from points or cubic segments |
| `brush` | A stroke with radius, hardness, opacity, flow, spacing and per-point pressure. Set `erase:true` and provide an existing `base` mask to erase. Use a single-edge or multi-point path |
| `import` | Raw grayscale coverage or the alpha channel of a JPEG/PNG/TIFF supported by the image decoder, with exactly the upright source dimensions. Use `channel:"gray"` or `"alpha"` |
| `combine`, `refine` | Saved mask IDs and an algebra or refinement operation. Use `guided` or `edge_aware` to use native image evidence near the boundary |
| `color`, `flood` | Linear Rec.2020 luminance, OKLab hue or chroma, sampled color distance, or a connected region starting at a pixel |
| `subject_region`, `scene_region` | A saved subject region or analysis background/foreground. Pass `accept_proposal:true` to resolve a model proposal for review |

Color, flood and guided selections read the full source grid at `stage`. Stage zero is the developed source. Stage one includes the first operation. Choose a stage before cropping or warping. Point, rectangular mean, and explicit value samples support OKLab, clipped encoded sRGB and linear Rec.2020. Use inclusive ranges and a transition width to select highlights, midtones, shadows, or neighboring colors. Combine a color mask with an anatomical mask using `intersection` to constrain its reach.

An adjustment can use any R2 photographic operator with a mask. Save this example as `local.json` and substitute the IDs.

```json
{
  "type":"localized","version":1,
  "parameters":{"operator":"white_balance","kelvin":5700},
  "masks":{
    "target":"TARGET_UUID",
    "exclusions":["EXCLUDE_UUID"],
    "protections":[{"mask":"LIPS_UUID","mode":"hard","strength":1}]
  }
}
```

Run `op add PHOTO --parameters local.json --expect-revision REV --request-id local-1`. Run `masks effective PHOTO OP --roi X,Y,W,H --transparent -o effective.png` to check the final weights. Run `inspect operation PHOTO OP` to compare the resulting edit. Exclusions subtract their maximum coverage. Hard protection owns pixels where its sampled weight is at least 0.5 and leaves those pixels untouched by the operation. Soft protection reduces coverage according to its mask and strength. Overlapping protection rules use the strongest blocking value.

Use `masks show MASK --revision REV` to inspect inherited dependencies. If an edit reports `stale_mask`, resolve the recipe again at the updated source stage or explicitly reuse its saved coverage with `use_frozen:true`. A mask that needs review must be accepted explicitly with `accept_review:true`, or use a user-verified region binding. Local operations map source masks through supported crop, projective and lens transforms at render time. `masks contact MASK_A,MASK_B -o sheet.png` produces a mapped comparison across photos. The exact mask export uses 16-bit linear grayscale in PNG. Overlay jobs also return provenance, panel mappings and checksums.

[Executable selection and protection example](../examples/selection-workflow.sh)

## Analyze subjects on Apple Silicon

The main CLI runs without the vision runtime. Set up vision explicitly for each project. The worker uses native LiteRT and MediaPipe Tasks for semantics and landmarks, and ONNX Runtime for point- and box-prompted SAM 2. Models and runtimes are checked against pinned SHA-256 files. The CLI never downloads or changes them during an analysis. Use `vision models` for model licenses, versions, labels, limits and provider details.

```sh
spikes/vision/fetch-models.sh target/r3-models
uv --no-managed-python venv --python 3.12 target/r3-vision-venv
uv pip install --python target/r3-vision-venv/bin/python \
  'mediapipe==0.10.35' 'onnxruntime==1.24.4'
LITERT_LIB_DIR="$PWD/target/r3-models/litert" LITERT_NO_DOWNLOAD=1 \
  CARGO_TARGET_DIR="$PWD/target/r3-vision-build" \
  cargo build --release --locked --manifest-path crates/vision/Cargo.toml
```

The wheels supply the two native libraries. OpenRetouch launches a Rust binary for inference. Use `schema vision-config` to create a JSON object with `worker`, `models`, `litert`, `onnx`, `mediapipe` and `provider:"cpu"`. The first two paths point to the compiled `openretouch-vision` worker and `target/r3-models/models`. The last three file paths identify `libLiteRt.dylib`, `libonnxruntime.1.24.4.dylib`, and `libmediapipe.dylib`. The two wheel libraries are under the environment’s `site-packages/onnxruntime/capi` and `site-packages/mediapipe/tasks/c` directories. Run `vision install config.json` and save the returned installation UUID.

1. Run `vision analyze PHOTO INPUT.json` with `{"installation":"INSTALLATION_UUID"}`. To correct a missed or overlapping instance, supply one prompt object per candidate in `prompts`. A prompt has a source-pixel `bounds` rectangle and/or `positive` points, plus optional `negative` points. The analysis keeps the old subject IDs available. An analysis request can include `timeout_seconds` and a caller-supplied `cancel_id` for `vision cancel ID`.
2. Inspect `vision overlay ANALYSIS --max-edge 1200 -o subjects.png`. Add `--semantic` for class colors or use `--roi X,Y,W,H` in place of the preview edge for native evidence. Read the label legend from the artifact. Use `subjects show PHOTO SUBJECT` for pose and face landmarks, overlap, detection provenance, and region states.
3. Use `subjects bind-role PHOTO FILE` with `{"subject":"SUBJECT_UUID","name":"client"}`. Bind each photo independently. Use `subjects correct-laterality PHOTO FILE` with `{"subject":"SUBJECT_UUID","laterality":"model"}` after checking the anatomical side, or `"swap"` if reversed. `"unknown"` removes the confirmation. Keep sides unknown when the pose is ambiguous.
4. Resolve the chosen region and inspect its native boundary. Refine, paint, erase or import a mask where needed. Use `subjects bind-region PHOTO FILE` with `{"subject":"SUBJECT_UUID","region":"neck","mask":"VERIFIED_MASK_UUID"}` to confirm the corrected region. Use `mask:null` to remove that binding. Hair strands, accessories, makeup, eyelashes and natural marks need manual review or protection. A model region with insufficient visibility evidence returns an explicit state.
5. For role-based sync, add `"semantic":{"target":{"role":"client","region":"neck"}}` to a portable preset item containing a normal global adjustment. A binding can include exclusions or hard/soft protections by role and region. By default synchronization requires verified masks. Set `accept_proposals:true` only when the workflow explicitly allows model proposals. Import the preset, then run `presets synchronize PRESET_UUID SYNC.json` with `{"missing":"skip","targets":[{"photo":"PHOTO_A"},{"photo":"PHOTO_B"}]}`. `"reject"` rolls back the photo revisions on a missing region. `"skip"` reports the slot and leaves it inactive. Both policies preserve per-photo overrides unless `sync.reset_overrides` is enabled.

Use `schema analyze-photo`, `bind-role`, `bind-region`, `correct-subject`, and `semantic-preset-sync` for the JSON contracts. The recorded mask and source stage are sufficient to reopen and render an accepted edit without inference. [Vision measurements and scope](ARCHITECTURE.md#r3-vision-and-mask-validation)

## Retouch portraits

Use `schema adjustment` for the complete operation object, `schema retouch` for the tools and `retouch --help` for inspection and blemish commands. A retouch operation uses `{"type":"retouch","version":1,"parameters":...}`. Add it with `op add PHOTO --parameters FILE --expect-revision REV --request-id KEY`. Update the same operation ID with `op update PHOTO OP --parameters FILE`, or change its strength or enabled state without replacing the recipe. Keep the UUID of an edited stroke and remove it from the list to delete it. Use a shared optional `group` UUID to associate operations. Undo and redo select complete photo revisions.

Retouching runs on the oriented source grid before lens correction, crop and projective transforms. Coordinates are pixel edges with centers at `(x + 0.5, y + 0.5)`. A stroke has a UUID, `path` points with optional `pressure`, and a `brush` with `radius`, optional `hardness`, `opacity`, `flow` and `spacing`. Radius is in source pixels. Spacing is a fraction of radius. Pressure, hardness, opacity, flow and stroke/operation strengths use 0–1. A stroke can be disabled with `enabled:false`.

Resolve a subject and the intended skin region, then review its mask. Supply `masks` using the local mask schema. Add explicit hard protections for makeup, eyes, eyebrows, lips, natural marks, jewelry, clothing and neighboring subjects as needed. Tools with paths may use the brush alone. Skin, frequency and automatic donor tools require a mask. Save a fresh region or explicitly use frozen coverage when dependencies change. A stale repair or liquify records its original input stage and fails with `stale_retouch`. Inspect the new input, verify points and donor appearance, then resubmit the operation parameters to re-anchor it.

| Tool | Parameters and review |
| --- | --- |
| `clone` | `source` is `{"type":"input"}`, `{"type":"original"}`, a `revision` with `photo_id` and `revision_id`, or a saved `reference` with `id`. Each item in `strokes` contains a `stroke` and `donor`. A point donor accepts `point:{x,y}`, optional `aligned` (true), `rotation_degrees` (0) and `scale` (1). Aligned sampling offsets from the first path point, while non-aligned dabs each anchor to the same donor point. Every stroke reads the frozen operation input or the pinned external source. |
| `heal` | Uses the clone stroke format. It matches donor color to the visible destination boundary and transfers local detail. Use a carefully chosen point and a narrow path for hair strands. `{"type":"auto","search_radius":40}` is available for small spots using the input and a verified mask. It checks candidate footprints against the same coverage and protection as the destination. Review the donor overlay and ranked candidates. |
| `inpaint` | Supply `strokes` with radii of 0.5–8 pixels. This reconstructs a small smooth area using the visible pixels around the path. Transparency, strong boundaries and non-convergence require review. Use checked donor healing for detailed texture. |
| `dodge`, `burn` | Use a positive `ev` up to 4, `strokes` or a mask, and an optional soft `luminance:[low,high]` gate in linear Rec.2020 luminance. Use an empty stroke array for mask-only work. Positive EV rolls off in highlights. |
| `frequency` | `settings` includes `radius` (1–64 source px), `smoothing` (0–1, default 0), `texture` (0–2, default 1), and signed `low_oklab` offsets. Low frequencies are edge-aware. The signed residual carries the fine texture. With defaults, recombination is bit-exact in the working raster. Use the low and high views to choose the scale at native resolution. |
| `skin` | Supply `correction` with `type` such as `chroma_match`, `redness_reduce`, `tone_even`, `texture_recover`, `smooth`, `brighten` or `saturation`. For chroma matching, use a local `region` reference mask, a `named_sample` (from any supported photo or reference asset), or explicit `oklab` statistics. This control limits the chroma shift and holds linear luminance. Give each independently lit skin region its own mask and strength. |
| `liquify` | Ordered `strokes` contain a `mode` and `stroke`. Push uses a path or a single point with an explicit forward `vector`. Pinch and bulge can use points or paths. Restore and smooth edit the preceding field within this operation. Set `max_displacement` in pixels and review the field. A footprint outside influence, excessive stretching or an invalid Jacobian returns `retouch_needs_review`. |

To detect blemishes, give `retouch detect PHOTO FILE` a verified `masks` object, `max_radius` (2–32 px), `threshold` (0.003–0.2 Oklab local contrast), `limit` (1–200) and optional native `roi`. Read the proposed coordinates and UUIDs via `retouch candidates SET`. Use `retouch candidate-overlay SET --roi X,Y,W,H -o candidates.png` to inspect them on the exact detector input. Amber, green and red indicate unreviewed, accepted and rejected respectively. The detector reports local redness and dark or bright spots, including some normal marks. After checking the source crop, record decisions with `retouch review SET FILE`, where the file contains an array of `{"candidate":"UUID","status":"accepted"}` or rejected entries and an optional group UUID. Run `retouch repair SET FILE --expect-revision REV` with an array of explicitly accepted candidate IDs and donor choices. This adds a revisioned heal operation whose stroke IDs are the candidate IDs.

```sh
openretouch --json --project session.orp retouch report PHOTO OP --revision REV
openretouch --json --project session.orp retouch inspect PHOTO OP --revision REV --roi 830,520,640,480 -o retouch-pair.png
openretouch --json --project session.orp retouch inspect PHOTO OP --revision REV --view effect --roi 830,520,640,480 -o effect.png
```

For a qualified arm contour, use `schema upper-arm-reshape` and `retouch upper-arm PHOTO FILE --expect-revision REV`. Confirm the subject's anatomical side and verify the visible contour at native resolution. Supply the subject UUID, side, one to five confirmed contour points, inward distance in source pixels, brush radius, and a reviewed transition mask. Protect attachments, straps, jewelry, nearby people and background lines. Choose a different contour or stop when a landmark is occluded, when another subject overlaps the influence, or when the exposed background would need hidden detail. The command records standard editable push strokes, runs the same deformation checks as manual liquify, and reports actual contour movement and joint motion. Use `--view landmarks` to see authored contour points in red and their measured positions in green.

### Reshape a face, waist or leg contour

Use `schema contour-reshape` and `retouch reshape PHOTO FILE --expect-revision REV --request-id KEY`. Inspect `vision overlay` and `subjects show`, then choose points on the **visible outer edge** in a native-resolution crop. For a leg, use `subjects correct-laterality` only after checking the person's own left and right. The command accepts these region objects.

| Region | What it uses |
| --- | --- |
| `{"type":"face"}` | Lower-cheek and jaw edges on a frontal or mildly turned face. The eye line, brow, nose, mouth and chin anchor the expression. |
| `{"type":"waist"}` | A visible side of the lower torso between the shoulders and hips. The shoulders and hip joints stay pinned. |
| `{"type":"leg","side":"left","segment":"thigh"}` | A visible outer edge between the hip and knee. `"lower_leg"` uses the knee and ankle. Choose either confirmed side and avoid an overlapping limb. |

Prepare a reviewed transition mask in the current native stage. It should include enough nearby visible pixels for the edge to move smoothly. Add hard protection masks for relevant hair, features, joints, garments, other people, or straight background edges. Inspect both the contour and the mask before applying the edit. A previous disjoint reshape can remain in the revision. For subsequent shapes set `"stage"` in the mask request to the number of operations in the selected revision, including disabled ones. Stage 0 is the original native grid and remains the default. Draw the mask on the rendered current stage and choose an area clear of the earlier field. Model regions still use their analysis grid. A combined or refined mask on the edited canvas uses inputs drawn at that same nonlinear stage.

```json
{
  "subject": "SUBJECT_UUID",
  "region": { "type": "waist" },
  "contour": [{ "x": 1444.5, "y": 2050.5 }],
  "inward_pixels": 5,
  "radius": 72,
  "masks": {
    "target": "TRANSITION_MASK_UUID",
    "protections": [{ "mask": "BACKGROUND_LOCK_UUID", "mode": "hard", "strength": 1 }]
  }
}
```

Use 1–5 well-separated contour points, an 8–512 px brush radius and a 0.5–40 px inward request. The request is limited to 18% of the brush radius and 5.5% of the landmark span. Use a small shift first. A shape with unclear landmarks, overlapping people or limbs, a conflicting mask, or unsafe interpolation produces `retouch_needs_review` before a new revision is saved. Use one point per independently observed part of the edge. Regions can be narrowed on one or both sides.

Run `retouch report PHOTO OP --revision REV` and read `warp.anatomy`. Its change values are the inward movement per marked edge point relative to the anatomical axis, in source pixels. A two-sided edit's full narrowing is the sum of the two opposing edge motions at that cross section. Use `--view landmarks`, `--view grid` and the before/after comparison. The output moves already visible pixels in the transition. A contour requiring substantial concealed detail needs review.

For reusable color and texture recipes, use the existing semantic preset format with a retouch adjustment and role-based `semantic` selectors. Omit photo-specific `masks` inside the preset. The synchronizer builds masks per photo and scales an authored filter radius relative to a 1,000 px short side of the target mask bounds. Safe presets include portable skin settings, frequency separation and mask-only dodge or burn. Author clone coordinates, spot repairs and deformation separately per photo. Reapplying a preset preserves photo overrides and stable slots.

Use `retouch inspect PHOTO OP --revision REV --view effect` for effective retouch coverage. For a point-donor repair, read the authored point in `op list PHOTO --revision REV` and use the `donors` view when it samples the same photo. The report's `donors` array lists ranked automatic candidates.

The left panel is the operation input and the right panel is its immediate output. Reports identify the exact revision and operator version and include effective bounds, pixel and color deltas, and geometry diagnostics when applicable. `difference` amplifies pixel deltas for inspection. `grid` and `displacement` visualize the inverse map. The liquify effect view reports normalized displacement instead of brush opacity. `high-frequency` centers the signed RGB residual at 0.18 linear with gain 2 for display. Use normal ROI or export for final pixels and `masks overlay` to inspect a source protection. Numerical results describe the operation. Review the photographs for seams, repeated texture and silhouette changes.

[Executable retouch workflow](../examples/retouch-workflow.sh)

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
| 4 | Project already exists, output collision, request conflict, revision conflict, job conflict, stale mask or mask needs review |
| 5 | Unsupported capability, file format, color profile, schema version or inference failure |
| 6 | Invalid project or image, changed or missing source/artifact |
| 7 | Canceled render or analysis |

Use a unique `--request-id` for each intended mutation. For project, photo, RAW, reference, sample, preset, mask, subject and job mutations, the same key and arguments retrieve the saved result, including after reopening. Different arguments with the same key return `request_conflict`. Use `--expect-revision` on operation and history mutations to reject edits based on stale state.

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

## Integrate an external image edit

Use a native edit when it solves the problem. For a difficult detail or a different processing technique, prepare inputs in OpenRetouch, run the chosen tool independently and import its result. The [executable example](../examples/external-workflow.sh) exchanges PNGs with ImageMagick. The same commands accept output from a script, editor or image model.

1. Run `schema external-request`. A preparation can identify the original, current or saved revision. Omit `stage` for the final rendered result, use 0 for the developed source, or specify the number of operations to include. Omit both `crop` and `masks` for the full native stage. Provide a stage-pixel `crop` to specify a region or provide `masks` to use the effective target bounds. Optional `padding` expands the crop and clips it at the image edges.
2. Run `external prepare REQUEST.json --request-id KEY`. Inspect `external show PREPARATION` and open the prepared image, grayscale masks and references from their checksummed paths relative to the project. Default output is tagged 16-bit sRGB PNG with metadata stripped. Use `format: "tiff"` and standard output options for TIFF, a different color profile, or a different bit depth. The exported mask PNGs are 16-bit grayscale with white as coverage. The effective mask combines target, exclusions and protection according to the stored R3 rules. The manifest also lists the individual masks by role. The prepared image includes context. Its effective mask shows where editing is permitted.
3. Pass those files to the tool you choose. Keep their original coordinate relationship or record the conversion. The preparation manifest records the stage size, crop, source-oriented mapping, color information, source checksum and revision. The mapping uses the same projective and lens conventions as other OpenRetouch artifacts. Liquify has its own stage transform identity, so use its rendered grid for edits made after reshaping.
4. Run `schema import-external` and `external import IMPORT.json --request-id KEY` for each candidate. The JSON requires `preparation` and `path`. JPEG, PNG, TIFF and supported HEIC images are accepted. OpenRetouch uses the embedded profile and orientation, preserves alpha and stores the normalized pixels in the project. By default the whole candidate maps to the prepared crop. Use `content` to select a rectangle of its oriented pixels and `placement` to select the destination rectangle in the prepared stage grid. The destination must fit the prepared crop. Prepare the whole image when the result can cover the full frame. An optional `label` helps identify results.
5. Compare with `external compare PREPARATION` at 100% zoom. Use `--candidate UUID` for selected alternatives, `--view context` for the full photograph, `--view masks` for target and protection, and `--view difference` for changed pixels. The returned panel mappings locate each panel on the source. Changed bounds and placement are reported in native stage pixels. Outside-mask and hard-protection counts are deterministic. Boundary brightness and detail differences are visual-quality indicators. Check seams, texture and alignment in the native images.
6. Use `external decide PREPARATION CANDIDATE accepted|rejected|pending` to record review. The photo changes only after `external apply APPLICATION.json --request-id KEY`, which requires the current `expected_revision`. Use `schema patch-application` to see the fields. `index` selects where to insert the patch. `replace` switches the candidate or settings on an existing operation. Supply `placement` to reposition or rescale the stored candidate. Any new placement must fit the stage. A changed input stage requires explicit `allow_stale` when applying an older candidate.
7. Use `op update` for strength and enable or disable, and use a revised `external_patch` adjustment or `external apply` with `replace` for masks and blend settings. Imported alpha and independent masks both control coverage. `blend` adds opacity, stage-pixel translation, inward feathering, luminance, color and contrast matching, detail retention and optional screened gradient blending. `blend.restoration` accepts a separate local mask, feather and strength to recover pixels from the prepared input. Keep its target within the prepared crop.
8. Run `external inspect PHOTO OPERATION` to check dependencies. A changed color or content prefix is `stale`. Integer crops with compatible deformation are `safely_remappable` when the placed patch still fits. Other geometry changes need review and explicit realignment. Use `external evidence PHOTO OPERATION --view masks` to see the active target, protection and restoration in green, red and blue. Historical rendering, undo, redo and offline export all use the saved project assets.

A minimal region request and default import look like this:

```json
{"photo":"PHOTO","crop":{"x":320,"y":180,"width":180,"height":240},"padding":24}
```

```json
{"preparation":"PREPARATION_UUID","path":"/path/to/external-result.png"}
```

To apply the preferred candidate, provide its ID and the current revision:

```json
{"preparation":"PREPARATION_UUID","candidate":"CANDIDATE_UUID","expected_revision":"REVISION_UUID","blend":{"feather_pixels":6}}
```
