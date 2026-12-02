# Architecture

The Rust workspace has two crates. `crates/engine` provides domain types, project persistence, the shared renderer, coordinate mappings and job management. `crates/cli` maps flags and schemas onto the engine and owns stdout and exit status. Optional `spikes/` harnesses evaluate external development and vision backends. The opt-in `crates/vision` worker hosts the local vision runtimes in a separate process. The main CLI and the renderer build independently of those runtimes.

## Project storage

A `.orp` directory contains `project.sqlite3` and `originals/`. SQLite is the source of truth. The format uses `application_id`, transactional `user_version` migrations, foreign keys and full synchronous commits. Copy imports publish and sync their original bytes by BLAKE3 hash before inserting any database references. If an import is interrupted after its file was published, the file can remain unreferenced. The database only commits references to complete files. Project creation publishes a fully initialized sibling directory via an atomic no-replacement rename. Copied asset paths are relative to the project. References use absolute paths, so their portability depends on the original files remaining at those paths. Use `project package` for a consistent snapshot. It takes a SQLite backup with `VACUUM INTO`, converts reference imports to local content-addressed originals, and walks retained history and persisted asset records to assemble a verified directory. Files are copied to a sibling staging directory before an atomic no-replacement rename. Restoration reads manifest entries through no-follow file descriptors, checks each copied file and validates the staged database before publication. Caches, worker installations, request receipts and job queues are excluded.

Current-revision packages compute the dependency closure of the original and active graphs and retained project data. The packaged database reparents the active revision to its import baseline. Anchored mask evidence, retouch donors, and external preparations can require exact older graphs. Their rows are retained with stable IDs as private dependencies, and the public history and explicit revision selection expose the baseline and active revision. Package validation recomputes the closure before publication or restoration.

`cache-v1/` is disposable. An entry contains a digest and the native-endian float32 RGBA samples at one stage. Stage keys include the working color pipeline version, the asset or both the RAW recipe key and TIFF content hash, the upstream evaluation and the active operation. Geometry keys include the effective transform and the version of the transform fusion rules. Missing, corrupt or outdated entries are recomputed. Entries retain reusable prefixes across revisions. Rendering resumes only at a pass boundary so an older checkpoint cannot introduce an extra resampling step inside a fused transform. Reclaim cache space while no renders are active.

`developed-v1/` contains materialized RAW TIFFs and their manifests. Keep it with the project. RawTherapee 5.13 runs on a verified snapshot in a fresh settings and cache directory with one OpenMP thread. The PP3 recipe is explicit and validated. A dependency key covers the original bytes and format, backend executable, available macOS bundle camera/profile resources, and recipe. Each TIFF is stored and verified by its content hash, so repeating a recipe can preserve different TIFF bytes for earlier revisions. Projects with TIFFs named by the older dependency key remain readable. A per-key lock prevents competing publication, and the manifest is published after the TIFF. SQLite binds the baseline to the source and the selected development to each revision. Data is display-referred after development. An ICC-tagged float file alone cannot establish sensor-referred interpretation.

Revisions have immutable, versioned graphs. The current pointer and redo path are separate from each snapshot. Undo walks to a parent. Editing after undo clears redo while saved branches remain available. An optional expected revision provides compare-and-swap behavior. Mutation request keys and responses are stored in the transaction. Reference images use separate stable UUIDs. A named sample stores its region, statistics and source interpretation so it remains useful after reference removal. A preset has its own ID and immutable editions. A per-photo operation stores a slot binding independently of its operation UUID. A slot keeps its category across all editions so category-specific resets can find local overrides when an edition brings the slot back. Editing, moving or deleting an owned operation records an override in the revision. Synchronization handles selected categories and commits all requested photo changes in a single transaction.

### Style groups

SQLite schema 11 adds immutable shared style generations keyed by preset UUID. Each photo revision saves its group's name, preset edition, shared generation and photo overrides. Operation membership follows the existing preset slot bindings in graph order. Graphs from earlier projects deserialize with an empty style list. Capturing independent operations records bindings in place. At full strength this keeps the same stage keys, including those used by existing dependencies. New preset editions and shared settings are separate. Changing shared settings publishes one generation and all updated photo revisions in the same transaction. Batch recipe plans pin the generation and reject changes made after planning. Photo undo and redo use the settings already stored in their respective revisions.

First activation registers the preset UUID across the project. It validates the selected and latest editions, then rechecks the latest edition inside the registration transaction. An intervening edition change causes a revision conflict before registration. Direct application and batch planning use the same rule for local-only slots. An operation reset restores the preset values and keeps the mask required by the slot.

The renderer multiplies the existing operation strength by the group's effective strength before evaluating the operator. Active stages hash the effective strength alongside the unchanged adjustment parameters. Zero and disabled groups use the existing inactive-stage path. Geometry and dependent edits keep their usual coordinate and content checks. Style comparisons use ordinary render jobs with immutable input revisions, then override group settings in memory while rendering each panel. Mappings retain the source coordinate transforms. Reopening and retrying a comparison therefore reproduce the pinned photo and requested strengths.

#### R10 validation

Run the [eight-photo style validation](../spikes/benchmark/validate_style.py) with the same fixture and local vision setup as R7. It compares five strengths in full-image views and native crops, changes all eight instances with one command, and confirms that accepted revisions and mask records are preserved even with the vision worker offline.

```sh
benchmark_python=target/r3-vision-venv/bin/python
"$benchmark_python" spikes/benchmark/validate_style.py \
  --cli target/release/openretouch --fixtures target/r7-fixtures \
  --vision-config target/r7-vision.json --output target/r10-style-validation
```

In the implementation run on an Apple M1 Max, one 20 ms command replaced 40 individual strength updates across eight photos with five adjustments each. The 40-panel contact sheet took 89.2 seconds. The five-panel native comparison used 256 × 192 pixels per panel and took 2.52 seconds cold and 0.28 seconds warm. These are single CLI wall-clock measurements. The cold and warm native outputs matched byte for byte.

The full R7 replay reproduced the five known quality misses across 36 cases and flagged 24 timing checks against the v0.3.0 baseline. A same-host replay of the 24 MP export, lip mask, and manual healing workloads against shipped 0.6.0 found all 85 checks within tolerance or improved. The follow-up workspace tests cover local-only mask resets in direct application and batches, edition registration, and caption fit at the minimum tile size.

## Color and rendering

Decoders read JPEG, PNG, compatible RGB/grayscale TIFF and HEIC at their supported sample depth. Exif orientation is applied once. HEIC container rotation and mirroring take priority over its Exif orientation. Little CMS transforms supported ICC profiles with relative colorimetric intent. HEIC NCLX and PNG cICP can supply a supported SDR transfer and primaries. Without usable color signaling, import reports the sRGB assumption. HDR PQ/HLG, recognized gain maps, sequences, unsupported TIFF subimages and incompatible ICC profiles are rejected explicitly.

The working raster is premultiplied float32 **linear Rec.2020**, D65. Source ICC and NCLX interpretation happen before premultiplication. This lets geometry interpolate transparent edges without hidden colors bleeding in. The working buffer can retain negative and above-white samples. sRGB uses equivalent matrix and transfer math for untagged input and the default output. Other output profiles use a floating-point Little CMS transform. The output encoding clips destination channels to [0,1] and quantizes once. PNG and TIFF write straight alpha. JPEG composites over linear black. This pipeline uses display-referred input, including developed RAW.

| Operator | Evaluation domain and behavior |
| --- | --- |
| Exposure and channel gain | Linear Rec.2020. Exposure multiplies by `2^(EV × strength)`. Per-channel gains use stops in the corresponding working channel |
| Tone | Rec.2020 luminance. A logarithmic contrast term pivots around 0.18. Smooth luminance windows weight shadows, highlights, whites, blacks and midtones. Highlight compression uses a rational shoulder above 0.45. Hue is retained by rescaling luminance |
| Temperature and tint | Bradford adaptation in XYZ relative to a neutral 6500 K setting. Temperature uses a Planckian locus fit, while tint shifts the chromaticity across the locus |
| Saturation, vibrance, hue and grading | OKLab polar hue and chroma. Vibrance weights lower chroma more strongly. Selective hue uses shortest angular distance and tapers to zero at the range boundary. Color grading adds a chroma vector weighted by soft lightness zones |
| Curves and levels | Master applies to Rec.2020 luminance. Channel curves apply in linear RGB. Curves interpolate linearly, require increasing inputs at least 0.0001 apart and extend endpoints with unit slope. Levels normalize input endpoints, apply power gamma inside that range and retain out-of-range headroom |
| Detail | Separable Gaussian neighborhoods in premultiplied linear samples with clamped image edges. Luminance denoise suppresses small residuals while preserving stronger edges. Chroma denoise blends toward the neighborhood OKLab chroma at the source lightness. Sharpening, clarity and texture add thresholded or zoned luminance detail at the selected pixel radius |
| Reference match | Tone uses a bounded median luminance ratio in EV. Chroma uses a bounded difference between average OKLab a/b, with the subject chroma scaled for its tone change. Each component has its own strength |

Photographic parameters are versioned. Neutral settings, strength zero and disabled operations produce no pixel change. Operators evaluate in revision order. A mask scales the blend in source coordinates, with raster masks sampled bilinearly. Neighborhood-dependent operators read the upstream image and blend into the selected mask. Transparent pixels carry zero color. A reference measurement counts nontransparent pixel centers with mask coverage at least 0.5. Reported percentiles interpolate between sorted samples, and the 256-bin histogram uses linear Rec.2020 luminance over [0,1] with separate underflow and overflow counts. An sRGB channel measurement uses clipped encoded sRGB. Hue and chroma describe the mean OKLab chroma vector.

Inspect and export share the renderer. Native ROI uses the original pixel grid of the requested revision. A warm ROI streams and verifies the final checkpoint while retaining only its selected pixels. On a cold or invalid cache, the renderer evaluates the full graph before cutting out the region. Full-quality PNG ROI and the same full-render rectangle have identical encoded per-pixel values, including after neighborhood and projective operations. The comparison and contact canvases keep their panel mappings. Contact sheets carry stable short IDs and a thumbnail flag.

## Coordinates

Source-oriented coordinates describe continuous pixel edges in the original-resolution, upright source. The top-left edge is `(0, 0)` and x increases right, y down. The center of the top-left pixel is `(0.5, 0.5)`. Rectangles are half-open areas. Edge points on the far boundary can be mapped so callers can transform entire rectangles. Crops retain a source-coordinate window and a creation-stage index, transform ID and bounds. Crop containment allows for floating-point rounding at a shared edge with those bounds or with the current upstream image. A crop’s output width and height are its source extents rounded to nearest pixels, with a minimum of one per axis. The same source-coordinate system survives crop, ROI and inspection resize.

Each `Mapping` names its coordinate system and gives an artifact rectangle, source bounds, photo UUID, revision UUID and a transform hash. Axis-aligned panels use fractions within their rectangles. Projective panels add an artifact-unit-to-source homography with an inverse. Source bounds are the bounding rectangle of the projected corners. An expanded panel can include transparent pixels mapped beyond the source edges. The artifact rectangle uses coordinates relative to the whole comparison or contact sheet. Gaps and labels have no map.

Lensfun 0.3.4 supplies calibrated radial coefficients for the shot's focal length and the camera and calibration sensor geometry. The versioned operation stores the coefficients and database identity. Rendering uses the saved radial polynomial and premultiplied bilinear sampling on the full source grid. A positive derivative across the correction radius ensures the map is invertible. The artifact `lens` transform chains panel coordinates through the corrected grid to the original source. Four-point anchors and masks use the same chain. Lens-corrected panels report the original image bounds as `source` and the exact map in `lens`.

Composition applies perspective, then centered flips and clockwise rotation, followed by the selected output canvas and optional centered aspect crop. Four-point rectification keeps the creation transform so landmarks map back to their original source coordinates after upstream edits. Invalid quads, horizons and singular mappings are rejected. Keep canvas can trim the transformed image. Expand canvas fits the transformed footprint at native scale with symmetric rounding margins. Out-of-bounds samples are transparent. Compatible expanded transforms using the same resampler are composed before sampling when adjacent or separated only by disabled or neutral operations. Trimmed canvases and stages with pixel-domain edits are evaluated in order.

## Batch planning and delivery

The catalog persists tags, groups and review status alongside ratings and flags. A read transaction freezes the result order, active revisions, recipe edition, related subject-role bindings and export definitions. Per-photo records track results separately from the batch header so each progress write updates one photo. Applying a recipe and saving its idempotency receipt are one transaction. Recovery reopens the pinned photo and its dependencies, reads that receipt if the edit committed, and verifies each existing render job’s artifact before reuse.

Qualified reshape recipes declare anatomical slots and receive source-grid coordinates, subject UUIDs and masks per photo. The runner pins the subject analysis, laterality and mask identities, then reuses R4 qualification against the candidate graph’s input prefix. Existing reshapes are requalified in graph order so each mapping sees the updated stages before it. After preparing the candidate, batch synchronization runs the renderer’s stage dependency checks and validates the saved assets before committing. A stale repair, mask or patch leaves the previous revision active for that photo. The commit keeps operation IDs stable when updating a slot.

Export resizes the full revision in associated linear-light Rec.2020. Cropping and padding update the artifact’s coordinate panel. Sharpening runs on the resized image, then resvg renders each SVG at its final scale and orientation. Its associated sRGB samples are converted to associated linear-light Rec.2020 for compositing. The existing encoder then converts to the selected output profile, rounds to the requested depth and verifies the staged file before publication.

## Render jobs and recovery

Jobs pin revision UUIDs on submission. They run synchronously in the submitting process, and a second process can read or cancel them. A file lock excludes competing workers on the same job. Cancellation prevents output publication if it arrives before the prepared state.

The renderer stages a file next to the output, verifies its format, dimensions, bit depth, ICC profile and selected metadata, hashes and syncs it, records `prepared`, then links it atomically to a free destination. A prepared job can resume publication from its staged file. If the destination was linked just before an interruption, retry uses the staging link to confirm that the destination belongs to the job. A success requires the destination to match the staged content. When copying selected metadata from a TIFF source or RAW development, and when verifying a TIFF export, the renderer seeks to the image file directories and reads the relevant tags without loading the raster.

When retry starts a new attempt, it holds the job lock, removes the abandoned staging file if present, and syncs the output directory after removal. It then records the new attempt. Output volumes must support directory sync and hard links. Project files and existing outputs are protected by collision checks. Jobs retain their absolute output destinations when a project moves.

## Persistent selection and protection

Schema 6 stores selection recipes and immutable resolved masks in separate tables. A recipe UUID and version describe the intent. A resolved mask UUID pins a photo, source digest, creation revision, stage, transform ID, grid size, bounds, statistics, dependencies and uncertainty. Masks use the upright source grid and a lossless Zlib stream of little-endian float32 coverage in `masks-v1/`. Their BLAKE3 digest includes the uncompressed samples, asset version and dimensions. The asset is synced before any referring row commits. Preserve `masks-v1/` and `vision-v1/` when moving a project. Project validation checks their saved digests. Repeated 16-bit export quantization does not affect these assets.

Manual rectangles integrate exact area at pixel edges. Ellipses and polygon paths sample four subpixels per axis. Béziers flatten to a polyline at a quarter-pixel flatness target, then use the same polygon rasterizer. Brush pressure scales radius and flow. Dabs are sampled at the specified spacing, expressed as a fraction of the base radius. Each dab contributes `flow × pressure × coverage` to the remaining unpainted area. Stroke opacity makes a final blend into the base mask. An eraser multiplies existing coverage by the unpainted fraction.

| Operation | Soft-mask behavior |
| --- | --- |
| Union and intersection | Pointwise maximum and minimum |
| Subtraction, exclusive, inversion | `max(0,A−B)`, `abs(A−B)`, `1−A` |
| Dilation and erosion | Local maximum and minimum in a square radius, clipped at the source edges |
| Opening and closing | Erosion then dilation, or dilation then erosion |
| Feather and smooth | One or two separable box means on the clipped neighborhood |
| Component filtering | 4-connected values at or above the threshold. Discard smaller components and sub-threshold values. Retained pixels keep their weights. Largest-component ties use scan order |
| Hole fill | Set enclosed 4-connected components below the threshold to 1 if their pixel count fits the area limit. Exterior-connected components are preserved |
| Native boundary | Profile-specific, tiled refinement reads color-managed source-resolution image samples. Tiles include a halo and share the original unmodified mask. An ROI bounds writes, and explicitly preserved pixels retain their original float coverage |
| Edge-aware and guided | Bilateral smoothing in a local OKLab neighborhood, or a local linear fit to OKLab lightness with configurable regularization. The latter keeps uniform interior/exterior coverage outside its boundary band |

The silhouette and skin profiles use the existing luminance-guided fit with default radii of 24 and 32 native pixels. The 24-pixel clothing profile blends that fit with a shorter full-OKLab projection. The 8-pixel hair profile fits coverage along the coarse boundary normal when both sides have strong mask samples and a visible color difference. The 10-pixel detail profile uses a narrow guided transition and keeps the core of thin details above the hard-protection threshold. A split in the skin classifier between body and face uses the best non-skin competitor for the combined `skin` region. The individual face and body regions retain their own margins.

An imported mask patch replaces coverage only in its native rectangle and creates a new immutable asset. Refinement follows the dependency recipes to restore the values in those rectangles, brush footprints, verified bindings and designated path corrections. A verified binding locks its full grid until it enters a combination, where it locks its nonzero footprint. An explicit override releases the inherited locks for that pass. Boundary diagnostics count fractional transitions and 50% threshold crossings and return native crop mappings. The subject inspection reports model review and visibility.

Color range selections use straight working color from a named full-grid stage before spatial edits. Luminance uses linear Rec.2020 Y. Hue and chroma use polar OKLab with a circular hue interval. Sample matching uses Euclidean distance in the selected color space, closest inclusion/exclusion samples and a cubic transition band. Flood fill uses 4-connected neighbors and OKLab distance from the seed. Fully transparent pixels carry zero color selection weight. Recipes inherit the color and semantic stage dependencies of their input masks.

A localized operation uses the existing photographic implementation. The renderer maps its input grid to the original source and bilinearly samples the target and blockers. Exclusions subtract `max(exclusion)` from the target and clamp to zero. Each hard protection contributes 1 where its coverage is at least 0.5. A soft rule contributes `strength × coverage`. The remainder is multiplied by `1 − max(protection)` and the operation strength. The input-stage raster is the reference for checking exact protection before later geometry, profile conversion or quantization. Neighborhood operators can read pixels outside the target while applying their results only inside its effective support.

An upstream spatial transform may change where coverage is sampled while the source grid remains fixed. Edits that remove an input stage key invalidate color or model dependencies. The active operation reports `stale_mask` until the caller resolves the mask at the new stage or explicitly uses its frozen coverage. The source hash and resolution must still match. Undo, redo and renders by revision retain the earlier IDs. Preset synchronization looks up each role and region per photo, applies an explicit missing-region policy and preserves overrides and deleted slots from that photo’s edit history.

## R3 vision and mask validation

The Apple Silicon CPU worker uses the fixed MediaPipe Tasks C ABI for face and pose landmarks, LiteRT for the Selfie Multiclass model, and ONNX Runtime for SAM 2. Each installation records pinned weight and runtime digests, weight licensing references, the worker digest and the requested provider. Each analysis records the models actually run, the RAW/base stage key, prompts, original grid mapping, subject IDs and signed inference outputs. Run `vision models` for the manifests and `vision check INSTALLATION` to verify exact installed bytes. The process is serialized per project. It has a deadline, a cancellation ID and a sampled resident-memory limit. The SAM 2 encoder and sessions are reused for prompts on that image. A different image starts a fresh worker.

One model pass analyzes a color-managed sRGB preview with at most 1280 pixels on the long side. Auto analysis forms instance prompts from visible pose evidence and uses distinct semantic components for candidates the pose detector misses. Broad pose boxes get positive body points and negative points from clear background. For weak automatic proposals, the worker compares SAM candidates against semantic foreground evidence. The explicit prompt path accepts boxes and positive/negative points. Each subject keeps its own signed mask grid. Whole-image categories are constrained by those instance masks when resolving a subject region. Landmarks are assigned only when they have sufficient support in one instance. Missing, occluded, uncertain and unverified anatomical sides remain visible in the structured states. Anatomical outlines derived from landmarks are reviewable proposals. User-confirmed masks and side assignments are recorded separately.

The validation harness uses licensed originals, per-region reference outlines traced independently of inference and fixed per-fixture regression floors. It scores thresholded coverage at 0.5, with the border F-score using a documented per-case tolerance in source pixels. The four-photo set measures two independent subjects, three portrait regions, short hair, a suit and a rear-view garment. The floors apply only to these fixtures. Reference adaptations retain the attribution and license in the fixture manifest. [Reference outlines and attribution](../spikes/vision/r3-references.json) · [Validation harness](../spikes/vision/validate-r3.py)

| Region and fixture | IoU before → after guided | Dice before → after | Boundary F before → after | Leakage before → after |
| --- | ---: | ---: | ---: | ---: |
| Left subject, 24 MP | 0.855 → 0.859 | 0.922 → 0.924 | 0.466 → 0.552 | 5.3% → 5.0% |
| Right subject, 24 MP | 0.923 → 0.925 | 0.960 → 0.961 | 0.692 → 0.728 | 1.9% → 1.6% |
| Lips, 45 MP | 0.920 → 0.885 | 0.958 → 0.939 | 0.819 → 0.750 | 5.2% → 1.5% |
| Neck, 45 MP | 0.865 → 0.871 | 0.927 → 0.931 | 0.459 → 0.495 | 8.3% → 6.9% |
| Face, 45 MP | 0.804 → 0.808 | 0.891 → 0.894 | 0.144 → 0.116 | 8.6% → 7.3% |
| Short hair, 45 MP | 0.565 → 0.543 | 0.722 → 0.704 | 0.370 → 0.371 | 8.4% → 8.0% |
| Suit, 45 MP | 0.958 → 0.958 | 0.979 → 0.979 | 0.440 → 0.404 | 1.1% → 1.0% |
| Rear-view garment, 4 MP | 0.980 → 0.981 | 0.990 → 0.990 | 0.623 → 0.673 | 0.8% → 1.0% |

| Release CLI, Apple M1 Max CPU | 24 MP | 45 MP |
| --- | ---: | ---: |
| Cold analysis, including source prep | 3.9 s | 8.7–13.4 s |
| Return cached analysis | 14 ms | 9–23 ms |
| SAM 2 encoder | 1.10 s | 1.12–1.18 s |
| SAM 2 decoder per prompt, same encoder result | 21–22 ms | 21–22 ms |
| Guided refinement, radius 24 | 0.92–0.97 s | 1.54–2.04 s |
| Load cached mask and export a native PNG crop | 0.13 s | 0.18–0.36 s |
| Shared renderer native overlay crop | 0.44–0.46 s | 0.70–0.88 s |
| Peak sampled worker RSS | 1.01 GiB | 0.98–0.99 GiB |

The two 24 MP instance masks had zero overlap at the model’s positive-logit boundary. Native inspection showed spill onto a vehicle tire. Prompt corrections restored the full 45 MP suit portrait after an initial box selected background. The data confirms the frontal anatomical side assignment on that portrait, and the rear crop returned no face mask. The harness also checks hard-protection alpha, frozen rendering after removing the worker, a resource-limit rejection and both missing-region policies for preset sync. A separate CLI run canceled a live analysis and confirmed it published no record.

Guided refinement improved the measured silhouettes and neck boundary. Lips, face and short hair still need targeted review. Automatic laterality across side and back views, strongly overlapping people, hair strand matting and individual fingers need wider independent annotation. Accessories, eyelashes, makeup and natural skin marks can be protected with verified manual masks. This qualification covers the pinned CPU runtime and same-image SAM decoder reuse. Benchmarks for alternative model stacks, cross-photo warm sessions and GPU remain open.

```sh
spikes/vision/fetch-r3-fixtures.sh target/r3-fixtures
uv pip install --python target/r3-vision-venv/bin/python 'pillow==12.2.0'
target/r3-vision-venv/bin/python spikes/vision/validate-r3.py \
  target/release/openretouch config.json target/r3-fixtures target/r3-validation
```

The fetcher verifies source digests. The validator verifies the native masks, saves auditable overlays and prints timing and accuracy results. Use the installed JSON configuration described in the [product guide](PRODUCT.md#analyze-subjects-on-apple-silicon).

## R2 validation on Apple Silicon

The production workflow developed Canon EOS R CR3 and Sony DSC-R1 SR2, including the orientation-6 Sony fixture. Revised Canon exposure, custom white balance and manual vignette correction changed the render. Repeating the baseline development in a fresh project produced a byte-identical inspection PNG. A saved development rendered after disconnecting the RAW runtime. Copy and reference source identities were verified during project validation. libheif 1.23.1 decoded a rotated, mirrored 10-bit HEIC with ICC and alpha. A 10-bit NCLX test ramp retained 1,024 gray levels, and an explicit PQ file returned `unsupported`.

The benchmark below uses the same qualified 24 MP and 45 MP JPEG fixtures documented in the R1 measurements. Each photo uses exposure, tone, vibrance and sharpening and writes full-resolution 16-bit PNG. Cold and warm exports were byte-identical. Both 16-bit benchmark ROIs matched the corresponding full-render pixels. A native crop of the 24 MP scene showed reduced grain on the dark jacket after denoising, with sharper woven edges after the sharpening pass. The warm ROI uses a 512 × 512 pixel window and a 64 MiB configured raster budget. Times and peak process RSS use macOS `/usr/bin/time -l` on the M1 Max. The raster budget checks buffer estimates. On macOS a supervisor samples resident memory for the RawTherapee process group every 25 ms and stops the group on an over-budget sample. Linux applies a child address-space limit. OpenRetouch runs one external RAW conversion per importing worker. The mixed-format example reopened its 16-bit Display P3 TIFF and sRGB JPEG to verify selected EXIF and ICC data.

| Source | Copy import | Cold full export | Warm full export | Warm ROI |
| --- | ---: | ---: | ---: | ---: |
| 4000 × 6000 | 0.38 s / 0.51 GiB | 4.60 s / 1.52 GiB | 1.24 s / 1.03 GiB | 0.32 s / 19.8 MiB |
| 8256 × 5504 | 4.42 s / 0.82 GiB | 12.17 s / 2.69 GiB | 2.07 s / 1.88 GiB | 0.52 s / 18.3 MiB |

A separate warm 512 × 512 crop from the Canon EOS R CR3 ran with a 64 MiB raster budget and RawTherapee unavailable. The 16-bit Display P3 TIFF retained ISO 100 and the process peaked at 13.9 MiB RSS.

Reference-mode import and baseline development of the three RAW fixtures completed in 20.11 seconds with a 2.65 GiB measured peak. [Benchmark command](../examples/benchmark-macos.sh), [mixed-format workflow](../examples/base-correction.sh).

### RAW qualification and lens validation

Each checksum-pinned fixture was developed at baseline and with changed exposure, highlight recovery and hot-pixel settings. Checks covered upright dimensions, tagged float TIFF, a new dependency key and changed image pixels. Each development receipt replayed, and each selected revision rendered with RawTherapee disconnected. Before and after SHA-256 checks verified the source bytes. The matrix qualifies the listed file variants against RawTherapee 5.13. [CC0 fixture release and variants](https://github.com/tellodaniel/revelraw-sample-raw-files)

| Format | Camera | Upright baseline dimensions |
| --- | --- | ---: |
| CR2 | Canon EOS 5D Mark IV | 6732 × 4492 |
| CR3 | Canon EOS R | 6734 × 4490 |
| NEF | Nikon Z 6 | 6056 × 4032 |
| ARW | Sony a7 III | 6016 × 4016 |
| RAF | Fujifilm X-T4 | 6232 × 4156 |
| DNG | Ricoh GR III | 6012 × 4016 |
| RW2 | Panasonic Lumix DC-G9 | 5200 × 3896 |
| ORF | OM System OM-1 | 5212 × 3904 |
| SR2 | Sony DSC-R1 | 3916 × 2600 |

Run the [qualification harness](../spikes/qualify-raw-matrix.sh) with a new output directory and a fixture directory. The optional `--fetch` downloads about 240 MB of public fixtures when missing. A truncated Canon CR3 returned a structured unsupported error and left the project empty. A 128 MiB memory budget stopped real Canon development with a memory-specific error and also left the project empty.

The Nikon Z 6 with NIKKOR Z 24–70 mm f/4 S at 52 mm matched Lensfun’s native distortion map within 0.00036 source pixels over 49 sampled locations. The Canon EOS R with RF 85mm F2 MACRO IS STM at 85 mm also resolved from EXIF and rendered from its saved calibration with the external runtimes disconnected. The integration suite checks coordinate round trips and exact native ROI pixels after lens correction and composition.

An independent agent used the published CLI guide and retouching skill to import CR3, JPEG and 10-bit HEIC, develop RAW, correct composition, sample and match a reference, synchronize an edited preset across photos, review artifacts and export TIFF, JPEG and PNG. A follow-up applied calibrated Canon lens correction from the same guides. External TIFF and JPEG readers confirmed ISO 100 after the export path normalized the legacy tag to EXIF unsigned short.

## R1 validation on Apple Silicon

The runs below used macOS 27.0.1, an Apple M1 Max with 32 GiB RAM, Rust 1.97.1, SQLite 3.51.1 and Little CMS 2.20. The CLI integration tests exercise all eight EXIF orientations, exact 16-bit PNG round trips, ROI pixel equality, nested subpixel crops that share an edge, resize mappings, history, conflict detection, JSON Schema and output collision handling. The engine tests also check ICC-tagged floating-point TIFF, including negative and above-white working samples, migrations, interrupted publication, canceled jobs and affected cache keys. A separate process-kill check interrupted a 363 MB copy after 1.56 MB. Reopening validated zero sources, and repeating the import with the same request ID committed one intact source. A separate release CLI check interrupted a 24 MP PNG export during encoding. `jobs retry` removed its partial file and published a 4000 × 6000 PNG on attempt two.

Use stable Rust and `jq` to repeat the release runs. The fixture script downloads and verifies upstream assets by SHA-256. Source fixtures and generated media live under the ignored `target/` directory. The independent agent run used the product guide, skill and public CLI. It rendered a crop and exposure edit, made another exposure change, undid it, reopened, then confirmed that a UUID-pinned export matched the pre-adjustment PNG byte for byte. It also exported the undone revision to JPEG by UUID and checked that the current revision stayed where undo had left it.

```sh
cargo build --release --locked
export PATH="$PWD/target/release:$PATH"
spikes/fetch-fixtures.sh target/r1-fixtures
examples/workflow.sh target/r1-fixtures/portrait.jpg target/r1-workflow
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

Use LiteRT CPU for semantic inference and ONNX Runtime CPU for SAM 2 as tested. The MediaPipe Tasks runner is the simplest validated option for the multi-stage landmark graphs. The spike uses external model files. The segmentation, FaceMesh and BlazePose model cards identify Apache-2.0, as do Meta’s SAM 2 weights and code. Verify notices for the exact MediaPipe `.task` bundles before any redistribution. The probes generate overlays and full-resolution masks. These R1 runs preceded integration with the project store and shared rendering pipeline. [Selfie Multiclass model card](https://huggingface.co/litert-community/MediaPipe-ImageSegmenter-Selfie-Multiclass), [FaceMesh V2 model card](https://storage.googleapis.com/mediapipe-assets/Model%20Card%20MediaPipe%20Face%20Mesh%20V2.pdf), [BlazePose model card](https://storage.googleapis.com/mediapipe-assets/Model%20Card%20BlazePose%20GHUM%203D.pdf), [SAM 2 license](https://github.com/facebookresearch/sam2#license).


## R4 source-grid retouching

Retouching is an adjustment in the shared float, premultiplied linear Rec.2020 renderer. Each operation captures its creation revision and stage key. Geometry-sensitive tools require the same prefix key at execution. Changing only the operation's strength keeps its original anchor and recomputes from unchanged input pixels. Source-grid masks address canvas pixels and the inverse liquify grid visualizes displaced scene content. Place geometry and final crop after portrait operations. SQLite schema 7 adds reviewed blemish sets. A spot proposal never updates a photo, and repair uses a checked revision and explicit candidate plus donor selection.

Version 1 clone uses bilinear interpolation and ordered brush compositing from an immutable source. Healing takes a robust destination-minus-donor RGB offset from two boundary rings outside a stroke. It uses the donor's own texture and the destination's alpha. This bounded version is designed for small repairs with visible boundaries. Automatic search ranks nearby in-mask patches with Oklab and a ring gradient signature, then rejects protected, recently reused and incompatible footprints. The match score is heuristic. Gradient-domain cloning remains a comparison technique for evaluating complex seams. [Poisson image editing](https://pages.cs.wisc.edu/~dyer/cs534/papers/perez-poisson-image-editing.pdf)

Frequency separation uses a bounded multiscale luminance-guided filter on the original float samples. Every tile includes neighboring pixels through the full filter radius. The high band is a signed original-minus-low residual. The neutral operation uses the original working samples exactly. Chroma matching limits the Oklab chroma shift, samples robust regional channel statistics and rescales RGB to the input's linear luminance. Neighborhood filters give zero weight to pixels excluded by the target or hard protection.

Liquify composes inverse displacements across the strokes of one operation and samples the input once. Patch bounds contain all writes. Hard exclusions pin pixels and taper nearby vectors. Each active footprint must stay inside the image and eligible sampling region. Bilinear-cell corner Jacobians must remain within 0.55–1.65, with transformed basis lengths at most 1.75. Invalid fields fail before publication. A two-panel evidence render reads the same operation input and immediate output in the exact selected revision. Coordinate mappings address the source-oriented canvas. They describe spatial correspondence for the rigid stage and leave nonlinear scene correspondence to the deformation evidence.


Version 2 is an explicit operation parameter and takes part in the stage key. Saved version 1 operations retain their parameters, keys and renderer. An aligned version 2 clone samples each destination once from the immutable source using clamped cubic interpolation where the opaque donor neighborhood permits it. Brush deposition is separate from stroke opacity. Non-aligned strokes preserve ordered dab compositing.

Automatic heal compares two Oklab boundary rings, angular lightness continuity, directional gradients, fine and coarse texture, distance and donor reuse. Candidate eligibility also checks the donor selection, prior repair footprints and opacity. The selected donor must reconstruct against the visible boundary. Screening uses the donor gradients as guidance and an affine lighting correction derived from observed boundary pairs. Non-aligned heal fits a robust affine correction per dab. Native arrays are bounded to the operation support, with a 250,000-pixel limit per screened stroke. Version 2 inpaint retains harmonic reconstruction on smooth regions. At a visible edge, it compares opposite samples along four directions and favors a consistent continuing edge profile. Ambiguous pixels and skipped strokes are exposed as review issues. Hard protection and effective stroke support gate all writes.

Classical reconstruction solves the masked discrete Laplace equation with the original visible pixels as fixed boundary values. It is bounded to narrow paths or spots and requires opaque, compatible boundaries. It preserves alpha and leaves pixels outside the weighted stroke and selection exact. This path is appropriate for fine lines on smooth skin or backgrounds. It cannot substitute for visible donor texture in structured areas.

#### R13 validation

Run the [three-engine repair comparison](../spikes/benchmark/validate_repair.py) with v0.3.0 from commit 67ef340, the pre-R13 v0.9.0 executable, and a build with version 2 repairs. The fixture directory contains the scikit-image v0.25.2 [astronaut](https://github.com/scikit-image/scikit-image/blob/v0.25.2/skimage/data/astronaut.png) and [brick](https://github.com/scikit-image/scikit-image/blob/v0.25.2/skimage/data/brick.png) photographs, and the R7 corpus Sony a7 III original developed with rawpy into `camera-24mp.png`. The 45 MP workload tiles the developed photograph at native scale. The script introduces known defects and records fixture and binary hashes, native-pixel crops, process wall time and peak RSS.

```sh
python3 spikes/benchmark/validate_repair.py \
  --r7 /path/to/v0.3.0/openretouch --pre-r13 /path/to/v0.9.0/openretouch \
  --r13 target/debug/openretouch --photos /path/to/fixtures --output target/r13-validation
```

In the controlled three-engine run, brick defect error fell from 0.22420 to 0.03428 in linear RGB MAE. Its boundary gradient error fell from 0.02659 to 0.00142. The architectural-line fixture went from 0.28548 to 0.07523 in defect MAE, and both earlier engines returned `retouch_needs_review` on it. The controlled orientation regression gives the closer, rotated donor the same color and spatial frequency as the compatible donor. Version 2 selects the compatible donor and reduces reconstruction error by more than 90%. Hard-protection and outside-support checks recorded zero pixel changes.

The 24 MP native ROI took 8.38 seconds and 465 MiB peak RSS in R13, compared with 7.69 seconds and 470 MiB before R13. The 45 MP tiled workload took 14.66 seconds and 840 MiB, compared with 16.46 seconds and 846 MiB. These are single cold debug CLI runs with four Rayon threads. The two high-resolution ROIs use the same native repair pixels. Boundary gradient error fell from 0.00160 to 0.00128, and defect MAE rose from 0.01317 to 0.01425.

The portrait fixtures still expose limitations. The eyebrow and hairline cases reject mismatched donors that produced visible artifacts in the earlier engines. The challenging neighboring blemishes and uneven-skin cases need a different donor or method. The near-lip case improved over the input and had higher reconstruction error than the earlier heal. The original R7 replay requires the checksum-verified corpus from Wikimedia. Use `benchmark.py run --repair-version 2` to run the published cases with their existing thresholds. The environment returned HTTP 403 for the three originals needed by the seven selected cases.


#### R14 strand detection and repair

SQLite schema 12 stores reviewed flyaway sets, their independently editable source paths, and the revision and masks used for detection. A current-revision package retains active strand sets and their dependencies. The saved set is evidence. Applying an accepted path writes its geometry and controls into an ordinary graph operation.

The version 1 detector measures signed, two-sided Oklab lightness ridges at four widths and eight directions, then suppresses responses across the ridge and traces connected peaks along it. Context masks can describe where a candidate lies relative to the principal silhouette and the visible face and clothing. The reported measurements describe image evidence. Editorial acceptance remains explicit.

Retouch version 3 adds interpolated local radii to the existing brush, clone, heal and inpaint schemas. Clone and manual heal use the R13 sampler and solver. Automatic strand heal ranks aligned translations using color, gradients and texture beside the path, then checks the whole donor footprint. Inpaint compares visible endpoint color and signed structure profiles over 32 unoriented directions. It publishes a stroke only when all requested pixels have sufficient visible support. Earlier repair versions retain their saved algorithms. R9 review exposes residuals, changed gradient direction and seams as suspected findings. Hard-protection and outside-support changes remain confirmed correctness findings when observed.

Precise sampled alignment and non-destructive healing informed the donor controls. The checks for inside and outside hair, and for protected intentional strands, follow the portrait results and workflow published by Capture One. [Adobe Healing Brush](https://helpx.adobe.com/photoshop/using/tool-techniques/healing-brush-tool.html) · [Capture One portrait retouching examples](https://www.captureone.com/en/retouching) · [Capture One stray hair protection](https://support.captureone.com/hc/en-us/articles/39849271662877-Stray-Hair-Retouching-Tool)

Run the [three-engine strand benchmark](../spikes/benchmark/validate_hair.py) with the immutable v0.3.0 executable from commit `67ef340`, a pre-R14 v0.10.0 executable from `f8eecb3`, and the current executable. The runner checks original hashes and records per-image licenses for the R7 corpus and the additional white-studio portrait. It compares curated natural paths, clean-reference controls with antialiased defects, and untouched loose-hair controls. The reference detector metrics measure overlap with the named target path. Background responses on real photos can include legitimate photographic structures, so inspect the overlays with the metrics. [R7 corpus](../spikes/benchmark/corpus.json) · [White studio portrait by Hayat Amin, CC BY-SA 4.0](https://commons.wikimedia.org/wiki/File:Hayat_Amin_-_white_background_formal_portrait.jpg)

```sh
python3 spikes/benchmark/validate_hair.py \
  --r7 /path/to/v0.3.0/openretouch --previous /path/to/pre-r14/openretouch \
  --cli target/debug/openretouch --fixtures /path/to/r7-corpus --fetch \
  --output target/r14-validation
```

On the controlled white background, linear RGB defect MAE was 0.00056 in R14 and 0.00197 in both earlier builds. On the licensed white-studio portrait, MAE on the introduced fine strand fell from 0.00303 to 0.00216. On the oblique window-frame fixture it fell from 0.01472 to 0.00259, and the direction cosine against the clean frame was 0.990. The native crops show the older repairs interrupting the diagonal highlight. On the curtain fixture defect MAE fell from 0.00645 to 0.00146, with a direction cosine of 0.996. The ambiguous edge was reported as unreconstructed and its pixels stayed intact.

On an introduced strand over 24 MP skin, the tapered repair changed 843 pixels compared with 1,053 in the two references. The intact-context error fell from 0.00136 to 0.00066, with a slightly higher defect MAE of 0.00402 compared with 0.00387. On the photographed column, boundary-gradient error fell from 0.05989 in the pre-R14 build to 0.04216. The published natural neck trace had an absolute residual of 0.00075 in R14 compared with 0.00018 before R14. The published cheek trace retained the pre-R14 aligned-heal result.

The detector covered the complete authored path in the white and window-frame controls and 92% on the curtain. Its candidate-point precision on the curtain was 9% because nearby folds also produced ridge responses. On the complex natural backlit crop the detector covered 33% of the selected trace and the directional solver declined the full repair. A separately authored, narrower correction with a verified clone donor reduced local strand contrast and preserved its protected neighbors. Detection alone changed zero pixels in the backlit, curly and loose pale-background controls.

All 18 fixtures completed. The protected pixels and pixels outside the tapered support were identical to the input. On the 45 MP studio portrait, defect MAE fell from 0.00066 to 0.00034. The 45 MP clothing crop retained its existing strands around the introduced defect. The textured tree crop returned an ambiguous-structure issue and left the full stroke untouched.

The 24 MP skin crop took 13.16 s at 490 MiB peak RSS before R14 and 15.10 s at 485 MiB in R14. The three 45 MP crops took 32.88–45.24 s at 899–900 MiB before R14 and 31.83–36.82 s at about 895 MiB in R14. These are single cold Linux debug CLI samples with disk caching disabled, including full-image decode and 16-bit ROI export. Fixture groups ran concurrently.

The focused R7 replay used the published recipes for two flyaway, two heal and one clone case. Four cases passed. The cheek-boundary contrast miss reproduced the published result, and all 108 comparable checks were within tolerance. The qualified automatic vision worker requires macOS on Apple Silicon. R8's manual hair-boundary refinement was exercised on the backlit Linux fixture.

### Upper-arm validation

The upper-arm compiler checks the detected shoulder and elbow, confirmed subject laterality, observed contour and possible intersections with other subjects. It creates normal push strokes and retains its analysis ID and contour points in the adjustment. It rejects unsafe Jacobians, a moving joint, or measurements outside the accepted range. It warps visible pixels within the transition region. An edge that would need real background content from behind the subject requires manual review. A semantic preset stores no source points or mask IDs. On synchronization it resolves the role and verified regions for each photo, adapts the radius, and reuses the existing override and slot rules.

The R4 real-image checks used two 6,000 × 4,000 Marina Nagasawa photographs by Bject. Published evidence derived from them uses CC BY-SA 4.0. The other-subject check used the 24 MP CC0 photograph by Praveenapraviii. The 45 MP workload used the NASA portrait by Aubrey Gemignani. [R4 fixture attribution](../spikes/retouch/r4-fixtures.json) · [R3 fixture attribution](../spikes/vision/r3-references.json)


The macOS release build on an Apple M1 Max with 32 GiB RAM wrote full-resolution 8-bit sRGB TIFFs under a 3,072 MiB renderer budget. Cold means the stage cache started empty and warm means the pinned revision's last stage was cached. The measurements cover rendering and writing the TIFF. Timings are single runs rather than percentile estimates.

| Image and stack | Cold wall time | Warm wall time | Peak cold RSS |
| --- | ---: | ---: | ---: |
| 24 MP Marina portrait, ten retouch operations | 9.94 s | 0.75 s | 693 MiB |
| 45.4 MP NASA portrait, five retouch operations | 16.02 s | 1.36 s | 1,401 MiB |

Cold and warm artifacts matched byte for byte. The selected Marina forehead spot changed 225 pixels. The protected beauty mark's 12 × 12 crop stayed byte-identical. The neck and chest corrections kept mean absolute linear luminance drift below 0.00000001 on their changed pixels. The arm edit moved the measured contour 8.0 px with zero measured joint motion and kept the 43,260-pixel background lock exact. The multi-person edit left the other subject's entire 6,223,445-pixel bounding crop byte-identical. The NASA Apollo 11 crew fixture returned a review error for potentially overlapping influence while retaining its original photo revision. The synchronized preset resolved its own mask and filter radius for each photo, and reapplying preserved both revisions and the strength override.

### Face, waist and leg contour qualification

The contour compiler chooses an anatomical axis from current face-mesh or pose evidence and accepts operator-verified points on the visible edge. It narrows lower cheeks and jaw against the eye-to-chin axis, the waist against the shoulder-to-hip axis, and a selected thigh or lower leg against its joint axis. It keeps expression landmarks, shoulders and hips, or visible leg joints pinned as applicable. Limb overlap, uncertain axes and interference from other subjects trigger review. The compiler writes normal liquify strokes with the subject, analysis, axis and measurement points. Its preflight samples the forward contour implied by the accepted inverse field before committing. The stored upper-arm geometry and report retain their existing JSON representation.

Sequential reshapes can use disjoint regions in the same native revision. Manual selections can be authored on the chosen nonlinear stage with the `stage` index. A mask combined or refined there must have input masks on that same nonlinear grid. Model regions retain their analysis-stage coordinates. This keeps the second reshape tied to its own reviewed canvas while preserving the first edit in the revision chain.

The real-photo validation measured both the inverse field and the visible edge change in native before/after rasters. The raster estimates use the median of nearby scan lines across the observed edge. Reported changes are per contour point. Every listed operation had zero measured anchor motion, no invalid interpolation footprints and no invalid cells.

| Fixture and edit | Measured field | Raster edge estimate | Unchanged protected pixels |
| --- | ---: | ---: | ---: |
| Marina 7891, both lower cheeks | 5.50 px per side | 5.25 px per side | 22,500 |
| Marina 5176, both sides of the waist | 8.00 px per side | 8.00 px per side | 112,800 |
| Marina 7891, left thigh after face reshape | 7.00 px | 7.00 px | 33,600 |
| Lucy Hassell, left lower leg | 4.50 px | 4.25 px | 14,000 |

A leg request without confirmed laterality and off-contour face and waist requests left the current revision unchanged. Halving thigh strength measured about 3.5 px and undo and redo returned the exact saved revision IDs. [Fixture attribution](../spikes/retouch/r4-fixtures.json)

A separate operator used only the product guide, Photo Retoucher skill, CLI schemas and rendered evidence in a fresh project. On Marina 5308 the operator reviewed 33 spot proposals, chose one for repair, matched shoulder color to a named swatch, dodged a local cheek region and reshaped a visible side of the waist by 5.50 px. The stripe of fabric, pool line and chin-mark sample crops matched byte for byte. An identical request returned the existing reshape receipt. Undo, redo and reopen reproduced the pinned native comparison, and export delivered a 4,000 × 6,000 sRGB JPEG. Project validation checked four original sources and eight revisions.

## External preparations and patches

Schema 8 stores external preparation and candidate records in SQLite. An immutable preparation pins the imported source, revision, processing-stage key and crop. The project writes the public manifest and checksummed image, mask and reference files under `external/<preparation-id>/`. Paths are relative so projects can be moved. Separate premultiplied linear Rec.2020 RGBA32F files preserve the exact input crop and each imported candidate after orientation and ICC conversion. These files are little-endian, row-major and independent of the original external file or program.

An `external_patch` adjustment refers to a preparation and candidate. The graph stores its editable masks, opacity, operation strength, translation and restoration. Candidate content and placement describe how imported pixel coordinates map to the operation's native stage. The renderer constrains every write to the intersecting patch coverage, exclusions and protections. Zero coverage takes the unchanged pixel path before output resizing, conversion or lossy encoding. Gradient blending holds pixels outside the support fixed. Restoration reads the saved float input. Rendering, reopening and export use local project files.

## R7 photographic quality benchmark

The [fixture manifest](../spikes/benchmark/corpus.json) pins 34 photographic originals by SHA-256 with their creator or source archive, original URL, and license. It includes 24 and 45 MP portraits, studio and outdoor light, varied skin tones, fine and textured hair, makeup and jewelry, full figures, overlapping subjects, JPEG and PNG, and nine RAW formats. The RAW photographs exercise camera development on real scene detail. The JPEG and PNG photographs supply the portrait cases. Keep source photos, models, benchmark projects and generated images under `target/` or another directory outside Git. If you distribute evidence, retain the fixture attribution, identify your edits, and follow the source license's terms for derivative images.

[Case recipes](../spikes/benchmark/cases.json) give the source, native rectangle, edit intent, operation parameters, and target and protection regions. The runner also uses the [R3 hand-traced masks](../spikes/vision/r3-references.json) and R3's IoU, leakage and boundary-F calculation. IoU measures overlap divided by the combined area of the prediction and trace. Boundary F measures how well the edges line up within the given tolerance. The guide radius and boundary tolerances are in original source pixels. The two newer hair traces describe visible coarse boundaries. They include ambiguity at individual strands and are suitable for comparing runs against the same trace.

### Run and compare

Use the [Apple Silicon vision setup](PRODUCT.md#analyze-subjects-on-apple-silicon), RawTherapee 5.13 as described in [RAW development](PRODUCT.md#develop-camera-raw), ImageMagick 7 with 16-bit support, and Python 3.12 with Pillow 12.2.0 and NumPy 2.5.5. The latter two packages also support the R3 validation script. For a release replay, build the CLI from tag `v0.3.0` at `67ef340a640098bd3e95cfae783d406250ae9090`. Build the vision worker from the same source and use the pinned CPU models. Run the benchmark script from a checkout that contains R7. A detached worktree lets you build the release without moving your current branch.

```sh
release_src=target/r7-release-source
git worktree add --detach "$release_src" v0.3.0
cargo build --release --locked --manifest-path "$release_src/Cargo.toml"

uv pip install --python target/r3-vision-venv/bin/python \
  'pillow==12.2.0' 'numpy==2.5.5'
benchmark_python=target/r3-vision-venv/bin/python
benchmark=spikes/benchmark/benchmark.py
release_cli=$release_src/target/release/openretouch

"$benchmark_python" "$benchmark" list
"$benchmark_python" "$benchmark" fetch target/r7-fixtures
"$benchmark_python" "$benchmark" run \
  --cli "$release_cli" --engine-commit "$(git rev-parse 'v0.3.0^{commit}')" \
  --fixtures target/r7-fixtures --vision-config target/r7-vision.json \
  --output target/r7-release-replay
"$benchmark_python" "$benchmark" compare target/r7-release-replay/results.json \
  --output target/r7-release-replay-comparison.json
```

Set `OPENRETOUCH_RAWTHERAPEE` if RawTherapee is outside its usual install location. The vision JSON follows the existing [vision-config contract](PRODUCT.md#analyze-subjects-on-apple-silicon). Relative runtime paths in that JSON resolve from its directory. Add repeatable `--case NAME` flags for a focused run. Add `--fetch` to fill missing fixture files as part of a run. A corrupt local original fails verification and is left in place for inspection.

```sh
"$benchmark_python" "$benchmark" run --cli "$release_cli" \
  --fixtures target/r7-fixtures --case heal-auto --case external-patch \
  --output target/r7-repair-replay
"$benchmark_python" "$benchmark" compare target/r7-repair-replay/results.json \
  --output target/r7-repair-comparison.json
```

The checked-in [v0.3.0 results](../spikes/benchmark/baseline-v0.3.0.json) are the original comparison point. Each run and comparison writes to a new path. Compare uses that file by default and resolves input compatibility from the case recipe, source checksum and measurement protocol. A partial run leaves the remaining checks unevaluated in the comparison. Use a new baseline filename and an explicit `--baseline` if a future suite needs an additional reference point.

A tolerance file can adjust the threshold for labeling numerical deltas. For example, the following file sets a general mask tolerance and gives the neck case its own. Case overrides take precedence, and the threshold is the greater of the absolute tolerance and the baseline magnitude times the relative tolerance. A newly failed fixed check still appears as a regression.

```json
{
  "metrics": {"refined_iou": {"absolute": 0.005}},
  "cases": {"mask-neck": {"refined_iou": {"absolute": 0.01}}}
}
```

Run writes the results it could collect and returns a nonzero exit status when a case or corpus check fails, is unsupported, or could not run. The five known quality misses make a v0.3.0 replay exit nonzero even when every case runs. Compare returns nonzero for a new regression, including loss of support for a case that ran at baseline and missed a quality check. Inspect both the case status and its individual checks. A case can meet its fixed quality and correctness bounds while an individual timing check exceeds tolerance.

For a focused timing replay, include the cases that previously ran on the same photo. For example, add both `--case export-45mp` and `--case mask-lips` to match the original warmup for `mask-lips`. The runner executes the export first. A replay with only `--case mask-lips` can compare its mask measurements while its timings are marked `unevaluated`. The case record stores this order in `timing_predecessors`. Compare also checks each preceding case’s refinement recipe and recorded semantic exposure or hard-protection renders. For older results, compare uses available numbered CLI receipts to recover the order.

### Read the evidence

Start with `cases-contact.jpg` and `corpus-contact.jpg`. Open a case's `native-before.png` and `native-after.png` at 100% for 16-bit source pixels. `native-pair.png` is the same rectangle side by side in 8-bit for viewing. In `regions.png`, green marks the intended support and red marks hard protection. The difference map for edits applies the same gain to every case. Semantic difference images show over-coverage in red, agreement in green, and misses in blue. Donor rankings, frequency bands, and deformation grids are included where the CLI supplies them. Paths in `results.json` are relative to the captured output directory, identified by `evidence_root` relative to the repository. Case and CLI receipts pin source and photo IDs, revision IDs, operation IDs, mask IDs and the native crop. Check the evidence SHA-256 before using images copied from another run.

- **Correctness checks** include exact 16-bit equality in the sampled hard protections and around the intended support, revision preservation for rejected reshapes, valid warp samples, and byte-identical repeat export. Every declared hard-protection mask must cover at least one pixel in the sampled ROI. The ROI surrounds the edit. The separate renderer report checks whether its reported changed bounds fit inside that ROI. Geometry reports requested versus achieved displacement and anchor motion. A scanline comparison independently estimates the rendered horizontal shift where the local texture supports it.
- **Quality indicators** include coarse and refined mask IoU, leakage and boundary F, mean OKLab chroma change in the target, chroma distance to the pinned skin sample, linear luminance, clipping, and fine-texture amplitude. Texture retention is the ratio of mean absolute four-neighbor linear-luminance Laplacians. Donor correlation compares two local high-frequency neighborhoods and can flag a copied pattern. The boundary metric is the 95th percentile of the change in luminance step across neighboring pixels that cross the intended support edge. For flyaways the contrast compares the traced center with two nearby side bands. These are local indicators to inspect alongside the photographic evidence.
- **Performance measurements** record CLI wall time and peak RSS, worker-reported inference breakdown and peak memory, mask resolve and guided refinement, retouch and audit commands, native crops, and full 16-bit PNG exports. The runner records machines, operating systems, tool versions, binary and model identities, and resource settings. A cold render starts with an empty OpenRetouch disk cache. The OS file cache is left in its normal state. The warm crop runs with a 64 MiB renderer budget and is checked against the same crop from the full export. Times include CLI and encoding overhead and are single samples. Compare only labels performance improvements or regressions under matching host and execution conditions.
- **Visual assessment** covers makeup, texture, fine strands, repeated donor patterns, patch transitions, and contour or background changes in the images. The numerical results leave this open for review. An excellent number on one indicator can accompany a visible artifact in the same ROI.

### v0.3.0 observations

The release run executed all 36 cases. Thirty-one met their fixed checks. Five missed a quality check, and their results retain the measured values and evidence paths.

- The two hair-boundary cases finished at boundary F of 0.264 for curls and 0.418 for red flyaways. Guided refinement helped the left-person outline from 0.466 to 0.552 and reduced the lip boundary result from 0.819 to 0.750. Inspect the overlays before relying on a refined mask at fine boundaries.
- The two skin-smoothing recipes increased the fine-texture measure by 6.8% and 6.3%, respectively. The native bride comparison shows a subtle change and the sampled protections stayed exact. The texture result flags a missed smoothing target.
- The narrow neck inpaint reduced strand contrast from 0.01115 to 0.00018. At the cheek boundary, point-donor healing left a faint line and changed the traced contrast from 0.00220 dark to 0.00530 bright. The absolute contrast check exposes that reversal.
- Neck color matching reduced the measured chroma distance from 0.0213 to 0.0084. Its hard-edged recipe left a visible oval transition. The 18-pixel feather softened that transition and reduced the distance to 0.0105. Automatic forehead healing reduced spot contrast from 0.0401 to 0.0209 and registered a 0.998 correlation with the donor detail, which flags how closely the repair copied its source texture.
- The feathered external patch left all 4,400 sampled protected pixels and 322,122 sampled pixels outside the target unchanged. All four contour edits met their fixed displacement and protected-pixel checks.

The capture used an Apple M1 Max with 32 GiB RAM and macOS 27.0.1. Both full exports were byte-identical across cold and warm runs, and the warm native crops matched their corresponding full-export pixels.

| Workload | Cold full export | Cold peak RSS | Warm full export | Warm 512 × 512 crop |
| --- | ---: | ---: | ---: | ---: |
| 24 MP | 2.83 s | 1.53 GiB | 1.14 s | 0.31 s |
| 45 MP | 10.67 s | 2.79 GiB | 2.28 s | 0.53 s |

The 45 MP cold crop took 10.97 s, close to the full export time. The warm crop used 20.9 MiB peak RSS. The largest measured cost in this workload was preparing the uncached image stages, which affected the small first crop as well as full export.

### Verification after the comparison fixes

The December 1, 2026 full replay verified all 34 fixture checksums and ran all 36 cases. Every previously recorded quality and correctness value matched. The same five cases missed their quality thresholds, and all 29 new per-mask coverage checks passed. Focused checks also confirmed that loss of vision support fails comparison and that a different cache warmup leaves timing checks unevaluated.

The full comparison flagged 20 timing checks over tolerance, mostly in vision, with matching CLI and vision-worker checksums and recorded settings. Several checks share an inference result from the same photo. For example, the SAM encoder measurement went from 1.095 s to 1.467 s for the analysis shared by the lips, neck, and face cases. Check the individual timing results before counting how many operations slowed down. Repeat the timing comparison with the same workload order when a release decision depends on the result.

Run `"$benchmark_python" -m unittest discover -s spikes/benchmark` to check the benchmark logic. Use the full replay to verify image results and timings. For prompted subjects, hard protections, and preset synchronization, run the validator in [R3 vision and mask validation](#r3-vision-and-mask-validation).

## R8 native mask refinement

R8 reuses every R7 case, source checksum, reference outline, and fixed quality floor. Its optional benchmark mode substitutes the corresponding boundary profile for the 24-pixel guided pass. The original R7 mode remains the default. To compare the two modes, use the same environment and fixture inputs described above.

```sh
benchmark_python=target/r3-vision-venv/bin/python
benchmark=spikes/benchmark/benchmark.py
"$benchmark_python" "$benchmark" run --cli target/release/openretouch \
  --fixtures target/r7-fixtures --vision-config target/r7-vision.json \
  --mask-refinement boundary --semantic-edits --output target/r8-current
"$benchmark_python" "$benchmark" compare target/r8-current/results.json \
  --output target/r8-comparison.json
```

Replay the release binary with `--semantic-edits` to compare the extra measurements against the legacy guided mode. The probe applies +0.5 EV through the refined mask and measures the mean OKLab change inside and outside the reference trace. It also measures missing coverage and soft leakage. In the lip case a second edit uses the refined mask as hard protection. The runner counts changed hard-protected pixels, reference pixels protected and non-reference pixels blocked.

Each semantic case records an unscaled 16-bit `native-after.png`, a `native-edit-pair.png` for viewing, and a difference image. The lip case also saves `native-protected.png`. The immutable R7 comparison uses `guided_seconds` and `guided_peak_rss_bytes`. The R8 command records the corresponding `boundary_refinement_seconds` and `boundary_refinement_peak_rss_bytes`. Compare these two phases with matching workloads. The underlying inference has its own wall time, encoder and decoder duration, and peak worker RSS.

### December 1, 2026 results

The Apple M1 Max replay used the same R7 settings and verified all 34 fixture checksums. All 36 cases ran. The same five cases missed their fixed bounds, including both automatic hair-boundary cases. The other 31 passed. Both people in the paired portrait had the same measured scores and zero pixels of overlap at the 50% threshold in both runs. The cropped rear face still returned an explicit review state. The R3 validator also passed frontal laterality confirmation, prompted subject isolation, hard protection, preset synchronization, and frozen rendering.

| Region | IoU R7 → R8 | Dice R7 → R8 | Boundary F R7 → R8 | Thresholded leakage R7 → R8 |
| --- | ---: | ---: | ---: | ---: |
| Lips | 0.8853 → 0.9179 | 0.9392 → 0.9572 | 0.7499 → 0.8362 | 1.51% → 2.81% |
| Neck | 0.8708 → 0.8703 | 0.9309 → 0.9306 | 0.4952 → 0.5064 | 6.92% → 6.63% |
| Face | 0.8075 → 0.8082 | 0.8935 → 0.8940 | 0.1156 → 0.1194 | 7.32% → 6.96% |
| Curls | 0.7698 → 0.7674 | 0.8699 → 0.8684 | 0.2644 → 0.2900 | 7.88% → 7.94% |
| Red flyaways | 0.6566 → 0.6532 | 0.7927 → 0.7902 | 0.4182 → 0.4390 | 1.02% → 1.03% |
| Short hair | 0.5433 → 0.5647 | 0.7041 → 0.7218 | 0.3711 → 0.3543 | 8.02% → 8.37% |
| Suit | 0.9579 → 0.9582 | 0.9785 → 0.9786 | 0.4040 → 0.4246 | 1.01% → 1.04% |
| Rear garment | 0.9806 → 0.9804 | 0.9902 → 0.9901 | 0.6728 → 0.6810 | 1.01% → 1.07% |
| Left person | 0.8592 → 0.8592 | 0.9243 → 0.9243 | 0.5516 → 0.5516 | 4.99% → 4.99% |
| Right person | 0.9249 → 0.9249 | 0.9610 → 0.9610 | 0.7276 → 0.7276 | 1.63% → 1.63% |

The lip edit reduced the mean color change outside the trace from 0.002844 to 0.001977 in OKLab. Missing traced lip area fell from 10.25% to 5.71%, and soft coverage leakage fell from 9.59% to 6.68%. Hard protection covered 94.29% of the traced lips, up from 89.75%. It blocked 1.33% of the rest of the measured crop, up from 0.68%. Every sampled hard-protected pixel was bit-exact in both renders. The short-hair outline and lip thresholded leakage exceeded the comparison's regression tolerances. The neck outline improved and the mean color change outside its trace rose from 0.001820 to 0.001911.

For the five 45 MP masks, peak refinement RSS fell from about 2.04 GiB to 1.03–1.05 GiB. The lip, neck, face, and short-hair refinements went from 1.51–1.65 s to 0.98–1.26 s. The clothing blend took 2.82 s on the suit and 0.39 s on the rear garment, up from 1.98 s and 0.24 s. Cold worker time across the semantic photos was 2.18–2.30 s with 0.98–1.01 GiB peak RSS. Landmark timing exceeded the original tolerance for five photographs. A fresh replay of the identical R7 binary also recorded higher landmark times than the original capture. These are single runs with the same worker and models. The direct timings above are descriptive for cases whose preceding workloads differ. The comparison marks those cases unevaluated for performance.

A local OpenCV graph-cut pilot used two iterations for all three hair images. It fixed foreground more than nine pixels inside the coarse mask and background more than 24 pixels outside it. Its curls result had more thresholded leakage than either automatic workflow. In the red-flyaway case, the externally corrected 16-bit crop reached 0.5179 boundary F and 0.6810 IoU after reintegration. The saved coverage survived a subsequent refinement pass exactly. The native exposure probe on that crop changed pixels outside the trace by a mean of 0.000781 OKLab, compared with 0.000755 in R7. The correction demonstrates the external mask workflow. Automatic strand recovery, individual fingers, wider shoulder and arm coverage, and strongly occluded or overlapping subjects still need photographic qualification.

### Verification after the R8 review fixes

The post-fix replay verified all 34 fixture checksums and ran all 36 cases. All 600 quality and correctness measurements matched the earlier R8 run. The direct comparison found no timing regressions. Of the 404 PNG evidence files, 403 matched byte for byte. The external-patch candidate had identical pixels and differed only in ImageMagick timestamps.

The run passed 31 cases and still returned exit status 1 for five existing quality misses. `mask-afro-boundary` and `mask-red-flyaway-boundary` missed the boundary F floor. `skin-smooth` and `makeup-protected-smoothing` missed texture retention. `boundary-flyaway` missed the strand contrast check.

The regression tests cover verified-region locks in combined masks and the 64 MiB memory limit. The full-image refinement exceeds that limit when the guide, masks, and working tile are counted together. The cropped request fits. The workspace tests, benchmark tests, R3 vision validator, and documented selection and external-edit examples passed.

To check a follow-up for regressions, compare two R8 runs made with the same case order and options. Use the immutable R7 baseline for the original quality comparison.

```sh
"$benchmark_python" "$benchmark" compare target/r8-current/results.json \
  --baseline target/r8-previous/results.json --output target/r8-regression-comparison.json
```


## R9 batch visual review

Review pins the visible revision of each selected photo. Its SQLite connection is read-only and creates no render jobs. The existing stage renderer supplies the native input. The photographic edit, retouch patch and external compositor use the same kernels as an ordinary render. External weights include feathering, opacity, candidate alpha and restoration. Retouch coverage is the existing effect view's recorded ink. Finding regions use the input grid and map back to orientation-corrected source pixels wherever the mapping is available.

For local edits, review compares changes with the effective weight and independent region references. When an intent reference is unavailable, it looks for a change across a strong input edge along a fractional mask transition. Those hints have low priority. It measures missed coverage against declared intent only after finding visibly treated samples within that intent. Protection and exclusion masks suppress intentional coverage gaps. Patch seams use excess channel step across the blend boundary, adapting the R7 boundary measurement to detect local changes. Small translations compare native luminance gradients over the patch boundary and report signed source offsets. Neighborhoods with too little usable texture are unevaluated. Texture loss uses R7's four-neighbor luminance Laplacian. Repair diagnostics combine existing donor information with the boundary measurement. Geometric deformation uses the renderer's warp diagnostics.

The native scan uses a deterministic stride for larger areas. It reports the number of observed samples and the stride. Findings group neighboring observations and keep large regions in bounded sections for inspection. Priority combines magnitude, sampled extent and context such as an excluded surface or a consistent gradient match. Review emits no confidence percentages. It can miss small effects, light makeup and hair details, long-range structural misalignment, and problems that arise from several individually plausible operations. The patch shift search covers up to four native pixels per axis.

Checksums protect disposable records under `review-cache-v1/`. Keys include the diagnostic version, photo, operation UUID, input and output stage keys, and declared mask asset digests. Revisions with the same operation and prefix can share measurements. An edited prefix invalidates its downstream scans. A source ROI filters findings after analysis and requires a mapped intersection. The scan can still check the operation's full support. Artifacts add the original and final stage keys and evidence configuration to their cache identity. Review verifies persisted pins and streams mask assets for checksum verification before reusing measurements. Evidence also verifies dependencies of later edits before reusing the final panel. Deleting disposable records can force a repeat scan. Review artifacts created by `review inspect` default to `review-artifacts-v1/`.

Masked detail review budgets the live input, output, weights and blur buffer at 52 bytes per operation-grid pixel. Evidence also budgets space for the comparison sheet and native crops.

Artifact panels share the operation grid. Native evidence preserves operation pixels. The original and final panels use exact native crops when the grids differ only by integer translation. Supported projective and lens mappings align the original where possible. Rotation or perspective after the operation can require resampling the final panel. If a nonlinear retouch warp prevents verified correspondence, review identifies the unavailable mapping or panel. Every generated file has a checksum, and crop panels include pixel bounds even when source mapping is unavailable.

### Controlled validation

Use the [R7 fixture setup](#r7-photographic-quality-benchmark) and the existing checksummed corpus.

```sh
cargo build --release --workspace --locked
python3 spikes/benchmark/review.py --cli target/release/openretouch \
  --fixtures target/r7-fixtures --output target/r9-review
```

Pass `--r7-replay TARGET/results.json` to also review the edited revisions pinned by a completed R7 or R8 benchmark run. The replay records check status and findings for those edits.

The production photos from the original defect reports were unavailable. The controlled cases use Bject's Marina portraits for a shoulder next to a bright post and an incomplete neck correction, and Eddy Van 3000's red-haired portrait for boundary seams and a deliberate shift. The clean controls use comparable edits on the same sources. The fixture manifest records each license, attribution and original URL. [R7 corpus and licenses](../spikes/benchmark/corpus.json)

The eight-photo review-v2 run on an Apple M1 Max found all five inserted defects in the first 12 results. The shifted patch's secondary seam appeared at rank 13. All six expected issue labels were localized, and the three clean controls produced zero findings. The wall leak included pixels with full effective coverage. The patch check found a reference offset of −3 pixels horizontally and +2 vertically, consistent with the injected shift. The top 12 source regions covered 396,665 of 131,808,174 source pixels across the batch, or 0.30%. This uses crop area as a proxy for search effort. No human review time was measured.

| Inspection on the controlled batch | Wall time | PNG volume |
| --- | ---: | ---: |
| Eight full previews at 1,200 pixels | 6.25 s | 16.80 MB |
| Ordinary eight-photo contact sheet | 1.60 s | 1.47 MB |
| Review measurements with warm render cache | 2.91 s | 0 MB |
| Verify inputs and reuse cached measurements | 1.10 s | 0 MB |
| Twelve native comparisons and the review contact sheet with cached measurements | 3.07 s | 11.66 MB |
| Verify inputs and reuse measurements, comparisons and contact sheet | 1.11 s | 0 MB new |
| Recheck after correcting the shoulder | 1.46 s | 0 MB |

The recheck discarded the obsolete shoulder findings, recomputed its changed operation and reused all seven other scans. R9 also reviewed 35 pinned revisions from the photographic corpus and returned three suspected findings, 186 low-priority uncertain hints and zero confirmed violations. The controlled cases supply the ground truth for detection and false-positive measurements.

### Verification after the R9 fixes

The full replay with R8 settings verified all 34 fixture checksums and completed all 36 cases. All 600 quality and correctness measurements matched the pre-fix replay, along with the pixels of all 438 PNGs. The same five cases missed their existing thresholds. Both automatic hair-boundary cases missed the boundary F floor. The two smoothing cases missed texture retention, and the boundary flyaway case missed strand contrast.

The full comparison flagged one sharpening render at 1.177 s against the saved 0.927 s baseline. Five alternating pairs on the same fixture produced median times of 1.160 s with an archived pre-fix R9 binary and 1.128 s with the fixed binary. The targeted measurements stayed within the benchmark's timing tolerance.

The CLI regressions cover cached scans with missing or corrupt masks, a final evidence panel with a missing later patch, masked detail at the memory limit, overlapping intent references, and source ROI filtering after Liquify. The workspace tests, benchmark tests, R3 vision validator and six documented workflows also passed.

## R11 skin harmonization

The `harmonize_v2` correction runs in the existing source-grid skin retouch pass. Earlier correction tags continue to identify their original operators. The renderer takes bounded samples from the working image and previously verified coverage. The reference profile records OKLab L and exposure-normalized a/L and b/L percentiles within three brightness bands. It omits translucent pixels, very dark pixels and near-specular samples, then discards chromatic outliers around each band's median. A saved profile can be used without reopening its source. The caller selects clean swatches, including masks that exclude makeup or accessories. When saving a swatch with an inline mask, sampling follows the covered, eligible pixels and thins the retained samples to keep memory bounded. A narrow mask can supply a reference even when it falls between full-image grid columns.

The edit combines spatial cell medians and a broader tonal estimate. A smooth, luminance-aware interpolation gives more weight to nearby cells lit similarly to the pixel. The renderer applies a bounded hue rotation and chroma offset to the original color, preserving fine local variation. A small color difference receives near-zero correction. Optional luminance correction uses a bounded exposure gain based on the reference midtones. By default the renderer restores the original linear Rec.2020 luminance after the OKLab edit. If luminance restoration takes the requested chromatic move past the limit, the renderer searches for the largest step within the limit. That lets the correction reach the limit smoothly across soft masks and changes in strength. To retain luminance and sRGB export headroom, it backs off along the linear RGB correction segment when a channel would move outside the allowed range. Pixels already outside the sRGB range can retain their original excursion. No new sampling support extends past the zero-coverage mask boundary or through hard protections.

The spatial grid and sampling buffers are bounded. An optional native-pixel distance field tapers the correction inside the reviewed mask and its protection holes. Other subjects require their own masks and references. The reference recipe survives in the graph after synchronization, with verified region mask IDs resolved per photo. Reapplying it from the same preset edition keeps the slot and per-photo overrides. Before reusing a scan, R9 verifies the target, exclusion, and protection mask files for every active harmonization reference. Downstream scans also check these files when a cached input raster would otherwise bypass them. This approach draws on [Capture One’s independent skin uniformity controls](https://support.captureone.com/hc/en-us/articles/360002596077-Color-Editor-Skin-Tone), [its same-region normalization workflow](https://support.captureone.com/hc/en-us/articles/360002597998-The-Normalize-tool-overview), and [the W3C definition of OKLab](https://www.w3.org/TR/2024/CRD-css-color-4-20240213/#ok-lab).

### Replay the photographic comparison

Build the current CLI in release mode. Use the v0.3.0 reference CLI and checksummed originals from the [R7 instructions](#r7-photographic-quality-benchmark). Supply a local vision configuration to exercise per-photo R8 mask refinement, R9 review and R10 style integration on two additional bindings.

```sh
"$benchmark_python" spikes/benchmark/validate_harmonization.py \
  --baseline /path/to/v0.3.0/openretouch --cli target/release/openretouch \
  --fixtures target/r7-fixtures --vision-config target/r8-vision.json \
  --output target/r11-photo-validation
```

R7's two pinned neck recipes keep their original strength, reference, protection, target and feather settings. The added cases compare R7's uniform reference match with R11 on authored masks around the chest, shoulder and upper arm, cheek redness, mixed light, makeup and jewelry, a portrait with two people, and a balanced patch of freckled skin. R7's operator uses the first authored swatch. R11 can also use the additional swatches and their assigned tones. For each case the runner saves full-image context, native before/after pixels, mask and color-change maps, reference distributions, protected and out-of-mask pixel counts, and timing and peak RSS for the first edited crop with a warm input stage. The color-distance score uses the average of the authored swatches. Use it alongside the images because the intended correction under mixed light can differ across tonal bands. The runner requires measurable movement on correction cases and a minimum reduction in swatch distance on the two pinned neck cases. Mixed light has its own upper bound on color movement, and the balanced control allows zero movement.

### Measured results

The focused replay of the two R7 neck cases matched the immutable baseline within tolerance for all 44 evaluated checks. The two legacy `chroma_match` recipes also matched the R7 release pixel for pixel at 16-bit output with the current CLI.

| Case | Original color distance to swatches | R7 final distance | R11 final distance | Boundary color step, R7 → R11 |
| --- | ---: | ---: | ---: | ---: |
| Neck with hard mask | 0.02131 | 0.00839 | 0.01313 | 0.013138 → 0.000033 |
| Neck with 18 px feather | 0.01983 | 0.01052 | 0.01328 | 0.003454 → 0.000028 |
| Chest in directional light | 0.01533 | 0.00569 | 0.01102 | 0.010006 → 0.000007 |
| Shoulder and upper arm | 0.01753 | 0.00287 | 0.01095 | 0.015802 → 0.000006 |
| Mixed light | 0.01045 | 0.01779 | 0.01196 | 0.007652 → 0.000010 |
| Balanced freckles | 0.00111 | 0.00103 | 0.00074 | 0.000412 → 0.000005 |

The boundary measure is the 95th percentile of the change in the OKLab chromatic step across the authored target and protection edges. Native review showed that the hard neck oval was markedly reduced, and that the warmth and shadow structure of the mixed-light portrait held. The color changes were subtle at full-image scale. R7 finished closer to the swatch average in six of the nine cases. R11 reduced the original mismatch in eight cases and retained a slightly larger distance than the original under mixed light, where the single average combines two deliberately different lighting zones.

R11 changed zero of the 2,531,667 sampled hard-protected pixels and zero sampled pixels outside the masks. No new sRGB clipping was measured at 16-bit output. The directional chest case had 45 newly clipped highlights in R7. Across the nine cases, mean working luminance drift stayed below 0.000000017. Fine luminance texture differed by less than 0.003% from the source. The width of the central chromatic distribution was 79%–105% of the source width, depending on the edit. The balanced control's mean chromatic change was 0.00038 OKLab.

The paired warm-input native crop measurements took a median 7.3% longer for R11, with up to 2.48 MiB more peak process RSS. These single runs on the same macOS 27.0.1 arm64 host include CLI and encoding time. A current-revision-only package retained the neck reference masks and reproduced the restored crop exactly.

The final two-photo style run used separately bound masks and cheek references, R8 boundaries, and hard hair, clothing and accessory protections. Reducing group strength reduced the measured color change on both photos. Zero strength reproduced the native originals exactly. Reapplication kept the existing revisions, including a photo-local operation override, with the vision worker offline. R9 reported no sampled hard-protection or outside-mask changes. It still flagged incomplete coverage near a loose-hair boundary and a protected shoulder transition. The native panels show that some stray strands fall within partial skin coverage, so complex overlaps still need a reviewed mask.

### Verification after the review fixes

The workspace passed 80 Rust tests and 17 Python benchmark tests, including regressions for a smooth chroma limit, missing or corrupt reference masks, narrow masked swatches, and a benchmark that rejects an ineffective correction. The nine R11 photo cases and two-photo style check passed again. All 36 rendered crops and evidence PNGs examined in the rerun matched the previous post-fix run byte for byte. The standalone R9 review and R10 style suites also passed, with eight cases and eight portraits respectively.

The full R7 replay verified all 34 fixture checksums. It passed 31 of 36 cases and reproduced the five [documented quality misses](#verification-after-the-r8-review-fixes). The historical v0.3.0 comparison flagged 11 vision timing measurements, all of which were also above the historical tolerances when replayed with the installed v0.7.0 CLI.

The matched v0.7.0 comparison flagged landmark and total worker time on the red-flyaway case. Across three alternating pairs using the same fixture, worker and settings, median landmark time was 762 ms on v0.7.0 and 760 ms on the fixed build. Median total worker time was 2,269 ms and 2,265 ms respectively. Replay this comparison with the [R7 benchmark runner](#run-and-compare) and `--case mask-red-flyaway-boundary`, using a fresh output directory for each run.


## R12 adaptive skin texture

`frequency_v2` and `skin.refine_texture_v2` share the native-grid retouch pass and its effective coverage. The explicit operation tags identify the new algorithm in history and render cache keys. The existing frequency, skin and exposure tags retain their renderer. Texture operations use the same semantic mask and style-strength plumbing as spatial skin harmonization.

The edge-aware, undecimated filter uses increasing sparse steps guided by the original OKLab values. Each horizontal and vertical step checks the length of an unbroken path through the reviewed mask and guides. A stride cannot skip across a zero-coverage pixel, transparent pixel or strong edge. Tiled processing includes a halo large enough for the dependency radius and inward transition. The resulting bands at one pixel, the separation radius, the intermediate radius and the broad radius share the same sampling rules. The signed high band is the original minus the separation base. Before display encoding, the low and high bands recombine within `2 × f32::EPSILON × max(1, abs(input), abs(low))` per linear RGB channel. Neutral operations return the source pixels exactly.

Automatic radii use the short sides of the reviewed target and oriented image. Narrow support, local structure, lighting and detail change the contribution of each band. Smoothing and micro dodge and burn work on local luminance differences. Fine residual attenuation has a separate control. Contrast and recovery favor detail that survives the first filter and reduce the weight of isolated spikes and strong marks. The finest residual is a proxy for noise. A single exposure cannot reliably identify the source of every small feature, particularly JPEG ringing and lightly marked skin. Use reviewed protections for detail that must remain exact. The local EV cap and the existing skin-gamut limiter bound the correction. The normal texture edit preserves working RGB ratios at each pixel. An explicit low-band Oklab offset applies any authored color change.

Pinned recovery resolves the historical operation's input stage on the same photograph. The grid and deformation must match. Both texture recovery and historical clone or heal donors reject source prefixes that would render another historical revision. The engine compares normalized high-band luminance and adds eligible missing detail to the current input, with the current RGB proportions. The operation can render one additional historical raster. A current-revision-only package retains the source revision. R9 review checks the pinned prefix’s masks before scanning it or reusing an earlier scan. Proposal PNG and TIFF alpha store correction in units of the configured EV cap and can be imported through the existing mask tools. The texture-loss and over-retouch views share the R9 local texture measurement.

The design follows the practical separation of tone from texture used in [Adobe's frequency-separation workflow](https://www.adobe.com/products/photoshop/frequency-separation.html), [Capture One's dedicated smoothing and texture controls](https://support.captureone.com/hc/en-us/articles/27336176639133-Retouch-Face-Skin-tool), and [Retouch4me's localized dodge and burn](https://retouch4.me/docs/arams/en/retouching/natural-portrait/). The filter uses an edge-aware à trous decomposition in the spirit of [Hanika, Dammertz and Lensch](https://cg.ivd.kit.edu/publications/pubhanika/2011_atrous.pdf).

### Replay the native photo comparison

Build the current CLI in release mode. Use the checksummed R7 fixture originals and v0.3.0 binary from the [R7 instructions](#r7-photographic-quality-benchmark), plus the v0.8.0 release binary for the pre-R12 comparison.

```sh
"$benchmark_python" spikes/benchmark/validate_texture.py \
  --baseline /path/to/v0.3.0/openretouch --previous /path/to/v0.8.0/openretouch \
  --cli target/release/openretouch --fixtures target/r7-fixtures \
  --vision-config target/r8-vision.json --output target/r12-texture-validation
```

The R12 replay keeps the published masks and texture bounds for the two R7 smoothing cases and the frequency case. It adds a local forehead spot, close freckles, a directional chest and shoulder, heavy makeup and jewelry, a grainy mixed-light image, a 45 MP studio portrait with beard stubble, and a visually polished control. The known retouch history of the published control is unavailable. Native PNG crops preserve the 16-bit exports. The 1:1 contact strips show four versions at matched coordinates. Measurements include fine-band energy, a single-pixel residual, spot contrast, the broad lighting envelope, boundary step, normalized chroma, exact protected and outside-mask equality, time, and peak RSS. Band ratios are diagnostic and require comparison with the actual crops. The timing covers the first edited native crop after the input stage is warmed, including CLI and PNG encoding. The optional style run exercises two verified R8 mask bindings with the R11 color slot in place and confirms that strength changes and reapplication use the stored masks with the vision worker offline.


### Photographic results

The 11 paired cases used the same oriented originals and masks with v0.3.0, the pre-R12 v0.8.0 release, and R12. Both older releases produced identical native exports for the matched recipes. All three R12 replacements met the existing R7 frequency and texture bounds. The texture indicator is the four-neighbor luminance Laplacian relative to the input. The boundary value is the 95th percentile of the change in the linear-luminance step across target and protection edges.

| Case | Texture ratio, legacy → R12 | Boundary step, legacy → R12 |
| --- | ---: | ---: |
| Cheek pores | 1.0682 → 0.9927 | 0.002948 → 0.000140 |
| Makeup and jewelry | 1.0630 → 0.9892 | 0.001176 → 0.000055 |
| Frequency separation | 1.0312 → 1.0105 | 0.001541 → 0.000082 |
| Grainy mixed light | 1.0341 → 0.9963 | 0.002757 → 0.000102 |

The forehead spot's local contrast fell 35%, from 0.0423 to 0.0277 in linear luminance. Legacy tone-even reached 0.0269 on the same spot and raised the fine-texture indicator by 10.0%. R12 raised it by 2.9%. On the red-haired cheek, the local tonal-band energy was 86% of the input, compared with 97% in the legacy render. The visible result was subtle. The native crops retained visible pores, freckles, makeup, stubble, and directional shadows. In the grainy portrait, the single-pixel residual was 99.7% of the input, down from 102.2% in the legacy render. The polished control showed little visible movement.

Across the 11 cases, every sampled hard-protected pixel (1,751,125) and every sampled pixel outside the masks (22,849,568) matched at 16 bits. The new renders introduced zero clipped highlights. Exposure-normalized chroma drift stayed below 0.000004 OKLab. In the recovery proof, the fine-band amplitude went up 50% from the deliberately softened and separately graded input. It reached 93% of the grade-only reference, with normalized chroma drift of 0.000003 OKLab.

The median warm-input native crop took 3.3% less wall time than the v0.8.0 release. The largest peak RSS increase was 20.0 MiB. The chest case used about 193 MiB less peak RSS. The measurements are single warm-input crop samples including CLI and PNG encoding, on an Apple M1 Max running macOS 27.0.1.

The unchanged R7 replay ran all 36 cases and verified all 34 originals. It reproduced the five existing misses and found no new quality or correctness failures. Eleven vision timing checks exceeded the immutable baseline tolerance. All eleven also exceeded it on the pre-R12 release with the same vision worker and models.

The two-photo R8 style run applied separate saved regional masks with the R11 harmonization slot still active. Halving the shared style halved the measured luminance correction on both photos. With the vision worker offline, reapplication retained both revisions and a photo-local texture override. At zero strength the native renders matched the originals exactly. R9 review reported zero protected or outside-mask violations for the texture slots. The workspace passed all 85 Rust tests and all 17 Python benchmark tests.

## R15 constrained liquify

The existing retouch operation accepts liquify version 2. A saved version 1 operation still uses its original field builder, protection transition, validation bounds and bilinear sampler. New qualified anatomical commands compile into version 2 push strokes with ordinary stable stroke IDs. The graph format, coordinate system and R5 external patch protocol are shared with earlier versions.

A dense local inverse field fits the existing brush model. Each dab uses a compact transition with an even middle slope and eased ends. A conservative chamfer distance transform feathers toward hard, soft and attachment constraints, with a transition width derived from requested motion. This covers mask boundaries between the discrete search rays used in version 1. The solver composes ordered inverse fields and samples the raster once. A bounded cubic sampler uses only eligible taps with matching alpha and falls back to bilinear at a protection edge or transparency change. Zero-displacement pixels retain the original raster values. Distant brush regions are solved independently so backing off one draft field leaves other distant strokes intact.

Bilinear map cells are checked at all four corners. The determinant of a bilinear 2D map inside a cell is affine, so the corner bounds cover the cell. Nonpositive determinants, prohibited footprints and displacement limit violations require a new candidate field before publishing. The solver reports its validated scale per affected region. Principal stretches and the displacement gradient expose mathematically valid fields that need visual review. An explicit push reports its source control, requested destination, position after composition and residual in source pixels. Qualified semantic contours also record before and after extent relative to the anatomical axis. R9 uses these diagnostics for `geometric_deformation` findings.

A global moving least squares or elastic warp would add long-range influence and require extra constraints to enforce the existing hard mask and locality guarantees. The compact support field retains exact locality while accepting overlapping brush transitions and pinning subpixel structures. A source point or line pins the neighboring pixel centers so the interpolation of the inverse field is fixed along the constraint.

The contour proposal command samples the saved subject evidence along qualified anatomical axes. For the face it seeds from the mesh, since an instance mask can include hair over a cheek. Native OKLab edge contrast guides a small search around the seed. Each proposal retains its native ROI and conflict flags, and the caller chooses whether to submit any of the coordinates. Shape constraints stay independent of appearance. Confirmed sides and nearby limbs determine where silhouette qualification is appropriate.

The exposed-background view compares the original saved subject boundary with its inverse-mapped location. The overlay estimates where newly exposed background may warrant repair. The caller defines the repair ROI, strokes and protection at the new native stage. The exposure repair command qualifies the chosen support against the silhouette estimate and publishes a separate R13 inpaint operation if it can reconstruct at least part of the request from visible samples. This keeps the preceding successful warp independently editable. The R13 unresolved view marks skipped inpaint pixels.

### R15 validation

Run the [three-engine liquify comparison](../spikes/benchmark/validate_liquify.py) with the immutable R7 release at `67ef340a640098bd3e95cfae783d406250ae9090`, pre-R15 at `f8eecb3`, and the current version 2 build. Use the same build profile for each. The [R7 corpus](../spikes/benchmark/corpus.json) supplies the checksum-pinned native fixtures. The [profile photograph](https://commons.wikimedia.org/wiki/File:Woman_profile_portrait_(46363005514).jpg) by Pedro Ribeiro Simões is an additional CC BY 2.0 fixture. Save its original as `profile-simoes.jpg` in the fixture directory.

```sh
python3 spikes/benchmark/validate_liquify.py \
  --r7 /path/to/r7/openretouch --pre-r15 /path/to/pre-r15/openretouch \
  --r15 target/release/openretouch --photos /path/to/fixtures \
  --output target/r15-native-validation
```

The harness applies matched authored controls to all three engines. It saves unscaled 16-bit crops, 1:1 comparison panels, diagnostic overlays and file hashes. Reported timings are wall time and peak RSS for cold native renders, including source decoding and encoding. Native edge shift registers local RGB gradients on neighboring scan lines. The local high-frequency ratio includes the effect of geometry and resampling. The synthetic translation test separately compares interpolation with known samples from an analytic pattern. The manual comparison runs without a vision worker. Use the unchanged R7 benchmark with the pinned Apple Silicon worker to replay landmark-dependent recipes.

The Linux release-build replay exercised nine licensed photographs and two synthetic grids. Every R15 result had zero invalid samples, folded cells, changed hard-protected pixels, or changed pixels outside the authored support. The native edge registration on the photographs was within 0.125 px of every request. The 24 MP cheek crop rendered byte-identically to pre-R15 when replayed as version 1.

| Authored manual case | Requested → native edge motion in px | Pre-R15 → R15 Jacobian range |
| --- | --- | --- |
| 24 MP cheeks with overlapping hair | 5.5 → 5.625 and 5.5 → 5.5 | 0.726–1.296 → 0.707–1.249 |
| 24 MP waist | 8.0 → 8.0 on both sides | 0.844–1.156 → 0.865–1.135 |
| Calf with motion blur | 4.5 → 4.375 | 0.843–1.157 → 0.864–1.136 |
| 24 MP seated upper arm | 8.0 → 8.0 | 0.564–1.186 → 0.542–1.161 |
| 45 MP hair boundary | 5.0 → 5.0 | 0.870–1.130 → 0.887–1.113 |
| Side profile next to a jacket | 3.5 → 3.625 | 0.779–1.221 → 0.810–1.190 |
| Protected-line grid | 7.5 → 0.125 | Rejected → 0.348–1.408 |

The native cheek and calf crops retained stronger local horizontal detail. The seated upper-arm result had more compression at its tightest cell and less peak expansion. The protected-line grid reports a 7.03 px error at the explicit control, and the protected band stays exact. A synthetic test verifies zero movement along an authored line and byte-exact rendering of a disjoint stroke when its neighbor is changed. Another test compares both samplers against a known fractional translation.

Cold 24 MP native crops had median wall times of 1.72 s in R7, 0.93 s before R15 and 0.82 s in R15 across four cases. Median peak RSS was 471, 472 and 472 MiB respectively. The two 45 MP crops had median times of 7.52, 7.29 and 7.48 s and about 880 MiB median peak RSS across the three builds. These single-run measurements include decoding and PNG encoding and reflect the test host.

The unchanged R7 runner passed all 38 fixed checks across the seven selected cases that could run on Linux. Five landmark-dependent reshape cases remain unevaluated because the qualified vision runtime requires Apple Silicon. A synthetic saved-subject project exercises contour proposals, qualification and the R13 exposure repair end to end. A separate geometry test checks measured cross-section width. Photographic qualification of those semantic paths remains open.

## R16 photographic rendering

Photographic and localized version 2 operations keep their algorithm version in the existing stage identity. Missing versions deserialize to version 1. Explicit upgrades create a new revision. Style capture, masked preset binding and synchronization carry the stored version and effective strength. R11 harmonization, R12 texture refinement and R13 repair remain separate graph operations.

Tone rendering composes monotonic linear-luminance gain maps around a middle-gray pivot and applies an optional rational shoulder with a continuous first derivative. RGB ratios carry the resulting luminance changes. Master and per-channel curves use shape-preserving cubic interpolation. Color uses OKLab chroma relative to lightness and applies selective hue rotation through the mask coverage. White adaptation uses a Bradford matrix with a display-relative white point and tint perpendicular to the Planckian locus in CIE 1960 UCS. [Darktable sigmoid](https://docs.darktable.org/usermanual/5.8/en/module-reference/processing-modules/sigmoid/), [Fritsch and Butland interpolation](https://doi.org/10.1137/0905021), [Capture One HDR controls](https://support.captureone.com/hc/en-us/articles/360002602737-Recovering-details-in-the-highlights-and-shadows).

Version 2 noise reduction uses separable spatial and compact range weights, with a threshold that varies with input luminance. Chroma filters the OKLab opponent components and restores the original Rec.2020 luminance. Detail enhancement bounds residual gain by the input neighborhood and uses one additional 16-byte-per-pixel scratch raster. Immutable input pixels supply neighborhood context and effective masks control where results are written. Output sharpening reuses this implementation after the final resize. [Bilateral filtering](https://doi.org/10.1109/ICCV.1998.710815), [Lightroom detail controls](https://helpx.adobe.com/lightroom/web/edit-photos/apply-effects/adjust-details.html).

The opt-in export mapper derives destination gamut boundaries from Little CMS transforms to linear equivalents of the existing built-in profiles. It compresses chroma smoothly at fixed OKLab hue and lightness near those boundaries. Lightness beyond the display range still reaches display white or black. The existing ICC conversions, alpha policies and sample-depth quantization apply afterward. RawTherapee continues to develop sensor data to its existing display-referred intermediary. [Constant-hue gamut mapping](https://www.w3.org/TR/css-color-4/#css-gamut-mapping).

Run `python3 spikes/benchmark/validate_photographic.py` with `--r7`, `--previous`, `--cli`, the checksum-pinned `--fixtures` directory and a new `--output` directory. Supply `--fetch` for missing checksum-pinned originals. It records native-pixel metrics, time and peak RSS for the cold native export, and writes full-image and native 1:1 comparisons. The original R7 corpus, case recipes, bounds and baseline remain available for the unchanged regression replay. R16 diagnostics use flat-region residuals as noise estimates and local overshoot as an inspection indicator. Review crops help distinguish genuine edges and texture from defects.

The Linux qualification ran 17 photographic comparisons against the immutable R7 executable and the pre-R16 release. In the 24 MP exposure recipe, 34,180 newly clipped highlight pixels fell to 24,421. In the sharpening crop, peak overshoot fell from 0.0503 to 0.0244 and 446 newly black-clipped pixels fell to 9. The ISO 6400 recipe retained 94.1% of native edge detail versus 82.1% on both baselines, with milder luminance and chroma noise reduction. R16 full-size JPEG delivery took 5.10 seconds at 746 MiB peak RSS for 24 MP and 14.51 seconds at 1,400 MiB for 45 MP. The same pre-R16 workloads took 5.14 seconds at 745 MiB and 14.74 seconds at 1,400 MiB. These are single-run shared-host observations.

The unchanged R7 replay verified all 34 originals. It reproduced three known failures and no comparable numerical regression among the 20 cases that ran. The 16 vision-dependent cases require the worker qualified for Apple Silicon.

## R17 external patch registration and compositing

Registration reads the float stage crop and saved 16-bit masks from the external preparation with the candidate's normalized imported raster. A three-level area-sampled luminance pyramid, spatially distributed Shi–Tomasi features and zero-mean normalized cross-correlation provide candidate correspondences. Searches reject repetitive peaks and refine unique matches to subpixel precision. Deterministic RANSAC tests nominal placement, translation, similarity, orthogonal axis scaling and affine models. Support and residual scores penalize additional parameters. Local searches recheck the retained fits, and qualification requires meaningful overlap, inlier count and two-dimensional coverage. Structured tile observations report supported displacement separately from unresolved correspondence.

Phase correlation provides a good global translation estimate when most overlapping pixels correspond. Here modifications, selected stable regions and local distortions can occupy much of the crop. Feature templates and robust geometric consensus let the caller inspect the spatial evidence for each proposed fit. An unconstrained ECC fit can absorb content changes into geometry when initialized on an ambiguous match. R17 uses local normalized correlation around each hypothesis to expose inconsistencies and keeps the application model globally affine. Automatic registration operates near the prepared placement. Use manual points, an explicit transform or a different preparation when the return is heavily reframed.

Version 1 uses the original resize, gradient and blend path. Version 2 inverse-maps the stored candidate through a scale-aware Lanczos filter in premultiplied scene-linear working RGB, reusing samples directly for integer translation. Compositing uses the existing mask/protection and pinned restoration paths. Photometric corrections use clipped robust statistics from compatible opaque context, with coarse interpolation for local illumination and color. Edge-aware alpha reduces the transition across high-frequency structure. The two-band option further reduces low-frequency boundary residuals and clips the output path to effective support. Screened gradient blending remains available. Masked fine-band restoration is separate from the whole-pixel pinned restoration control. No render calls a registration solver or external provider.

R9 version 4 retains its seam and boundary-gradient checks and adds localized stable-context residuals for version 2 patches. Findings carry preparation and candidate IDs. For source mappings after nonlinear retouch, the review retains stage coordinates and reports the mapping limitation.

Run the [three-engine comparison](../spikes/benchmark/validate_external.py) with R7 at `67ef340`, pre-R17 at `c7a673c`, and the current CLI. Use the same build profile and the original [R7 corpus](../spikes/benchmark/corpus.json) plus any [R17 fixtures](../spikes/benchmark/r17-fixtures.json). The runner simulates controlled external processing with traditional interpolation, color changes and filtering. It records the known transform, observed residuals, structural and photometric boundary metrics, intent-region error, protected and outside-support counts, rendering wall time and peak RSS. Native crops stay at 1:1 and full-image panels show placement in context. Use the immutable R7 replay to check saved version 1 behavior.

The R17 qualification passed 55 checks across 11 cases. The synthetic 1024-to-1254 return measured 0.122 px center translation error, 0.003 percentage points of scale error per axis and 0.016° rotation error. Maximum probe error across five photographs ranged from 0.037 to 0.241 native pixels. Mean boundary OKLab error fell 92%–99% against both baselines, and there were zero protected or outside-support pixel changes. Same-alignment comparisons on the skin case measured a 49% reduction in boundary OKLab error from multiband relative to alpha, and a 31% reduction in fine-band error from masked detail restoration. The local-distortion return remained unqualified, and R9 identified displacement and seam defects. Flat and repetitive returns had no reliable proposal.

Median native render time was 2.20 s for R7, 2.19 s before R17 and 3.11 s for R17, with approximately 560 MiB peak RSS for all three. Registration with native evidence measured 0.88 s and 245 MiB median peak RSS. The unchanged external-patch recipe produced byte-identical native PNGs across all three engines. The broader R7 replay verified all 34 originals, reproduced the three pre-R17 misses, and had no regressions among the 289 comparable checks. Eighteen cases required vision or RAW runtimes unavailable on the qualification host.
