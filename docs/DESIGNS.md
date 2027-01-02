# Design specifications

These workflows define the user-visible controls, coordinate systems and saved artifacts.
Use `openretouch schema` for the machine-readable request types in your installed version.

- [Delivery viewer, notes and guarded repairs](#review-and-repair-a-delivered-photo)
- [Portrait alignment, project formats and acceptance](#generative-portrait-restoration)
- [Quality controls, progress and receipts](#fast-and-quality-upscaling)
- [Fast setup and regional blending](#export-with-nmkd-superscale-8)
- [批量编辑预检和旋转软边选区](#批量编辑预检和旋转软边选区)

## Review and repair a delivered photo

Start with a project that contains a photo and optionally one or more [external patches](https://github.com/dante-teo/openretouch/blob/main/docs/PRODUCT.md#round-trip-an-external-edit-as-a-patch). Use Bash in the project directory. Replace `PHOTO_ID` and `edit.json` with your photo and project.

```bash
ort() { openretouch --project edit.json "$@"; }
photo=PHOTO_ID
ort export "$photo" -o first.jpg --review --sheet-limit 3
```

Open `first.review/index.html` in a browser. The viewer works offline and never writes to the project. Keep the review folder together. It contains image data, file paths and edit definitions, so share only the parts you intend to disclose.

For a previous export, use its original path or the completed job UUID. This reads the revision pinned by the job, even if the photo has newer edits.

```bash
ort review export first.jpg -o window-check --roi 300,160,256,256 \
  --roi 580,460,220,180 --sheet-limit 2
```

Replace both rectangles with locations inside your image. Coordinates use **export pixels** measured from the top left, in `x,y,width,height` order. Each output directory must be new. Use `export --review --review-dir DIR` or `review export FILE -o DIR` to choose a different destination.

### Inspect the whole image and the seams

1. Start at **Fit** (`F`). Compare posture and expression, and check straight lines such as window frames or brick joints.
2. Use **Next** and **Back** or the arrow keys to visit locations at **100%** (`1`). The first locations are reused notes and requested rectangles. Automatic locations follow visible mask boundaries, including internal transitions. Each step samples a neighborhood. Pan along fine edges to check for faint halos. Use **200%** to examine individual pixels.
3. Click a point in either pane to focus it. Double-click to switch between Fit and 100%. Drag to pan both panes. **Mask** (`M`) overlays primary coverage in green, hard protection in red, pinned pixels in blue, restored texture in cyan and regional candidates in yellow. Mixed colors indicate overlapping weights. Check the unmasked result too.
4. Turn **Mask** off and switch to **Final only** to judge the delivered photo. Use **Difference** at 100% to locate changes, then return to the side-by-side view to decide whether the repair looks natural.

#### Choose a reference

The final panel comes from decoding the delivered file. Choose the left panel according to the question you want to answer.

| Reference | What to check |
| --- | --- |
| **Previous export** | Did the repair remove the gray edge without bending the brick joints nearby? Supply the earlier file with `--baseline` and keep the export settings consistent. |
| **Operation input** | Was the defect already visible immediately before this patch? The viewer maps that input onto the export grid. Later edits and export processing also contribute to the difference. |
| **Rendered revision** | Did the defect appear during delivery? This panel uses ordinary resizing before AI enhancement, sharpening, watermarking and encoding. |
| **Patch mask** | Where does the selected patch contribute? Use the side-by-side view to see its [color key](#inspect-the-whole-image-and-the-seams) against black. |

**Difference** compares the two 8-bit sRGB previews on the same dark background. Black means the displayed colors match, including where identical translucent edges overlap. A black result cannot establish identical alpha values or file contents. Check the delivery itself for high-bit-depth or wide-gamut color.

#### Identify the patch

By default the review includes all active external patches. If there are more than 24, repeat `--operation PATCH_UUID` to select up to 24. For a requested rectangle, the viewer uses its center pixel to choose a patch. **Nearby masks** lists patches with coverage anywhere in the 16 × 16 pixel tile around the focus. Switch between them to check the exact point.

In a patch with regional sources, click a region name or a marked feature to inspect it at 100%. **Pixel sources** describes what contributed to the patch. **Primary geometry** reports the strength of the alignment evidence. A later lens change or non-linear warp can make projection unreliable. The viewer shows a warning for that patch. Use `ort external evidence "$photo" PATCH_UUID --view review` to see its native operation grid.

### Repair one area and recheck it

1. Click the problem, enter a note such as “gray edge below the arm” and press **Pin location**. Use **Save notes** and put the downloaded file in the working directory as `notes.json`. The exact pixel is saved separately from the surrounding window so it survives clipping at an image edge.
2. Check the patch ID and toggle its mask. Expand **Draft a local repair**. The outline maps the selection back to patch pixels. Choose **Pinned input** to restore pixels from the prepared base, or a compatible candidate imported into the same preparation. Adjust the width, height and inward feather in patch pixels. The rectangle stops at the patch boundary and respects the existing mask and protections.
3. Click **Save local repair JSON** and put the download in the working directory as `repair.json`. Preview it and inspect the native-size sheets before applying.

If the patch already has 16 regions, choose **Save replacement JSON** and adjust an existing region by hand. The same definition is available as `replace-OPERATION_UUID.json` in the review folder. For an irregular shape, use a resolved mask in the [regional source definition](#regional-source-rules). Save your edited copy as `repair.json`.

```bash
ort external preview repair.json
```

After visual approval, apply the replacement and export with the same framing and dimensions. If the original export used a settings file or a preset, supply it again.

```bash
ort external apply repair.json --review
ort export "$photo" -o second.jpg --review --baseline first.jpg \
  --reuse-regions notes.json --sheet-limit 3
```

Open `second.review/index.html`. The most recently pinned location reopens at 100% with the previous export as reference. Check the seam with the mask off and then compare the full photo. A local change can affect nearby encoded pixels through resizing, later operations or JPEG compression.

The replacement carries the operation ID, stack index and exported revision. A newer edit causes a revision conflict. Review the newer export and use its definition. Saving regional sources requires **project format 3**, including after undo. Keep a copy before applying if you also use older versions.

### Use the artifacts from a script

```bash
ort --json review export second.jpg -o verification --baseline first.jpg \
  --reuse-regions first.review/manifest.json --sheet-limit 4 \
  | jq -e '.result.data | {job_id,revision_id,grid,sheets,locations,
      patches:[.patches[]|{operation_id,replacement,warning,sources}]}'
```

- `--reuse-regions` accepts a prior manifest or the viewer’s notes. The photo, source fingerprint, dimensions, framing and deformation must still match. Keeping the first export at a separate path also allows `--baseline` to verify its bytes.
- `--sheet-limit N` writes up to 24 native PNG strips in inspection order. Each panel shows up to 1,024 × 1,024 pixels from the specified region around its focus. Read `sheets[].panels` for the order, `region` for exact bounds and `location_index` for the zero-based index. The viewer still has the entire image.
- `manifest.json` includes the verified artifact, export options, mappings, patch IDs, source contributions and guarded replacement definitions. A mask describes the patch on the export grid. Subsequent edits can change the final pixels in that area.
- Plain `export` retains its usual job response. With `--review`, check `.result.data.job` and `.result.data.review_error` separately. If review generation fails after delivery, keep the file and run `review export JOB_UUID -o NEW_DIRECTORY`. A standalone review requires the recorded full single-photo export and rejects changed files, partial previews and comparison sheets.

## Generative Portrait Restoration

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

### 1. Prepare the original and import the candidate

Use Bash and `jq` in a fresh folder with the actual camera file and `generated.png`, the unrefined ImageGen output. The imported file is the identity reference. Use the camera file even if upstream enhancement used [Quality](#install-quality). OpenRetouch can verify a file’s hash but cannot determine whether a user already enhanced it. The candidate provides the final resolution, lighting, color and fine texture. Run the blocks in the same terminal. To use an existing project, change the project path in `ort`, skip creation and import of the original, and set `photo` to its short ID.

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

### 2. Choose the alignment method

Choose one method for `portrait.json`, then continue to [step 3](#3-review-the-proposed-correction).

| Goal | `landmarks.type` |
| --- | --- |
| Restore identity and expression from the original on macOS | [`refine`](#frame-refinement) |
| Detect points for regional selection and stroke matching | [`automatic`](#default-automatic-detection) (default when omitted) |
| Supply points for regional selection and stroke matching | [`manual` or `vision`](#supply-measurements-when-needed) |

#### Frame refinement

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

#### Default automatic detection

Automatic detection runs on Apple Silicon and needs access to the Mac graphics service. OpenRetouch looks for `face.task` and MediaPipe Tasks 0.10.35 `libmediapipe.dylib` in this order.

1. The directory set by `OPENRETOUCH_PORTRAIT_DIR`, if set.
2. `~/.local/share/openretouch/portrait`, if that directory exists.
3. The project's most recent vision installation.

The worker checks both files against the [pinned SHA-256 hashes](https://github.com/dante-teo/openretouch/blob/main/crates/engine/src/vision/runtime.rs). If a higher-priority directory is incomplete, correct that installation or point the variable at a complete directory. Acceptance, export and undo work without the model.

Create the request below and continue to [step 3](#3-review-the-proposed-correction). OpenRetouch chooses the crop and measures the face when you run `external portrait`.

```bash
jq -n --arg preparation "$prep" --arg candidate "$candidate" \
  '{$preparation,$candidate}' > portrait.json
```

OpenRetouch measures 478 points on each image at three scales. At least two scales must agree on a principal face. The review saves the resolved crop and points for regional selection. Keep the original two-ID request to repeat automatic detection. The resolved manual points can be reused for stroke matching and regional selection. Inspect the outer eye corners, gaze, lip opening and visible teeth on the sheet. A different pose, an obscured face or several similarly sized faces can prevent a reliable match.

#### Supply measurements when needed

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

### 3. Review the proposed correction

```bash
ort external portrait portrait.json | jq -e '.result.data' > review.json
jq '{alignment,refinement,regions:[.regions[]|{region,attempted,matched,status}],review_notes}' review.json
ort project extract-asset "$(jq -er '.sheet.path' review.json)" review.png
```

Open `review.png`. From left to right the panels show the original, aligned candidate and proposed result. The 720-pixel limit on each panel’s long edge applies only to the preview. The project saves the sheet, alignment and proposed correction without changing the current revision of the original.

#### Read the refinement measurements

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

#### When Mini V5 leaves the candidate unchanged

| `refinement.reason` | What to check |
| --- | --- |
| `Inconsistent profile orientation` | Only one face was detected in full profile, or the faces point in opposite directions. Check for a mirrored candidate or a change in pose. |
| `Missing profile silhouette`, `Unusable profile silhouette`, `Missing boundary in profile` or `Profile silhouette misses the face` | Check macOS support and whether the candidate shows a clear outline around the face. If the outline is obscured, try another candidate. |
| `Low-resolution guide agrees with candidate` or `Guide matches candidate after optical blur` | The images already agree at the original’s resolution or sharpness. Inspect the candidate at 100% before deciding whether it needs further edits. |

#### Read regional stroke statuses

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

### Use different sources for the eyes, mouth and skin

Follow steps 1–3 on a freshly imported original. The example below needs a review with facial landmarks. If you used `refine`, repeat steps 2–3 with a facial method to get the required points. This option adds one editable patch to that photo. It reuses the reviewed global alignment of the generated primary candidate. The proposed correction stays in the portrait review. You can choose a source even for a feature with weak matching evidence if you can locate it on the original.

The preparation determines the working resolution. Larger candidates are resampled into the placement. To work at a larger Quality export’s native size, import that export as a photo and prepare it as the base. Use `pinned` overrides to keep its features. Any landmarks must then be measured on that new base.

Step 1 pinned the original photograph as the prepared input. Use `pinned` for its eyes and mouth. To use a [different Quality strength](#compare-strengths), import a separately prepared export with the same framing as another candidate and select its ID using the [regional source rules](#regional-source-rules).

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

Inspect the PNG sheets at 100%. Check gaze direction, eyelid opening, lip tension and visible teeth. Read the [mask colors](#inspect-the-whole-image-and-the-seams) alongside `features-preview.json`.

- **Which pixels were used?** `sources.regions` lists source IDs, hashes, full and blended pixel counts, effective bounds and any matching project export. `sources.geometry[].landmark_weights` gives the mean contribution at the supplied original points. For example, a mouth weight of 0.75 describes the sampled points. The rest of the mouth can have different weights.
- **How well did the primary candidate align?** `matched` and `attempted` describe the primary candidate even when the eyes came from Quality. In a refined review, `corrected` means the proposal changes pixels within the matched region. Check the expression visually even when every point matched.

After approval, save the patch and [review the delivery](#review-and-repair-a-delivered-photo).

```bash
ort external apply features.json --review
ort export "$photo" -o restored.jpg --review --sheet-limit 3
```

If `review batch` flags `external_patch_misalignment`, inspect the affected area with the mask on. The primary alignment check needs at least one pixel in the tile where the primary candidate still contributes 25% or more. A fully pinned tile cannot trigger that check, but a tile spanning the edge of a repair can. Check replacement features separately at 100%.

#### Regional source rules

| Field | Meaning |
| --- | --- |
| `blend.sources.portrait_review` | Optional ID from `external portrait` for this preparation and primary candidate. Keep its original placement, zero offset and reviewed alignment. Omit the ID for a general patch with masks or measured areas. |
| `regions` | One to 16 uniquely named entries. Later entries take priority. A region changes only its selected pixels within the outer patch coverage. Zero strength and protected pixels retain the underlying result. |
| `source` | `{"type":"pinned"}` uses the prepared input. `{"type":"candidate","candidate":"UUID"}` uses a file imported into the same preparation. Matching placements use nominal scaling. For different placements supply an explicit `alignment` transform mapping candidate content into patch-local pixels. |
| `area` | `landmarks` uses the bounding box of `left_eye`, `right_eye`, `lips` or `jaw` plus 1–512 pixels of padding. It needs visible source points and a portrait review. `rectangle` and `ellipse` use a `rect` in patch-local pixels. `{"type":"mask","masks":{"target":"MASK_UUID"}}` uses a resolved selection with optional exclusions and protections. |
| `strength` and `feather_pixels` | Defaults are 1 and 0. Lower strength blends with the underlying choice. Feathering fades inward. Candidate alpha, patch opacity, operation strength and protections still apply. |

For example, use `{"name":"smile","area":{"type":"ellipse","rect":{"x":240,"y":350,"width":160,"height":64}},"source":{"type":"pinned"},"feather_pixels":6}` to restore the prepared smile. Adjust the rectangle to your own placement. Run `external preview` again after changing the definition. For a saved patch, use its replacement JSON from [export review](#repair-one-area-and-recheck-it) so the edit keeps the same operation ID.

### 4. Accept, compare and export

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

#### Compare against a reference PNG

For the accepted Mini V5 revision, a full-size sRGB PNG export defaults to 8-bit RGB and preserves the candidate ICC profile, including its absence. Explicit 16-bit, resize, profile conversion and later edits use normal export settings. Compare decoded RGB pixels with the frozen result. In the V5 validation run, all 28 exports preserved the native correction exactly. Some native corrections differed from the Python reference. See the [batch comparison procedure](https://github.com/dante-teo/openretouch/blob/main/docs/ARCHITECTURE.md#private-release-comparison) for multiple pairs.

### Reopen a saved review

In a new terminal, use the project file to list preparation IDs, review IDs, sheet paths and accepted photo IDs. A null `accepted_photo` means that review has not been accepted.

```bash
openretouch --project edit.json --json external list |
  jq '.result.data[] | .id as $prep | .portraits[]? |
      {preparation:$prep,review:.id,candidate:.request.candidate,sheet:.sheet.path,accepted_photo,accepted_revision:.refinement.accepted_revision}'
```

The saved `review.json` predates acceptance. Read `accepted_revision` from the project listing above. After later edits, use `openretouch --project edit.json export RESULT_ID --revision REVISION_UUID -o accepted.png` to export that exact revision.

Use `openretouch --project edit.json project extract-asset SHEET_PATH reopened.png` to recover the exact three-panel sheet. If you accept the same review again, OpenRetouch returns the existing result photo. To undo the most recent edit, run `openretouch --project edit.json history undo RESULT_ID`. Use `history redo RESULT_ID` to restore it.

## Fast and Quality upscaling

| Mode | Backend | Setup |
| --- | --- | --- |
| `fast` | NMKD Superscale 8× via ONNX Runtime | [Install the NMKD worker, model and runtime](#export-with-nmkd-superscale-8) |
| `quality` | [Kandinsky ImageSR 2.0](https://huggingface.co/kandinskylab/Kandinsky-ImageSR-2.0) Full 4B BF16 | [Install Quality](#install-quality) |

**Upgrading from SeedVR2?** Install Kandinsky separately and set `OPENRETOUCH_KANDINSKY_DIR`. Quality no longer reads `OPENRETOUCH_SEEDVR2_DIR`. Existing Quality presets without a level now request 4× instead of 8×. Check the output dimensions and texture before reusing a preset across a batch.

### Quality controls

To double a photo’s dimensions and blend in 60% of the enhanced image, replace `PHOTO_ID` with the imported photo’s ID and run

```sh
openretouch --project session.json export PHOTO_ID --upscale quality \
  --upscale-level 2 --upscale-creativity 3 --upscale-strength 0.6 -o soft.png
```

| Flag | Values | Effect |
| --- | --- | --- |
| `--upscale-level` | 1, 2 or 4 (default 4) | Use 1 to enhance at the original size, 2 to double each dimension or 4 to quadruple it. |
| `--upscale-creativity` | Integers 0–8 (default 4) | Higher values give Kandinsky more freedom to invent detail. At 0 the model still runs. |
| `--upscale-strength` | 0–1 (CLI default 1) | Blend AI output with ordinary resizing. Set strength to 0 everywhere to skip inference while keeping the output size. |

For portraits, lower creativity if the model invents texture. If you like the detail in hair and fabric, use [regional strength](#protect-skin-or-bring-out-fine-detail) to reduce the effect just on skin.

Both modes use fit resizing and cap the long edge at 7,680 pixels. For example, a 3,000 × 2,000 photo at 4× produces 7,680 × 5,120 pixels. For Quality, the worker adjusts the input size to fit the selected factor. If the target is the same size or smaller, Fast and Quality at 2× or 4× skip inference. Quality at 1× still enhances the image.

### Compare strengths

With [Quality installed](#install-quality), run this once to compare 50%, 75% and 100% at the same zoom and coordinates.

```sh
openretouch --project session.json inspect upscale PHOTO_ID \
  --upscale-level 2 --upscale-creativity 3 --strengths 0.5,0.75,1 -o strengths
```

Open `strengths/index.html` locally. Drag either pane to pan both. Choose a fixed reference on the left, then click the strength buttons to change the right panel. **Save export settings** downloads `quality-settings.json`. Move it into the working directory and use it for the same photo and revision.

```sh
openretouch --project session.json export PHOTO_ID --settings quality-settings.json \
  -o chosen.jpg --review
```

The comparison uses the export’s linear-light blend before sharpening, watermarks, output profile conversion and encoding. [Review the delivered file](#review-and-repair-a-delivered-photo) to see these final steps. If you pin points in a comparison, pass the downloaded notes to `export --review --reuse-regions`. Even a cropped preview saves full output coordinates.

For a quick PNG strip, give `-o` a new `.png` filename. `--roi` takes `x,y,width,height` in **output pixels** and crops the comparison after inference. Use two to eight distinct strengths between 0 and 1. Omitting `--strengths` selects `0.5,0.75,1`. Include `0` to see ordinary resizing. The command accepts `--settings` and retains regional overrides, so a fully overridden region can look identical at every global strength.

```sh
openretouch --project session.json inspect upscale PHOTO_ID --settings quality-settings.json \
  --strengths 0,0.5,0.75,1 --roi 100,100,256,192 -o detail.png
```

Each comparison runs inference at most once. Across commands, Quality reuses the unblended worker result when the rendered pixels, output size, level, Creativity and local model and runtime identifiers match. Changing the comparison crop, strength or regional blends can reuse the same result. A missing, corrupt or evicted entry triggers fresh inference. Read `.result.data.cache_hit` with `--json`. The cache shares OpenRetouch’s bounded local render storage. Set `OPENRETOUCH_CACHE_MIB=0` on the command to skip disk caching. The model installation is still required for a cache lookup.

### Follow an export

When stderr is a terminal, an interactive export or batch run shows updates like this one.

```text
Photo 3/5 · 279f4247 · Inference · 8/15 tiles · 01:42
```

This is the third photo in the saved plan. The current output has been running for 1 minute 42 seconds. The worker has finished 8 of its 15 inference tiles. Both Fast and the pinned Quality worker report these counts. **A full tile count only completes inference.** Compositing, encoding and publication can still take time.

Fast counts the 64 × 64 tiles in the image sent to the model, including partial tiles along the edges. For example, a 65 × 65 input spans two columns and two rows, so Fast reports four tiles regardless of the enlargement factor. Each tile counts only after inference and resampling succeed.

#### Check a running batch from another terminal

Replace `BATCH_ID` with the ID returned by `batch plan`. Use the same project and cache directory as the export. Each command reads one snapshot.

```sh
openretouch --project session.json --json batch show BATCH_ID --live \
  | jq '.result.data | {status, progress}'
```

For a single output, take `job_id` from the progress record or find the job with `jobs list`.

```sh
openretouch --project session.json --json jobs show JOB_ID --live
```

| Observation | Interpretation |
| --- | --- |
| Tile counts are null | This is expected during `loading_model` and after inference. During `inference`, [older Fast workers](#troubleshoot-the-probe) and unrecognized Quality builds may show only the stage and elapsed time. |
| Time advances but the tile count stays the same | The export process is reporting while it waits. This alone cannot tell you whether inference is advancing. |
| `progress` is null | No live snapshot is available. This can happen between outputs, after completion, when the cache is unavailable, or after an interruption. |
| Saved status is `running` but snapshots have stopped | Check the exporting terminal and the cache location. If the process exited, inspect `batch show BATCH_ID --details` before using `batch resume BATCH_ID`. |

#### Check the receipt and resume a photo

A batch command can exit successfully even when some exports failed. Check for `status: completed` in the batch receipt. For scripts, use `jq -e '.result.data.status == "completed"'` on the saved JSON response.

Human progress prints the output count, failed paths and reasons after each photo. To inspect the saved results later, omit `--live`.

```sh
openretouch --project session.json --json batch show BATCH_ID \
  | jq '.result.data | {status, completed_outputs, planned_outputs, incomplete_count, incomplete}'
```

The compact receipt lists up to 20 incomplete photos. Each entry includes a `short_id`. Look for `first_output_failure.path` and `first_output_failure.error.message` on an export failure, or `error.message` if the photo itself failed. For every output, page through `batch photos BATCH_ID` and match `outputs`, `export_jobs` and `output_errors` by index.

**A saved job ID alone does not count as a completed output.** The terminal and `completed_outputs` count a job only when its output has no recorded error. `batch show` reads the saved state. To check a file on disk now, use `jobs verify JOB_ID`.

When you resume, OpenRetouch checks previously successful files against their recorded checksums. For example, if you delete the only export in a one-photo, export-only batch, resuming reports `0/1 outputs` and `blocked`. The original job can still show `succeeded`. Resume preserves the job record and leaves a missing or changed file untouched.

- **Missing or changed file.** Restore the exact file at the recorded path if you have it. Otherwise, create a new export at a fresh path. A new export has its own job and does not repair the old receipt.
- **Fast setup failure.** Fix the reported dependency and [check the worker](#check-fast-before-a-batch) in the same environment.

After correcting the cause, replace `SHORT_ID` with the photo’s ID to resume just that photo using the saved plan. Omit `--photo SHORT_ID` to resume the whole batch.

```sh
openretouch --project session.json batch resume BATCH_ID --photo SHORT_ID
```

#### Consume progress from a script

The default `--progress auto` stays quiet with `--json` or redirected stderr. Choose `human` to force terminal-style updates, `off` to suppress them, or `json` to write one JSON object per line to stderr. The separate `--json` flag keeps stdout to one final response.

```sh
openretouch --project session.json --json --progress json batch run BATCH_ID \
  >result.json 2>progress.jsonl
jq -c 'select(.stage == "inference" and .completed_tiles != null) | {photo_index, photo_count, completed_tiles, total_tiles}' progress.jsonl
jq '.result.data.status' result.json
```

The `jq` filter includes zero when the first tile is still running. A short export may finish several tiles before the first poll, so scripts should accept any starting count. To monitor all stages as they arrive, run `tail -f progress.jsonl` in another terminal.

Stream records contain the same fields as `.result.data.progress` in a live snapshot.

- Group updates by `job_id` and `attempt`. A retry may restart the count, and one photo may have several outputs. `batch_id` is null for a standalone export.
- `photo_id` identifies the image. `photo_index` starts at 1 and refers to its position among `photo_count` photos.
- `stage` can be `preparing`, `loading_model`, `inference`, `compositing`, `encoding` or `publishing`. Some exports skip stages. Read `completed_tiles` and `total_tiles` as absolute counts. Updates may repeat or skip intermediate counts.
- `elapsed_ms` measures the current output attempt. `updated_at` is the snapshot time in Unix milliseconds.

With `OPENRETOUCH_RENDER_PROFILE=1` and `--progress json`, profiling records share the stream. They have `"type":"render_profile"` and timing data in `profile`. Without JSON progress the benchmark prefix remains `openretouch.render_profile`.

### Settings and overrides

To reuse the [2× example](#quality-controls), save this JSON as `upscale.json` for `--settings` or use it as the `options` object in an export preset.

```json
{"upscale":"quality","upscale_level":2,"upscale_creativity":3,"upscale_strength":0.6}
```

The [local editor](../examples/upscale-editor.html) starts at 60% strength. Choose Quality, draw optional regions and click **Save export settings**. To try Fast with the same strength and regions, use the saved file twice.

```sh
openretouch --project session.json export PHOTO_ID --settings upscale.json -o quality.png
openretouch --project session.json export PHOTO_ID --settings upscale.json --upscale fast -o fast.png
```

CLI flags override values from `--settings` or `--preset`. Selecting `--upscale fast` drops inherited level and creativity for that export only. Passing either flag explicitly with Fast is an error. If you edit the JSON directly, remove `upscale_level` and `upscale_creativity` when changing `upscale` to `fast`.

### Install Quality

Install Python 3.12 and Git. Use native arm64 Python on Apple Silicon. Set the directory in your shell profile so exports can find the installation. Use only a trusted directory as the worker executes its Python interpreter.

```sh
export OPENRETOUCH_KANDINSKY_DIR="$HOME/.local/share/openretouch/kandinsky"
# From the source checkout
sh examples/setup-kandinsky.sh
# Or with a Homebrew build that includes Kandinsky
# sh "$(brew --prefix openretouch)/share/openretouch/examples/setup-kandinsky.sh"
```

Allow about 7.5 GiB for the model plus space for Python dependencies. The installer downloads the pinned [runtime](https://github.com/kandinskylab/kandinsky-image-sr) and full BF16 weights into a separate environment. Exports load local files. Quality selects CUDA, then Apple MPS, then CPU. CPU inference can be slow. On Linux install a compatible CUDA build of PyTorch in the worker environment for NVIDIA acceleration. Set `OPENRETOUCH_REQUIRE_GPU=1` to disallow CPU fallback. [Fast setup](#export-with-nmkd-superscale-8) is separate.

### Compare two exports

Install both backends and set `PHOTO_ID` to the ID of a photo or crop with a long edge between 256 and 1,023 pixels. With this range, both modes run inference and produce a 1,024-pixel long edge at full strength.

```sh
printf '%s\n' '{"resize":{"max_long_edge":1024}}' > upscale-test.json
for mode in fast quality; do
    openretouch --project session.json export "$PHOTO_ID" \
        --settings upscale-test.json --upscale "$mode" -o "test-$mode.png"
done
```

Compare the same area at 100% zoom. Check fine textures, faces and lettering for invented detail before delivery.

## Export with NMKD Superscale 8×

Use NMKD for a full-photo export. OpenRetouch fits the result within 7,680 pixels on the longest edge and preserves the aspect ratio. A 1920 × 1080 export becomes 7680 × 4320. An image that already meets or exceeds the requested size uses the regular resize path.

### Install the local worker and model

Release archives install the worker beside the CLI. If you are building from the repository on macOS or Linux, build the worker separately and set its path.

```sh
cargo build --locked --release --manifest-path crates/vision/Cargo.toml \
  --no-default-features --bin openretouch-upscale
export OPENRETOUCH_UPSCALE_WORKER="$PWD/crates/vision/target/release/openretouch-upscale"
```

Install PyTorch 2.7, torchvision 0.22, Spandrel 0.4.1, ONNX 1.18, and ONNX Runtime 1.24.4 in a Python environment. The converter verifies the downloaded checkpoint's SHA-256, exports a dynamic ONNX model, and compares its output against PyTorch. Set the runtime path to the ONNX Runtime shared library for your machine, such as `libonnxruntime.so.1.24.4` on Linux or `libonnxruntime.1.24.4.dylib` on macOS.

```sh
mkdir -p target/nmkd
curl --fail --location \
  --output target/nmkd/8x_NMKD-Superscale_150000_G.pth \
  https://huggingface.co/uwg/upscaler/resolve/main/ESRGAN/8x_NMKD-Superscale_150000_G.pth
python spikes/vision/convert-nmkd.py \
  target/nmkd/8x_NMKD-Superscale_150000_G.pth target/nmkd/nmkd-superscale-8x.onnx
export OPENRETOUCH_UPSCALE_MODEL="$PWD/target/nmkd/nmkd-superscale-8x.onnx"
export OPENRETOUCH_UPSCALE_RUNTIME="/path/to/libonnxruntime.so.1.24.4"
```

### Check Fast before a batch

Run this in the same environment and sandbox as the export. No project is required.

```sh
openretouch doctor --fast
```

The check lists missing local files together. Once configured, it sends a 16 × 16 opaque image through the export worker, checks the 32 × 32 result and removes the temporary files. It downloads nothing. A failed probe exits nonzero. Plain `doctor` skips inference.

With `--json`, read `.result.data` for the resolved worker, model and runtime paths, preferred provider and `tile_progress`. Older workers may pass with an unknown provider or no tile counts. A provider such as Core ML can still delegate operations to CPU. The probe tests one tile and cannot predict full-photo memory usage or delivery time.

#### Troubleshoot the probe

| Observation | What to check |
| --- | --- |
| Missing files or `unset` | Check every listed path in the exporting shell. The worker defaults to the executable beside the CLI. The model must be the converted `.onnx` file. |
| ONNX Runtime initialization failed | Point `OPENRETOUCH_UPSCALE_RUNTIME` at the shared library for your OS and processor. The worker requires ONNX Runtime API 24 or newer. |
| Core ML reports `Failed to create a working directory` | Check that the exporting process can create directories at the reported path, including inside its sandbox. |
| Probe passes with `tile_progress: false` | Check whether `OPENRETOUCH_UPSCALE_WORKER` points to an older build. Update the worker with the CLI or unset the override to use the sibling executable. |

### Export

```sh
openretouch --project session.json export PHOTO_ID --upscale fast -o enlarged.png
```

The existing `nmkd-superscale-8x` spelling also works. In a terminal, Fast shows model loading, then completed tiles during inference. To [follow the export](#follow-an-export) from a second terminal, find the job with `jobs list` and replace `JOB_ID` below.

```sh
openretouch --project session.json jobs list
openretouch --project session.json --json jobs show JOB_ID --live
```

If a batch already failed, [inspect its receipt and resume the affected photo](#check-the-receipt-and-resume-a-photo) after fixing the cause.

### Adjust AI strength

For a softer result, try 60% on the whole photo.

```sh
openretouch --project session.json export PHOTO_ID --upscale nmkd-superscale-8x --upscale-strength 0.6 -o soft.png
```


### Protect skin or bring out fine detail

1. Save [upscale-editor.html](../examples/upscale-editor.html) locally and open it in a browser. Load a reference photo with the same orientation and crop as the export. For RAW files, use a rendered PNG or JPEG.
2. Select **Fast** for NMKD or **Quality** for Kandinsky ImageSR 2.0 Full 4B. For Quality, choose the [upscale level and creativity](#quality-controls) first. Start at 60% globally. Drag an ellipse around a face and try 20% strength with 20% feather. Choose **+ Draw** for another region, such as embroidered fabric at 80%. Clear **Ellipse** for rectangular areas. Select a region from the menu to move it or resize it with the bottom-right handle.
3. Check coverage in **Strength map**. For an approximate blend preview, use **Add full AI export** with an export from the same mode at 100% global strength with no regions. For Quality, match the level and creativity too. Hide outlines to inspect edges. The browser uses a 1,600-pixel working view and sRGB. Check the final export at 100% zoom for fine texture and color.
4. Click **Save export settings** and run the following command from the directory containing the downloaded file, using the path to your own project.

```sh
openretouch --project session.json export PHOTO_ID --settings upscale.json -o portrait.png
```

The page processes photos locally and saves a new settings file. To keep an existing resize, profile or watermark, copy all upscale fields into your current settings. Opening a new reference clears the drawn regions.

For scripted edits, this example uses 20% on the left half and 60% elsewhere.

```json
{
  "upscale": "nmkd_superscale_8x",
  "upscale_strength": 0.6,
  "upscale_regions": [
    { "x": 0, "y": 0, "width": 0.5, "height": 1, "strength": 0.2 }
  ]
}
```

Coordinates are fractions of the final image measured from the top left. Run `openretouch schema export-options` for the settings format.

### Output size

For a named size, pass a JSON file through `export --settings` or save the same options in an export preset. `resize` uses fit mode with NMKD.

```json
{
  "upscale": "nmkd_superscale_8x",
  "resize": { "max_long_edge": 3840 }
}
```

## 批量编辑预检和旋转软边选区

先对请求执行 `op apply --preflight`，再把同一份 `compound-request` 交给 `op apply` 提交。两次调用都使用请求里的 `expect_revision`。预检使用原尺寸渲染管线，项目文件、当前修订、编辑历史和选区记录保持原样。

- `openretouch --json --project portrait.json op apply request.json --preflight --evidence-dir evidence`
- `openretouch --json --project portrait.json op apply request.json`
- `openretouch schema compound-preflight` 可查看报告结构。


报告会指出导致后续步骤阻塞的操作。需要定位肤色采样失败的位置时，用 `--evidence-dir` 保存原尺寸裁切和蒙版叠图。

### 椭圆坐标和引用方式

用方向校正后的原图坐标定位椭圆。以下示例用 `union` 合并肩头和锁骨，并在同一请求中按名称引用先前创建的选区。用 `openretouch schema compound-request` 查看请求字段。

### 一份 JSON 建立肩头、锁骨和参考选区

以下坐标用于项目展示中的 1200 × 1500 像素原始人像。把原图保存为 `tang.png`，在新目录中运行示例。换用其他照片时，根据原图调整三个选区的坐标。 [汤唯，Marie Claire Korea 摄，CC BY 3.0](https://commons.wikimedia.org/wiki/File:220804_Tang_Wei_Photoshoot_for_Marie_Claire_Korea.png)

```sh
run() { openretouch --json --project portrait.json "$@"; }

run project create
imported=$(run import tang.png)
photo=$(printf '%s\n' "$imported" | jq -er '.result.data[0].short_id')
revision=$(printf '%s\n' "$imported" | jq -er '.result.data[0].current_revision')

jq -n --arg photo "$photo" --arg revision "$revision" '{
  targets: [{photo: $photo, expect_revision: $revision}],
  steps: [
    {type: "selection", name: "肩头", save_as: "肩头",
     definition: {type: "ellipse", rect: {x: 890, y: 1358, width: 154, height: 100},
                  rotation_degrees: -55, feather_px: 21}},
    {type: "selection", name: "锁骨", save_as: "锁骨",
     definition: {type: "ellipse", rect: {x: 620, y: 1197, width: 230, height: 54},
                  rotation_degrees: -8, feather_px: 19}},
    {type: "selection", name: "压光目标", save_as: "压光目标",
     definition: {type: "combine", operator: "union", inputs: [{name: "肩头"}, {name: "锁骨"}]}},
    {type: "selection", name: "参考肤色", save_as: "参考肤色",
     definition: {type: "ellipse", rect: {x: 790, y: 1266, width: 32, height: 22}}},
    {type: "edit", name: "肩颈压光", masks: {target: {name: "压光目标"}},
     reference_mask: {name: "参考肤色"},
     edit: {action: "add", strength: 0.85, adjustment: {type: "retouch",
            parameters: {tool: "skin", correction: {type: "glare_reduce"}}}}}
  ]
}' > request.json

run op apply request.json --preflight --evidence-dir evidence &&
run op apply request.json &&
run inspect compare "$photo" --roi 560,1150,580,350 -o shoulder-100-percent.png &&
run export "$photo" -o portrait-export.png
```

提交前可以修改 JSON 中的角度、软边或参考区后重跑预检。`save_as` 把名称写入选区记录，提交后可用 `masks list` 查看，再用 `masks show` 查看配方和依赖。需要修改已提交的效果时，可以用当前修订作为新请求的保护值，使用新名称保存调整后的选区，再用 `edit.action: "update"` 和原压光操作 ID 替换调整定义。
