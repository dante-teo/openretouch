# 批量编辑预检和旋转软边选区

先对请求执行 `op apply --preflight`，再把同一份 `compound-request` 交给 `op apply` 提交。两次调用都使用请求里的 `expect_revision`。预检使用原尺寸渲染管线，项目文件、当前修订、编辑历史和选区记录保持原样。

- `openretouch --json --project portrait.json op apply request.json --preflight --evidence-dir evidence`
- `openretouch --json --project portrait.json op apply request.json`
- `openretouch schema compound-preflight` 可查看报告结构。

JSON 报告的 `result.data.photos` 与请求中的照片顺序一致。每张照片下的 `steps` 从 0 编号，共用步骤排在照片专属步骤之前。步骤状态为 `ready`、`failed` 或 `blocked`。查看 `depends_on.step` 可以找到阻塞后续步骤的失败步骤。如果失败操作来自已有修订，报告会提供操作 ID。即使有照片失败，预检也会继续检查其余照片。所有照片通过时退出码为 0。有照片失败或被阻塞时退出码为 4，标准输出仍包含完整的 JSON 报告。

原生肤色参考的采样发生在对应操作的输入阶段。压光参考需要 16 个符合条件的像素，肤色匹配所需的最低数量为 8。失败代码为 `insufficient_skin_sample`，`error.context.skin_sample` 提供选区 ID、原尺寸边界、有效像素数和最低数量。空选区的边界为 `null`。使用 `--evidence-dir` 时，有边界的原生选区还会输出该阶段的 PNG 裁切与同范围的蒙版叠图。裁切保留 1:1 像素，以选区边界为中心向四周各扩 24 像素并裁到画面以内。报告里的 `evidence.bounds` 是这两张图的原尺寸范围。提交继续执行原有修订保护和原子规则。

## 椭圆坐标和引用方式

`rect` 是旋转前的外接矩形，使用方向校正后的原图坐标。以矩形中心为旋转中心，`rotation_degrees` 正值顺时针旋转。椭圆内的覆盖为 1，软边从椭圆轮廓开始向外渐变，到距轮廓 `feather_px` 个原图像素处为 0。最终覆盖裁到图像边界。两个字段均默认为 0。使用 `combine` 和 `union` 时，每个像素取各输入覆盖的最大值。

`{"name":"肩头"}` 可以引用当前照片先前步骤中的选区名称，也可以引用该照片已经保存的选区名称。当前请求内的同名选区优先。`{"result":"肩头"}` 明确引用本次请求中的早期步骤。组合输入、编辑的 `masks.target` 和编辑步骤的 `reference_mask` 支持这些写法。压光和肤色匹配也接受原有的内联 UUID 参考。如果在步骤里指定 `reference_mask`，省略校正参数里的 `reference_mask` 或 `reference`。

## 一份 JSON 建立肩头、锁骨和参考选区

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
