# Generative Portrait Restoration

Use this workflow when you like a generated portrait’s lighting and texture but the eyes, smile or jawline have shifted. Start with one principal face in a similar pose, expression and framing. Generate the candidate in the tool of your choice. OpenRetouch uses the original for geometry and samples every output pixel from the candidate.

**Check compatibility before importing.** Run `openretouch external portrait --help`. A portrait import immediately saves the project in **format version 2**, even if you never accept a correction. Version 1 editors, including the released OpenRetouch 2.7.0 CLI, refuse to open it. Keep a copy first if you still use an older editor. This build reads both formats. Ordinary imports and [external patches](../examples/visual-showcase.md#round-trip-an-external-edit-as-a-patch) keep a version 1 project in version 1.

## 1. Prepare the original and import the candidate

Use Bash and `jq` in a fresh folder with `original.jpg` and `generated.png`. Run the blocks in the same terminal. To use an existing project, change the project path in `ort`, skip creation and import of the original, and set `photo` to its short ID.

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

## 2. Locate the face on the original

Save the following as `face.json`, replacing the example coordinates with your measurements. Both the rectangle and the points use **oriented source pixels measured from the top left of the placement**. With the defaults above, that is the full original. A point at `[202,240]` in this example lies 82 pixels right and 180 pixels down from the face rectangle’s corner.

Allow space around the jaw. The rectangle must fit the placement, be at least 112 pixels wide and 48 pixels high, and have a long side at most three times its short side.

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

**Using saved vision landmarks.** Run `ort vision list "$photo"` and `ort vision show ANALYSIS_UUID` to find a subject with 478 assigned face landmarks on the same source stage. Keep the face rectangle and replace the entire `landmarks` object with `{"type":"vision","analysis":"ANALYSIS_UUID","subject":"SUBJECT_UUID"}`. Manual landmarks work without vision models.

## 3. Review the proposed correction

```bash
jq --arg preparation "$prep" --arg candidate "$candidate" \
  '. + {$preparation,$candidate}' face.json > portrait.json
ort external portrait portrait.json | jq -e '.result.data' > review.json
jq '{alignment,regions:[.regions[]|{region,attempted,matched,status}],review_notes}' review.json
ort project extract-asset "$(jq -er '.sheet.path' review.json)" review.png
```

Open `review.png`. From left to right the panels show the original, aligned candidate and proposed result. Both images are sampled at the same scale before matching. The 720-pixel limit on each panel’s long edge applies only to the preview. The project saves the sheet, alignment and proposed strokes without changing the current revision of the original.

| Region status in JSON | Sheet label | What to check |
| --- | --- | --- |
| `corrected` | corrected | Compare the proposed shape with the original. Check for stretched texture or uneven edges. |
| `aligned` | aligned | The matched points need no movement. |
| `insufficient_evidence` | weak | No strokes were proposed for this region. Check visibility and point placement. |
| `review_alignment` | review | Registration was ambiguous or lacked context. Review the framing before trying again. |

A region needs at least two distinct matches covering at least one third of its supplied points. The matcher checks local patches in both directions and looks for corresponding edges. Match counts measure geometric support. They cannot establish whether teeth, jewelry or other generated details are authentic.

If `alignment` is `local_inconsistency`, inspect the pose and expression closely. Some regions can still receive corrections. To diagnose framing, run `ort external align` with a separate request containing the preparation and candidate IDs. See `openretouch schema portrait-request` for manual control points. Use `"mode":{"type":"original"}` only when you have verified that the frames already line up after scaling.

To revise the proposal, adjust the points or omit a questionable region, then repeat this step with a fresh PNG filename. Each preview has its own review ID. You can stop here without accepting anything.

## 4. Accept, compare and export

Accept only after reviewing the sheet. At least one region must be `corrected`. Acceptance creates a separate photo with the imported candidate as its initial revision and the local warp as an editable Liquify operation.

```bash
review=$(jq -er '.id' review.json)
result=$(ort external accept-portrait "$prep" "$review" | jq -er '.result.data.short_id')
ort inspect compare "$result" --before original --after current -o comparison.png
ort export "$result" -o corrected.png
ort project validate
```

Here `original` refers to the generated candidate on the new photo. The comparison leaves history unchanged. For a native-size comparison, export the candidate with the same lossless settings as `corrected.png` and inspect both at 100%. Pixels outside the local warp stay unchanged. The `--roi` option of `inspect compare` requires aligned revision grids and cannot compare across a Liquify warp.

```bash
ort export "$result" --revision original -o candidate.png
```

## Reopen a saved review

In a new terminal, use the project file to list preparation IDs, review IDs, sheet paths and accepted photo IDs. A null `accepted_photo` means that review has not been accepted.

```bash
openretouch --project edit.json --json external list |
  jq '.result.data[] | .id as $prep | .portraits[]? |
      {preparation:$prep,review:.id,candidate:.request.candidate,sheet:.sheet.path,accepted_photo}'
```

Use `openretouch --project edit.json project extract-asset SHEET_PATH reopened.png` to recover the exact three-panel sheet. If you accept the same review again, OpenRetouch returns the existing result photo. To undo the most recent edit, run `openretouch --project edit.json history undo RESULT_ID`. Use `history redo RESULT_ID` to restore it.
