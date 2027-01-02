# Product

OpenRetouch lets photographers and agents share an editable project, inspect a proposed
change and reproduce a delivery. A successful workflow leaves enough evidence for a
second person to identify the source, revision and exported result.

## Workflow requirements

| Stage | Expected behavior |
| --- | --- |
| Acquire | Leave originals untouched. Reference a file by default, relink moved sources or embed originals with `import --copy` for portable handoff. Verify the project before sharing. |
| Develop | Support local JPEG, PNG and TIFF editing. Report missing RAW, HEIC and analysis dependencies explicitly. Allow a new development revision without overwriting the capture. |
| Edit | Keep operations, masks and revisions addressable. Preview compound changes without committing. Respect protected pixels and preserve undo and redo history. |
| Review | Compare revisions, inspect donor texture and effective masks, and review external corrections before acceptance. Keep the candidate at its native resolution for portrait acceptance. |
| Deliver | Pin the revision and settings, detect collisions, track each attempt and verify artifacts on resume. Preserve completed exports if optional review generation fails. |
| Automate | Provide machine-readable capabilities, schemas, results and errors. Support revision guards and replay of request IDs where advertised. Keep progress separate from JSON results. |

For a portable handoff, import with `--copy`, include the JSON project and a comparison
preview, and run `project validate` after moving the project away from the originals.
A preview alone cannot recover the edit history. Treat embedded images, paths and review
folders as private. For installation and a first edit, see the [quick start](../README.md#quick-start).

## Choosing a workflow

- For a local defect, start with a heal or a protected adjustment. For a result made in
  another editor, [prepare a pinned crop](#round-trip-an-external-edit-as-a-patch).
- For changed facial structure, [review a portrait correction](DESIGNS.md#generative-portrait-restoration).
  A measured alignment or model score cannot establish likeness. Review expression and contours visually.
- For larger output, [compare upscaling modes](DESIGNS.md#fast-and-quality-upscaling).
  Inspect generated detail at delivery size.
- For a shoot, reuse presets, inspect a contact sheet and check the
  [decoded delivery](DESIGNS.md#review-and-repair-a-delivered-photo) before approval.

## Recreate the visual showcase

Use a current OpenRetouch build, `jq`, and a shell. For the patch review recipe, check that `openretouch external apply --help` lists `--review`. Save the photos you need at full resolution in a fresh folder using the names below. First run the helper block, then copy any recipe into the same terminal. Each recipe creates its own project and leaves the source photos untouched.

| Save as | Source and credit |
| --- | --- |
| `liu.jpg` | [Liu Yifei, by 刘亦菲吧官方](https://commons.wikimedia.org/wiki/File:Liu_Yifei_Portrait2.jpg) · [CC BY-SA 2.5](https://creativecommons.org/licenses/by-sa/2.5/) |
| `tang.png` | [Tang Wei, by Marie Claire Korea](https://commons.wikimedia.org/wiki/File:220804_Tang_Wei_Photoshoot_for_Marie_Claire_Korea.png) · [CC BY 3.0](https://creativecommons.org/licenses/by/3.0/) |
| `kitten.jpg` | [A kitten on the lawn, by Ilona Ilyés](https://commons.wikimedia.org/wiki/File:A_kitten_on_the_lawn_%28Pixabay%29.jpg) · [CC0](https://creativecommons.org/publicdomain/zero/1.0/) |
| `warm-kitten.jpg` | [A kitten in the hand, by Leo Rodman](https://commons.wikimedia.org/wiki/File:A_kitten_in_the_hand_%28Flickr%29.jpg) · [CC0](https://creativecommons.org/publicdomain/zero/1.0/) |
| `white-kitten.jpg` | [A focused kitten, by Ty Swartz](https://commons.wikimedia.org/wiki/File:A_focused_kitten_%28Pixabay%29.jpg) · [CC0](https://creativecommons.org/publicdomain/zero/1.0/) |

[External round trip](#round-trip-an-external-edit-as-a-patch) · [Portrait retouching](#refine-skin-texture-and-inspect-the-frequency-bands) · [Review trials](#preview-a-clipping-correction-before-accepting-it) · [Batch delivery](#deliver-five-versions-of-each-photo-in-one-batch) · [RAW development](#develop-a-camera-raw-to-a-new-revision) · [NMKD upscaling](#compare-regular-resizing-with-local-nmkd-upscaling)

```sh
run() { openretouch --json --project "$project" "$@"; }

start_demo() {
  project="$1.json"
  run project create >/dev/null || return
  photo=$(run import "$2" | jq -er '.result.data[0].short_id')
}

add_adjustment() {
  printf '%s\n' "$2" > "$1.json"
  run op add "$photo" --parameters "$1.json"
}

save_mask() {
  printf '%s\n' "$2" > "$1.json"
  run masks resolve "$photo" "$1.json" | jq -er '.result.data.mask.id'
}
```

### Recolor the jacket

Intersect a hue mask with a rectangle around the outfit. The resulting mask limits the change to saturated yellows in that area.

![Liu Yifei’s jacket in its original gold and after a masked teal recolor](images/before-after.jpg)

```sh
start_demo recolor liu.jpg

cat > hue.json <<'JSON'
{"definition":{"type":"color","range":{"type":"hue","start":68,"end":101,"transition":18,"min_chroma":0.128}}}
JSON
cat > area.json <<'JSON'
{"definition":{"type":"rectangle","rect":{"x":540,"y":600,"width":900,"height":1752}}}
JSON
hue=$(run masks resolve "$photo" hue.json | jq -er '.result.data.mask.id')
area=$(run masks resolve "$photo" area.json | jq -er '.result.data.mask.id')
jq -n --arg hue "$hue" --arg area "$area" \
  '{definition:{type:"combine",operator:"intersection",inputs:[$hue,$area]}}' > jacket.json
jacket=$(run masks resolve "$photo" jacket.json | jq -er '.result.data.mask.id')
jq -n --arg jacket "$jacket" '{type:"localized", masks:{target:$jacket},
  parameters:{operator:"color",hue_degrees:105,lightness:-0.50,saturation:-0.23}}' > jacket-color.json
run op add "$photo" --parameters jacket-color.json
run inspect compare "$photo" --max-edge 650 -o liu-yifei-recolor.jpg
```

### Make a black-and-white portrait

Remove saturation, then shape contrast with a tone curve. Both adjustments can be changed independently later.

![Tang Wei’s warm portrait beside the black-and-white revision](images/tang-wei-monochrome.jpg)

```sh
start_demo monochrome tang.png

cat > monochrome-adjustment.json <<'JSON'
{"type":"photographic","parameters":{"operator":"color","saturation":-1}}
JSON
cat > curve.json <<'JSON'
{"type":"photographic","parameters":{"operator":"curve","points":[
  {"input":0,"output":0}, {"input":0.14,"output":0.085},
  {"input":0.36,"output":0.39}, {"input":0.74,"output":0.81}, {"input":1,"output":1}
]}}
JSON
run op add "$photo" --parameters monochrome-adjustment.json
run op add "$photo" --parameters curve.json
run inspect compare "$photo" --max-edge 560 -o tang-wei-monochrome.jpg
```

### Heal a stray hair

Trace a strand near the eye with a narrow brush and give it a nearby skin sample as a donor. Compare only the affected region at native resolution.

![A stray hair in the temple close-up on the left and the healed area on the right](images/tang-wei-heal.jpg)

```sh
start_demo heal tang.png

cat > heal-adjustment.json <<'JSON'
{
  "type": "retouch",
  "parameters": {
    "tool": "heal",
    "source": {"type":"input"},
    "strokes": [{
      "stroke": {
        "id": "e89e2be6-daff-413a-b947-7ed6ae6693f6",
        "brush": {"radius":10,"hardness":0.60},
        "path": [
          {"x":800,"y":292}, {"x":805,"y":315}, {"x":808,"y":338},
          {"x":808,"y":360}, {"x":808,"y":380}, {"x":804,"y":400},
          {"x":798,"y":420}, {"x":793,"y":440}, {"x":786,"y":460},
          {"x":779,"y":480}, {"x":771,"y":500}, {"x":765,"y":520},
          {"x":761,"y":540}, {"x":759,"y":560}, {"x":761,"y":580},
          {"x":767,"y":600}, {"x":776,"y":620}, {"x":788,"y":640},
          {"x":802,"y":660}
        ]
      },
      "donor": {"type":"point","point":{"x":779,"y":292}}
    }]
  }
}
JSON
operation=$(run op add "$photo" --parameters heal-adjustment.json |
  jq -er '.result.data.graph.operations[-1].id')
run retouch inspect "$photo" "$operation" --roi 560,355,295,280 --quality 92 -o tang-wei-heal.jpg
```

### Reframe the kitten

Crop using pixel coordinates in the original image. The saved original and the tighter crop can be rendered from the same project.

![A kitten in the meadow before and after a crop brings its face and the daisies closer](images/kitten-reframe.jpg)

```sh
start_demo reframe kitten.jpg
run op crop "$photo" --x 980 --y 560 --width 2540 --height 1720
run inspect compare "$photo" --max-edge 690 -o kitten-reframe.jpg
```

### Correct a strong color cast

Cool the warm indoor lighting with white balance, then lift the shadows and compress the brightest tones. This source uses a multi-picture JPEG container. Make an SDR copy with ImageMagick first so both color recipes use the same input.

![The same kitten under warm light, corrected by white balance, then separately corrected using a reference sample](images/color-corrections.jpg)

From left to right, the original color cast, the white-balance correction, and the reference-based correction from the next recipe.

```sh
magick warm-kitten.jpg -auto-orient -resize '1800x1800>' -colorspace sRGB -strip warm-kitten-sdr.jpg
start_demo white-balance warm-kitten-sdr.jpg
add_adjustment wb-settings '{"type":"photographic","parameters":{
  "operator":"white_balance","kelvin":3550,"tint":0.15}}'
add_adjustment wb-tone '{"type":"photographic","parameters":{
  "operator":"tone","shadows":0.18,"highlights":-0.14,"highlight_compression":0.14}}'
run inspect compare "$photo" --max-edge 580 -o white-balance.jpg
```

### Match color to a reference

Save OKLab statistics from a pale-fur region in another photo. Use that sample to correct the color of a comparable area in the target. Tone, chroma, and contrast matching have independent strengths.

```sh
test -f warm-kitten-sdr.jpg || magick warm-kitten.jpg -auto-orient -resize '1800x1800>' -colorspace sRGB -strip warm-kitten-sdr.jpg
start_demo reference-match warm-kitten-sdr.jpg
reference=$(run references import white-kitten.jpg | jq -er '.result.data.id')
jq -n --arg ref "$reference" '{type:"reference",id:$ref}' > reference-source.json
printf '%s\n' '{"type":"rectangle","rect":{"x":820,"y":1490,"width":620,"height":490}}' > reference-region.json
sample=$(run samples save 'Pale fur reference' --input reference-source.json \
  --region reference-region.json --space oklab | jq -er '.result.data.id')
jq -n --arg sample "$sample" '{reference:$sample,tone:0.15,chroma:0.72,
  region:{type:"rectangle",rect:{x:783,y:537,width:126,height:105}}}' > match-settings.json
run samples match "$photo" --settings match-settings.json
run inspect compare "$photo" --max-edge 580 -o reference-match.jpg
```

### Feather an edit and protect the subject

Darken the meadow with a local exposure adjustment. A feathered protection mask reduces the adjustment over the kitten. The effective-mask view shows the coverage after protection is applied. [Effective mask close-up](images/effective-coverage.jpg)

![The meadow before and after darkening, with the kitten’s face kept bright by a feathered protection mask](images/protected-mask.jpg)

```sh
start_demo protected-mask kitten.jpg
scene=$(save_mask entire-scene '{"definition":{"type":"rectangle","rect":{
  "x":0,"y":0,"width":4056,"height":2746}}}')
subject=$(save_mask near-kitten '{"definition":{"type":"ellipse","rect":{
  "x":1290,"y":680,"width":2130,"height":1840}}}')
soft=$(save_mask feathered-protection "$(jq -n --arg input "$subject" \
  '{definition:{type:"refine",input:$input,refinement:{type:"feather",radius:128}}}')")
edit=$(jq -n --arg scene "$scene" --arg soft "$soft" '{type:"localized",
  parameters:{operator:"exposure",ev:-1.15},
  masks:{target:$scene,protections:[{mask:$soft,mode:"soft",strength:1}]}}')
operation=$(add_adjustment protected-exposure "$edit" | jq -er '.result.data.graph.operations[-1].id')
run inspect compare "$photo" --max-edge 580 -o protected-mask.jpg
run masks effective "$photo" "$operation" --roi 950,620,760,560 -o effective-coverage.jpg
```

### Compare three strengths of one style

Group white balance and tonal contrast under a single shared control. The comparison shows three strengths without changing the current revision. The same style can be applied to other photos in the project.

![OpenRetouch contact strip of Tang Wei’s portrait at 0, 50, and 100 percent style strength](images/style-strengths.jpg)

```sh
start_demo style tang.png
balance=$(add_adjustment style-balance '{"type":"photographic","parameters":{
  "operator":"white_balance","kelvin":4700,"tint":0.08}}' | jq -er '.result.data.graph.operations[-1].id')
preset=$(add_adjustment style-tone '{"type":"photographic","parameters":{
  "operator":"tone","contrast":0.28,"shadows":-0.24,"highlights":-0.12}}')
tone=$(printf '%s\n' "$preset" | jq -er '.result.data.graph.operations[-1].id')
style=$(run styles create 'Cool editorial' "$photo" --operations "$balance,$tone" |
  jq -er '.result.data.definition.defaults.id')
run styles compare "$style" "$photo" --strengths 0,0.5,1 --cell 360 -o style-strengths.jpg
```

After comparing the alternatives, apply the same style to Liu Yifei’s portrait and set the shared strength for both photos. An individual photo can also have its own override.

```sh
second=$(run import liu.jpg | jq -er '.result.data[0].short_id')
run styles apply "$style" "$second"
run styles set "$style" --strength 0.55
run styles show "$style" "$second"
```

### Refine skin texture and inspect the frequency bands

Use a local frequency-based edit on Tang Wei’s cheek. Smooth low-frequency tonal variation, keep high-frequency texture, then inspect the two frequency bands alongside the native before-and-after.

![Tang Wei’s cheek before and after texture refinement, followed by the low and high frequency evidence panels](images/frequency-bands.jpg)

```sh
start_demo frequency tang.png
cheek=$(save_mask cheek-area '{"definition":{"type":"ellipse","rect":{
  "x":488,"y":572,"width":281,"height":308}}}')
adjustment=$(jq -n --arg cheek "$cheek" '{type:"retouch",masks:{target:$cheek},
  parameters:{tool:"frequency",settings:{separation_radius:8,smoothing_radius:25,
  smoothing:0.5,texture_preservation:1,micro_tone:0.12,transition:12}}}')
operation=$(add_adjustment cheek-frequency "$adjustment" | jq -er '.result.data.graph.operations[-1].id')
run retouch inspect "$photo" "$operation" --roi 450,540,380,400 -o frequency-compare.jpg
run retouch inspect "$photo" "$operation" --roi 450,540,380,400 --view low-frequency -o frequency-low.jpg
run retouch inspect "$photo" "$operation" --roi 450,540,380,400 --view high-frequency -o frequency-high.jpg
```

### Detect flyaways for manual review

Scan a small area beside Tang Wei’s hairline and render the proposed paths. The detector saves suggestions against the current revision for review.

![Native crop of Tang Wei’s temple overlaid with the detector’s yellow candidate paths](images/flyaway-candidates.jpg)

```sh
start_demo flyaways tang.png
zone=$(save_mask temple-area '{"definition":{"type":"rectangle","rect":{
  "x":672,"y":270,"width":178,"height":365}}}')
jq -n --arg zone "$zone" '{masks:{target:$zone},roi:{x:672,y:270,width:178,height:365},
  min_length:25,threshold:0.014,limit:24}' > find-strands.json
strands=$(run retouch hair detect "$photo" find-strands.json | jq -er '.result.data.id')
run retouch hair candidates "$strands" > strand-candidates.json
run retouch hair overlay "$strands" --roi 600,245,300,420 -o flyaway-candidates.jpg
```

Open the overlay and inspect the candidates. The first proposal in this sample follows the dark strand at the temple. The next block accepts just that proposal and inpaints it on the pinned revision, creating a separate operation you can inspect.

```sh
strand=$(jq -er '.result.data.candidates[0].id' strand-candidates.json)
revision=$(jq -er '.result.data.revision_id' strand-candidates.json)
jq -n --arg strand "$strand" '[{candidate:$strand,status:"accepted"}]' > strand-review.json
run retouch hair review "$strands" strand-review.json
jq -n --arg strand "$strand" '[{candidate:$strand,method:"inpaint"}]' > strand-repair.json
run retouch hair repair "$strands" strand-repair.json --expect-revision "$revision"
run inspect compare "$photo" --roi 600,245,300,420 -o flyaway-repair.jpg
```

### Nudge an edge while pinning a background line

Use a Liquify push to move part of the jacket outline. A fixed line constrains the nearby door trim. The native comparison and grid let you inspect the extent of the displacement.

![Jacket outline before and after a local push, with a straight door edge and a displacement grid](images/constrained-warp.jpg)

```sh
start_demo constrained-warp liu.jpg
operation=$(add_adjustment jacket-warp '{"type":"retouch","parameters":{
  "tool":"liquify","max_displacement":30,
  "constraints":{"lines":[[{"x":1354,"y":1420},{"x":1354,"y":1970}]]},
  "strokes":[{"mode":"push","vector":[-24,0],"stroke":{
    "id":"85b003b4-487d-4d9e-abb1-403866f7cb51","brush":{"radius":70,"hardness":0.38},
    "path":[{"x":1287,"y":1670}]}}]}}' | jq -er '.result.data.graph.operations[-1].id')
run retouch inspect "$photo" "$operation" --roi 1100,1450,440,450 -o constrained-warp.jpg
run retouch inspect "$photo" "$operation" --roi 1100,1450,440,450 --view grid -o warp-grid.jpg
```

### Preview a clipping correction before accepting it

Add a deliberately strong exposure edit so `review batch` can flag clipping. Try a lower exposure, inspect the staged comparison, and accept the trial only after review.

![Clipped highlights in the accepted exposure edit beside restored detail in the staged correction trial](images/clipping-trial.jpg)

```sh
start_demo correction-trial liu.jpg
bad=$(run op exposure "$photo" --ev 1.15)
revision=$(printf '%s\n' "$bad" | jq -er '.result.data.id')
operation=$(printf '%s\n' "$bad" | jq -er '.result.data.graph.operations[-1].id')
mkdir trial-evidence
run review batch --photo "$photo" --issue clipping > clipping-findings.json
jq -n --arg photo "$photo" --arg op "$operation" --arg rev "$revision" \
  '{photo:$photo,operation:$op,expected_revision:$rev,adjustment:{type:"exposure",ev:0.08}}' > lower-exposure.json
run review trial lower-exposure.json --artifacts-dir trial-evidence > trial-result.json
jq -r '.result.data.comparison.path' trial-result.json
```

After you review the comparison, run the following to commit the change and check the accepted revision.

```sh
run review accept lower-exposure.json --verify
```

### Round-trip an external edit as a patch

For a generated portrait that should keep its own resolution and lighting, use [Generative Portrait Restoration](DESIGNS.md#generative-portrait-restoration). The patch workflow below places the returned pixels back onto the original photo’s grid.

Send a native-size crop to another image editor. In this example ImageMagick covers a bright yellow flower with nearby grass. You can also open `patch-input.png` in your editor of choice and save a same-size `patch-edited.png`. Bring the resulting PNG back as a candidate, compare it, and apply it as a feathered operation on the pinned revision. The project embeds the applied inputs and exposes the patch’s effective blend as evidence.

![The bright yellow flower at upper left disappears after an externally edited crop is applied back as a patch](images/external-round-trip.jpg)

```sh
start_demo external-patch kitten.jpg
revision=$(run photos show "$photo" | jq -er '.result.data.current_revision')
jq -n --arg photo "$photo" '{photo:$photo,crop:{x:180,y:670,width:600,height:550}}' > patch-prepare.json
prepared=$(run external prepare patch-prepare.json)
preparation=$(printf '%s\n' "$prepared" | jq -er '.result.data.id')
asset=$(printf '%s\n' "$prepared" | jq -er '.result.data.manifest.image.path')
run project extract-asset "$asset" patch-input.png

magick patch-input.png \
  \( +clone -crop 160x320+440+90 +repage -flop -resize '320x320!' \
     \( -size 320x320 xc:black -fill white -draw 'ellipse 160,160 130,138 0,360' -blur 0x16 \) \
     -alpha off -compose CopyOpacity -composite \) \
  -geometry +124+95 -compose Over -composite patch-edited.png

jq -n --arg preparation "$preparation" --arg path "$PWD/patch-edited.png" \
  '{$preparation,$path,label:"Flower cleanup in ImageMagick"}' > patch-import.json
candidate=$(run external import patch-import.json | jq -er '.result.data.id')
run external compare "$preparation" > patch-candidates.json
jq -er '.result.data.artifact.path' patch-candidates.json
```

#### Check the applied patch at native resolution

Open the candidate comparison first. If you accept the result, run the block below. **Applying saves a revision before generating the review.** Keep the response file so you can inspect the same operation again, even after other edits. Reuse the request ID only to retry the same application. Give a replacement patch a new ID.

```sh
jq -n --arg preparation "$preparation" --arg candidate "$candidate" --arg expected_revision "$revision" \
  '{$preparation,$candidate,$expected_revision,blend:{feather_pixels:24}}' > patch-apply.json
run external apply patch-apply.json --review --request-id flower-cleanup > patch-applied.json
operation=$(jq -er '.result.data.operation_id' patch-applied.json)
committed=$(jq -er '.result.data.revision.id' patch-applied.json)
jq -r '.result.data | if .review_error then .review_error.message else .review.sheets[].artifact.path end' patch-applied.json
```

If the command prints a review error, [regenerate the sheets](#recheck-without-applying-again). Otherwise open the printed PNGs at 100%. The left panel shows the input to this operation, including earlier edits. The middle shows the patch after blending. The right overlays the mask on the result.

| Overlay | What to inspect |
| --- | --- |
| Green | Primary candidate coverage. Look for the old image showing through a weak edge. |
| Yellow | A regional candidate contributes here. Check its transition into the primary candidate at 100%. |
| Red | Hard protection. Check that the protected pixels match the left panel. |
| Blue | Whole pixels restored from the input saved during preparation. |
| Cyan | Fine texture restored from that input within the remaining patch coverage. |

Colors can mix at feathered edges. If a regional candidate completely replaces a restoration, the overlay turns yellow there. A pinned override restores the prepared input and appears blue.

Each panel includes up to 32 pixels of surrounding context. When the padded area exceeds 1,024 pixels on either axis, adjacent sheets overlap by 64 pixels. Each sheet records its pixel bounds in `region`. The inspection cache can evict old sheets. Copy any PNGs you want to keep to a separate folder.

#### Recheck without applying again

If `review_error` is present and non-null, **the edit is already saved**. Resolve the reported issue, then regenerate the sheets with the recorded IDs. Use the same command whenever you need to isolate the step that introduced a seam.

```sh
run external evidence "$photo" "$operation" --revision "$committed" --view review \
  | jq -er '.result.data.sheets[].artifact.path'
```

To check the finished edit, compare the original with the current revision, including edits made after the patch.

```sh
run external evidence "$photo" "$operation" --view review --baseline original \
  | jq -er '.result.data.sheets[].artifact.path'
```

You can substitute a saved revision ID for `original` and select the revision shown in the middle panel with `--revision`. The selected revision must contain the operation. If a crop or warp prevents alignment, or the two full renders exceed the memory budget, omit `--baseline` to inspect the operation alone.

To check restoration coverage on the operation input, use the two-panel mask view.

```sh
run external evidence "$photo" "$operation" --view masks | jq -er '.result.data.artifact.path'
```

Here green shows total effective coverage, red shows hard protection, and blue shows how much restoration survives regional overrides. Green and blue can overlap. Use `--view review` to distinguish individual source types.

For a dependency check, a difference map and the wider gallery comparison, run

```sh
run external inspect "$photo" "$operation" > patch-status.json
run external evidence "$photo" "$operation" --view difference > patch-evidence.json
run inspect compare "$photo" --roi 240,695,1810,1100 -o external-round-trip.jpg
```

For a final check after resizing and encoding, [review the delivered file and reopen a repair at the same coordinates](DESIGNS.md#review-and-repair-a-delivered-photo).

### Build a labeled contact sheet

Import a handful of photos and inspect their current revisions in one file. The CLI includes each photo’s short ID, which you can use to open that photo or pass it to a batch selection.

![A labeled contact sheet showing Liu Yifei, Tang Wei, and a kitten from one OpenRetouch project](images/session-contact.jpg)

```sh
start_demo contact liu.jpg
others=$(run import tang.png kitten.jpg | jq -er '[.result.data[].short_id] | join(",")')
run inspect contact "$photo,$others" --columns 3 --cell 320 -o contact-sheet.jpg
```

### Deliver five versions of each photo in one batch

Run the repository’s delivery example on a pair of photos. It dry-runs the plan, writes five formats or sizes per photo, verifies each output job, and reopens the saved project. The outputs include a 4:5 crop, a 16-bit ProPhoto RGB TIFF, and a version with two positioned SVG watermarks. [Batch delivery script](../examples/batch-delivery.sh)

![Two rows of OpenRetouch exports, each showing a 16-bit PNG master preview, a 4-to-5 crop, and the dual-watermark output](images/batch-delivery.jpg)

Each row shows the master PNG, the social crop, and the dual-watermark JPEG in that order.

```sh
bash /path/to/openretouch/examples/batch-delivery.sh delivered liu.jpg tang.png
```

### Develop a camera RAW to a new revision

Set up RawTherapee 5.13 first. Use the Sony sample from the repository’s camera qualification set and save it as `Sony-DSC-R1.SR2`. The comparison shows the baseline RAW conversion alongside new exposure, highlight recovery, and hot-pixel settings. [Sample download](https://github.com/tellodaniel/revelraw-sample-raw-files/releases/download/v1/Sony-DSC-R1.SR2) · [Fixture provenance](../spikes/benchmark/corpus.json)

![Baseline Sony RAW conversion of orange poppies beside the brighter revised development](images/raw-development.jpg)

```sh
start_demo camera-raw Sony-DSC-R1.SR2
printf '%s\n' '{"exposure_ev":0.75,"highlight_recovery":true,"hot_pixel_filter":true}' > develop.json
run raw develop "$photo" --settings develop.json
run inspect compare "$photo" --max-edge 590 -o raw-development.jpg
```

### Compare regular resizing with local NMKD upscaling

Use the worker, model and ONNX Runtime from the [NMKD setup guide](DESIGNS.md#export-with-nmkd-superscale-8). This example creates a small crop on purpose, then renders it at the same final size with the regular resizer and with NMKD Superscale 8×. The source crop measures 128 pixels on the long edge. Both exports measure 1,024 pixels on the long edge.

![Equal-size crops of the kitten from regular resizing and NMKD upscaling, showing the model’s different treatment of fur and whiskers](images/nmkd-comparison.jpg)

Regular resize on the left, NMKD on the right. The comparison shows the same portion of each export at native scale.

```sh
magick kitten.jpg -crop 2540x1720+980+560 +repage -resize 128x128 -strip kitten-small.png
start_demo nmkd-demo kitten-small.png
printf '%s\n' '{"resize":{"width":1024,"height":696,"mode":"fit","allow_upscale":true}}' > resize-only.json
printf '%s\n' '{"upscale":"nmkd_superscale_8x","resize":{"width":1024,"height":696,"mode":"fit","allow_upscale":true}}' > resize-nmkd.json
run export "$photo" --settings resize-only.json -o regular-resize.png
run export "$photo" --settings resize-nmkd.json -o nmkd-resize.png
```

### Other workflows to try

| Goal | Example |
| --- | --- |
| Move an edit back or forward in history | [Update, undo, compare, and export a pinned revision](../examples/workflow.sh) |
| Make several guarded edits together | [Resolve two masks and apply a protected adjustment atomically](../examples/selection-workflow.sh) |
| Reuse a look across several photos | [Capture tone and color operations as a preset and apply them to another photo](../examples/base-correction.sh) |
| Check a frame before sending it to print | [Run `inspect clipping` and export with explicit ICC and metadata options](../examples/base-correction.sh) |
| Analyze people and object boundaries with local models | [Run the Apple Silicon subject and mask qualification with pinned inputs](ARCHITECTURE.md#apple-silicon-vision) |
| Check support for a particular camera RAW | [Run the nine-format RAW qualification on Linux](../spikes/qualify-raw-matrix.sh) |
