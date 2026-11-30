#!/usr/bin/env python3
"""Run official MediaPipe landmark task graphs and overlay source-oriented points."""

import argparse
import io
import json
from pathlib import Path
from time import perf_counter

import mediapipe as mp
import numpy as np
from PIL import Image, ImageCms, ImageDraw, ImageOps


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("photo", type=Path)
    parser.add_argument("face_model", type=Path)
    parser.add_argument("pose_model", type=Path)
    parser.add_argument("out", type=Path)
    args = parser.parse_args()
    args.out.mkdir()

    with Image.open(args.photo) as source:
        original = ImageOps.exif_transpose(source).convert("RGB")
        if profile := source.info.get("icc_profile"):
            original = ImageCms.profileToProfile(original, io.BytesIO(profile), ImageCms.createProfile("sRGB"))
    width, height = original.size
    input_raster = original.copy()
    input_raster.thumbnail((1280, 1280), Image.Resampling.BILINEAR)
    image = mp.Image(image_format=mp.ImageFormat.SRGB, data=np.asarray(input_raster))
    tasks = mp.tasks.vision
    face_options = tasks.FaceLandmarkerOptions(
        base_options=mp.tasks.BaseOptions(model_asset_path=str(args.face_model)), num_faces=4
    )
    pose_options = tasks.PoseLandmarkerOptions(
        base_options=mp.tasks.BaseOptions(model_asset_path=str(args.pose_model)), num_poses=4
    )
    with tasks.FaceLandmarker.create_from_options(face_options) as detector:
        start = perf_counter()
        faces = detector.detect(image).face_landmarks
        face_ms = round((perf_counter() - start) * 1000, 1)
    with tasks.PoseLandmarker.create_from_options(pose_options) as detector:
        start = perf_counter()
        poses = detector.detect(image).pose_landmarks
        pose_ms = round((perf_counter() - start) * 1000, 1)

    draw = ImageDraw.Draw(original)
    radius = max(2, round(max(width, height) / 700))
    def to_source(group):
        return [[point.x * width, point.y * height, point.z] for point in group]

    face_points = [to_source(face) for face in faces]
    pose_points = [to_source(pose) for pose in poses]
    for groups, color, size in ((pose_points, "#32fac0", radius * 2), (face_points, "#ff784f", radius)):
        for group in groups:
            for x, y, _ in group:
                draw.ellipse((x - size, y - size, x + size, y + size), fill=color)
    record = {"source_size": [width, height], "inference_image_size": list(input_raster.size),
              "face_ms": face_ms, "pose_ms": pose_ms, "face_landmarks": face_points,
              "pose_landmarks": pose_points}
    if not face_points and not pose_points:
        raise SystemExit("Neither task found landmarks in the test photo")
    (args.out / "landmarks.json").write_text(json.dumps(record, indent=2) + "\n")
    original.save(args.out / "landmarks-overlay.png")
    print(json.dumps({"source_size": record["source_size"], "face_ms": face_ms, "pose_ms": pose_ms,
                      "face_counts": list(map(len, face_points)), "pose_counts": list(map(len, pose_points))}))


if __name__ == "__main__":
    main()
