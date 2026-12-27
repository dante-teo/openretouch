# Generative Portrait Restoration

Use this workflow when you like a generated portrait’s lighting and texture but the eyes, smile or jawline have shifted. For face-specific correction, start with one principal face in a similar pose, expression and framing. For local alignment anywhere in the image, use [frame refinement](#frame-refinement). Generate the candidate in the tool of your choice. After reviewing alignment, you can [choose pixel sources by region](#use-different-sources-for-the-eyes-mouth-and-skin) on the prepared photo or [restore facial structure on a separate candidate photo](#4-accept-compare-and-export). The second path samples the candidate at its native size.

**Check your CLI before opening a project.** Run `openretouch schema portrait-request`. A build with automatic refinement requires only `preparation` and `candidate` and defaults `landmarks` to `{"type":"automatic"}`. Keep a backup if you also use an older editor.

| Action | Minimum project format |
| --- | --- |
| Import with `"portrait":true` or save a stroke-only review | 2 |
| Save a patch with regional sources, even if later undone | 3 |
| Save a review containing `refinement`, even before acceptance or when its `correction` is null | 4 |

The highest applicable version wins. Check it with `ort project info | jq '.result.data.schema_version'` after the steps below.

## 1. Prepare the original and import the candidate

Use Bash and `jq` in a fresh folder with the structural reference and `generated.png`. For example, resize the original to a 720 px short edge before a [Quality](../examples/upscale.md#install-quality) export with `--upscale quality --upscale-level 1 --upscale-strength 0.8`. Use that export as `quality.png` below. Other resolutions work too. The candidate provides the final resolution, lighting, color and fine texture. Run the blocks in the same terminal. To use an existing project, change the project path in `ort`, skip creation and import of the original, and set `photo` to its short ID.

```bash
ort() { openretouch --project edit.json --json "$@"; }
ort project create
photo=$(ort import --copy quality.png | jq -er '.result.data[0].short_id')
jq -n --arg photo "$photo" '{photo:$photo,stage:0}' > prepare.json
prep=$(ort external prepare prepare.json | jq -er '.result.data.id')
jq -n --arg preparation "$prep" --arg path generated.png \
  '{$preparation,$path,portrait:true,"label":"Studio version"}' > import.json
candidate=$(ort external import import.json | jq -er '.result.data.id')
ort project info | jq '.result.data.schema_version'
```

Stage 0 pins the original before edits. Use an unmasked preparation and the entire generated image. The portrait flag embeds the candidate file alongside its working pixels. This increases project size and lets you remove the external file after import. Reimport candidates previously saved without the flag.

## 2. Choose the alignment method

Choose one method for `portrait.json`, then continue to [step 3](#3-review-the-proposed-correction).

| Goal | `landmarks.type` |
| --- | --- |
| Align local details anywhere in an already framed pair, including images without faces | [`refine`](#frame-refinement) |
| Detect a principal face and align facial features | [`automatic`](#default-automatic-detection) (default when omitted) |
| Reproduce the original macOS two-pass FaceMesh correction | [`face_mesh`](#two-pass-refinement-on-macos) |
| Select facial features using points or a saved analysis | [`manual` or `vision`](#supply-measurements-when-needed) |

### Frame refinement

Use `refine` when the images already line up after scaling. It needs no face detector, Python worker or manual landmarks. Omit `mode` or set it to `{"type":"original"}`. Manual transforms are rejected.

**Check the installed binary first.** The 2.11.0 release used `refine` for FaceMesh. Run this check with the same executable you use for the project. It should print `true` before you use the request below.

```bash
openretouch schema portrait-request | jq -e '[."$defs".PortraitLandmarks.oneOf[].properties.type.const] | contains(["refine","face_mesh"])'
```

If the check prints `false`, switch to a build that lists both methods. An older build can report `Missing or ambiguous principal face` for the same request. To reproduce the earlier facial correction on that build, change your saved request to [`face_mesh`](#two-pass-refinement-on-macos).

```bash
jq -n --arg preparation "$prep" --arg candidate "$candidate" \
  '{$preparation,$candidate,landmarks:{type:"refine"}}' > portrait.json
```

**Preview and correction.** Omit `face` to see the whole image. For a closer look, add a rectangle such as `"face":{"x":0,"y":0,"width":96,"height":80}` in source pixels relative to the placement. The rectangle must be nonempty and fit inside the placement. It crops all three preview panels. **Acceptance can change pixels outside that preview.** Review the full frame before accepting.

The matcher samples a grid up to 640 pixels on the long edge. Both grid dimensions must be at least 32 pixels after scaling. Corrections use the candidate’s native resolution. In [step 3](#3-review-the-proposed-correction), look for one `frame` region and `detections: [0,0]`. At least two distinct patches must match. If the correction does not improve structural agreement, `refinement.correction` is null and there is nothing to accept.

### Default automatic detection

Automatic detection runs on Apple Silicon and needs access to the Mac graphics service. OpenRetouch looks for `face.task` and MediaPipe Tasks 0.10.35 `libmediapipe.dylib` in this order.

1. The directory set by `OPENRETOUCH_PORTRAIT_DIR`, if set.
2. `~/.local/share/openretouch/portrait`, if that directory exists.
3. The project's most recent vision installation.

The worker checks both files against the [pinned SHA-256 hashes](../crates/engine/src/vision/runtime.rs). If a higher-priority directory is incomplete, correct that installation or point the variable at a complete directory. Acceptance, export and undo work without the model.

Create the request below and continue to [step 3](#3-review-the-proposed-correction). OpenRetouch chooses the crop and measures the face when you run `external portrait`.

```bash
jq -n --arg preparation "$prep" --arg candidate "$candidate" \
  '{$preparation,$candidate}' > portrait.json
```

OpenRetouch measures 478 points on each image at three scales. At least two scales must agree on a principal face. The review saves the resolved crop and points for regional selection. Keep the original two-ID request to repeat automatic detection. Reusing the resolved manual points limits refinement to the supplied groups. Inspect the outer eye corners, gaze, lip opening and visible teeth on the sheet. A different pose, an obscured face or several similarly sized faces can prevent a reliable match.

### Two-pass refinement on macOS

Choose `face_mesh` to reproduce the custom `--refine` workflow. The guide supplies facial geometry and expression. The generated candidate supplies the output dimensions, lighting and texture. The engine uses the original framing, so check that the same face appears in the same position after scaling.

- Use the full, unmasked stage 0 guide and the entire candidate from step 1. Both must be PNGs. The oriented aspect ratios must agree within 2%.
- Every pixel in both images must be opaque. An unused alpha channel is fine. The worker processes RGB, so OpenRetouch rejects even partial transparency before measurement.
- Omit `mode` and `face`. Manual transforms are rejected. A supplied face rectangle must contain the detected face and only controls the preview. It cannot restrict the correction.

**Set up the worker once.** This path uses the system ColorSync sRGB profile, ImageMagick 7 with Little CMS on your `PATH`, and the legacy MediaPipe FaceMesh Python API. It does not use the default detector’s `face.task` or `OPENRETOUCH_PORTRAIT_DIR`. Run in a Mac session with graphics access. The reference comparison used ImageMagick 7.1.2-38 and the package versions below.

```bash
python3.12 -m venv "$HOME/.venvs/openretouch-refine"
"$HOME/.venvs/openretouch-refine/bin/python" -m pip install \
  mediapipe==0.10.21 opencv-contrib-python==4.11.0.86 numpy==1.26.4
```

**Create the request.** In the terminal from step 1, set the absolute interpreter path. OpenRetouch defaults to `python3` when the variable is unset. Check that the CLI lists `face_mesh` before proceeding.

```bash
export OPENRETOUCH_REFINE_PYTHON="$HOME/.venvs/openretouch-refine/bin/python"
openretouch schema portrait-request | jq -er '."$defs".PortraitLandmarks.oneOf[].properties.type.const | select(. == "face_mesh")'
jq -n --arg preparation "$prep" --arg candidate "$candidate" \
  '{$preparation,$candidate,landmarks:{type:"face_mesh"}}' > portrait.json
```

Continue to [step 3](#3-review-the-proposed-correction). Keep this `portrait.json` to repeat measurement. The saved review shows `mode.type` as `original` and `landmarks.type` as `manual` because it stores the resolved points for regional editing. Resubmitting those points selects manual matching. Acceptance, undo and export of the saved correction work without the worker.

#### If the review stops

| Symptom | What to check |
| --- | --- |
| A guide or candidate must be fully opaque | Check transparent borders and partially transparent pixels. If a solid background is appropriate, composite onto it deliberately and import the new PNG. |
| Input differs from its recorded hash | OpenRetouch verifies both temporary copies before measurement. Restore the exact original if it changed. For an intentional replacement, import it again and use the new IDs. |
| FaceMesh is missing or cannot create an OpenGL context | Check the configured interpreter and run in a Mac session with graphics access. Installing the default detector files will not fix this worker. |
| Missing, ambiguous or unstable face | Check for competing faces, occlusion and changes in pose. At least two of three scales must identify a principal face in each image. |
| Framing or displacement rejected | Check the orientation, crop and eye spacing. If the frames need global alignment, try the default automatic path. |

### Supply measurements when needed

Use this path for a specific face, for partial corrections or when the model is unavailable. A crop alone cannot select a different subject. With automatic detection, a supplied crop must contain the automatically computed face rectangle.

Save the following as `face.json`, replacing the example coordinates with your measurements. Both the rectangle and the points use **oriented source pixels measured from the top left of the placement**. With the defaults above, that is the full original. A point at `[202,240]` in this example lies 82 pixels right and 180 pixels down from the face rectangle’s corner.

Allow space around the jaw. Refinement fades inside the crop boundary and leaves pixels outside it unchanged. The rectangle must fit the placement, be at least 112 pixels wide and 48 pixels high, and have a long side at most three times its short side.

```json
{
  "face": {"x": 120, "y": 60, "width": 400, "height": 480},
  "landmarks": {
    "type": "manual",
    "left_eye": [[202,240],[228,231],[254,233],[274,243],[249,249],[222,247]],
    "right_eye": [[365,243],[385,233],[411,231],[438,240],[418,247],[392,249]],
    "lips": [[258,380],[290,375],[320,378],[349,375],[382,380],[346,389],[320,392],[290,389]],
    "jaw": [[162,300],[181,374],[219,431],[270,480],[320,497],[370,480],[421,431],[459,374],[478,300]]
  }
}
```

Left and right refer to the viewer. Mark the upper and lower lids, both sides of the lip opening, mouth corners and visible jaw edges. Keep all points inside the rectangle. Omit obscured areas and use at most 128 points in total.

**Using saved vision landmarks.** Run `ort vision list "$photo"` and `ort vision show ANALYSIS_UUID` to find a subject with 478 assigned face landmarks on the same source stage. Keep the face rectangle and replace the entire `landmarks` object with `{"type":"vision","analysis":"ANALYSIS_UUID","subject":"SUBJECT_UUID"}`.

For either type of supplied landmarks, include at least two distinct points per eye and both outer corners to establish scale. When the eye span is unavailable, OpenRetouch falls back to the sparse stroke matcher. Merge your measurements with the IDs before review.

```bash
jq --arg preparation "$prep" --arg candidate "$candidate" \
  '. + {$preparation,$candidate}' face.json > portrait.json
```

## 3. Review the proposed correction

```bash
ort external portrait portrait.json | jq -e '.result.data' > review.json
jq '{alignment,refinement,regions:[.regions[]|{region,attempted,matched,status}],review_notes}' review.json
ort project extract-asset "$(jq -er '.sheet.path' review.json)" review.png
```

Open `review.png`. From left to right the panels show the original, aligned candidate and proposed result. The 720-pixel limit on each panel’s long edge applies only to the preview. The project saves the sheet, alignment and proposed correction without changing the current revision of the original.

### Read the refinement measurements

| Field in `refinement` | Interpretation |
| --- | --- |
| `detections` | Successful scales on the reference and candidate, in that order. `[0,0]` indicates supplied points or frame refinement. |
| `area` | Rectangle storing the patch in native candidate pixels. It can include unchanged pixels. The reviewed `request.face` uses reference placement coordinates. |
| `outer_eye_distance` | Zero for frame refinement. For facial reviews this is the distance between the outer eye corners in candidate pixels. Multiply by `max_fine_fraction` to get the largest fine shift in pixels. |
| `changed_pixels` | Pixels changed in the working raster. Rounding during 8-bit export can reduce the visible count. |
| `structure_error` | Mean absolute medium-scale luminance difference before correction, after geometry and after fusion, in 8-bit display units. Compare values within the same review. Smaller values mean closer structural agreement. |
| `max_fine_fraction` | Largest second-pass shift divided by the outer eye-corner distance or the local matching scale for frame refinement. The limit is 0.018, or 3.6 pixels for a 200-pixel span. |
| `correction` | Saved correction asset. A null value means there was no supported improvement to accept. |

If the entire `refinement` field is absent, inspect the regional statuses and proposed strokes. A refined review can have empty `strokes` arrays even when a correction is ready.

**Two-pass refinement.** With `face_mesh`, the first bicubic pass adjusts facial geometry. The second aligns finer edges around the eyes, nose and mouth. Expression recovery uses the lighting estimate from before the second pass. The middle `structure_error` value measures the first pass alone. Each region’s `matched` count includes points with positive patch reliability. These counts describe the result and never reduce the correction.

**Default and supplied landmarks.** The matcher normalizes local contrast and rejects shifts without an improvement. It interpolates reliable shifts and limits adjacent differences to prevent folds. A gradient-weighted Lucas–Kanade pass resolves smaller edges around the eyes, nostrils and mouth. The combined field samples the native candidate once using bicubic interpolation. A soft mask transfers medium-scale differences around facial features and expression lines. Limited color changes stay near the eyes, nose and mouth. Check catchlights and skin transitions at 100% before delivery.

| Region status in JSON | Sheet label | What to check |
| --- | --- | --- |
| `corrected` | corrected | Compare the proposed shape with the original. Check for stretched texture or uneven edges. |
| `aligned` | aligned | The matches were sufficient, but the proposal leaves this region unchanged. |
| `insufficient_evidence` | weak | No corrections were proposed for this region. Check visibility and point placement. |
| `review_alignment` | review | Registration was ambiguous or lacked context. Review the framing before trying again. |

For default and supplied landmarks, a region needs at least two distinct matches covering at least one third of its supplied points. Refinement counts each reference and candidate grid location at most once per region. Repeated points still count toward `attempted`. The matcher checks local patches in both directions and looks for corresponding edges. Match counts measure geometric support. They cannot establish whether teeth, jewelry or other generated details are authentic.

If `alignment` is `local_inconsistency`, inspect the pose and expression closely. Some regions can still receive corrections. To diagnose framing, run `ort external align` with a separate request containing the preparation and candidate IDs. See `openretouch schema portrait-request` for manual control points. Use `"mode":{"type":"original"}` only when you have verified that the frames already line up after scaling.

To revise the proposal, adjust the points or omit a questionable region, then repeat this step with a fresh PNG filename. Each preview has its own review ID. You can stop here without accepting anything.

To keep the generated image at its native resolution, continue to [step 4](#4-accept-compare-and-export).

## Use different sources for the eyes, mouth and skin

Follow steps 1–3 on a freshly imported original. The example below needs a review with facial landmarks. If you used `refine`, repeat steps 2–3 with a facial method to get the required points. This option adds one editable patch to that photo. It reuses the reviewed global alignment of the generated primary candidate. The proposed correction stays in the portrait review. You can choose a source even for a feature with weak matching evidence if you can locate it on the original.

The preparation determines the working resolution. Larger candidates are resampled into the placement. To work at a larger Quality export’s native size, import that export as a photo and prepare it as the base. Use `pinned` overrides to keep its features. Any landmarks must then be measured on that new base.

Step 1 already pinned `quality.png` as the prepared input. Use `pinned` for its eyes and mouth. To use a [different Quality strength](../examples/upscale.md#compare-strengths), import a separately prepared export with the same framing as another candidate and select its ID using the [regional source rules](#regional-source-rules).

```bash
review=$(jq -er '.id' review.json)
revision=$(ort photos show "$photo" | jq -er '.result.data.current_revision')
```

The primary candidate supplies skin, hair and every other unprotected pixel outside the overrides. To restrict it to the face and hair, add a top-level `masks` object to the patch, using the resolved target and protection masks for this photo. The resolved point groups in `review.json` determine the following three regions.

```bash
jq -n --arg preparation "$prep" --arg candidate "$candidate" \
  --arg portrait_review "$review" \
  --arg expected_revision "$revision" '
  def keep($part; $padding):
    {name:$part, area:{type:"landmarks",feature:$part,padding_pixels:$padding},
     source:{type:"pinned"},feather_pixels:4};
  {$preparation,$candidate,$expected_revision,
   blend:{sources:{$portrait_review,regions:[
     keep("left_eye";12),keep("right_eye";12),keep("lips";16)
   ]}}}' > features.json
ort external preview features.json | jq -e '.result.data' > features-preview.json
jq '{sheets:[.sheets[].artifact.path],sources}' features-preview.json
```

Inspect the PNG sheets at 100%. Check gaze direction, eyelid opening, lip tension and visible teeth. Read the [mask colors](../examples/visual-showcase.md#check-the-applied-patch-at-native-resolution) alongside `features-preview.json`.

- **Which pixels were used?** `sources.regions` lists source IDs, hashes, full and blended pixel counts, effective bounds and any matching project export. `sources.geometry[].landmark_weights` gives the mean contribution at the supplied original points. For example, a mouth weight of 0.75 describes the sampled points. The rest of the mouth can have different weights.
- **How well did the primary candidate align?** `matched` and `attempted` describe the primary candidate even when the eyes came from Quality. In a refined review, `corrected` means the proposal changes pixels within the matched region. Check the expression visually even when every point matched.

After approval, save the patch and [review the delivery](export-review.md).

```bash
ort external apply features.json --review
ort export "$photo" -o restored.jpg --review --sheet-limit 3
```

If `review batch` flags `external_patch_misalignment`, inspect the affected area with the mask on. The primary alignment check needs at least one pixel in the tile where the primary candidate still contributes 25% or more. A fully pinned tile cannot trigger that check, but a tile spanning the edge of a repair can. Check replacement features separately at 100%.

### Regional source rules

| Field | Meaning |
| --- | --- |
| `blend.sources.portrait_review` | Optional ID from `external portrait` for this preparation and primary candidate. Keep its original placement, zero offset and reviewed alignment. Omit the ID for a general patch with masks or measured areas. |
| `regions` | One to 16 uniquely named entries. Later entries take priority. A region changes only its selected pixels within the outer patch coverage. Zero strength and protected pixels retain the underlying result. |
| `source` | `{"type":"pinned"}` uses the prepared input. `{"type":"candidate","candidate":"UUID"}` uses a file imported into the same preparation. Matching placements use nominal scaling. For different placements supply an explicit `alignment` transform mapping candidate content into patch-local pixels. |
| `area` | `landmarks` uses the bounding box of `left_eye`, `right_eye`, `lips` or `jaw` plus 1–512 pixels of padding. It needs visible source points and a portrait review. `rectangle` and `ellipse` use a `rect` in patch-local pixels. `{"type":"mask","masks":{"target":"MASK_UUID"}}` uses a resolved selection with optional exclusions and protections. |
| `strength` and `feather_pixels` | Defaults are 1 and 0. Lower strength blends with the underlying choice. Feathering fades inward. Candidate alpha, patch opacity, operation strength and protections still apply. |

For example, use `{"name":"smile","area":{"type":"ellipse","rect":{"x":240,"y":350,"width":160,"height":64}},"source":{"type":"pinned"},"feather_pixels":6}` to restore the prepared smile. Adjust the rectangle to your own placement. Run `external preview` again after changing the definition. For a saved patch, use its replacement JSON from [export review](export-review.md#repair-one-area-and-recheck-it) so the edit keeps the same operation ID.

## 4. Accept, compare and export

Accept only after reviewing the sheet. For a refined review, check that `refinement.correction` is present and non-null. For a stroke-only review, check that at least one region has strokes. Acceptance creates a separate photo with the imported candidate as its initial revision. The reviewed native correction is an editable external patch with adjustable strength. Sparse and older stroke reviews replay as Liquify operations. For refined reviews, acceptance also saves a preparation for the result patch, so `external list` can show a second preparation. Use the original preparation and review IDs to reopen the review.

```bash
review=$(jq -er '.id' review.json)
result=$(ort external accept-portrait "$prep" "$review" | jq -er '.result.data.short_id')
ort inspect compare "$result" --before original --after current -o comparison.png
ort export "$result" -o corrected.png
ort project validate
```

Here `original` refers to the generated candidate on the new photo. The comparison leaves history unchanged. For a native-size comparison, export the candidate with the same lossless settings as `corrected.png` and inspect both at 100%. Pixels outside the correction stay unchanged. The `--roi` option of `inspect compare` requires aligned revision grids and cannot compare across a Liquify warp.

```bash
ort export "$result" --revision original -o candidate.png
```

### Compare against a reference PNG

For the original macOS `--refine` comparison, use `face_mesh` in step 2 and export the newly accepted revision at full strength and native size in 8-bit sRGB. The standard PNG export above defaults to 16 bits. Use a fresh filename so the reference stays intact.

```bash
ort export "$result" --bits 8 -o native.png
```

Compare decoded RGB pixels with the expected `refined.png`. Compression and metadata can change file hashes even when the pixels match. The review’s `changed_pixels` compares the correction with the generated candidate, so it can be positive even when the export matches the reference exactly. See the [batch comparison procedure](development.md#verify-two-pass-portrait-refinement) for multiple pairs.

## Reopen a saved review

In a new terminal, use the project file to list preparation IDs, review IDs, sheet paths and accepted photo IDs. A null `accepted_photo` means that review has not been accepted.

```bash
openretouch --project edit.json --json external list |
  jq '.result.data[] | .id as $prep | .portraits[]? |
      {preparation:$prep,review:.id,candidate:.request.candidate,sheet:.sheet.path,accepted_photo}'
```

Use `openretouch --project edit.json project extract-asset SHEET_PATH reopened.png` to recover the exact three-panel sheet. If you accept the same review again, OpenRetouch returns the existing result photo. To undo the most recent edit, run `openretouch --project edit.json history undo RESULT_ID`. Use `history redo RESULT_ID` to restore it.
