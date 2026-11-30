---
name: photo-retoucher
description: Import, inspect, tag, crop, adjust exposure, undo, and export photographs using the OpenRetouch CLI and persistent .orp projects.
---

# Photo Retoucher

Use `openretouch --json` for every machine call. If the executable is unavailable, run `cargo build --release --locked` at the repository root and use `target/release/openretouch`. Read [the CLI guide](../../docs/PRODUCT.md), and check `doctor`, `capabilities` and command `--help` when discovering an option.

## Make and verify an edit

1. Create or reopen the requested `.orp` directory with `--project PATH project create` or `project open`. Import with `import PATH --request-id KEY`. Use copy mode by default. Keep the `result.data[].short_id` and `current_revision`. `photos show PHOTO` can refresh those values after reopening.
2. Run `inspect image PHOTO --revision original --max-edge 1200 -o NEW.png`. Check the result, then open `result.data.artifact.path` with an image viewer or vision tool. The metadata is also stored under the job UUID in `result.data.id`.
3. For crop geometry picked on an artifact, map the rectangle’s opposite edge corners using `coords map JOB --x X --y Y`. Subtract left from right for width and top from bottom for height. Keep the subpixel values, including when your selection touches an existing crop edge. Use the resulting source coordinates for `op crop PHOTO --x X --y Y --width W --height H`. The top-left pixel center is `(0.5, 0.5)` and outer edges start at `(0, 0)`.
4. To adjust exposure, run `op exposure PHOTO --ev 0.5 --expect-revision REV --request-id KEY`, using the previously observed current revision. Use the returned revision UUID as the guard on the next edit. Read stable operation UUIDs from `result.data.graph.operations`. Use `op update PHOTO OP --ev 0.2` to set an existing exposure to that exact EV. `--enabled false` bypasses an operation and `--strength 0.5` applies half the requested exposure in EV.
5. Run `inspect compare PHOTO -o NEW.png` to compare `original` and `current`. Read `artifact.mappings` for the panels, or use `inspect roi PHOTO` for a native-resolution lossless check. Each `-o` needs a fresh path outside the project and an existing parent directory.
6. Use `history undo PHOTO --expect-revision REV --request-id KEY` to restore the parent, and `history redo` to advance along the undo path. A revision left behind by a new edit remains available through `history list` and `--revision UUID`.
7. Reopen or validate the project before delivery. Run `export PHOTO --revision UUID -o NEW.png` or use a `.jpg` path for JPEG. Confirm `status` is `ok`, the job status is `succeeded`, and the artifact has the expected path, dimensions, and revision mapping.

## Handle failures

- Reuse the exact same arguments and request ID when retrying an uncertain submission. Use a new key for a new intent. On `revision_conflict`, read the latest photo and graph before deciding whether to reapply an edit.
- On `source_modified`, locate the original bytes or import the changed file as a new photo. Keep the existing original intact.
- After a render is interrupted, find the job with `jobs list` or `jobs show` and run `jobs retry JOB` once the previous worker has stopped. Retry uses the saved revisions and handles any abandoned partial file when starting a new attempt. `jobs cancel` prevents a running job from publishing.
- On `output_collision`, choose a new output for a new request, or free a destination you own and use `jobs retry JOB` for the existing job.
- Check `openretouch schema response` for the envelope and `openretouch capabilities` for available features. RAW and vision validation tools are experimental and separate from the editing CLI.
