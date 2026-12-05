#!/usr/bin/env python3
"""Exercise R10 against eight native-resolution portraits from the R7 corpus."""

import argparse
import json
import os
from pathlib import Path
import shutil
import subprocess
from time import perf_counter
from uuid import NAMESPACE_URL, uuid5

import numpy as np

from benchlib import verify_fixture
from measure import rgb16


PORTRAITS = (
    "bengali-bride.jpg", "redhead.jpg", "afro.jpg", "daphne-huber-45mp.jpg",
    "bonanni.jpg", "glasses.jpg", "marina-7885.jpg", "geoffrey.jpg",
)
STRENGTHS = (0, 0.3, 0.5, 0.7, 1)


def make_preset():
    def item(label, operator, values, strength=1.0, region=None, accept=False):
        result = {
            "slot_id": str(uuid5(NAMESPACE_URL, f"openretouch/r10/{label}")),
            "adjustment": {"type": "photographic", "parameters": {"operator": operator, **values}},
            "strength": strength, "enabled": True,
        }
        if region:
            result["semantic"] = {
                "target": {"role": "portrait", "region": region},
                "accept_proposals": accept,
            }
        return result

    return {
        "id": str(uuid5(NAMESPACE_URL, "openretouch/r10/studio")),
        "name": "Studio portrait", "version": 1, "edition": 1,
        "items": [
            item("subject light", "exposure", {"ev": 0.5}, 0.9, "person"),
            item("background", "exposure", {"ev": -0.6}, 1.0, "background", True),
            item("highlight softening", "tone", {"highlights": -0.24, "highlight_compression": 0.4}),
            item("color refinement", "color", {"saturation": -0.08, "vibrance": 0.24, "hue_degrees": 3}),
            item("subject clarity", "detail", {"kind": "clarity", "amount": 0.32, "radius": 5}, 0.8, "person"),
        ],
    }


def panel_pixels(job):
    artifact = job["artifact"]
    rgb = rgb16(Path(artifact["path"]), (artifact["width"], artifact["height"]))
    for mapping in job["artifact"]["mappings"]:
        x, y, w, h = (int(mapping["artifact"][key]) for key in ("x", "y", "width", "height"))
        yield rgb[y:y+h, x:x+w]


def strength_distances(panels):
    base = panels[0].astype(np.float32)
    distances = [float(np.abs(panel.astype(np.float32) - base).mean() / 65535) for panel in panels]
    assert all(later - earlier > 0.00015 for earlier, later in zip(distances, distances[1:])), distances
    return [round(value, 6) for value in distances]


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--cli", type=Path, required=True)
    parser.add_argument("--fixtures", type=Path, required=True)
    parser.add_argument("--vision-config", type=Path, required=True)
    parser.add_argument("--output", type=Path, required=True)
    args = parser.parse_args()
    root = args.output.resolve()
    root.mkdir(parents=True)
    project = root / "collection.json"
    cache_root = root / "cache"
    cli = args.cli.resolve()
    environment = os.environ | {
        "OPENRETOUCH_MEMORY_MIB": "4096", "OPENRETOUCH_CACHE_MIB": "0",
        "RAYON_NUM_THREADS": "10", "MAGICK_THREAD_LIMIT": "1",
        "OPENRETOUCH_CACHE_DIR": str(cache_root),
    }

    def run(*command, cache="0"):
        start = perf_counter()
        response = subprocess.run(
            [cli, "--project", project, "--json", *map(str, command)],
            env=environment | {"OPENRETOUCH_CACHE_MIB": cache},
            capture_output=True, text=True,
        )
        if response.returncode:
            raise RuntimeError(f"{command}: {response.stdout} {response.stderr}")
        return json.loads(response.stdout)["result"]["data"], round(perf_counter() - start, 3)

    def write(name, data):
        path = root / (name + ".json")
        path.write_text(json.dumps(data, indent=2) + "\n")
        return path

    run("project", "create")
    config = json.loads(args.vision_config.read_text())
    for key in ("worker", "models", "litert", "onnx", "mediapipe"):
        config[key] = str((args.vision_config.parent / config[key]).resolve())
    worker = root / "validation-worker"
    shutil.copy2(config["worker"], worker)
    config["worker"] = str(worker)
    installation, _ = run("vision", "install", write("vision", config))
    analyze = write("analysis-input", {"installation": installation["id"]})
    sources = [verify_fixture(args.fixtures, name, False).resolve() for name in PORTRAITS]
    photos, _ = run("import", *sources)
    short_ids = [photo["short_id"] for photo in photos]
    collection = ",".join(short_ids)
    baselines, photo_data = {}, {}
    for index, (source, photo) in enumerate(zip(sources, photos)):
        short_id = photo["short_id"]
        print(f"Resolving semantic masks for {source.name}", flush=True)
        analysis, elapsed = run("vision", "analyze", short_id, analyze)
        subject = max(
            (entry for entry in analysis["subjects"] if entry.get("bounds")),
            key=lambda entry: (bool(entry["face_landmarks"]),
                               entry["bounds"]["width"] * entry["bounds"]["height"]),
        )
        bounds = subject["bounds"]
        run("subjects", "bind-role", short_id, write(f"{source.stem}-role", {
            "subject": subject["id"], "name": "portrait",
        }))
        person, _ = run("masks", "resolve", short_id, write(f"{source.stem}-person", {
            "definition": {"type": "subject_region", "subject": subject["id"],
                           "region": "person", "accept_proposal": True},
        }))
        mask = person["mask"]
        landmarks = subject["face_landmarks"]
        width, height = analysis["width"], analysis["height"]
        x = int(landmarks[13]["x"]) if len(landmarks) > 13 else bounds["x"] + bounds["width"] // 2
        y = int(landmarks[13]["y"]) if len(landmarks) > 13 else bounds["y"] + bounds["height"] // 4
        x, y = min(max(x, 128), width - 128), min(max(y, 96), height - 96)
        roi = f"{x-128},{y-96},256,192"
        if index == 0:
            erased, _ = run("masks", "resolve", short_id, write("manual-mask-correction", {
                "definition": {"type": "brush", "base": mask["id"], "erase": True,
                               "points": [{"x": x, "y": y}],
                               "settings": {"radius": 28, "hardness": 0.35, "opacity": 0.6,
                                            "flow": 1.0, "spacing": 0.25}},
            }))
            assert erased["mask"]["asset_blake3"] != mask["asset_blake3"]
            mask = erased["mask"]
        run("subjects", "bind-region", short_id, write(f"{source.stem}-verified", {
            "subject": subject["id"], "region": "person", "mask": mask["id"],
        }))
        edited, _ = run("op", "exposure", short_id, "--ev", f"{0.08 + index * 0.01:.2f}")
        baselines[short_id] = edited
        photo_data[short_id] = {"file": source.name, "analysis": analysis["id"],
                               "analysis_seconds": elapsed, "person": mask["id"], "roi": roi}

    preset = make_preset()
    style = preset["id"]
    run("presets", "import", write("studio-style", preset))
    applied, apply_seconds = run("styles", "apply", style, collection)
    for short_id, result in zip(short_ids, applied):
        graph = result["revision"]["graph"]
        assert not result["issues"] and len(graph["operations"]) == 6
        assert graph["operations"][0] == baselines[short_id]["graph"]["operations"][0]
        assert graph["operations"][1]["adjustment"]["masks"]["target"] == photo_data[short_id]["person"]
        photo_data[short_id]["background"] = graph["operations"][2]["adjustment"]["masks"]["target"]
        assert graph["operations"][5]["adjustment"]["masks"]["target"] == photo_data[short_id]["person"]
    assert len({item["background"] for item in photo_data.values()}) == 8

    def inventory():
        return {photo: (run("vision", "list", photo)[0], run("masks", "list", photo)[0]) for photo in short_ids}

    saved_masks = inventory()
    worker.rename(worker.with_suffix(".offline"))
    update, change_seconds = run("styles", "set", style, "--strength", "0.7", "--expect-generation", 1)
    assert len(update["revisions"]) == 8 and update["defaults"]["strength"] == 0.7
    first = short_ids[0]
    run("styles", "set", style, first, "--strength", "0.4")
    before = [run("history", "show", photo)[0] for photo in short_ids]
    applied, reapply_seconds = run("styles", "apply", style, collection)
    assert [result["revision"] for result in applied] == before
    assert inventory() == saved_masks
    run("project", "info")
    for photo, revision in zip(short_ids, before):
        inspected, _ = run("styles", "show", style, photo)
        instance = inspected["instance"]
        assert instance["revision_id"] == revision["id"]
        assert instance["strength"] == (0.4 if photo == first else 0.7)
        assert instance["strength_source"] == ("photo_override" if photo == first else "shared")
        assert instance["operations"][0]["operation"]["adjustment"]["masks"]["target"] == photo_data[photo]["person"]
        assert revision["graph"]["operations"][0] == baselines[photo]["graph"]["operations"][0]
    write("accepted-revisions", before)

    def compare(name, *options, cache="0"):
        path = root / (name + ".png")
        job, elapsed = run("styles", "compare", style, *options, "-o", path, cache=cache)
        write(name, job)
        return job, elapsed

    print("Rendering the eight-photo contact sheet", flush=True)
    contact, contact_seconds = compare("style-contact", collection, "--cell", 380)
    panels = list(panel_pixels(contact))
    for index, photo in enumerate(short_ids):
        start = index * len(STRENGTHS)
        photo_data[photo]["full_image_mean_difference"] = strength_distances(panels[start:start + len(STRENGTHS)])
    full, full_seconds = compare("style-full", first, "--cell", 760)
    native, native_seconds = compare("style-native", first, "--roi", photo_data[first]["roi"], cache="1400")
    warm, warm_seconds = compare("style-native-warm", first, "--roi", photo_data[first]["roi"], cache="1400")
    assert native["artifact"]["blake3"] == warm["artifact"]["blake3"]
    shutil.rmtree(cache_root / "cache-v1")
    photo_data[first]["native_artifact"] = native["artifact"]["path"]
    photo_data[first]["native_mean_difference"] = strength_distances(list(panel_pixels(native)))
    for photo in short_ids[1:]:
        stem = Path(photo_data[photo]["file"]).stem
        job, elapsed = compare(f"style-native-{stem}", photo, "--roi", photo_data[photo]["roi"])
        photo_data[photo]["native_artifact"] = job["artifact"]["path"]
        photo_data[photo]["native_mean_difference"] = strength_distances(list(panel_pixels(job)))
        photo_data[photo]["native_seconds"] = elapsed
    zero_path = root / "native-individual-correction.png"
    x, y, w, h = photo_data[first]["roi"].split(",")
    run("inspect", "roi", first, "--revision", baselines[first]["id"],
        "--x", x, "--y", y, "--width", w, "--height", h, "-o", zero_path)
    assert np.array_equal(next(panel_pixels(native)), rgb16(zero_path, (256, 192)))
    assert [run("history", "show", photo)[0] for photo in short_ids] == before
    assert inventory() == saved_masks
    write("results", {
        "style": style, "strengths": STRENGTHS, "photos": photo_data,
        "manual_equivalent_commands": 40, "shared_strength_commands": 1,
        "seconds": {"apply": apply_seconds, "shared_strength": change_seconds,
                    "reapply_offline": reapply_seconds, "contact_sheet": contact_seconds,
                    "one_full_image_row": full_seconds, "native_cold": native_seconds,
                    "native_warm": warm_seconds},
        "artifacts": {"contact": contact["artifact"], "full": full["artifact"],
                      "native": native["artifact"]},
    })
    print(f"Verified eight style instances and wrote {root / 'results.json'}")


if __name__ == "__main__":
    main()
