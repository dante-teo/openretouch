<div align="center">

<img src="docs/images/openretouch-icon.png" width="96" height="96" alt="OpenRetouch icon, a mint pen nib on a white ring">

# OpenRetouch

**English** · [简体中文](#简体中文)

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

*Photo by Ilona Ilyés. The edited panel shows the applied patch.* [Source photo](https://commons.wikimedia.org/wiki/File:A_kitten_on_the_lawn_%28Pixabay%29.jpg) · [CC0](https://creativecommons.org/publicdomain/zero/1.0/) · [Recreate the external round trip](docs/PRODUCT.md#round-trip-an-external-edit-as-a-patch)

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

[See the rest of the gallery and recreate the edits](docs/PRODUCT.md#recreate-the-visual-showcase)

## What you can do

- **Develop and grade.** Work with camera RAW, HEIC, JPEG, PNG, or TIFF. Adjust exposure, curves, white balance, and color, or build a reusable look from a reference photo.
- **Retouch at native resolution.** Heal blemishes, repair flyaways, and refine skin texture. Use soft masks to target an area and protect nearby detail. For edits made in another tool, bring the result back as an aligned, editable patch.
- **Review individual edits.** Compare revisions, inspect masks and donor pixels, or preview a correction before accepting it. After applying an external patch, [check its seams at 100%](docs/PRODUCT.md#check-the-applied-patch-at-native-resolution).
- **Check the delivered file.** [Walk patch edges on the actual export](docs/DESIGNS.md#review-and-repair-a-delivered-photo), pin a problem, draft a local repair and compare the next export at the same coordinates.
- **Deliver a whole shoot.** Reuse presets, check for filename collisions, [follow export progress](docs/DESIGNS.md#follow-an-export), and resume interrupted batches. Export color-managed JPEG, PNG, or TIFF with control over ICC profiles, metadata, sizing, and watermarks.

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

On macOS, use [asdRefine Mini V5](docs/DESIGNS.md#frame-refinement) when a generated portrait changes the eyes, smile or jawline. Use the same pose and framing in both images. Prepare the full original photo at stage 0, import the unrefined ImageGen PNG with `"portrait":true`, and set `"landmarks":{"type":"refine"}`. Refine runs offline with Apple Vision and embedded weights. It needs neither a Quality intermediate nor a MediaPipe installation.

[Review the correction](docs/DESIGNS.md#3-review-the-proposed-correction) before accepting it. Acceptance creates a separate photo at the candidate’s native resolution. If the result is `unchanged`, the review explains why and acceptance keeps the candidate as supplied.

To [choose a source for each region](docs/DESIGNS.md#use-different-sources-for-the-eyes-mouth-and-skin), use the separate point workflow. Omitting `landmarks` selects [automatic detection](docs/DESIGNS.md#default-automatic-detection), which needs Apple Silicon and MediaPipe. You can also [supply points manually](docs/DESIGNS.md#supply-measurements-when-needed) and use a [Quality export](docs/DESIGNS.md#compare-strengths) for selected features.

**Project compatibility.** Keep a copy if you use an older editor. A portrait import requires format 2. Saving regional sources requires at least format 3, even after undo. Pre-Mini raster reviews use format 4. **Saving a Mini V4 or V5 review requires project format 5**, even before you accept it. Reopening a V4 review preserves its correction. To use V5, create a new review from the original and unrefined candidate. Ordinary patch previews and export reviews leave the format unchanged.

### Review a final export

```sh
openretouch --project edit.json export PHOTO_ID -o first.jpg --review --sheet-limit 3
```

Open `first.review/index.html` locally. Use the arrow keys to follow patch boundaries, `F` for the whole frame, `1` for 100% and `M` for the mask. Click a problem area, save a note and draft a repair. [Preview, apply and reopen the same spot](docs/DESIGNS.md#repair-one-area-and-recheck-it). For a file you already exported, use `review export first.jpg -o another-review`.

### Check a patch or a running export

Once you have a [patch definition](docs/PRODUCT.md#round-trip-an-external-edit-as-a-patch), `external apply patch-apply.json --review` saves the edit and prints paths to native-size PNGs. Each sheet shows the operation input, result and mask. For an **already applied** patch, use the first command below to inspect it without creating another revision.

```sh
openretouch --project edit.json external evidence PHOTO_ID OPERATION_ID --view review
openretouch --project edit.json batch show BATCH_ID --live
```

Replace the IDs with those from your project. In the [three-panel review](docs/PRODUCT.md#check-the-applied-patch-at-native-resolution), green shows the primary candidate and yellow shows a regional candidate. Use `--view masks` to check how much restoration remains after regional overrides.

Before a Fast batch, run [`openretouch doctor --fast`](docs/DESIGNS.md#check-fast-before-a-batch) to test the local worker, model, runtime and tile reporting with a small image.

Run the second command in another terminal during a [batch export](docs/DESIGNS.md#follow-an-export). Fast and Quality can show completed tiles within the current photo. The final tile finishes inference. Check the batch status for delivery completion.

If a delivery fails, [check the receipt and resume one photo](docs/DESIGNS.md#check-the-receipt-and-resume-a-photo). Resume verifies previously successful files and flags missing or changed outputs.

### Opening an older `.orp` project

Keep the original folder and open it with the OpenRetouch release that created it. To preserve a finished edit, export a TIFF from that release. To keep editing individual adjustments, create a new JSON project, import the originals with `--copy`, and recreate the adjustments and masks you need. Run `openretouch --project edit.json project validate` and compare the new render with the old export before archiving the folder.

## Example workflows

| What you want to do | Examples to try |
| --- | --- |
| Enhance at 1× or upscale a photo | [Quality · Kandinsky ImageSR 2.0 Full 4B](docs/DESIGNS.md#fast-and-quality-upscaling) · [Fast · NMKD 8×](docs/DESIGNS.md#export-with-nmkd-superscale-8) · [Downloadable settings editor](examples/upscale-editor.html) |
| Develop RAW and fix color | [RAW development](docs/PRODUCT.md#develop-a-camera-raw-to-a-new-revision) · [White balance](docs/PRODUCT.md#correct-a-strong-color-cast) · [Sample-based color matching](docs/PRODUCT.md#match-color-to-a-reference) |
| Control where an edit lands | [Selective recolor](docs/PRODUCT.md#recolor-the-jacket) · [Feathering and subject protection](docs/PRODUCT.md#feather-an-edit-and-protect-the-subject) · [Atomic mask and edit sequence](examples/selection-workflow.sh) |
| Retouch a portrait | [Donor-based healing](docs/PRODUCT.md#heal-a-stray-hair) · [Frequency-based texture refinement](docs/PRODUCT.md#refine-skin-texture-and-inspect-the-frequency-bands) · [Flyaway detection](docs/PRODUCT.md#detect-flyaways-for-manual-review) · [Constrained Liquify](docs/PRODUCT.md#nudge-an-edge-while-pinning-a-background-line) |
| Review edits before committing | [Clipping detection and correction trial](docs/PRODUCT.md#preview-a-clipping-correction-before-accepting-it) · [Contact sheet with photo IDs](docs/PRODUCT.md#build-a-labeled-contact-sheet) · [Compare and undo revisions](examples/workflow.sh) |
| Preflight batch edits and reduce glare | [Rotated soft ellipses, preflight, and native comparison (Chinese)](docs/DESIGNS.md#批量编辑预检和旋转软边选区) |
| Reuse a look across a shoot | [Three style strengths](docs/PRODUCT.md#compare-three-strengths-of-one-style) · [Save and apply editing presets](examples/base-correction.sh) |
| Bring in work from another editor | [Crop out, edit, compare, and patch back in](docs/PRODUCT.md#round-trip-an-external-edit-as-a-patch) |
| Correct a generated portrait | [Refine facial structure and expression at candidate resolution](docs/DESIGNS.md#generative-portrait-restoration) |
| Prepare final files | [Batch crops, dual watermarks, and 16-bit masters](docs/PRODUCT.md#deliver-five-versions-of-each-photo-in-one-batch) · [Regular versus NMKD upscaling](docs/PRODUCT.md#compare-regular-resizing-with-local-nmkd-upscaling) · [Compare Fast and Quality at the same size](docs/DESIGNS.md#compare-two-exports) |
| Run local subject analysis | [Apple Silicon vision setup and qualification](docs/ARCHITECTURE.md#apple-silicon-vision) |

Scripts and agents can use `--json` for structured results and errors, `capabilities` and `schema` to discover commands and inputs, `--expect-revision` to guard supported edits against stale revisions, and `--request-id` to retry supported writes safely.

## Contribute

See the [development instructions](AGENTS.md) for setup and routine tests.
The [product guide](docs/PRODUCT.md) describes behavior and includes reproducible edits.
Consult [design specifications](docs/DESIGNS.md) for controls and file formats,
[architecture](docs/ARCHITECTURE.md) for implementation and validation, and
[decisions](docs/adrs/) for rationale.

[Report an issue](https://github.com/dante-teo/openretouch/issues) with the command,
`openretouch --version` and a sample you can safely share.

OpenRetouch is released under the MIT license. [License](LICENSE) · [Third-party notices](THIRD_PARTY_NOTICES.md)

## 简体中文

OpenRetouch 是一款面向终端用户和 AI 智能体的开源无损修图工具。从相机 RAW 显影、人像精修，到整组照片的批量交付，都可以在同一个项目里完成。修改会保存为可回看、可对比、可单独导出的修订版本，原片始终保持原样。

### 安装

在 **Apple 芯片 Mac** 上，可以使用 Homebrew 安装。

```sh
brew install dante-teo/tap/openretouch
```

**Apple 芯片 Mac** 和 **Linux x86-64** 均提供独立压缩包。将压缩包解压到单独的目录，在该目录中运行 `./openretouch doctor`。将此目录加入 `PATH` 后，即可在任意目录使用 `openretouch`。[版本下载与 SHA-256 校验值](https://github.com/dante-teo/openretouch/releases/latest)

<details>
<summary>从源码构建</summary>

安装稳定版 Rust 和 Cargo。macOS 还需要 Apple Command Line Tools 和 CMake。首次构建时脚本会下载并校验固定版本的 OpenCV 源码。Cargo 会将 CLI 安装到其 bin 目录，通常是 `~/.cargo/bin`。

```sh
git clone https://github.com/dante-teo/openretouch.git
cd openretouch
bash spikes/build-refine.sh
cargo install --path crates/cli --locked
openretouch doctor
```

</details>

核心 CLI 可以直接编辑 JPEG、PNG 和 TIFF。相机 RAW 显影需要 RawTherapee 5.13，导入 HEIC 需要支持 HEVC 解码的 libheif。自动主体分析需要本地视觉分析程序和模型，已在 Apple 芯片 Mac 上验证。运行 `openretouch capabilities --category dependencies` 查看当前环境支持的功能。

### 快速上手

先安装 `jq`，然后在新的工作目录中运行以下命令。将 `/path/to/photo.jpg` 换成你自己的照片路径。

```sh
openretouch --project edit.json project create
photo_id=$(openretouch --json --project edit.json import /path/to/photo.jpg |
  jq -er '.result.data[0].short_id')

openretouch --project edit.json op exposure "$photo_id" --ev 0.5
openretouch --project edit.json inspect compare "$photo_id" -o before-after.jpg
openretouch --project edit.json export "$photo_id" -o final.jpg
```

打开 `before-after.jpg`，即可并排查看原片和修改后的效果。`edit.json` 保存修订历史，重新打开同一个项目就能继续编辑。

默认导入方式会引用原片路径。用 `import --copy` 可将原片副本嵌入项目文件。如果原片移动了，用 `photos relink PHOTO_ID NEW_PATH` 重新关联。蒙版和外部补丁的输入素材会嵌入项目。

#### 校正生成式修复的人像

如果生成图改变了眼神、笑容或下颌线，可以在 macOS 上使用 [asdRefine Mini V5](docs/DESIGNS.md#frame-refinement)。两张照片的姿势和取景应一致。用完整原片准备阶段 0 画面，设置 `"portrait":true` 导入未经精修的 ImageGen PNG，再在预览请求中指定 `"landmarks":{"type":"refine"}`。精修使用 Apple Vision 和内置权重离线运行，无需先生成 Quality，也无需安装 MediaPipe。

[对照原片检查预览](docs/DESIGNS.md#3-review-the-proposed-correction)后再接受校正。项目会新增一张保留候选图原始分辨率的照片。如果状态为 `unchanged`，预览会说明原因，接受后候选图的像素保持不变。

如需[逐部位选来源](docs/DESIGNS.md#use-different-sources-for-the-eyes-mouth-and-skin)，请使用独立的五官标注流程。省略 `landmarks` 会启用[自动检测](docs/DESIGNS.md#default-automatic-detection)，需要 Apple Silicon 和 MediaPipe。也可以[手动标注五官](docs/DESIGNS.md#supply-measurements-when-needed)，为指定部位选用 [Quality 导出图](docs/DESIGNS.md#compare-strengths)。

**项目兼容性。** 如果还要使用旧版编辑器，先另存一份项目。用 `"portrait": true` 导入需要格式版本 2。保存分区来源至少需要版本 3，撤销后仍然如此。引入 Mini 之前的栅格精修预览使用格式版本 4。**保存 Mini V4 或 V5 精修预览需要项目格式版本 5**，即使尚未接受校正。重新打开 V4 预览会保留原有校正。要使用 V5，请用原片和未经精修的候选图新建预览。普通补丁预览和导出复查不会升级格式。

#### 从成片定位问题并局部返修

```sh
openretouch --project edit.json export PHOTO_ID -o first.jpg --review --sheet-limit 3
```

打开本地的 `first.review/index.html`。右侧显示从最终文件解码的成片。用左右方向键沿补丁边缘移动，按 `F` 看整图、`1` 看 100% 局部、`M` 切换蒙版。`--sheet-limit 3` 会额外输出前三处的原尺寸对照 PNG。已有导出文件可以直接用 `review export first.jpg -o another-review` 复查。

点击有问题的位置，写下备注，依次点 **Pin location** 和 **Save notes**。展开 **Draft a local repair**，选择补丁制作时的底图或另一份候选，调整范围和羽化，保存返修 JSON。将下载的两个文件放在工作目录，分别命名为 `notes.json` 和 `repair.json`。

```sh
openretouch --project edit.json external preview repair.json
openretouch --project edit.json external apply repair.json --review
openretouch --project edit.json export PHOTO_ID -o second.jpg --review \
  --baseline first.jpg --reuse-regions notes.json
```

第一条命令只预览，确认后再执行后两条。打开 `second.review/index.html` 就能对照前后两次导出的同一处。两次导出要保持同一张照片、构图、形变和输出尺寸。[完整流程与坐标说明](docs/DESIGNS.md#review-and-repair-a-delivered-photo)

返修后，把参照切到 **Previous export**，关掉蒙版，用 **Difference** 找出变化，再并排看手臂边缘和附近的砖缝。两张预览图会分别叠在相同的深色背景上。黑色表示显示效果相同，透明度和原始像素值仍可能不同。

#### 一次推理比较多个 Quality 强度

```sh
openretouch --project edit.json inspect upscale PHOTO_ID --upscale-level 2 \
  --upscale-creativity 3 --strengths 0.5,0.75,1 -o strengths
```

打开 `strengths/index.html`，在同一处切换 50%、75%、100%。用 **Save export settings** 保存参数后，传给 `export --settings`。只改强度或局部混合区域时，若缓存仍有效就会复用推理结果。也可以用 `--roi x,y,width,height` 指定成片上的区域。[Quality 设置与缓存](docs/DESIGNS.md#compare-strengths)

#### 复查补丁或查看导出进度

准备好[补丁定义文件](docs/PRODUCT.md#round-trip-an-external-edit-as-a-patch)后，`external apply patch-apply.json --review` 会先保存修改，再输出原尺寸 PNG 的路径。每张图从左到右依次显示这一步修改前、修改后的画面和蒙版。**已经合入的补丁**用下面第一条命令复查，不会新增修订。

```sh
openretouch --project edit.json external evidence PHOTO_ID OPERATION_ID --view review
openretouch --project edit.json batch show BATCH_ID --live
```

把命令中的 ID 换成项目里的实际编号。第一条命令加上 `--baseline original`，可以对比原片和当前修订。在 **review** 三联图里，绿色表示主候选，黄色表示分区候选，红色表示硬保护，蓝色表示从制作补丁时的底图恢复像素，青色表示恢复纹理。羽化边缘可能混色。

如果只想看恢复范围，把第一条命令改为 `--view masks`。这时绿色表示补丁的总覆盖范围，蓝色表示分区覆盖后实际保留的恢复量。两者可以重叠。

使用 Fast 批量导出前，先运行 [`openretouch doctor --fast`](docs/DESIGNS.md#check-fast-before-a-batch)，用小图实测本地 worker、模型、运行库和分块进度。

[批量导出](docs/DESIGNS.md#follow-an-export)时，在另一个终端运行第二条命令。Fast 和 Quality 显示的分块数只代表当前照片的推理进度。全部分块完成后还要合成、编码和写入文件，批次状态为 `completed` 才表示整批交付完成。

如果导出失败，可以[查看回执并单独重试一张照片](docs/DESIGNS.md#check-the-receipt-and-resume-a-photo)。恢复批次时会重新校验之前导出成功的文件。丢失或内容已变的文件会标明原因，并从已完成数量中扣除。

#### 打开旧版 `.orp` 项目

保留原项目文件夹，用创建它的 OpenRetouch 版本打开。要保留成片效果，可以在旧版中导出 TIFF。要继续逐项调整，请新建 JSON 项目，用 `import --copy` 导入原片，再重建需要的调整和蒙版。归档旧文件夹前，运行 `openretouch --project edit.json project validate`，并将新项目的渲染结果与旧版导出的成片对比。

[工作流示例](#example-workflows) · [批量预检与肩颈压光](docs/DESIGNS.md#批量编辑预检和旋转软边选区) · [开发与测试](AGENTS.md)
