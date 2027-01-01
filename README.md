<div align="center">

<img src="docs/images/openretouch-icon.png" width="96" height="96" alt="OpenRetouch icon, a mint pen nib on a white ring">

# OpenRetouch

**English** · [简体中文](README.zh-CN.md)

**A photo editor you can script, review, and rerun.**

</div>

OpenRetouch is an open-source, non-destructive photo editor for the terminal and AI agents. Develop a RAW file, retouch a portrait, or deliver an entire shoot from one project. Edits are saved as revisions you can compare, revisit, and export. Your originals stay untouched.

[Start with an agent](#start-with-an-agent) · [See the results](#see-the-results) · [Browse all examples](#example-workflows) · [Download](https://github.com/dante-teo/openretouch/releases/latest)

![Liu Yifei’s jacket before and after selective recoloring, from golden yellow to teal](docs/images/before-after.jpg)

**Selective recolor.** A hue mask isolates Liu Yifei’s golden jacket and turns it teal while keeping her skin tones and the background intact. Original on the left, edited revision on the right.

*Photo by 刘亦菲吧官方. The recolored comparison is shared under the same license.* [Source photo](https://commons.wikimedia.org/wiki/File:Liu_Yifei_Portrait2.jpg) · [CC BY-SA 2.5](https://creativecommons.org/licenses/by-sa/2.5/)

## Start with an agent

Open a terminal-enabled agent in your working folder and ask it to [install OpenRetouch](#install). For example, “Make this portrait feel like a film still. Keep the skin tones natural and show me a before-and-after preview for approval before exporting.”

## See the results

OpenRetouch rendered each comparison. These side-by-sides put the original on the left.

### Edit in another app and patch the result back in

OpenRetouch exported a native-resolution crop. ImageMagick replaced the bright yellow flower at upper left with nearby grass. OpenRetouch imported the edited PNG as a candidate, feathered it into the pinned revision, and kept the patch editable in the project.

![The same kitten and meadow crop before and after an external patch removes the bright yellow flower at upper left](docs/images/external-round-trip.jpg)

*Photo by Ilona Ilyés. The edited panel shows the applied patch.* [Source photo](https://commons.wikimedia.org/wiki/File:A_kitten_on_the_lawn_%28Pixabay%29.jpg) · [CC0](https://creativecommons.org/publicdomain/zero/1.0/) · [Recreate the external round trip](examples/visual-showcase.md#round-trip-an-external-edit-as-a-patch)

### Tang Wei in black and white

Convert the warm color portrait to black and white, then use a tone curve to deepen the shadows and bring out the highlights.

![Tang Wei’s original warm-toned portrait beside a high-contrast black-and-white version](docs/images/tang-wei-monochrome.jpg)

### Heal a stray hair at native resolution

Trace a single strand near Tang Wei’s eye, heal it with texture sampled from nearby skin, and inspect the edited pixels side by side.

![A close-up of Tang Wei’s eye and temple before and after healing a dark strand of hair](docs/images/tang-wei-heal.jpg)

*Both Tang Wei comparisons use the same Marie Claire Korea photo. The right panels show the black-and-white grade and the local heal, respectively.* [Source photo](https://commons.wikimedia.org/wiki/File:220804_Tang_Wei_Photoshoot_for_Marie_Claire_Korea.png) · [CC BY 3.0](https://creativecommons.org/licenses/by/3.0/)

### From a meadow scene to a kitten close-up

Save a tighter crop around the kitten and daisies as a new revision. The full frame stays available in the same project.

![A kitten in a wide meadow scene beside a tighter crop focused on its face and the daisies](docs/images/kitten-reframe.jpg)

*Photo by Ilona Ilyés. The edited panel is cropped.* [Source photo](https://commons.wikimedia.org/wiki/File:A_kitten_on_the_lawn_%28Pixabay%29.jpg) · [CC0](https://creativecommons.org/publicdomain/zero/1.0/)

[See the rest of the gallery and recreate the edits](examples/visual-showcase.md)

## What you can do

- **Develop and grade.** Work with camera RAW, HEIC, JPEG, PNG, or TIFF. Adjust exposure, curves, white balance, and color, or build a reusable look from a reference photo.
- **Retouch at native resolution.** Heal blemishes, repair flyaways, and refine skin texture. Use soft masks to target an area and protect nearby detail. For edits made in another tool, bring the result back as an aligned, editable patch.
- **Review individual edits.** Compare revisions, inspect masks and donor pixels, or preview a correction before accepting it. After applying an external patch, [check its seams at 100%](examples/visual-showcase.md#check-the-applied-patch-at-native-resolution).
- **Check the delivered file.** [Walk patch edges on the actual export](docs/export-review.md), pin a problem, draft a local repair and compare the next export at the same coordinates.
- **Deliver a whole shoot.** Reuse presets, check for filename collisions, [follow export progress](examples/upscale.md#follow-an-export), and resume interrupted batches. Export color-managed JPEG, PNG, or TIFF with control over ICC profiles, metadata, sizing, and watermarks.

## Install

On **Apple Silicon**, install with Homebrew.

```sh
brew install dante-teo/tap/openretouch
```

Standalone archives are available for **Apple Silicon** and **Linux x86-64**. Extract the archive into its own folder and run `./openretouch doctor` there. Add that folder to your `PATH` to use `openretouch` from anywhere. [Release downloads and SHA-256 checksums](https://github.com/dante-teo/openretouch/releases/latest)

<details>
<summary>Build from source</summary>

Install stable Rust and Cargo. On macOS, install the Apple Command Line Tools and CMake. The build script fetches and verifies the pinned OpenCV source once on macOS. Cargo installs the CLI into its bin directory, normally `~/.cargo/bin`.

```sh
git clone https://github.com/dante-teo/openretouch.git
cd openretouch
bash spikes/build-refine.sh
cargo install --path crates/cli --locked
openretouch doctor
```

</details>

JPEG, PNG, and TIFF editing is available with the core CLI. Camera RAW development requires RawTherapee 5.13, and HEIC import requires libheif with HEVC decoding. Automatic subject analysis requires the local vision worker and models and is qualified on Apple Silicon. Check your setup with `openretouch capabilities --category dependencies`.

## Quick start

Run this in a fresh working directory with `jq` installed. Replace `/path/to/photo.jpg` with a photo of your own.

```sh
openretouch --project edit.json project create
photo_id=$(openretouch --json --project edit.json import /path/to/photo.jpg |
  jq -er '.result.data[0].short_id')

openretouch --project edit.json op exposure "$photo_id" --ev 0.5
openretouch --project edit.json inspect compare "$photo_id" -o before-after.jpg
openretouch --project edit.json export "$photo_id" -o final.jpg
```

Open `before-after.jpg` to see the original and edited revision side by side. `edit.json` keeps the edit history, so you can reopen the same project and keep working.

Imports reference your originals by default. Use `import --copy` to embed a copy in the project file, or `photos relink PHOTO_ID NEW_PATH` if an original moves. Masks and external patch inputs are embedded in the project.

### Correct a generated portrait

On macOS, use [asdRefine Mini V5](docs/portrait-restoration.md#frame-refinement) when a generated portrait changes the eyes, smile or jawline. Use the same pose and framing in both images. Prepare the full original photo at stage 0, import the unrefined ImageGen PNG with `"portrait":true`, and set `"landmarks":{"type":"refine"}`. Refine runs offline with Apple Vision and embedded weights. It needs neither a Quality intermediate nor a MediaPipe installation.

[Review the correction](docs/portrait-restoration.md#3-review-the-proposed-correction) before accepting it. Acceptance creates a separate photo at the candidate’s native resolution. If the result is `unchanged`, the review explains why and acceptance keeps the candidate as supplied.

To [choose a source for each region](docs/portrait-restoration.md#use-different-sources-for-the-eyes-mouth-and-skin), use the separate point workflow. Omitting `landmarks` selects [automatic detection](docs/portrait-restoration.md#default-automatic-detection), which needs Apple Silicon and MediaPipe. You can also [supply points manually](docs/portrait-restoration.md#supply-measurements-when-needed) and use a [Quality export](examples/upscale.md#compare-strengths) for selected features.

**Project compatibility.** Keep a copy if you use an older editor. A portrait import requires format 2. Saving regional sources requires at least format 3, even after undo. Pre-Mini raster reviews use format 4. **Saving a Mini V4 or V5 review requires project format 5**, even before you accept it. Reopening a V4 review preserves its correction. To use V5, create a new review from the original and unrefined candidate. Ordinary patch previews and export reviews leave the format unchanged.

### Review a final export

```sh
openretouch --project edit.json export PHOTO_ID -o first.jpg --review --sheet-limit 3
```

Open `first.review/index.html` locally. Use the arrow keys to follow patch boundaries, `F` for the whole frame, `1` for 100% and `M` for the mask. Click a problem area, save a note and draft a repair. [Preview, apply and reopen the same spot](docs/export-review.md#repair-one-area-and-recheck-it). For a file you already exported, use `review export first.jpg -o another-review`.

### Check a patch or a running export

Once you have a [patch definition](examples/visual-showcase.md#round-trip-an-external-edit-as-a-patch), `external apply patch-apply.json --review` saves the edit and prints paths to native-size PNGs. Each sheet shows the operation input, result and mask. For an **already applied** patch, use the first command below to inspect it without creating another revision.

```sh
openretouch --project edit.json external evidence PHOTO_ID OPERATION_ID --view review
openretouch --project edit.json batch show BATCH_ID --live
```

Replace the IDs with those from your project. In the [three-panel review](examples/visual-showcase.md#check-the-applied-patch-at-native-resolution), green shows the primary candidate and yellow shows a regional candidate. Use `--view masks` to check how much restoration remains after regional overrides.

Before a Fast batch, run [`openretouch doctor --fast`](examples/nmkd-upscale.md#check-fast-before-a-batch) to test the local worker, model, runtime and tile reporting with a small image.

Run the second command in another terminal during a [batch export](examples/upscale.md#follow-an-export). Fast and Quality can show completed tiles within the current photo. The final tile finishes inference. Check the batch status for delivery completion.

If a delivery fails, [check the receipt and resume one photo](examples/upscale.md#check-the-receipt-and-resume-a-photo). Resume verifies previously successful files and flags missing or changed outputs.

### Opening an older `.orp` project

Keep the original folder and open it with the OpenRetouch release that created it. To preserve a finished edit, export a TIFF from that release. To keep editing individual adjustments, create a new JSON project, import the originals with `--copy`, and recreate the adjustments and masks you need. Run `openretouch --project edit.json project validate` and compare the new render with the old export before archiving the folder.

## Example workflows

| What you want to do | Examples to try |
| --- | --- |
| Enhance at 1× or upscale a photo | [Quality · Kandinsky ImageSR 2.0 Full 4B](examples/upscale.md) · [Fast · NMKD 8×](examples/nmkd-upscale.md) · [Downloadable settings editor](examples/upscale-editor.html) |
| Develop RAW and fix color | [RAW development](examples/visual-showcase.md#develop-a-camera-raw-to-a-new-revision) · [White balance](examples/visual-showcase.md#correct-a-strong-color-cast) · [Sample-based color matching](examples/visual-showcase.md#match-color-to-a-reference) |
| Control where an edit lands | [Selective recolor](examples/visual-showcase.md#recolor-the-jacket) · [Feathering and subject protection](examples/visual-showcase.md#feather-an-edit-and-protect-the-subject) · [Atomic mask and edit sequence](examples/selection-workflow.sh) |
| Retouch a portrait | [Donor-based healing](examples/visual-showcase.md#heal-a-stray-hair) · [Frequency-based texture refinement](examples/visual-showcase.md#refine-skin-texture-and-inspect-the-frequency-bands) · [Flyaway detection](examples/visual-showcase.md#detect-flyaways-for-manual-review) · [Constrained Liquify](examples/visual-showcase.md#nudge-an-edge-while-pinning-a-background-line) |
| Review edits before committing | [Clipping detection and correction trial](examples/visual-showcase.md#preview-a-clipping-correction-before-accepting-it) · [Contact sheet with photo IDs](examples/visual-showcase.md#build-a-labeled-contact-sheet) · [Compare and undo revisions](examples/workflow.sh) |
| Preflight batch edits and reduce glare | [Rotated soft ellipses, preflight, and native comparison (Chinese)](examples/compound-portrait.zh-CN.md) |
| Reuse a look across a shoot | [Three style strengths](examples/visual-showcase.md#compare-three-strengths-of-one-style) · [Save and apply editing presets](examples/base-correction.sh) |
| Bring in work from another editor | [Crop out, edit, compare, and patch back in](examples/visual-showcase.md#round-trip-an-external-edit-as-a-patch) |
| Correct a generated portrait | [Refine facial structure and expression at candidate resolution](docs/portrait-restoration.md) |
| Prepare final files | [Batch crops, dual watermarks, and 16-bit masters](examples/visual-showcase.md#deliver-five-versions-of-each-photo-in-one-batch) · [Regular versus NMKD upscaling](examples/visual-showcase.md#compare-regular-resizing-with-local-nmkd-upscaling) · [Compare Fast and Quality at the same size](examples/upscale.md#compare-two-exports) |
| Run local subject analysis | [Apple Silicon vision setup and qualification](docs/development.md#apple-silicon-vision) |

Scripts and agents can use `--json` for structured results and errors, `capabilities` and `schema` to discover commands and inputs, `--expect-revision` to guard supported edits against stale revisions, and `--request-id` to retry supported writes safely.

## Contribute

See the [development and release guide](docs/development.md) to run the checks or build release archives.

If OpenRetouch fits your workflow, [star the project on GitHub](https://github.com/dante-teo/openretouch). If you hit a rough edge, share the command, `openretouch --version`, and a sample you can safely share. [Open an issue](https://github.com/dante-teo/openretouch/issues)

OpenRetouch is released under the MIT license. [License](LICENSE) · [Third-party notices](THIRD_PARTY_NOTICES.md)

With stable Rust and the [pinned Python 3.12 environment](docs/development.md#unit-and-integration-tests), run `bash spikes/test.sh` for the offline-capable PR suite. Focus with `cargo test --locked -p openretouch --test protocol`. Use `bash spikes/test.sh integration` or `bash spikes/test.sh e2e` for daily regressions; performance replay runs weekly. All tiers support manual CI runs.
