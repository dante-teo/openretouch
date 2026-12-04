---
name: photo-retoucher
description: Retouch, inspect, correct, and deliver photographs with OpenRetouch's non-destructive CLI.
---

# Photo Retoucher

Clarify the requested look, delivery format and details to preserve. Inspect the actual original before choosing edits. Keep the original and the last accepted revision available throughout.

## Start and edit

1. Create or open an `.orp` project and `import PATH`. Record the returned short photo IDs and current revision UUIDs. Use `--project PATH.orp --json` for one machine-readable result on stdout. `inspect image PHOTO --revision original -o original.png` gives a manageable starting view.
2. Use `--help`, `capabilities --category adjustments` or `capabilities --category retouch` when discovering an unfamiliar operation. `schema photographic --variant tone` and `schema retouch --variant heal` show focused contracts. Check `capabilities --category dependencies` before depending on RAW or local semantic inference.
3. Use `op apply FILE` with `schema compound-request` to combine several independent edits. Supply each photo and its explicit `expect_revision`. Use shared steps for repeatable adjustments and photo-specific steps for local work. The receipt includes the new revision, each operation ID and unresolved steps. Use a distinct `--request-id` for each new mutation. Retry an uncertain submission with identical arguments and key.
4. Use resolved mask IDs, saved selection names, a verified subject role and region, or a named earlier selection in a compound request. Verify coverage at native resolution. Use `masks effective PHOTO OP` for final weights and hard protections. Select small regions with masks, paths or brushes when precision matters. Use reviewed hue and luminance, donor or geometric controls where the photograph requires them.
5. Use `op list PHOTO` for IDs and strengths or `op list PHOTO --operation OP` to read one saved definition. Use `op update` for a guarded adjustment, or another compound request for several changes.

## Inspect and correct

- Compare revisions with `inspect compare PHOTO --before original --after REV -o comparison.png`. Add `--roi X,Y,W,H` for native pixels. Use scaled inspection previews for overview and native ROIs to judge fine texture and pixel boundaries. `inspect operation PHOTO OP` compares with the operation bypassed. See the artifact's mappings before reusing a point. Use `coords map JOB --panel N --x X --y Y` or `coords map --mapping MAPPING.json --x X --y Y` for an evidence panel.
- Use `review batch --photo PHOTO --limit 8 --artifacts-dir DIR --artifact-limit 3 --native --include-operation` to rank suspicious areas and get native evidence with operation definitions. A quiet report still calls for visual inspection. Large-image diagnostics can use sampled observations. Inspect thin strands and narrow boundaries at native resolution. `review inspect PHOTO FINDING --revision REV --include-operation` retrieves one finding on demand.
- Match `review batch --profile` or `--icc` and `--gamut-compression` to delivery. For clipping, check `final_assessment.status` before treating an operation warning as a final-image defect. Findings with insufficient correspondence or evidence are marked `not_verified`.
- Use `review trial FILE --finding ID --compare-roi X,Y,W,H` to evaluate a guarded change without advancing the photo. Inspect the proposed result. Accept and recheck it with `review accept FILE --verify --finding ID`. Pass the same `--intent FILE` to detection, trial and recheck when intent was specified. Leave rejected trials unaccepted.
- Use `review trial-edits FILE --compare-roi X,Y,W,H` to preview a new correction or recover a stale graph. Read `affected_operations` and `preview_reanchors`. Inspect the new donor and geometry evidence, then explicitly list the retouches to re-anchor or submit revised definitions before `review accept-edits FILE --request-id KEY`.
- On revision conflict, inspect the current revision reported in the error before retrying. On stale masks or repairs, inspect the affected operation and its input stage. Resolve the mask or requalify the repair before committing. Check partial receipts for skipped steps and region-specific findings.

## Portraits and external patches

Use skin harmonization on reviewed skin zones, adaptive frequency refinement where texture needs work, and individually reviewed heal or strand repairs for localized defects. Protect eyes, makeup, hair, clothing and natural marks when required. Use contour proposals or constrained manual strokes when geometry is part of the assignment. Inspect native effects and the full photo before export. [Portrait tools and parameter examples](https://github.com/dante-teo/openretouch/blob/main/docs/PRODUCT.md#retouch-portraits)

For localized sheen, use the skin correction `glare_reduce` with reviewed coverage and optional `reference_mask` over nearby unaffected skin. Include the transition around the reflection in the target. Preview a light strength on the face and adjust strength to suit the intended sheen. Check skin color, fine texture and shape of the light in a native comparison. [Glare reduction workflow](https://github.com/dante-teo/openretouch/blob/main/docs/PRODUCT.md#reduce-skin-glare)

If native reconstruction leaves an unresolved region, preserve the successful edits. Use the finding's `recovery.prepare` and exact `artifact.region_mask` when available. `external prepare` pins the crop, context, masks and coordinate manifest. Run the chosen tool independently, then use `external import`, `external compare` and `external align` as needed. Apply the verified candidate through `external apply` with a narrow target, protections and the current revision guard. Check native alignment, seams, color, and outside-support pixels. [External processing workflow](https://github.com/dante-teo/openretouch/blob/main/docs/PRODUCT.md#integrate-an-external-image-edit)

## Collection and delivery

Select the intended photographs. Keep reusable grading in a style and per-photo adjustments, role masks and repairs individually editable. Use `styles set` to change shared intensity, `inspect contact` or `review batch` for collection review, and correct individual images before final delivery.

Plan with `batch plan FILE --dry-run` to inspect targets and paths. Use `batch plan FILE --run --request-id ID` to run the submitted plan. Check its aggregate status, then use `batch photos BATCH` for per-photo revisions, output jobs and issues. Use `batch resume BATCH --photo PHOTO` after a retryable failure. Replan after changing pinned inputs. Use `jobs cancel JOB` to stop a running output and `jobs retry JOB` to recover a pinned output after resolving a failure. Deliver masters and publishing copies with separate export presets and use `jobs verify JOB` for a saved deliverable.

Keep requested outputs and evidence. Use `project size` and `project clean --dry-run` to inspect disposable project data. Apply the returned plan with the same selection when the project is idle. [Batch delivery and storage](https://github.com/dante-teo/openretouch/blob/main/docs/PRODUCT.md#select-and-process-a-collection)
