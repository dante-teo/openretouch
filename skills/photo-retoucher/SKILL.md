---
name: photo-retoucher
description: Develop RAW, resolve and protect local selections, and edit, compare, synchronize and export photographs with the OpenRetouch CLI and persistent .orp projects.
---

# Photo Retoucher

Use `openretouch --json` for every machine call. If the executable is unavailable, run `cargo build --release --locked` at the repository root and use `target/release/openretouch`. Read [the CLI guide](../../docs/PRODUCT.md), and check `doctor`, `capabilities` and command `--help` when discovering an option.

## Make and verify an edit

1. Open or create a `.orp` project with `--project PATH project open` or `project create`. Import the source files with a request ID. Keep their `short_id` and `current_revision`. `photos show PHOTO` reports the source color interpretation, capture metadata and RAW baseline.
2. Inspect the developed original with `inspect image PHOTO --revision original --max-edge 1200 -o NEW.png`. View the returned artifact. For RAW-specific changes, read `schema raw-settings` and use `raw develop PHOTO --settings FILE --expect-revision REV --request-id KEY`. Inspect the new result. The original revision retains the import baseline.
3. Use `op exposure PHOTO --ev 0.5` for exposure. Use `schema adjustment` and `op add PHOTO --parameters FILE` for tone, white balance, color, curves, levels, detail and composition. Use a separate operation for each independently tunable control and carry the returned revision guard forward. For an existing operator use `op update PHOTO OP --parameters FILE`. Use `--enabled false` to bypass it.
4. When the camera and lens have a calibrated profile, apply `op lens-profile PHOTO` to the full image before composing. Review the saved profile and compare it with `inspect operation PHOTO OP`. Use a geometry aspect crop after lens correction. For source-aligned cropping on an unwarped image, map the preview’s opposite corners with `coords map JOB --x X --y Y`. Subtract the mapped edges and keep the subpixel values in `op crop PHOTO --x X --y Y --width W --height H`. For rotation, straightening, perspective and a center crop of a given ratio use a `geometry` operation. Source-aligned crops precede projective geometry.
5. Import comparison images with `references import`. Read `schema sample-input` and `schema sample-region` to measure or save a representative swatch. Use `samples match` with separate tone and chroma strengths after reviewing source and target measurements. For a reusable base correction use `presets create NAME PHOTO` with optional `--operations OP1,OP2`, then `presets apply UUID PHOTO_A,PHOTO_B`. Existing local edits to preset slots are preserved unless a reset is requested. Use a new slot ID when changing a slot’s category.
6. Review using `inspect compare PHOTO`, `inspect operation PHOTO OP`, `inspect clipping PHOTO` and `inspect roi PHOTO`. Use native ROI for sharpening, noise reduction and boundaries. View the artifacts. For multiple photos use `inspect contact PHOTO_A,PHOTO_B --sort capture-time`. Use `--sort imported` for import order or omit sorting to keep the supplied order. Each output path must be new and outside the project.
7. Use history to recover or inspect decisions. `history undo PHOTO --expect-revision REV --request-id KEY` selects the parent. `history list` and `--revision UUID` reach saved branches. Validate the project before delivery and pin the approved revision for export. For example, run `export PHOTO --revision UUID -o NEW.tiff --profile display-p3 --metadata camera`. Confirm the job succeeded and inspect the artifact dimensions, bit depth, profile and metadata fields. Request GPS only when the delivery requires it.

## Select and protect a region

1. Start with `vision models` and `vision installations` when the task needs semantic evidence. To install the pinned local CPU stack, use the [vision setup in the CLI guide](../../docs/PRODUCT.md#analyze-subjects-on-apple-silicon). Manual editing and frozen masks can run without the worker.
2. Use `schema analyze-photo` and run `vision analyze PHOTO FILE.json`. Open `vision overlay ANALYSIS -o NEW.png --max-edge 1200` and review `subjects show PHOTO SUBJECT`. Choose a subject by visible evidence, use positive and negative points or a box for prompt corrections, and bind the role on each photo. Keep anatomical sides unknown until verified. The initials L and R in the evidence mean the subject’s own sides.
3. Use `schema resolve-selection` and `masks resolve PHOTO FILE.json` to save the target. For example, resolve `neck` and `body_skin` as separate subject regions and intersect their mask IDs. For a sampled color range, intersect again with a color mask. Edit the boundary with a brush, path, imported mask or guided refinement. Inspect at original resolution using `masks overlay MASK --roi X,Y,W,H -o NEW.png` and map artifact coordinates with `coords map JOB` before issuing another correction.
4. Create separate masks for protected areas such as lips, eyes, makeup or another person. Use `type:"localized"` with the desired R2 photographic operator, target ID, optional exclusions and protections. Give hard protections strength 1. Inspect `masks effective PHOTO OP --transparent -o NEW.png`, then verify the edit with `inspect operation PHOTO OP`.
5. Bind a verified region with `subjects bind-region PHOTO FILE.json` when the correction is specific to that photo. For reuse, import a preset with a role-and-region item and run `presets synchronize PRESET FILE.json` with explicit skip or reject. Check every reported issue and inspect each target with a mask contact sheet or native crop. Use a new recipe version for each independent mask correction.
6. A proposal marked `needs_review` needs visual inspection and explicitly accepted coverage. If `masks show` reports a stale dependency, recalculate at the intended stage, or choose the frozen coverage explicitly when reproducing an approved edit.

## Handle failures

- Reuse the exact same arguments and request ID when retrying an uncertain submission. Use a new key for a new intent. On `revision_conflict`, read the latest photo and graph before deciding whether to reapply an edit.
- On `source_modified`, locate the original bytes or import the changed file as a new photo. Keep the existing original intact.
- After a render is interrupted, find the job with `jobs list` or `jobs show` and run `jobs retry JOB` once the previous worker has stopped. Retry uses the saved revisions and handles any abandoned partial file when starting a new attempt. `jobs cancel` prevents a running job from publishing.
- On `output_collision`, choose a new output for a new request, or free a destination you own and use `jobs retry JOB` for the existing job.
- Check `openretouch schema response` for the envelope and `openretouch capabilities` for available features. Use `doctor --json` to inspect the libheif runtime. RAW import requires RawTherapee 5.13, and saved developments can render independently.
