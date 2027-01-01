# Generative Portrait Restoration

Use this workflow when you like a generated portrait’s lighting and texture but the eyes, smile or jawline have shifted. For face-specific correction, start with one principal face in a similar pose, expression and framing. For automatic expression correction on macOS, use [asdRefine Mini V5](#frame-refinement). Generate the candidate in the tool of your choice. After reviewing alignment, you can [choose pixel sources by region](#use-different-sources-for-the-eyes-mouth-and-skin) on the prepared photo or [restore facial structure on a separate candidate photo](#4-accept-compare-and-export). The second path samples the candidate at its native size.

**Check which engine you’re running.** Run `openretouch schema portrait-request` and look for `asdRefine Mini V5` in the description of `refine`. Older builds also recognize the word `refine`. Omitting `landmarks` selects the separate automatic point workflow.

**Keep a copy before saving a Mini V5 review if you still use OpenRetouch 2.12.** Saving the review upgrades the project to format 5 immediately. OpenRetouch 2.12 cannot open that copy. The new CLI can open format-4 reviews and saved Mini V4 reviews. To apply Mini V5 to an older project, create a fresh review from the original and the unrefined candidate. Reopening a saved review preserves its existing correction.

| Action | Minimum project format |
| --- | --- |
| Import with `"portrait":true` or save a stroke-only review | 2 |
| Save a patch with regional sources, even if later undone | 3 |
| Reopen a raster review saved before Mini V4 | 4 |
| Save a Mini V4 or V5 review, including an unchanged or unaccepted result | 5 |

The highest applicable version wins. Check it with `ort project info | jq '.result.data.schema_version'` after the steps below.

## 1. Prepare the original and import the candidate

Use Bash and `jq` in a fresh folder with the actual camera file and `generated.png`, the unrefined ImageGen output. The imported file is the identity reference. Use the camera file even if upstream enhancement used [Quality](../examples/upscale.md#install-quality). OpenRetouch can verify a file’s hash but cannot determine whether a user already enhanced it. The candidate provides the final resolution, lighting, color and fine texture. Run the blocks in the same terminal. To use an existing project, change the project path in `ort`, skip creation and import of the original, and set `photo` to its short ID.

```bash
ort() { openretouch --project edit.json --json "$@"; }
ort project create
photo=$(ort import --copy original.jpg | jq -er '.result.data[0].short_id')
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
| Restore identity and expression from the original on macOS | [`refine`](#frame-refinement) |
| Detect points for regional selection and stroke matching | [`automatic`](#default-automatic-detection) (default when omitted) |
| Supply points for regional selection and stroke matching | [`manual` or `vision`](#supply-measurements-when-needed) |

### Frame refinement

Use `refine` for same-framing, single-person photographs on macOS. The engine runs asdRefine Mini V5 offline using the original file and retained candidate. Use the full stage 0 image and full candidate placement. Omit `mode` or specify `{"type":"original"}`. The optional `face` rectangle affects only the sheet.

```bash
jq -n --arg preparation "$prep" --arg candidate "$candidate" \
  '{$preparation,$candidate,landmarks:{type:"refine"}}' > portrait.json
```

| Input | Requirements |
| --- | --- |
| Original | One opaque JPEG or PNG. Grayscale PNGs can be 8-bit or 16-bit. Refine uses the high byte of 16-bit samples and applies EXIF orientation before comparing dimensions. |
| ImageGen candidate | One upright 8-bit RGB or fully opaque RGBA PNG in sRGB. Convert Display P3 and linear RGB to sRGB before import. Changing the profile name alone does not convert the pixels. |
| Framing | Use the same moment, pose and crop. The resolutions can differ. A relative aspect ratio difference above 0.5% produces an unchanged review. |

Mini V5 uses Apple Vision to check the principal face in each image. The original guides the correction. The candidate supplies the color and texture, and its landmarks help limit where edits can occur. For a full profile, both faces must point the same way. Vision must also be able to separate the person from the background in the candidate. This profile check requires macOS 12 or later.

Refine checks the candidate’s PNG cICP color metadata and tests how its ICC profile maps sample colors. An untagged candidate is treated as sRGB. If a file contains transparency, composite it onto the intended background before importing it.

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

OpenRetouch measures 478 points on each image at three scales. At least two scales must agree on a principal face. The review saves the resolved crop and points for regional selection. Keep the original two-ID request to repeat automatic detection. The resolved manual points can be reused for stroke matching and regional selection. Inspect the outer eye corners, gaze, lip opening and visible teeth on the sheet. A different pose, an obscured face or several similarly sized faces can prevent a reliable match.

### Supply measurements when needed

Use this path for a specific face, for partial corrections or when the model is unavailable. A crop alone cannot select a different subject. With automatic detection, a supplied crop must contain the automatically computed face rectangle.

Save the following as `face.json`, replacing the example coordinates with your measurements. Both the rectangle and the points use **oriented source pixels measured from the top left of the placement**. With the defaults above, that is the full original. A point at `[202,240]` in this example lies 82 pixels right and 180 pixels down from the face rectangle’s corner.

Allow space around the jaw for local stroke matching. The rectangle must fit the placement, be at least 112 pixels wide and 48 pixels high, and have a long side at most three times its short side.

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

For supplied points, include several distinct visible landmarks per feature. Merge your measurements with the IDs before review.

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

For Mini V5, check `refinement.status` before accepting. The top-level `alignment` can be `user_specified` because Refine assumes matching frames. The model checks alignment separately.

| Outcome | What to do |
| --- | --- |
| `processed` | Inspect the eyes, mouth and outline against the original. Check `changed_pixels` to see whether a patch was produced. |
| `unchanged` | Read `reason`. For ambiguous landmarks, use a pair with one clear principal face. For poor alignment, check the original, crop and pose. Changing the preview rectangle cannot change the detected face. |
| CLI error | Check that the imported files are available and unmodified, the preparation uses the full stage 0 original, and the candidate meets the input requirements. Resolve the error before creating a new review. |

| Field in `refinement` | Interpretation |
| --- | --- |
| `detections` | V5 reports `[1,0]` when it returns a face span and `[0,0]` otherwise. The second value stays zero even when Vision checks the candidate. Use `status` and `reason` to interpret the result. |
| `area` | Bounds of changed pixels in candidate coordinates, or the whole frame if none changed. |
| `outer_eye_distance` | Face span in candidate pixels. A profile uses an estimate from face width. |
| `changed_pixels` | Number of candidate RGB pixels changed by the model. |
| `correction` | Editable raster patch when pixels changed. |
| `accepted_revision` | Exact revision eligible for native RGB export after acceptance. |

### When Mini V5 leaves the candidate unchanged

| `refinement.reason` | What to check |
| --- | --- |
| `Inconsistent profile orientation` | Only one face was detected in full profile, or the faces point in opposite directions. Check for a mirrored candidate or a change in pose. |
| `Missing profile silhouette`, `Unusable profile silhouette`, `Missing boundary in profile` or `Profile silhouette misses the face` | Check macOS support and whether the candidate shows a clear outline around the face. If the outline is obscured, try another candidate. |
| `Low-resolution guide agrees with candidate` or `Guide matches candidate after optical blur` | The images already agree at the original’s resolution or sharpness. Inspect the candidate at 100% before deciding whether it needs further edits. |

### Read regional stroke statuses

The separate point workflows produce proposed Liquify strokes. Inspect these regional statuses on the review sheet.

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

Step 1 pinned the original photograph as the prepared input. Use `pinned` for its eyes and mouth. To use a [different Quality strength](../examples/upscale.md#compare-strengths), import a separately prepared export with the same framing as another candidate and select its ID using the [regional source rules](#regional-source-rules).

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

Accept only after reviewing the sheet. For Mini V5, check the status and reason. Accepting an unchanged review creates a copy of the candidate with no correction operation. For a stroke-only review, check that at least one region has strokes. Acceptance creates a separate photo with the imported candidate as its initial revision. The reviewed native correction is an editable external patch with adjustable strength. Sparse and older stroke reviews replay as Liquify operations. When a raster correction exists, acceptance also saves a preparation for the result patch, so `external list` can show a second preparation. Use the original preparation and review IDs to reopen the review.

```bash
review=$(jq -er '.id' review.json)
result=$(ort external accept-portrait "$prep" "$review" | jq -er '.result.data.short_id')
ort inspect compare "$result" --before original --after current -o comparison.png
ort export "$result" -o corrected.png
ort project validate
```

Here `original` refers to the generated candidate on the new photo. The comparison leaves history unchanged. For a native-size Mini V5 comparison, export the candidate at 8 bits per channel and inspect both images at 100%. Compare decoded RGB samples because the two PNGs can differ in alpha layout and metadata. Pixels outside the correction stay unchanged. The `--roi` option of `inspect compare` requires aligned revision grids and cannot compare across a Liquify warp.

```bash
ort export "$result" --revision original --bits 8 -o candidate.png
```

### Compare against a reference PNG

For the accepted Mini V5 revision, a full-size sRGB PNG export defaults to 8-bit RGB and preserves the candidate ICC profile, including its absence. Explicit 16-bit, resize, profile conversion and later edits use normal export settings. Compare decoded RGB pixels with the frozen result. In the [V5 validation run](mini-v5-validation.md), all 28 exports preserved the native correction exactly. Some native corrections differed from the Python reference. See the [batch comparison procedure](development.md#private-release-comparison) for multiple pairs.

## Reopen a saved review

In a new terminal, use the project file to list preparation IDs, review IDs, sheet paths and accepted photo IDs. A null `accepted_photo` means that review has not been accepted.

```bash
openretouch --project edit.json --json external list |
  jq '.result.data[] | .id as $prep | .portraits[]? |
      {preparation:$prep,review:.id,candidate:.request.candidate,sheet:.sheet.path,accepted_photo,accepted_revision:.refinement.accepted_revision}'
```

The saved `review.json` predates acceptance. Read `accepted_revision` from the project listing above. After later edits, use `openretouch --project edit.json export RESULT_ID --revision REVISION_UUID -o accepted.png` to export that exact revision.

Use `openretouch --project edit.json project extract-asset SHEET_PATH reopened.png` to recover the exact three-panel sheet. If you accept the same review again, OpenRetouch returns the existing result photo. To undo the most recent edit, run `openretouch --project edit.json history undo RESULT_ID`. Use `history redo RESULT_ID` to restore it.
