# Review and repair a delivered photo

Start with a project that contains a photo and optionally one or more [external patches](../examples/visual-showcase.md#round-trip-an-external-edit-as-a-patch). Use Bash in the project directory. Replace `PHOTO_ID` and `edit.json` with your photo and project.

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

## Inspect the whole image and the seams

1. Start at **Fit** (`F`). Compare posture and expression, and check straight lines such as window frames or brick joints.
2. Use **Next** and **Back** or the arrow keys to visit locations at **100%** (`1`). The first locations are reused notes and requested rectangles. Automatic locations follow visible mask boundaries, including internal transitions. Each step samples a neighborhood. Pan along fine edges to check for faint halos. Use **200%** to examine individual pixels.
3. Click a point in either pane to focus it. Double-click to switch between Fit and 100%. Drag to pan both panes. **Mask** (`M`) overlays primary coverage in green, hard protection in red, pinned pixels in blue, restored texture in cyan and regional candidates in yellow. Mixed colors indicate overlapping weights. Check the unmasked result too.
4. Turn **Mask** off and switch to **Final only** to judge the delivered photo. Use **Difference** at 100% to locate changes, then return to the side-by-side view to decide whether the repair looks natural.

### Choose a reference

The final panel comes from decoding the delivered file. Choose the left panel according to the question you want to answer.

| Reference | What to check |
| --- | --- |
| **Previous export** | Did the repair remove the gray edge without bending the brick joints nearby? Supply the earlier file with `--baseline` and keep the export settings consistent. |
| **Operation input** | Was the defect already visible immediately before this patch? The viewer maps that input onto the export grid. Later edits and export processing also contribute to the difference. |
| **Rendered revision** | Did the defect appear during delivery? This panel uses ordinary resizing before AI enhancement, sharpening, watermarking and encoding. |
| **Patch mask** | Where does the selected patch contribute? Use the side-by-side view to see its [color key](../examples/visual-showcase.md#check-the-applied-patch-at-native-resolution) against black. |

**Difference** compares the two 8-bit sRGB previews on the same dark background. Black means the displayed colors match, including where identical translucent edges overlap. A black result cannot establish identical alpha values or file contents. Check the delivery itself for high-bit-depth or wide-gamut color.

### Identify the patch

By default the review includes all active external patches. If there are more than 24, repeat `--operation PATCH_UUID` to select up to 24. For a requested rectangle, the viewer uses its center pixel to choose a patch. **Nearby masks** lists patches with coverage anywhere in the 16 × 16 pixel tile around the focus. Switch between them to check the exact point.

In a patch with regional sources, click a region name or a marked feature to inspect it at 100%. **Pixel sources** describes what contributed to the patch. **Primary geometry** reports the strength of the alignment evidence. A later lens change or non-linear warp can make projection unreliable. The viewer shows a warning for that patch. Use `ort external evidence "$photo" PATCH_UUID --view review` to see its native operation grid.

## Repair one area and recheck it

1. Click the problem, enter a note such as “gray edge below the arm” and press **Pin location**. Use **Save notes** and put the downloaded file in the working directory as `notes.json`. The exact pixel is saved separately from the surrounding window so it survives clipping at an image edge.
2. Check the patch ID and toggle its mask. Expand **Draft a local repair**. The outline maps the selection back to patch pixels. Choose **Pinned input** to restore pixels from the prepared base, or a compatible candidate imported into the same preparation. Adjust the width, height and inward feather in patch pixels. The rectangle stops at the patch boundary and respects the existing mask and protections.
3. Click **Save local repair JSON** and put the download in the working directory as `repair.json`. Preview it and inspect the native-size sheets before applying.

If the patch already has 16 regions, choose **Save replacement JSON** and adjust an existing region by hand. The same definition is available as `replace-OPERATION_UUID.json` in the review folder. For an irregular shape, use a resolved mask in the [regional source definition](portrait-restoration.md#regional-source-rules). Save your edited copy as `repair.json`.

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

## Use the artifacts from a script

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
