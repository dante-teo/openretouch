<div align="center">

<img src="docs/images/openretouch-icon.png" width="96" height="96" alt="OpenRetouch 图标，薄荷绿笔尖与白色圆环">

# OpenRetouch

[English](README.md) · **简体中文**

**能写进脚本、逐步审阅、反复运行的修图工具。**

</div>

OpenRetouch 是一款面向终端用户和 AI 智能体的开源无损修图工具。从相机 RAW 显影、人像精修，到整组照片的批量交付，都可以在同一个项目里完成。修改会保存为可回看、可对比、可单独导出的修订版本，原片始终保持原样。

[让智能体帮你安装](#让智能体帮你安装) · [查看修图效果](#查看修图效果) · [浏览全部示例](#工作流示例) · [下载](https://github.com/dante-teo/openretouch/releases/latest)

![刘亦菲的外套局部换色对比，左侧是金黄色原图，右侧是换成蓝绿色的效果](docs/images/before-after.jpg)

**局部换色。** 用色相蒙版选中刘亦菲的金黄色外套，换成蓝绿色，同时保留自然肤色和背景。左侧为原图，右侧为修订版本。

*照片由刘亦菲吧官方提供，换色对比图沿用原图许可。* [原始照片](https://commons.wikimedia.org/wiki/File:Liu_Yifei_Portrait2.jpg) · [CC BY-SA 2.5](https://creativecommons.org/licenses/by-sa/2.5/)

## 让智能体帮你安装

在工作目录中打开能使用终端的智能体，让它[安装 OpenRetouch](#安装)。例如：「把这张人像调成电影剧照的感觉，保留自然肤色。先给我看前后对比，等我确认后再导出。」

## 查看修图效果

以下对比图均由 OpenRetouch 渲染，左侧为原图。

### 用外部工具修图，再把局部补丁合回项目

先用 OpenRetouch 导出原始分辨率的局部，再用 ImageMagick 取附近的草地盖住左上角抢眼的黄花。将改好的 PNG 导回 OpenRetouch 作为候选版本，对比后以羽化边缘合入指定的修订版本。这块补丁会作为独立操作保留，可以继续编辑。

![小猫照片的局部前后对比，外部编辑补丁去掉了左上角抢眼的黄花](docs/images/external-round-trip.jpg)

*照片由 Ilona Ilyés 拍摄，右侧展示补丁合成后的效果。* [原始照片](https://commons.wikimedia.org/wiki/File:A_kitten_on_the_lawn_%28Pixabay%29.jpg) · [CC0](https://creativecommons.org/publicdomain/zero/1.0/) · [复现外部补丁流程](examples/visual-showcase.md#round-trip-an-external-edit-as-a-patch)

### 汤唯的黑白人像

把暖色人像转成黑白，再用色调曲线压深暗部、提亮高光。

![汤唯的暖色人像原图与高对比度黑白版本并排展示](docs/images/tang-wei-monochrome.jpg)

### 按原始分辨率修掉一根碎发

沿着汤唯眼睛旁的一根碎发绘制修复路径，从附近皮肤取样补齐纹理，再并排检查像素级效果。

![汤唯眼睛和太阳穴附近的特写，展示修掉一根深色碎发前后的效果](docs/images/tang-wei-heal.jpg)

*两组汤唯对比图均使用 Marie Claire Korea 的同一张照片，右侧分别展示黑白调色和局部修复的效果。* [原始照片](https://commons.wikimedia.org/wiki/File:220804_Tang_Wei_Photoshoot_for_Marie_Claire_Korea.png) · [CC BY 3.0](https://creativecommons.org/licenses/by/3.0/)

### 从草地全景到小猫特写

收紧构图，让小猫和雏菊成为画面焦点。裁切会保存为新的修订版本，同一项目里仍然可以查看完整画面。

![草地上的小猫原图与裁切后突出猫咪面部和雏菊的特写并排展示](docs/images/kitten-reframe.jpg)

*照片由 Ilona Ilyés 拍摄，右侧为裁切后的版本。* [原始照片](https://commons.wikimedia.org/wiki/File:A_kitten_on_the_lawn_%28Pixabay%29.jpg) · [CC0](https://creativecommons.org/publicdomain/zero/1.0/)

[查看完整效果图和复现命令](examples/visual-showcase.md)

## 你可以用它做什么

- **显影与调色。** 处理相机 RAW、HEIC、JPEG、PNG 或 TIFF，调整曝光、曲线、白平衡和色彩，也可以根据参考照片制作可复用的调色预设。
- **按原始分辨率精修。** 修复瑕疵、处理碎发、细调皮肤纹理。用柔边蒙版限定修图范围，保护周围细节。也可以把其他工具的修改对齐后导入，作为可编辑的局部补丁。
- **逐步检查修图效果。** 并排比较修订版本，查看蒙版和取样像素，或先预览修正效果再决定是否采用。合入外部补丁后，可以[按原始分辨率检查接缝](examples/visual-showcase.md#check-the-applied-patch-at-native-resolution)。
- **批量交付整组照片。** 复用预设，预检文件名冲突，[查看单张导出进度](examples/upscale.md#follow-an-export)，也可以恢复中断的批次。导出经过色彩管理的 JPEG、PNG 或 TIFF，自定义 ICC 配置文件、元数据、尺寸和水印。

## 安装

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

## 快速上手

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

### 校正生成式修复的人像

如果生成图改变了眼神、笑容或下颌线，可以在 macOS 上使用 [asdRefine Mini V5](docs/portrait-restoration.md#frame-refinement)。两张照片的姿势和取景应一致。用完整原片准备阶段 0 画面，设置 `"portrait":true` 导入未经精修的 ImageGen PNG，再在预览请求中指定 `"landmarks":{"type":"refine"}`。精修使用 Apple Vision 和内置权重离线运行，无需先生成 Quality，也无需安装 MediaPipe。

[对照原片检查预览](docs/portrait-restoration.md#3-review-the-proposed-correction)后再接受校正。项目会新增一张保留候选图原始分辨率的照片。如果状态为 `unchanged`，预览会说明原因，接受后候选图的像素保持不变。

如需[逐部位选来源](docs/portrait-restoration.md#use-different-sources-for-the-eyes-mouth-and-skin)，请使用独立的五官标注流程。省略 `landmarks` 会启用[自动检测](docs/portrait-restoration.md#default-automatic-detection)，需要 Apple Silicon 和 MediaPipe。也可以[手动标注五官](docs/portrait-restoration.md#supply-measurements-when-needed)，为指定部位选用 [Quality 导出图](examples/upscale.md#compare-strengths)。

**项目兼容性。** 如果还要使用旧版编辑器，先另存一份项目。用 `"portrait": true` 导入需要格式版本 2。保存分区来源至少需要版本 3，撤销后仍然如此。引入 Mini 之前的栅格精修预览使用格式版本 4。**保存 Mini V4 或 V5 精修预览需要项目格式版本 5**，即使尚未接受校正。重新打开 V4 预览会保留原有校正。要使用 V5，请用原片和未经精修的候选图新建预览。普通补丁预览和导出复查不会升级格式。

### 从成片定位问题并局部返修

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

第一条命令只预览，确认后再执行后两条。打开 `second.review/index.html` 就能对照前后两次导出的同一处。两次导出要保持同一张照片、构图、形变和输出尺寸。[完整流程与坐标说明](docs/export-review.md)

返修后，把参照切到 **Previous export**，关掉蒙版，用 **Difference** 找出变化，再并排看手臂边缘和附近的砖缝。两张预览图会分别叠在相同的深色背景上。黑色表示显示效果相同，透明度和原始像素值仍可能不同。

### 一次推理比较多个 Quality 强度

```sh
openretouch --project edit.json inspect upscale PHOTO_ID --upscale-level 2 \
  --upscale-creativity 3 --strengths 0.5,0.75,1 -o strengths
```

打开 `strengths/index.html`，在同一处切换 50%、75%、100%。用 **Save export settings** 保存参数后，传给 `export --settings`。只改强度或局部混合区域时，若缓存仍有效就会复用推理结果。也可以用 `--roi x,y,width,height` 指定成片上的区域。[Quality 设置与缓存](examples/upscale.md#compare-strengths)

### 复查补丁或查看导出进度

准备好[补丁定义文件](examples/visual-showcase.md#round-trip-an-external-edit-as-a-patch)后，`external apply patch-apply.json --review` 会先保存修改，再输出原尺寸 PNG 的路径。每张图从左到右依次显示这一步修改前、修改后的画面和蒙版。**已经合入的补丁**用下面第一条命令复查，不会新增修订。

```sh
openretouch --project edit.json external evidence PHOTO_ID OPERATION_ID --view review
openretouch --project edit.json batch show BATCH_ID --live
```

把命令中的 ID 换成项目里的实际编号。第一条命令加上 `--baseline original`，可以对比原片和当前修订。在 **review** 三联图里，绿色表示主候选，黄色表示分区候选，红色表示硬保护，蓝色表示从制作补丁时的底图恢复像素，青色表示恢复纹理。羽化边缘可能混色。

如果只想看恢复范围，把第一条命令改为 `--view masks`。这时绿色表示补丁的总覆盖范围，蓝色表示分区覆盖后实际保留的恢复量。两者可以重叠。

使用 Fast 批量导出前，先运行 [`openretouch doctor --fast`](examples/nmkd-upscale.md#check-fast-before-a-batch)，用小图实测本地 worker、模型、运行库和分块进度。

[批量导出](examples/upscale.md#follow-an-export)时，在另一个终端运行第二条命令。Fast 和 Quality 显示的分块数只代表当前照片的推理进度。全部分块完成后还要合成、编码和写入文件，批次状态为 `completed` 才表示整批交付完成。

如果导出失败，可以[查看回执并单独重试一张照片](examples/upscale.md#check-the-receipt-and-resume-a-photo)。恢复批次时会重新校验之前导出成功的文件。丢失或内容已变的文件会标明原因，并从已完成数量中扣除。

### 打开旧版 `.orp` 项目

保留原项目文件夹，用创建它的 OpenRetouch 版本打开。要保留成片效果，可以在旧版中导出 TIFF。要继续逐项调整，请新建 JSON 项目，用 `import --copy` 导入原片，再重建需要的调整和蒙版。归档旧文件夹前，运行 `openretouch --project edit.json project validate`，并将新项目的渲染结果与旧版导出的成片对比。

## 工作流示例

| 想做什么 | 可试的示例 |
| --- | --- |
| 原尺寸增强或超分放大 | [高质量 · Kandinsky ImageSR 2.0 完整版 4B](examples/upscale.md) · [快速 · NMKD 8×](examples/nmkd-upscale.md) · [下载局部强度编辑器](examples/upscale-editor.html) |
| RAW 显影与色彩校正 | [相机 RAW 显影](examples/visual-showcase.md#develop-a-camera-raw-to-a-new-revision) · [校正白平衡](examples/visual-showcase.md#correct-a-strong-color-cast) · [取样匹配参考色彩](examples/visual-showcase.md#match-color-to-a-reference) |
| 控制局部调整的范围 | [局部换色](examples/visual-showcase.md#recolor-the-jacket) · [羽化蒙版与主体保护](examples/visual-showcase.md#feather-an-edit-and-protect-the-subject) · [一次提交蒙版和多步编辑](examples/selection-workflow.sh) |
| 批量预检与肩颈压光 | [旋转软边选区、预检和原尺寸对比](examples/compound-portrait.zh-CN.md) |
| 人像精修 | [取样修复](examples/visual-showcase.md#heal-a-stray-hair) · [分频调整皮肤纹理](examples/visual-showcase.md#refine-skin-texture-and-inspect-the-frequency-bands) · [检测碎发](examples/visual-showcase.md#detect-flyaways-for-manual-review) · [带约束的液化](examples/visual-showcase.md#nudge-an-edge-while-pinning-a-background-line) |
| 审阅后再确认修改 | [检测高光溢出并预演修正](examples/visual-showcase.md#preview-a-clipping-correction-before-accepting-it) · [带照片编号的联系表](examples/visual-showcase.md#build-a-labeled-contact-sheet) · [对比与撤销修订](examples/workflow.sh) |
| 整组照片复用同一风格 | [对比三种风格强度](examples/visual-showcase.md#compare-three-strengths-of-one-style) · [保存和应用修图预设](examples/base-correction.sh) |
| 接回外部工具的修改 | [导出局部、外部编辑、对比并合回补丁](examples/visual-showcase.md#round-trip-an-external-edit-as-a-patch) |
| 校正生成式修复的人像 | [对照原图校正五官，保留生成图的原生分辨率](docs/portrait-restoration.md) |
| 生成交付文件 | [批量裁切、双水印和 16 位母版](examples/visual-showcase.md#deliver-five-versions-of-each-photo-in-one-batch) · [常规放大与 NMKD 超分对比](examples/visual-showcase.md#compare-regular-resizing-with-local-nmkd-upscaling) · [在相同尺寸下对比快速与高质量模式](examples/upscale.md#compare-two-exports) |
| 运行本地主体分析 | [Apple 芯片 Mac 的视觉模型配置与验证](docs/development.md#apple-silicon-vision) |

脚本和智能体可以用 `--json` 获取结构化结果和错误，用 `capabilities` 和 `schema` 查询能力与参数格式。在支持的编辑命令中，`--expect-revision` 可避免基于过期版本修改，`--request-id` 则允许安全重试支持该参数的写入操作。

## 参与项目

有关本地测试和发布包构建，请参阅[开发与发布指南（英文）](docs/development.md)。

如果 OpenRetouch 适合你的工作流，欢迎[在 GitHub 上点个 Star](https://github.com/dante-teo/openretouch)。遇到问题时，请附上用过的命令、`openretouch --version` 的输出，以及方便公开的样例。[提交 Issue](https://github.com/dante-teo/openretouch/issues)

OpenRetouch 采用 MIT 许可证。[许可证](LICENSE) · [第三方声明](THIRD_PARTY_NOTICES.md)

使用稳定版 Rust 和[固定依赖的 Python 3.12 环境](docs/development.md#unit-and-integration-tests)，运行 `bash spikes/test.sh` 即可执行支持离线运行的 PR 快速测试。用 `cargo test --locked -p openretouch --test protocol` 单测协议。每日回归使用 `bash spikes/test.sh integration` 和 `bash spikes/test.sh e2e`，性能回放每周运行。各层均可手动触发 CI。
