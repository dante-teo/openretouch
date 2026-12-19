# 批量编辑预检和旋转软边选区

先对请求执行 `op apply --preflight`，再把同一份 `compound-request` 交给 `op apply` 提交。两次调用都使用请求里的 `expect_revision`。预检使用原尺寸渲染管线，项目文件、当前修订、编辑历史和选区记录保持原样。

- `openretouch --json --project portrait.json op apply request.json --preflight --evidence-dir evidence`
- `openretouch --json --project portrait.json op apply request.json`
- `openretouch schema compound-preflight` 可查看报告结构。


报告会指出导致后续步骤阻塞的操作。需要定位肤色采样失败的位置时，用 `--evidence-dir` 保存原尺寸裁切和蒙版叠图。

## 椭圆坐标和引用方式

用方向校正后的原图坐标定位椭圆。以下示例用 `union` 合并肩头和锁骨，并在同一请求中按名称引用先前创建的选区。用 `openretouch schema compound-request` 查看请求字段。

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
