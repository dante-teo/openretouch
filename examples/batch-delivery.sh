#!/bin/sh
set -eu

# Usage: examples/batch-delivery.sh /path/to/new-job-directory PHOTO [PHOTO...]
# Requires openretouch and jq on PATH. The job directory must not exist.
work=$1
shift
test "$#" -gt 0
mkdir "$work"
work=$(cd "$work" && pwd)
mkdir "$work/outputs"
project="$work/delivery.orp"

run() { openretouch --json --project "$project" "$@"; }
run project create > /dev/null
run import "$@" --request-id import > /dev/null

cat > "$work/mark.svg" <<'SVG'
<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 100 30">
  <path d="M5 5h90v20H5z" fill="none" stroke="white" stroke-width="3"/>
  <path d="M16 15h68" stroke="white" stroke-width="2"/>
</svg>
SVG
asset=$(run watermarks import "$work/mark.svg" | jq -er '.result.data')

jq -n '{version:1,id:"e75bd65d-6465-4075-82bc-9831cd3d0891",name:"Native master",format:"png",options:{bits:16}}' > "$work/master.json"
jq -n '{version:1,id:"e75bd65d-6465-4075-82bc-9831cd3d0892",name:"JPEG delivery",format:"jpeg",quality:95,options:{jpeg_subsampling:"4:4:4",metadata:{type:"camera"}}}' > "$work/jpeg.json"
jq -n '{version:1,id:"e75bd65d-6465-4075-82bc-9831cd3d0893",name:"Social crop",format:"jpeg",quality:92,options:{resize:{width:1080,height:1350,mode:"crop",allow_upscale:true}}}' > "$work/social.json"
jq -n '{version:1,id:"e75bd65d-6465-4075-82bc-9831cd3d0894",name:"Archival TIFF",format:"tiff",options:{bits:16,profile:{type:"pro_photo_rgb"},tiff_compression:"deflate",metadata:{type:"camera"}}}' > "$work/archive.json"
jq -n --arg asset "$asset" '{version:1,id:"e75bd65d-6465-4075-82bc-9831cd3d0895",name:"Dual watermarks",format:"jpeg",options:{
  resize:{max_long_edge:1600},
  watermarks:[
    {asset:$asset,position:{type:"anchor",anchor:"top_left",margin_x:4,margin_y:4},size:{type:"fraction",width:0.18},opacity:0.45},
    {asset:$asset,position:{type:"relative",x:0.95,y:0.92},size:{type:"fraction",width:0.14},opacity:0.32,rotation_degrees:5}
  ]
}}' > "$work/marked.json"

for preset in master jpeg social archive marked; do
    run export-presets import "$work/$preset.json" > /dev/null
done
jq -n --arg dir "$work/outputs" '{
  deliveries: (["master","jpeg","social","archive","marked"]
  | to_entries
  | map({preset:("e75bd65d-6465-4075-82bc-9831cd3d089"+((.key+1)|tostring)),
         directory:$dir,name:("{short_id}-"+.value)}))
}' > "$work/batch.json"

run batch plan "$work/batch.json" --dry-run | jq -e '.result.data.photos[].outputs | all(.collision == false)' > /dev/null
batch=$(run batch plan "$work/batch.json" --request-id delivery | jq -er '.result.data.id')
run batch run "$batch" > "$work/result.json"
jq -e '.result.data.status == "completed"' "$work/result.json" > /dev/null
jq -r '.result.data.photos[].export_jobs[]' "$work/result.json" | while IFS= read -r job; do
    run jobs verify "$job" > /dev/null
done
run project package "$work/portable" > /dev/null
run project validate-package "$work/portable" > /dev/null
openretouch --json --project "$work/restored.orp" project restore "$work/portable"
