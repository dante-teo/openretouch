#!/usr/bin/env python3
"""Exercise OpenRetouch on pinned portraits and score manually traced reference masks."""

import argparse
import hashlib
import json
import os
import shutil
from pathlib import Path
import subprocess
from time import perf_counter
import uuid

import numpy as np
from PIL import Image, ImageDraw


def review_mask(prediction, reference, tolerance):
    intersection = np.count_nonzero(prediction & reference)
    predicted = int(np.count_nonzero(prediction))
    expected = int(np.count_nonzero(reference))
    union = predicted + expected - intersection

    def border(mask):
        padded = np.pad(mask, 1)
        inside = (padded[1:-1, :-2] & padded[1:-1, 2:]
                  & padded[:-2, 1:-1] & padded[2:, 1:-1])
        return mask & ~inside

    def near(mask):
        # Manhattan tolerance in source pixels, via repeated four-connected dilation.
        for _ in range(tolerance):
            p = np.pad(mask, 1)
            mask = mask | p[1:-1, :-2] | p[1:-1, 2:] | p[:-2, 1:-1] | p[2:, 1:-1]
        return mask

    a, b = border(prediction), border(reference)
    precision = np.count_nonzero(a & near(b)) / max(1, np.count_nonzero(a))
    recall = np.count_nonzero(b & near(a)) / max(1, np.count_nonzero(b))
    return {
        "iou": round(intersection / max(1, union), 4),
        "dice": round(2 * intersection / max(1, predicted + expected), 4),
        "leakage": round((predicted - intersection) / max(1, predicted), 4),
        "boundary_f": round(2 * precision * recall / max(1e-12, precision + recall), 4),
    }


def choose_subject(subjects, selector):
    candidates = [s for s in subjects if s["bounds"] is not None]
    if selector == "only":
        return candidates[0] if len(candidates) == 1 else None
    if len(candidates) != 2:
        return None
    order = sorted(candidates, key=lambda s: s["bounds"]["x"] + s["bounds"]["width"] / 2)
    return order[0 if selector == "left" else 1]


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("cli", type=Path)
    parser.add_argument("config", type=Path)
    parser.add_argument("fixtures", type=Path)
    parser.add_argument("output", type=Path)
    args = parser.parse_args()
    root = args.output.resolve()
    root.mkdir()
    command = [str(args.cli.resolve()), "--json", "--project", str(root / "validation.json")]

    def run(*words, ok=True, env=None):
        start = perf_counter()
        process = subprocess.run([*command, *map(str, words)], check=False, capture_output=True, env=env)
        if process.stderr:
            raise RuntimeError(process.stderr.decode(errors="replace"))
        result = json.loads(process.stdout)
        if process.returncode:
            if ok:
                raise RuntimeError(result["error"])
            return result["error"], round(perf_counter() - start, 3)
        return result["result"]["data"], round(perf_counter() - start, 3)

    def write(name, data):
        path = root / f"{name}.json"
        path.write_text(json.dumps(data, indent=2) + "\n")
        return path

    def resolve(photo, name, definition, ok=True):
        return run("masks", "resolve", photo, write(name, {"definition": definition}), ok=ok)

    references = json.loads(Path(__file__).with_name("r3-references.json").read_text())["photos"]
    run("project", "create")
    config = json.loads(args.config.read_text())
    for key in ("worker", "models", "litert", "onnx", "mediapipe"):
        config[key] = str(Path(config[key]).resolve())
    copy = root / "registered-worker"
    shutil.copy2(config["worker"], copy)
    config["worker"] = str(copy)
    installation, _ = run("vision", "install", write("vision-config", config))
    analysis_input = write("analysis-input", {"installation": installation["id"]})
    photos = {}
    measurements = {}
    mask_ids = []
    local_masks = {}
    for name, record in references.items():
        source = args.fixtures / name
        with source.open("rb") as data:
            if hashlib.file_digest(data, "sha256").hexdigest() != record["sha256"]:
                raise ValueError(f"Wrong source bytes for {name}")
        imported, _ = run("import", source.resolve())
        photo = imported[0]["short_id"]
        analysis, cold_s = run("vision", "analyze", photo, analysis_input)
        write(f"{source.stem}-analysis", analysis)
        cached, cached_s = run("vision", "analyze", photo, analysis_input)
        assert cached["id"] == analysis["id"]
        run("vision", "overlay", analysis["id"], "--max-edge", "1100", "-o", root / f"{source.stem}-subjects.png")
        run("vision", "overlay", analysis["id"], "--max-edge", "1100", "--semantic", "-o", root / f"{source.stem}-classes.png")
        cases = {}
        target = choose_subject(analysis["subjects"], "left" if "people" in name else "only")
        if target and name in ("people-24mp.jpg", "daphne-huber-45mp.jpg"):
            run("subjects", "bind-role", photo, write(f"{source.stem}-bind", {"subject": target["id"], "name": "client"}))
            photos[name] = photo
        for case in record["cases"]:
            key = case["name"]
            subject = choose_subject(analysis["subjects"], case["subject"])
            if subject is None:
                raise RuntimeError(f"Could not select the annotated subject for {name}/{key}")
            resolved, resolve_s = resolve(photo, f"{key}-definition", {
                "type": "subject_region", "subject": subject["id"], "region": case["region"], "accept_proposal": True,
            }, ok=False)
            if "mask" not in resolved:
                raise RuntimeError(f"Could not resolve {name}/{key}: {resolved}")
            mask = resolved["mask"]["id"]
            mask_ids.append(mask)
            local_masks[key] = (photo, mask)
            fine, refine_s = resolve(photo, f"{key}-guide", {
                "type": "refine", "input": mask,
                "refinement": {"type": "guided", "radius": 24, "epsilon": 0.002},
            })
            refined = fine["mask"]["id"]
            roi = case.get("roi", [0, 0, analysis["width"], analysis["height"]])
            x, y, width, height = roi
            area = ",".join(map(str, roi))
            boundary_roi = case.get("boundary_roi", case.get("roi", [max(0, subject["bounds"]["x"]-256),
                max(0, subject["bounds"]["y"]-256), 768, 768]))
            boundary_area = ",".join(map(str, boundary_roi))
            _, inspect_s = run("masks", "overlay", refined, "--roi", boundary_area, "-o", root / f"{key}-native.png")
            _, load_s = run("masks", "export", refined, "--roi", boundary_area, "-o", root / f"{key}-native-gray.png")
            # The native masks are rendered by the CLI. The reference outline was traced
            # independently on an unmarked source image with a coordinate grid.
            ref = Image.new("1", (width, height))
            vw, vh = case["view_size"]
            ImageDraw.Draw(ref).polygon([(round(px * width / vw), round(py * height / vh)) for px, py in case["outline"]], fill=1)
            reference = np.asarray(ref, dtype=bool)
            ref.save(root / f"{key}-reference.png")
            metrics = {}
            for label, mask_id in [("coarse", mask), ("refined", refined)]:
                path = root / f"{key}-{label}.png"
                run("masks", "export", mask_id, "--roi", area, "-o", path)
                with Image.open(path) as image:
                    prediction = np.asarray(image) >= 32768
                metrics[label] = review_mask(prediction, reference, case["tolerance_px"])
            assert all(metrics["coarse"][field] >= floor for field, floor in case.get("fixture_floor", {}).items()), (key, metrics)
            cases[key] = {"resolve_s": resolve_s, "guided_s": refine_s, "native_overlay_s": inspect_s,
                          "cached_mask_png_s": load_s, "tolerance_px": case["tolerance_px"], **metrics}
        if name == "darey-45mp.jpg":
            assert target and len(target["pose_landmarks"]) == 33
            # The source shows the camera-facing subject's left shoulder on image-right.
            assert target["pose_landmarks"][11]["x"] > target["pose_landmarks"][12]["x"]
            review, _ = run("subjects", "show", photo, target["id"])
            availability = {entry["region"]: entry["state"] for entry in review["regions"]}
            assert availability["subject_left_shoulder"] == "laterality_unknown"
            run("subjects", "correct-laterality", photo, write("frontal-laterality", {
                "subject": target["id"], "laterality": "model",
            }))
            confirmed, _ = run("subjects", "show", photo, target["id"])
            assert confirmed["laterality"] == "model"
            cases["frontal_laterality"] = {"model_left_on_image_right": True, "explicit_confirmation": True}
        if target and name == "rear-dress.jpg":
            no_face, _ = resolve(photo, "rear-face", {"type": "subject_region", "subject": target["id"],
                                   "region": "face", "accept_proposal": True}, ok=False)
            assert no_face["code"] == "mask_needs_review"
            cases["cropped_out_face"] = {"state": no_face.get("region_state"), "mask_created": False}
        measurements[name] = {"dimensions": [analysis["width"], analysis["height"]],
            "cold_s": cold_s, "cached_analysis_s": cached_s, "timing": analysis["timing"],
            "subjects": [{"origin": s["detection"], "overlap": s["overlaps"], "decoder_ms": s["decoder_ms"]}
                         for s in analysis["subjects"]], "cases": cases}

    people = photos["people-24mp.jpg"]
    prompted = write("prompted-analysis", {
        "installation": installation["id"],
        "prompts": [{"bounds": {"x": 540, "y": 1030, "width": 1760, "height": 3630},
                     "positive": [{"x": 1110, "y": 2150}, {"x": 1530, "y": 3650}],
                     "negative": [{"x": 815, "y": 4530}, {"x": 2410, "y": 2740}]},
                    {"bounds": {"x": 2300, "y": 1030, "width": 1530, "height": 3950}}],
    })
    limited, _ = run("vision", "analyze", people, prompted, ok=False,
                     env={**os.environ, "OPENRETOUCH_MEMORY_MIB": "128"})
    assert limited["code"] == "unsupported"
    prompted_analysis, _ = run("vision", "analyze", people, prompted)
    assert len(prompted_analysis["subjects"]) == 2
    assert all(subject["detection"] == "prompt" for subject in prompted_analysis["subjects"])
    measurements["prompt_and_budget"] = {"subject_masks": len(prompted_analysis["subjects"]), "bounded": True}

    if "face" in local_masks and "lips" in local_masks:
        photo, face = local_masks["face"]
        _, lips = local_masks["lips"]
        edit = write("protected-face", {
            "type": "localized", "parameters": {"operator": "exposure", "ev": 0.3},
            "masks": {"target": face, "accept_review": True,
                      "protections": [{"mask": lips, "mode": "hard", "strength": 1}]},
        })
        revision, _ = run("op", "add", photo, "--parameters", edit)
        op_id = revision["graph"]["operations"][0]["id"]
        lips_roi = "4480,2340,800,400"
        run("masks", "effective", photo, op_id, "--roi", lips_roi, "--transparent", "-o", root / "effective-lips.png")
        with Image.open(root / "effective-lips.png") as effective, Image.open(root / "lips-coarse.png") as protect:
            assert np.max(np.asarray(effective)[:, :, 3][np.asarray(protect) >= 32768]) == 0
        measurements["protection"] = {"local_real_photo_edit": True, "hard_mask_max_effective_alpha": 0}

    if mask_ids:
        run("masks", "contact", ",".join(mask_ids), "-o", root / "selection-contact.png")

    if len(photos) == 2:
        preset_id, slot_id = str(uuid.uuid4()), str(uuid.uuid4())
        run("presets", "import", write("preset", {
            "id": preset_id, "version": 1, "edition": 1, "name": "Subject exposure",
            "items": [{"slot_id": slot_id, "adjustment": {"type": "exposure", "ev": 0.2},
                       "enabled": True, "strength": 0.8, "semantic": {
                           "target": {"role": "client", "region": "person"}, "accept_proposals": True}}],
        }))
        sync = write("synchronize", {"missing": "reject", "targets": [{"photo": p} for p in photos.values()]})
        applied, _ = run("presets", "synchronize", preset_id, sync)
        repeated, _ = run("presets", "synchronize", preset_id, sync)
        assert applied == repeated
        def operation(result):
            return next(op for op in result["revision"]["graph"]["operations"]
                        if op.get("preset", {}).get("preset_id") == preset_id)

        first, second = map(operation, applied)
        assert first["adjustment"]["masks"]["target"] != second["adjustment"]["masks"]["target"]
        changed_photo = next(iter(photos.values()))
        run("op", "update", changed_photo, first["id"], "--strength", "0.55")
        repeated, _ = run("presets", "synchronize", preset_id, sync)
        assert operation(repeated[0])["strength"] == 0.55
        unbound, _ = run("import", (args.fixtures / "people-24mp.jpg").resolve())
        unbound = unbound[0]
        skipped, _ = run("presets", "synchronize", preset_id, write("missing-skip", {
            "missing": "skip", "targets": [{"photo": unbound["short_id"]}],
        }))
        assert skipped[0]["issues"][0]["code"] == "not_found"
        assert skipped[0]["revision"]["id"] == unbound["current_revision"]
        rejected, _ = run("presets", "synchronize", preset_id, write("missing-reject", {
            "missing": "reject", "targets": [{"photo": unbound["short_id"]}],
        }), ok=False)
        assert rejected["code"] == "not_found"
        measurements["preset_sync"] = {"per_photo_masks": True, "idempotent": True,
            "override_preserved": True, "missing_policies": True}
    copy.rename(root / "registered-worker-offline")
    unavailable, _ = run("vision", "check", installation["id"], ok=False)
    assert unavailable["code"] == "inference"
    if "face" in local_masks:
        run("inspect", "image", local_masks["face"][0], "--max-edge", "900", "-o", root / "frozen-edit.png")
        measurements["frozen_render"] = True
    run("project", "validate")
    print(json.dumps(measurements, indent=2))


if __name__ == "__main__":
    main()
