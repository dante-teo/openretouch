#!/usr/bin/env bash
set -euo pipefail

if [[ $# -lt 1 || $# -gt 2 || ( $# -eq 2 && $2 != --runtime-only ) ]]; then
  echo 'usage: fetch-models.sh NEW_DIRECTORY [--runtime-only]' >&2
  exit 2
fi
work=$1
if [[ $# == 1 ]]; then
  printf 'Downloading about 190 MB of pinned models and the Apple Silicon LiteRT CPU library.\n' >&2
fi
mkdir "$work"
cd "$work"
mkdir litert models
fetch() {
  local name=$1 sha=$2 url=$3
  printf 'Fetching %s\n' "$name" >&2
  curl -fLSs --retry 2 "$url" -o "$name"
  printf '%s  %s\n' "$sha" "$name" | shasum -a 256 -c
}
mediapipe=https://storage.googleapis.com/mediapipe-models
sam=https://huggingface.co/onnx-community/sam2-hiera-tiny/resolve/13811f1/onnx
fetch litert/libLiteRt.dylib 382effa82b9830d96f73f9ed545462c9eb64786b5f63d8f3c5affb3a16fd28eb https://media.githubusercontent.com/media/google-ai-edge/litert-lm/v0.10.2/prebuilt/macos_arm64/libLiteRt.dylib
if [[ ${2:-} == --runtime-only ]]; then exit 0; fi
fetch models/selfie-multiclass.tflite c6748b1253a99067ef71f7e26ca71096cd449baefa8f101900ea23016507e0e0 "$mediapipe/image_segmenter/selfie_multiclass_256x256/float32/1/selfie_multiclass_256x256.tflite"
fetch models/face.task 64184e229b263107bc2b804c6625db1341ff2bb731874b0bcc2fe6544e0bc9ff "$mediapipe/face_landmarker/face_landmarker/float16/1/face_landmarker.task"
fetch models/pose.task 59929e1d1ee95287735ddd833b19cf4ac46d29bc7afddbbf6753c459690d574a "$mediapipe/pose_landmarker/pose_landmarker_lite/float16/1/pose_landmarker_lite.task"
fetch models/vision_encoder.onnx fecccb8e954751e63020123f554951c15ca5bff6351b2c7c5a16967062ee53dd "$sam/vision_encoder.onnx"
fetch models/prompt_encoder_mask_decoder.onnx ca28fac6340e2429cb6412690bfac68b8c1a98b828ef611ab252a25827eb325c "$sam/prompt_encoder_mask_decoder.onnx"
