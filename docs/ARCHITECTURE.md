# Architecture

The Rust workspace has two crates. `crates/engine` provides domain types, project persistence, the shared renderer, coordinate mappings and job management. `crates/cli` maps flags and schemas onto the engine and owns stdout and exit status. Optional `spikes/` harnesses evaluate external development and vision backends. The opt-in `crates/vision` worker hosts the local vision runtimes in a separate process. The main CLI and the renderer build independently of those runtimes.

## Project storage

A `.orp` directory contains `project.sqlite3` and `originals/`. SQLite is the source of truth. The format uses `application_id`, transactional `user_version` migrations, foreign keys and full synchronous commits. Copy imports publish and sync their original bytes by BLAKE3 hash before inserting any database references. If an import is interrupted after its file was published, the file can remain unreferenced. The database only commits references to complete files. Project creation publishes a fully initialized sibling directory via an atomic no-replacement rename. Copied asset paths are relative to the project. References use absolute paths, so their portability depends on the original files remaining at those paths. Use `project package` for a consistent snapshot. It takes a SQLite backup with `VACUUM INTO`, converts reference imports to local content-addressed originals, and walks retained history and persisted asset records to assemble a verified directory. Files are copied to a sibling staging directory before an atomic no-replacement rename. Restoration reads manifest entries through no-follow file descriptors, checks each copied file and validates the staged database before publication. Caches, worker installations, request receipts and job queues are excluded.

Current-revision packages compute the dependency closure of the original and active graphs and retained project data. The packaged database reparents the active revision to its import baseline. Anchored mask evidence, retouch donors, and external preparations can require exact older graphs. Their rows are retained with stable IDs as private dependencies, and the public history and explicit revision selection expose the baseline and active revision. Package validation recomputes the closure before publication or restoration.

`cache-v1/` is disposable. An entry contains a digest and the native-endian float32 RGBA samples at one stage. Stage keys include the working color pipeline version, the asset or both the RAW recipe key and TIFF content hash, the upstream evaluation and the active operation. Geometry keys include the effective transform and the version of the transform fusion rules. Missing, corrupt or outdated entries are recomputed. Entries retain reusable prefixes across revisions. Rendering resumes only at a pass boundary so an older checkpoint cannot introduce an extra resampling step inside a fused transform. Render and review entries are budgeted and evicted by recency. A reader that has opened an immutable cache entry can finish reading it after eviction.

Live project handles acquire a shared lock on the project directory inode. Cleanup requires an exclusive lock and uses the package full-history dependency closure, including all recorded external preparations and alternatives. Dry-run opens SQLite read-only. A cleanup ID binds the database snapshot, deletion selection and file identities. Apply rebuilds the plan, checks project integrity, then rechecks each candidate before unlinking it through an anchored no-follow directory handle. Only disposable files are unlinked, so interruption leaves the database and required assets intact. Held locks are released when the process exits. Content-addressed files that cannot be proven disposable and files outside the project are preserved.

`developed-v1/` contains materialized RAW TIFFs and their manifests. Keep it with the project. RawTherapee 5.13 runs on a verified snapshot in a fresh settings and cache directory with one OpenMP thread. The PP3 recipe is explicit and validated. A dependency key covers the original bytes and format, backend executable, available macOS bundle camera/profile resources, and recipe. Each TIFF is stored and verified by its content hash, so repeating a recipe can preserve different TIFF bytes for earlier revisions. Projects with TIFFs named by the older dependency key remain readable. A per-key lock prevents competing publication, and the manifest is published after the TIFF. SQLite binds the baseline to the source and the selected development to each revision. Data is display-referred after development. An ICC-tagged float file alone cannot establish sensor-referred interpretation.

Revisions have immutable, versioned graphs. The current pointer and redo path are separate from each snapshot. Undo walks to a parent. Editing after undo clears redo while saved branches remain available. An optional expected revision provides compare-and-swap behavior. Mutation request keys and responses are stored in the transaction. Reference images use separate stable UUIDs. A named sample stores its region, statistics and source interpretation so it remains useful after reference removal. A preset has its own ID and immutable editions. A per-photo operation stores a slot binding independently of its operation UUID. A slot keeps its category across all editions so category-specific resets can find local overrides when an edition brings the slot back. Editing, moving or deleting an owned operation records an override in the revision. Synchronization handles selected categories and commits all requested photo changes in a single transaction.

### Style groups

SQLite schema 11 adds immutable shared style generations keyed by preset UUID. Each photo revision saves its group's name, preset edition, shared generation and photo overrides. Operation membership follows the existing preset slot bindings in graph order. Graphs from earlier projects deserialize with an empty style list. Capturing independent operations records bindings in place. At full strength this keeps the same stage keys, including those used by existing dependencies. New preset editions and shared settings are separate. Changing shared settings publishes one generation and all updated photo revisions in the same transaction. Batch recipe plans pin the generation and reject changes made after planning. Photo undo and redo use the settings already stored in their respective revisions.

First activation registers the preset UUID across the project. It validates the selected and latest editions, then rechecks the latest edition inside the registration transaction. An intervening edition change causes a revision conflict before registration. Direct application and batch planning use the same rule for local-only slots. An operation reset restores the preset values and keeps the mask required by the slot.

The renderer multiplies the existing operation strength by the group's effective strength before evaluating the operator. Active stages hash the effective strength alongside the unchanged adjustment parameters. Zero and disabled groups use the existing inactive-stage path. Geometry and dependent edits keep their usual coordinate and content checks. Style comparisons use ordinary render jobs with immutable input revisions, then override group settings in memory while rendering each panel. Mappings retain the source coordinate transforms. Reopening and retrying a comparison therefore reproduce the pinned photo and requested strengths.

## Color and rendering

Decoders read JPEG, PNG, compatible RGB/grayscale TIFF and HEIC at their supported sample depth. Exif orientation is applied once. HEIC container rotation and mirroring take priority over its Exif orientation. Little CMS transforms supported ICC profiles with relative colorimetric intent. HEIC NCLX and PNG cICP can supply a supported SDR transfer and primaries. Without usable color signaling, import reports the sRGB assumption. HDR PQ/HLG, recognized gain maps, sequences, unsupported TIFF subimages and incompatible ICC profiles are rejected explicitly.

The working raster is premultiplied float32 **linear Rec.2020**, D65. Source ICC and NCLX interpretation happen before premultiplication. This lets geometry interpolate transparent edges without hidden colors bleeding in. The working buffer can retain negative and above-white samples. sRGB uses equivalent matrix and transfer math for untagged input and the default output. Other output profiles use a floating-point Little CMS transform. Source and destination ICC transforms process independent pixel blocks on the shared CPU pool. The output encoding clips destination channels to [0,1] and quantizes once. PNG and TIFF write straight alpha. JPEG composites over linear black. This pipeline uses display-referred input, including developed RAW.

| Operator | Evaluation |
| --- | --- |
| Exposure and channel balance | Exact linear gains in stops. Mask coverage scales the exposure in stops |
| Tone | Composes monotonic luminance gains around middle gray with an optional continuous highlight shoulder. Original RGB ratios carry the result |
| White balance | Bradford adaptation to a display-relative white point. Tint offsets perpendicular to the Planckian locus |
| Color and grading | OKLab hue and relative chroma with near-neutral protection. Mask and strength scale hue rotation. A grade uses soft lightness zones |
| Curves and levels | Master uses linear Rec.2020 luminance. Channel curves use linear RGB. Shape-preserving cubic curves run through authored points and maintain endpoint headroom |
| Detail | Separable spatial and range weights protect edges. Chroma denoise preserves original luminance. Detail enhancement protects against local overshoot |
| Reference match | Median luminance, robust contrast span and exposure-normalized OKLab color. Hue and tonal ranges can scope the chromatic correction |

Operators evaluate in revision order. Neutral settings, disabled operations and zero strength produce no pixel change. Neighborhood operators read the immutable upstream raster and apply results through their masks. Detail keeps a band of up to 128 output rows, the filter's vertical halo on each side, and a row guide per active worker. The horizontal filter reads each input row before that row is edited. Output sharpening reuses the same filter after resize. Export gamut compression smoothly reduces chroma near a built-in profile's gamut boundary at fixed OKLab lightness and hue.

Inspect and export share the renderer. Native ROI uses the original pixel grid of the requested revision. The renderer traces small requests backward through photographic passes and expands the input by the sum of their filter halos, clipped at the true image edge. Masks sample in the full stage's coordinate grid. A cold JPEG can extract that footprint after orientation and before expanding samples to working floats. For geometry, donor-dependent retouch or other operations with broader dependencies, the renderer evaluates the required prefix on its full grid before extracting the footprint. A checksummed regional checkpoint identifies the stage and exact rectangle. It shares the existing render cache budget and eviction policy. A compatible full checkpoint can also supply the region. Full-quality PNG ROI and the same full-render rectangle have identical encoded per-pixel values, including after neighborhood and projective operations. The comparison and contact canvases keep their panel mappings. Contact sheets carry stable short IDs and a thumbnail flag.

## Coordinates

Source-oriented coordinates describe continuous pixel edges in the original-resolution, upright source. The top-left edge is `(0, 0)` and x increases right, y down. The center of the top-left pixel is `(0.5, 0.5)`. Rectangles are half-open areas. Edge points on the far boundary can be mapped so callers can transform entire rectangles. Crops retain a source-coordinate window and a creation-stage index, transform ID and bounds. Crop containment allows for floating-point rounding at a shared edge with those bounds or with the current upstream image. A crop’s output width and height are its source extents rounded to nearest pixels, with a minimum of one per axis. The same source-coordinate system survives crop, ROI and inspection resize.

Each `Mapping` names its coordinate system and gives an artifact rectangle, source bounds, photo UUID, revision UUID and a transform hash. Axis-aligned panels use fractions within their rectangles. Projective panels add an artifact-unit-to-source homography with an inverse. Source bounds are the bounding rectangle of the projected corners. An expanded panel can include transparent pixels mapped beyond the source edges. The artifact rectangle uses coordinates relative to the whole comparison or contact sheet. Gaps and labels have no map.

Lensfun 0.3.4 supplies calibrated radial coefficients for the shot's focal length and the camera and calibration sensor geometry. The operation stores the coefficients and database identity. Rendering uses the saved radial polynomial and premultiplied bilinear sampling on the full source grid. A positive derivative across the correction radius ensures the map is invertible. The artifact `lens` transform chains panel coordinates through the corrected grid to the original source. Four-point anchors and masks use the same chain. Lens-corrected panels report the original image bounds as `source` and the exact map in `lens`.

Composition applies perspective, then centered flips and clockwise rotation, followed by the selected output canvas and optional centered aspect crop. Four-point rectification keeps the creation transform so landmarks map back to their original source coordinates after upstream edits. Invalid quads, horizons and singular mappings are rejected. Keep canvas can trim the transformed image. Expand canvas fits the transformed footprint at native scale with symmetric rounding margins. Out-of-bounds samples are transparent. Compatible expanded transforms using the same resampler are composed before sampling when adjacent or separated only by disabled or neutral operations. Trimmed canvases and stages with pixel-domain edits are evaluated in order.

## Batch planning and delivery

The catalog persists tags, groups and review status alongside ratings and flags. A read transaction freezes the result order, active revisions, recipe edition, related subject-role bindings and export definitions. Per-photo records track results separately from the batch header so each progress write updates one photo. Applying a recipe and saving its idempotency receipt are one transaction. Recovery reopens the pinned photo and its dependencies, reads that receipt if the edit committed, and verifies each existing render job’s artifact before reuse.

Qualified reshape recipes declare anatomical slots and receive source-grid coordinates, subject UUIDs and masks per photo. The runner pins the subject analysis, laterality and mask identities, then reuses contour qualification against the candidate graph’s input prefix. Existing reshapes are requalified in graph order so each mapping sees the updated stages before it. After preparing the candidate, batch synchronization runs the renderer’s stage dependency checks and validates the saved assets before committing. A stale repair, mask or patch leaves the previous revision active for that photo. The commit keeps operation IDs stable when updating a slot.

Export resizes the full revision in associated linear-light Rec.2020. Cropping and padding update the artifact’s coordinate panel. Sharpening runs on the resized image, then resvg renders each SVG at its final scale and orientation. Its associated sRGB samples are converted to associated linear-light Rec.2020 for compositing. The encoder then converts to the selected output profile, rounds to the requested depth and verifies the staged file before publication. PNG and uncompressed TIFF quantize in bounded blocks. PNG chunk boundaries can differ from earlier releases while decoded pixels remain exact. Native batch exports that share a revision and require only profile or format changes reuse one working raster for the current photo. Delivery jobs retain independent staging, verification and recovery.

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

## Local vision

The Apple Silicon CPU worker uses the fixed MediaPipe Tasks C ABI for face and pose landmarks, LiteRT for the Selfie Multiclass model, and ONNX Runtime for SAM 2. Each installation records pinned weight and runtime digests, weight licensing references, the worker digest and the requested provider. Each analysis records the models actually run, the RAW/base stage key, prompts, original grid mapping, subject IDs and signed inference outputs. Run `vision models` for the manifests and `vision check INSTALLATION` to verify exact installed bytes. The process is serialized per project. It has a deadline, a cancellation ID and a sampled resident-memory limit. The SAM 2 encoder and sessions are reused for prompts on that image. A different image starts a fresh worker.

One model pass analyzes a color-managed sRGB preview with at most 1280 pixels on the long side. Auto analysis forms instance prompts from visible pose evidence and uses distinct semantic components for candidates the pose detector misses. Broad pose boxes get positive body points and negative points from clear background. For weak automatic proposals, the worker compares SAM candidates against semantic foreground evidence. The explicit prompt path accepts boxes and positive/negative points. Each subject keeps its own signed mask grid. Whole-image categories are constrained by those instance masks when resolving a subject region. Landmarks are assigned only when they have sufficient support in one instance. Missing, occluded, uncertain and unverified anatomical sides remain visible in the structured states. Anatomical outlines derived from landmarks are reviewable proposals. User-confirmed masks and side assignments are recorded separately.

## Source-grid retouching

Retouching shares the float, premultiplied linear Rec.2020 renderer. Each operation reads its immutable input and writes only inside its weighted native patch. Coordinate-sensitive edits capture the creation grid and, where required, their input stage key. Verified masks and protections gate their writes. Changing a stroke or re-anchoring to an edited input creates a new revision.

Aligned clone samples the donor using clamped cubic interpolation where alpha and donor coverage permit. Non-aligned clone composites ordered dabs. Automatic healing ranks candidates by OKLab boundary color, direction, fine and coarse texture, distance and donor reuse. Screened healing fits observed boundary lighting and retains donor gradients. Candidate and per-stroke review reports expose unresolved regions without committing speculative edits.

Inpainting uses a bounded harmonic solve in smooth regions. Visible edges favor directional continuation from compatible samples on both sides of the brush. Strand mode follows narrow paths with optional per-point radii. It estimates the background across the strand or uses a donor checked along the path. Use general patch repair for broader, screened corrections.

Spatial harmonization samples reference and target distributions across brightness bands, excluding translucent, very dark and specular samples. It interpolates exposure-normalized chromatic corrections in OKLab. Luminance is preserved by default. Uniform chroma match serves direct single-anchor corrections. Both allow separately authored hard protection.

Adaptive texture estimates separate fine, coarse and tonal bands. Scale, transition, edge protection and local EV limits control the effect. A pinned earlier compatible input can recover selected texture without undoing later grading. Fixed-frequency separation provides a prescribed split with explicit signed high-band gain and low-band offsets. Its luminance-only setting retains low-band color ratios.

Liquify composes inverse fields across adjacent strokes and resamples the input once. Fixed points, lines and protected footprints taper the field. The solver checks local Jacobians, principal stretch and sampling bounds, and backs off unsafe connected regions independently. Constrained bicubic sampling retains detail where its support is safe. Forward measurements and evidence use the accepted inverse field. Reject or review impossible motion before exporting.

Blemish and flyaway detection save editable proposals and leave the photo revision unchanged until the caller selects candidates for repair. Batch review evaluates operation-specific signals, including locality, hard protection and seams. Measurements refer to the exact saved operation input and output. A case can carry separate expected and protected regions for review.

## External preparations and patches

Schema 8 stores external preparation and candidate records in SQLite. An immutable preparation pins the imported source, revision, processing-stage key and crop. The project writes the public manifest and checksummed image, mask and reference files under `external/<preparation-id>/`. Paths are relative so projects can be moved. Separate premultiplied linear Rec.2020 RGBA32F files preserve the exact input crop and each imported candidate after orientation and ICC conversion. These files are little-endian, row-major and independent of the original external file or program.

An `external_patch` adjustment keeps the preparation and candidate, masks, opacity, strength, placement and optional affine transform. Registration proposes a fit near nominal placement from a luminance pyramid, distributed features, normalized correlation and robust affine fitting. Overlay evidence and local residuals show where the fit is supported. Use manual points or retain nominal placement when automatic evidence is insufficient. Rendering uses the saved matrix and local project files.

The renderer samples once with scale-aware Lanczos in premultiplied scene-linear RGB and reuses exact samples for integer placement. It constrains coverage by the candidate alpha, selection and protections. Robust photometric matching, alpha, edge-aware and multiband seams, gradient blending and pinned restoration remain independent controls. Fine-band restoration preserves selected texture. Whole-pixel restoration uses the saved float input. Review reports local displacement and seam defects with preparation and candidate identities.

The [external patch comparison](../spikes/benchmark/validate_external.py) uses the immutable R7 source revision, released engines and the current CLI. It measures alignment errors, boundary quality, unchanged protected and outside-support pixels, render time and peak RSS. It produces full-image and 1:1 comparison panels from checksum-pinned inputs. [Original registration qualification](https://github.com/dante-teo/openretouch/releases/tag/v0.14.0)

## RAW qualification and lens validation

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

Run the [RAW fixture matrix](../spikes/qualify-raw-matrix.sh) with a new output directory and the checksum-verified fixtures. Set `OPENRETOUCH_RAWTHERAPEE` to the pinned 5.13 CLI.

## Operation migration

SQLite schema 13 marks the consolidated operation format. Opening an earlier database scans for historical operations before advancing that marker. The migration preview uses a read transaction. Application requires explicit acceptance and updates records and the marker in one write transaction. Geometry, selection recipes, assets, cache formats, model identities and the JSON envelope retain their independent versions.

Stage keys hash upstream rendering and canonical operation parameters, so cached results using historical operations cannot be reused under a new identity. Migration rebinds saved dependencies only when their stage rendered equivalently. Existing checks still report changed donor inputs, semantic coverage and nonlinear placement as stale. External manifests remain immutable. A migrated preparation can reference the equivalent stage identity separately from its checksummed files.

## R7 photographic quality benchmark

The [fixture manifest](../spikes/benchmark/corpus.json) pins 34 photographic originals by SHA-256 with their creator or source archive, original URL, and license. It includes 24 and 45 MP portraits, studio and outdoor light, varied skin tones, fine and textured hair, makeup and jewelry, full figures, overlapping subjects, JPEG and PNG, and nine RAW formats. The RAW photographs exercise camera development on real scene detail. The JPEG and PNG photographs supply the portrait cases. Keep source photos, models, benchmark projects and generated images under `target/` or another directory outside Git. If you distribute evidence, retain the fixture attribution, identify your edits, and follow the source license's terms for derivative images.

[Case recipes](../spikes/benchmark/cases.json) give the source, native rectangle, edit intent, operation parameters, and target and protection regions. The runner also uses the [R3 hand-traced masks](../spikes/vision/r3-references.json) and R3's IoU, leakage and boundary-F calculation. IoU measures overlap divided by the combined area of the prediction and trace. Boundary F measures how well the edges line up within the given tolerance. The guide radius and boundary tolerances are in original source pixels. The two newer hair traces describe visible coarse boundaries. They include ambiguity at individual strands and are suitable for comparing runs against the same trace.

### Run and compare

Use Python with NumPy and Pillow, ImageMagick and the system `time` executable. The complete suite also uses RawTherapee 5.13 and the qualified local Apple Silicon vision installation. See the [vision setup](PRODUCT.md#analyze-subjects-on-apple-silicon) and [macOS replay example](../examples/benchmark-macos.sh).

Build the immutable R7 release from Git revision `67ef340`. For historical comparisons, use the published 0.13.0 photographic reference and the published 0.14.0 external patch reference, or build the corresponding tagged sources in separate checkouts. Keep each binary and record its hash. Run historical case recipes using the benchmark runner from the matching revision. The R17 runner accepts `--repair-version 2` to exercise its qualified patch repair. Run the current runner against the consolidated binary.

```sh
python3 spikes/benchmark/benchmark.py fetch target/photographic-fixtures
python3 spikes/benchmark/benchmark.py run --cli target/release/openretouch   --fixtures target/photographic-fixtures --output target/current-replay
python3 spikes/benchmark/benchmark.py compare target/current-replay/results.json   --output target/current-vs-r7.json
python3 spikes/benchmark/benchmark.py compare target/current-replay/results.json   --baseline target/r17-replay/results.json --output target/current-vs-r17.json
python3 spikes/benchmark/validate_photographic.py --r7 path/to/r7/openretouch   --r17 path/to/r17/openretouch --cli target/release/openretouch   --fixtures target/photographic-fixtures --output target/current-photographic
```

The default comparison uses the immutable [R7 results](../spikes/benchmark/baseline-v0.3.0.json). Current results preserve the existing bounds and report unavailable inputs as unevaluated. Compare actual pixels and protection counts before interpreting timing from a different host. Native images preserve the source crop grid. Full-image evidence shows the edited region in context. The photographic runner checks exact native agreement with R17's qualified operators and records elapsed time and peak RSS alongside the comparison images. Separate repair, texture, harmonization, liquify, strand and review harnesses exercise their corresponding supported controls in `spikes/benchmark/`.

## Rendering performance replay

Build the immutable R7 revision, the pinned pre-R20 revision and the candidate with the same locked release settings. Run the [performance replay](../spikes/benchmark/validate_performance.py) on one host with the checksum-pinned originals. The replay records wall time, CPU time, peak RSS, filesystem blocks, cache size and artifact digests. It measures cold and repeated full output, native ROI, ICC export and sequential strength edits. Cold measurements refer to an empty project render cache. The OS can retain source and output pages.

```sh
python3 spikes/benchmark/validate_performance.py --r7 path/to/r7/openretouch \
  --baseline path/to/r19/openretouch --cli target/release/openretouch \
  --fixtures target/photographic-fixtures --output target/r20-performance
```

## Diagnostic review and correction trials

The review scan evaluates each supported operation against its immediate input. It reads the same render dependencies, effective coverage, protection masks and tool-specific measurements as the renderer. The result distinguishes the operation responsible for a measured change from the assessment of its photographic effect. The bounds enclose samples in the operation grid and carry a source mapping where available. Repair rendering records failed stroke support, which review can export as native 16-bit coverage.

A correction trial derives an in-memory graph using the operation update validator. It pins the accepted revision, renders the candidate on the same processing path, and labels the proposed graph with a deterministic artifact identifier. Acceptance validates dependencies and renderability before using the normal guarded revision update and request receipt. The trial itself creates evidence and reusable caches. History and the current revision pointer change only through the mutation.

Review cache keys include the diagnostic version, input and output stage identities, and saved mask digests. A recheck compares stage pairs across revisions and evaluates changed operations, their dependent stages, and operations needed to revisit prior findings. Assets are verified before reuse. A later edit can change the final panel while the immediate stage-pair evidence remains valid. Native comparisons reject differing canvas geometry and omit source mappings for nonlinear retouch panels.

The R18 runner compares the current review with the R9 interface from pinned R17.1. It records known issue labels and source rectangles, correctly edited controls, overlapping finding counts, trial and acceptance results, Linux or macOS process measurements, and full and native evidence. Its supplemental portraits use a separate checksum manifest. The classical recovery test independently processes a pinned crop and verifies that the reintegrated patch changed only the exported unresolved support.

```sh
python3 spikes/benchmark/validate_correction.py --cli target/release/openretouch \
  --baseline-cli path/to/r17-1/openretouch --fixtures target/photographic-fixtures \
  --fetch --output target/r18-qualification
```

[Diagnostic benchmark runner](../spikes/benchmark/validate_correction.py) · [Supplemental fixture sources and licenses](../spikes/benchmark/r18-fixtures.json)

## R21 public workflow audit and replay

A guarded pre-R21 portrait edit returned the complete graph on every add or update. A sequence also required one command per resolved mask and operation, with UUID substitutions between requests. The compound request uses the existing typed selections and edits, validates revision guards together and returns the IDs for later inspection and editing. It saves one revision per edited photo. Partial execution retains successful steps and reports dependencies that failed to resolve.

The capability index previously mixed platform, model and command information. Query a workflow category and a single schema variant for the fields and defaults needed for the current operation. Exact operation lookup and batch receipts avoid repeating full graphs and dependency reports. Full definitions remain available with `--details` or paginated batch photos.

In R18, finding detection, native evidence, acceptance and verification commonly used separate CLI calls. Batch review can now include native evidence and the associated editable definition. Acceptance can recheck the pinned correction in the same call. For an exact unresolved repair mask, the cropped patch selection can start with zero coverage outside the uploaded crop. That removes the separate base-mask mutation. Image preparation and reintegration still use the ordinary external patch APIs.

Compare equivalent licensed assignments with the pre-R21 commit `c94c182` and an R21 build compiled with the same profile. Use a scratch destination. The runner verifies fixture checksums, records raw stdout bytes, wall time, command count and retained image volume, and compares equivalent outputs. It needs Python with Pillow and NumPy, and ImageMagick for the independent external correction.

```sh
python3 spikes/benchmark/validate_r21.py --before /path/to/pre-r21/openretouch \
  --cli target/release/openretouch --fixtures target/photographic-fixtures \
  --output target/r21-replay --fetch
```

The Linux replay uses manually traced anatomical selections. Running the bundled semantic inference path requires an Apple Silicon Mac and a configured local worker and model installation. Keep licensed source and derived files outside the repository. The replay writes provenance beside the evidence.
