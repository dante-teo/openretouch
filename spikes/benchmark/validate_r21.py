#!/usr/bin/env python3
"""Replay equivalent R21 assignments through the two public CLIs."""

import argparse
from copy import deepcopy
import json
import os
from pathlib import Path
import subprocess
from time import perf_counter

import numpy as np
from PIL import Image

from benchlib import CASES, CLI, CORPUS, save, sha, verify_fixture
from measure import rgb16
from review import NECK, SHOULDER, box, mask, rect, rectangle
from validate_correction import ADULT_PROVENANCE, SUPPLEMENT, adjustment, render_roi, setup

RUNTIME = {"OPENRETOUCH_CACHE_MIB": "600", "OPENRETOUCH_MEMORY_MIB": "4096",
           "RAYON_NUM_THREADS": "4", "MAGICK_THREAD_LIMIT": "1"}
STUDIO_ROIS = {
    NECK: (1470, 995, 340, 330),
    SHOULDER: (1900, 1060, 300, 340),
    "marina-5176.jpg": (1640, 1195, 400, 300),
    "marina-5308.jpg": (1700, 1220, 470, 330),
    "liu-yifei-portrait.jpg": (625, 422, 430, 205),
    "yang-mi-elle.jpg": (830, 685, 210, 275),
    "daphne-huber-45mp.jpg": (4700, 1670, 650, 470),
    "lucy-hassell.jpg": (1230, 1040, 230, 180),
}

STUDIO_ADULT_PROVENANCE = {
    "daphne-huber-45mp.jpg": {
        "subject": "Daphne Huber",
        "evidence": "NASA identified the adult subject as its congressional liaison in the portrait caption.",
        "source": "https://images.nasa.gov/details/NHQ202012110001",
    },
    "lucy-hassell.jpg": {
        "subject": "Lucy Hasell",
        "birth_date": "1978-03-19",
        "birth_source": "https://worldathletics.org/athletes/great-britain-ni/lucy-hassell-14283237",
        "photo_date": "2008-04-13",
        "age_at_capture": 30,
    },
}


def photo_input(photo, steps=None):
    result = {"photo": photo["short_id"], "expect_revision": photo["current_revision"]}
    if steps is not None:
        result["steps"] = steps
    return result


def selection(name, definition):
    return {"type": "selection", "name": name, "definition": definition}


def add_edit(name, definition, strength=1, masks=None):
    result = {"type": "edit", "name": name,
              "edit": {"action": "add", "adjustment": definition, "strength": strength}}
    if masks:
        result["masks"] = masks
    return result


def baseline_steps(cli, photo, steps):
    revision = photo["current_revision"]
    operations, masks = {}, {}
    for step in steps:
        name = step["name"]
        if step["type"] == "selection":
            masks[name] = mask(cli, photo["short_id"], name, step["definition"])
            continue
        definition = deepcopy(step["edit"]["adjustment"])
        if step.get("masks"):
            scope = step["masks"]
            definition["masks"] = {"target": masks[scope["target"]["result"]]}
            if scope.get("protections"):
                definition["masks"]["protections"] = [
                    p | {"mask": masks[p["mask"]["result"]]} for p in scope["protections"]
                ]
            if definition["type"] == "photographic":
                definition["type"] = "localized"
        revised = cli.request(name, ("op", "add", photo["short_id"], "--parameters"), definition,
                              "--strength", step["edit"]["strength"], "--expect-revision", revision)
        revision = revised["id"]
        operations[name] = revised["graph"]["operations"][-1]["id"]
    return revision, operations


def compound_steps(cli, photo, steps):
    result = cli.request("compound", ("op", "apply"), {
        "targets": [photo_input(photo)], "steps": steps,
    }, "--request-id", "portrait-edit")
    assert not result["failed_steps"]
    applied, = result["photos"]
    return applied["revision"], {step["name"]: step["operation"] for step in applied["steps"]
                                 if step["status"] == "operation"}


def photographic(operator, **parameters):
    return {"type": "photographic", "parameters": {"operator": operator, **parameters}}


def scoped_mask(target, protections=()):
    result = {"target": {"result": target}}
    if protections:
        result["protections"] = [{"mask": {"result": p}, "mode": "hard", "strength": 1}
                                  for p in protections]
    return result


def portrait(cli, sources, evidence, optimized):
    photo, = cli.run("import", "import", "--reference", sources[NECK])
    p, original = photo["short_id"], photo["initial_revision"]
    cli.run("original", "inspect", "image", p, "--revision", original,
            "--max-edge", 1200, "-o", evidence / "original.png")
    face = CASES["frequency"]
    neck = CASES["neck-chroma-feathered"]
    heal = CASES["heal-manual"]
    flyaway = deepcopy(CASES["boundary-flyaway"]["settings"]) | {"mode": "strand"}
    steps = [add_edit("exposure", {"type": "exposure", "ev": .09}),
             add_edit("color", photographic("white_balance", kelvin=6350, tint=.015)),
             add_edit("contrast", photographic("tone", highlights=-.08, shadows=.06))]
    for name, target in [("face", face["target"]), ("neck", neck["target"]),
                         ("body", {"type": "ellipse", "rect": rect((1910, 1750, 325, 245))}),
                         ("blemish", heal["target"])]:
        steps.append(selection(name, target))
    for prefix, shapes in [("face", face["protections"]), ("neck", neck["protections"]),
                           ("blemish", heal["protections"])]:
        for i, shape in enumerate(shapes):
            steps.append(selection(f"{prefix}-protect-{i}", shape))
    for name, scale, protection_count in [("face", 72, 3), ("neck", 92, 2), ("body", 96, 0)]:
        steps.append(add_edit(f"harmonize-{name}", adjustment("skin", correction={
            "type": "harmonize", "settings": {"scale": scale, "limit": .019, "transition": 24,
                                             "hue": .7, "chroma": .7, "luminance": 0}
        }), .54, scoped_mask(name, [f"{name}-protect-{i}" for i in range(protection_count)])))
    steps.extend([
        add_edit("adaptive-texture", adjustment("frequency", settings={
            "smoothing": .24, "texture_preservation": .93, "micro_tone": .06,
        }), .65, scoped_mask("face", [f"face-protect-{i}" for i in range(3)])),
        add_edit("blemish-heal", {"type": "retouch", "parameters": heal["settings"]},
                 1, scoped_mask("blemish", ["blemish-protect-0"])),
        add_edit("hair-strand", {"type": "retouch", "parameters": flyaway}),
    ])
    revision, operations = (compound_steps if optimized else baseline_steps)(cli, photo, steps)
    assert len(operations) == 9
    for name, area in [("face-native", face["roi"]), ("neck-native", neck["roi"]),
                       ("spot-native", heal["roi"]), ("hair-native", CASES["boundary-flyaway"]["roi"])]:
        cli.run(name, "inspect", "compare", p, "--before", original, "--after", revision,
                "--roi", ",".join(map(str, area)), "-o", evidence / (name + ".png"))
    cli.run("full-comparison", "inspect", "compare", p, "--before", original, "--after", revision,
            "--max-edge", 1250, "-o", evidence / "full-comparison.png")
    cli.run("final", "export", p, "--revision", revision, "--quality", 96, "-o", evidence / "final.jpg")
    return {"revision": revision, "operations": operations, "targeted_selections": 10,
            "semantics": "Manually authored anatomical masks on the verified orientation-corrected source."}


def detect(cli, case, intent, evidence, issue, combined):
    options = ("--intent", intent) if intent else ()
    args = ["--photo", case["photo"], "--operation", case["operation"], "--limit", "8",
            "--issue", issue, *options]
    if combined:
        args.extend(["--artifacts-dir", evidence, "--artifact-limit", "1",
                     "--native", "--diagnostics", "--include-operation"])
    report = cli.run("detect", "review", "batch", *args)
    assert report["findings"], report["photos"]
    finding = report["findings"][0]
    if not combined:
        finding = cli.run("inspect-attribution", "review", "inspect", case["photo"], finding["id"],
                          "--revision", case["revision"], "--operation", case["operation"], *options,
                          "--artifacts-dir", evidence, "--diagnostics", "--include-operation")
    assert finding["operation"]["id"] == case["operation"] and finding["artifact"]["native"]
    return finding


def trial(cli, case, finding, intent, evidence):
    definition = save(cli.directory / "correction.json", {
        "photo": case["photo"], "operation": case["operation"],
        "expected_revision": case["revision"], "adjustment": case["good"],
    })
    options = ("--intent", intent) if intent else ()
    trial_result = cli.run("trial", "review", "trial", definition, "--finding", finding["id"],
                           "--operation", case["operation"], *options, "--artifacts-dir", evidence,
                           "--compare-roi", ",".join(map(str, case["roi"])))
    assert trial_result["accepted_revision_id"] == case["revision"]
    return definition, trial_result


def diagnostic(cli, sources, evidence, optimized):
    case = setup(cli, sources, "shoulder-leak", SHOULDER)
    intent = save(cli.directory / "intent.json", [case["intent"]])
    finding = detect(cli, case, intent, evidence, "mask_boundary_leakage", optimized)
    definition, proposed = trial(cli, case, finding, intent, evidence)
    if optimized:
        receipt = cli.run("accept-and-recheck", "review", "accept", definition, "--verify",
                          "--finding", finding["id"], "--intent", intent)
        revision, verified = receipt["revision"], receipt["verification"]
    else:
        revision = cli.run("accept", "review", "accept", definition)["id"]
        verified = cli.run("recheck", "review", "verify", case["photo"], "--before", case["revision"],
                           "--finding", finding["id"], "--operation", case["operation"], "--intent", intent)
    status = verified["verification"][0]["status"]
    assert status in {"no_longer_detected", "reduced"}, verified
    return {"status": status, "revision": revision, "finding": finding["artifact"]["path"],
            "native_comparison": proposed["comparison"]["path"], "full_comparison": proposed["context"]["path"]}


def external(cli, sources, evidence, optimized):
    case = setup(cli, sources, "native-limit", NECK)
    finding = detect(cli, case, None, evidence, "healing_artifact", optimized)
    definition, proposed = trial(cli, case, finding, None, evidence)
    assert proposed["verification"]["verification"][0]["status"] == "still_present"
    if not optimized:
        cli.run("decline-trial", "review", "discard", definition)
    accepted = case["revision"]
    p, op = case["photo"], case["operation"]
    keep = deepcopy(case["bad"])
    keep["parameters"]["strokes"] = keep["parameters"]["strokes"][:1]
    clean = cli.request("retain-qualified-stroke", ("op", "update", p, op, "--parameters"),
                        keep, "--expect-revision", accepted)
    assert clean["graph"]["operations"][-1]["id"] == op
    remaining = finding["artifact"]["region_mask"]
    patch_selection = {"type": "patch", "path": remaining["path"],
                       "channel": "gray", "roi": finding["source_region"]}
    if not optimized:
        patch_selection["input"] = mask(cli, p, "base-for-crop", rectangle(box(finding["source_region"])))
    target = mask(cli, p, "exact-unresolved-crop", patch_selection)
    prepare = finding["recovery"]["prepare"]
    prepare["revision"] = {"type": "revision", "id": clean["id"]}
    prepare["masks"] = {"target": target}
    prepared = cli.request("extract-context-and-mask", ("external", "prepare"), prepare)
    pinned = cli.project / prepared["manifest"]["image"]["path"]
    candidate_path = evidence / "external-candidate.png"
    start = perf_counter()
    subprocess.run(["magick", str(pinned), "-blur", "0x4", str(candidate_path)], check=True)
    processing = perf_counter() - start
    candidate = cli.request("import-candidate", ("external", "import"), {
        "preparation": prepared["id"], "path": str(candidate_path),
    })
    comparison = cli.run("compare-candidate", "external", "compare", prepared["id"],
                         "--candidate", candidate["id"])
    result = cli.request("integrate", ("external", "apply"), {
        "preparation": prepared["id"], "candidate": candidate["id"], "expected_revision": clean["id"],
        "masks": {"target": target}, "blend": {"feather_pixels": 6},
    })
    assert result["graph"]["operations"][0]["id"] == op
    verify = cli.run("recheck", "review", "verify", p, "--before", accepted,
                     "--operation", op, "--finding", finding["id"])
    assert verify["verification"][0]["status"] == "no_longer_detected"
    old, new = (evidence / "accepted-native.png", evidence / "patched-native.png")
    render_roi(cli, "before-patch-native", p, accepted, case["roi"], old)
    render_roi(cli, "after-patch-native", p, result["id"], case["roi"], new)
    before, after = (rgb16(path, case["roi"][2:]) for path in (old, new))
    changes = np.any(before != after, axis=2)
    x, y, w, h = box(finding["source_region"])
    x, y = x - case["roi"][0], y - case["roi"][1]
    allowed = np.zeros(changes.shape, dtype=bool)
    with Image.open(remaining["path"]) as image:
        allowed[y:y+h, x:x+w] = np.asarray(image) > 0
    assert np.any(changes & allowed) and not np.any(changes & ~allowed)
    cli.run("final", "inspect", "image", p, "--revision", result["id"],
            "--max-edge", 1200, "-o", evidence / "reintegrated.png")
    return {"changed_inside": int(np.count_nonzero(changes & allowed)), "changed_outside": 0,
            "native_trial": "still_present", "final_status": "no_longer_detected",
            "external_seconds": round(processing, 6), "candidate_comparison": comparison,
            "full": str(evidence / "reintegrated.png"), "native": str(new)}


def studio(cli, sources, evidence, optimized):
    incurred = {}
    imported = cli.run("import", "import", "--reference", *[sources[name] for name in STUDIO_ROIS])
    ids = [photo["short_id"] for photo in imported]
    selected = {"include": {"ids": ids}}
    selected_photos = cli.request("select-collection", ("photos", "select"), selected)
    assert selected_photos["total"] == 8
    cli.run("analyze-originals", "inspect", "contact", ",".join(ids), "--revision", "original",
            "--cell", 320, "-o", evidence / "originals.jpg")
    shared = [add_edit("warmth", photographic("white_balance", kelvin=6360, tint=.021)),
              add_edit("rolloff", photographic("tone", highlights=-.12, shadows=.10))]
    targets = []
    for i, photo in enumerate(imported):
        region = STUDIO_ROIS[photo["name"]]
        local = [
            selection("zone", {"type": "ellipse", "rect": rect(region)}),
            add_edit("light", photographic("exposure", ev=.10 - i*.009), .7, scoped_mask("zone")),
            add_edit("color", photographic("color", saturation=-.042), .65, scoped_mask("zone")),
        ]
        targets.append(photo_input(photo, (shared if i == 0 else []) + local))
    if optimized:
        result = cli.request("edit-collection", ("op", "apply"), {
            "targets": targets,
        }, "--request-id", "studio-local")
        assert result["failed_steps"] == 0
        for photo in result["photos"]:
            incurred[photo["short_id"]] = (photo["revision"], {
                step["name"]: step["operation"] for step in photo["steps"]
                if step["status"] == "operation"
            })
    else:
        for photo, target in zip(imported, targets):
            incurred[photo["short_id"]] = baseline_steps(cli, photo, target["steps"])
    first = ids[0]
    style_revision, ops = incurred[first]
    style = cli.run("create-style", "styles", "create", "Studio grade", first,
                    "--operations", ",".join([ops["warmth"], ops["rolloff"]]),
                    "--expect-revision", style_revision)
    style_id = style["definition"]["defaults"]["id"]
    style_targets = save(cli.directory / "style-targets.json", [
        {"photo": p, "expect_revision": incurred[p][0]} for p in ids[1:]
    ])
    cli.run("apply-style", "styles", "apply", style_id, "--targets", style_targets)
    tuned = cli.run("shared-intensity", "styles", "set", style_id, "--strength", ".72",
                    "--expect-generation", "1")
    pinned = {item["photo_id"]: item["revision_id"] for item in tuned["revisions"]}
    assert len(pinned) == 8
    cli.run("review-collection", "review", "batch", "--photo", ",".join(ids), "--limit", "12",
            "--temporary-artifacts", "--artifact-limit", "2", "--contact-sheet", timeout=1800)
    cli.run("collection-contact", "inspect", "contact", ",".join(ids), "--cell", 380,
            "-o", evidence / "collection.jpg")
    different = imported[5]
    p = different["short_id"]
    cli.run("selective-correction", "op", "update", p, incurred[p][1]["light"],
            "--strength", ".36", "--expect-revision", pinned[different["id"]])
    cli.run("corrected-native", "inspect", "compare", p,
            "--roi", ",".join(map(str, STUDIO_ROIS[different["name"]])),
            "-o", evidence / "selective-native.png")
    master = "9fd41a0e-859a-4f98-9dcd-89be79090001"
    publishing = "9fd41a0e-859a-4f98-9dcd-89be79090002"
    for label, preset in [
        ("master", {"id": master, "format": "tiff", "options": {
            "bits": 16, "tiff_compression": "uncompressed", "profile": {"type": "display_p3"},
        }}),
        ("publishing", {"id": publishing, "format": "jpeg", "quality": 90, "options": {
            "resize": {"max_long_edge": 1400}, "jpeg_subsampling": "4:4:4",
        }}),
    ]:
        cli.request("preset-" + label, ("export-presets", "import"), preset | {
            "version": 1, "name": label,
        })
    delivery = save(cli.directory / "deliver.json", {
        "selection": selected, "deliveries": [
            {"preset": master, "directory": str(evidence), "name": "{stem}-master"},
            {"preset": publishing, "directory": str(evidence), "name": "{stem}-publish"},
        ],
    })
    plan = cli.run("check-plan", "batch", "plan", delivery, "--dry-run")
    assert all(not output["collision"] for item in plan["photos"] for output in item["outputs"])
    if optimized:
        result = cli.run("deliver", "batch", "plan", delivery, "--run", "--request-id", "studio", timeout=1800)
        assert result["completed_outputs"] == 16, result
    else:
        frozen = cli.run("save-plan", "batch", "plan", delivery, "--request-id", "studio")
        result = cli.run("deliver", "batch", "run", frozen["id"], timeout=1800)
        assert all(all(item["export_jobs"]) for item in result["photos"]), result
    assert result["status"] == "completed", result
    written = {}
    for name in STUDIO_ROIS:
        stem = Path(name).stem
        for tag, extension in (("master", "tiff"), ("publish", "jpg")):
            path = evidence / f"{stem}-{tag}.{extension}"
            with Image.open(path) as image:
                assert (max(image.size) == 1400) if tag == "publish" else (max(image.size) > 1400)
            written[path.name] = {"sha256": sha(path), "bytes": path.stat().st_size}
    cleaned = cli.run("cleanup-plan", "project", "clean", "--dry-run")
    clean = cli.run("clean", "project", "clean", "--apply", cleaned["plan_id"])
    assert clean["integrity"]["checked_sources"] == 8, clean
    return {"style": style_id, "photos": 8, "delivered": written,
            "reclaimed_bytes": clean["reclaimed"]["logical_bytes"]}


SCENARIOS = {"A": portrait, "B": diagnostic, "C": external, "D": studio}


def summarize(cli, evidence):
    files = sorted(path for path in evidence.iterdir() if path.is_file()
                   and path.suffix in {".jpg", ".png", ".webp", ".tiff"})
    return {
        "commands": len(cli.events),
        "state_queries": sum(event["phase"] in {"list-operations", "show-photo", "check-active"}
                             for event in cli.events),
        "cli_seconds": round(sum(event["seconds"] for event in cli.events), 3),
        "stdout_bytes": sum(event["stdout_bytes"] for event in cli.events),
        "evidence_files": len(files),
        "evidence_bytes": sum(path.stat().st_size for path in files),
        "events": [{k: v for k, v in event.items() if k != "receipt"} for event in cli.events],
    }


def replay(scenario, label, executable, root, sources):
    work = root / scenario / label
    evidence = work / "evidence"
    evidence.mkdir(parents=True)
    cli = CLI(executable, work / "workflow.orp", os.environ | RUNTIME)
    cli.run("create", "project", "create")
    try:
        result = SCENARIOS[scenario](cli, sources, evidence, label == "r21")
        metrics = summarize(cli, evidence)
        save(work / "result.json", {"result": result, "metrics": metrics})
        print(scenario, label, {k: v for k, v in metrics.items() if k != "events"}, flush=True)
    except Exception:
        save(work / "partial-metrics.json", summarize(cli, evidence))
        raise
    return result, metrics


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--before", type=Path, required=True)
    parser.add_argument("--cli", type=Path, required=True)
    parser.add_argument("--fixtures", type=Path, required=True)
    parser.add_argument("--output", type=Path, required=True)
    parser.add_argument("--case", choices=SCENARIOS, action="append")
    parser.add_argument("--fetch", action="store_true")
    args = parser.parse_args()
    output = args.output.resolve()
    output.mkdir(parents=True, exist_ok=True)
    cases = args.case or list(SCENARIOS)
    records = CORPUS | SUPPLEMENT
    names = set(STUDIO_ROIS if "D" in cases else (NECK, SHOULDER))
    sources = {name: verify_fixture(args.fixtures, name, args.fetch, records[name]).resolve()
               for name in sorted(names)}
    save(output / "provenance.json", {
        "fixtures": {name: records[name] | {"path": str(path)} for name, path in sources.items()},
        "marina_2022": ADULT_PROVENANCE,
        "marina_2024": ADULT_PROVENANCE | {"photo_date": "2024-09-22", "age_at_capture": 28},
        "additional_adult_subjects": {name: STUDIO_ADULT_PROVENANCE[name] for name in sources
                                      if name in STUDIO_ADULT_PROVENANCE},
        "binary_sha256": {"before": sha(args.before), "r21": sha(args.cli)},
    })
    for scenario in cases:
        before, _ = replay(scenario, "before", args.before.resolve(), output, sources)
        after, _ = replay(scenario, "r21", args.cli.resolve(), output, sources)
        if scenario == "A":
            for name in ("final.jpg", "full-comparison.png", "face-native.png", "neck-native.png",
                         "spot-native.png", "hair-native.png"):
                assert sha(output / scenario / "before" / "evidence" / name) == sha(
                    output / scenario / "r21" / "evidence" / name), name
        if scenario == "D":
            assert before["delivered"] == after["delivered"], "different studio deliveries"
        if scenario == "B":
            assert before["status"] == after["status"]
        if scenario == "C":
            assert before["changed_inside"] == after["changed_inside"]


if __name__ == "__main__":
    main()
