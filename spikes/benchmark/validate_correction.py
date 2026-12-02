#!/usr/bin/env python3
"""Measure R18 diagnostics and trial corrections on licensed portrait fixtures."""

import argparse
from copy import deepcopy
import json
import os
from pathlib import Path
import subprocess
import traceback

import numpy as np

from benchlib import CASES, CLI, CORPUS, HERE, save, sha, verify_fixture
from measure import rgb16
from PIL import Image
from review import HAIR, HAIR_PATCH, NECK, SHOULDER, SOUTH_HAIR_PATCH
from review import area, box, exposure, intersection, local_case, mask
from review import patch_case, rect, rectangle, union_area, verify_report

CACHE = {"RAYON_NUM_THREADS": "6", "OPENRETOUCH_MEMORY_MIB": "4096",
         "OPENRETOUCH_CACHE_MIB": "4096", "MAGICK_THREAD_LIMIT": "1"}
SUPPLEMENT = json.loads((HERE / "r18-fixtures.json").read_text())
ADULT_PROVENANCE = {
    "subject": "Marina Nagasawa",
    "birth_date": "1995-10-08",
    "birth_source": "https://trustar.co.jp/talents/marina-nagasawa/",
    "photo_date": "2022-06-25",
    "age_at_capture": 26,
}


def adjustment(tool, **parameters):
    return {"type": "retouch", "parameters": {"tool": tool, **parameters}}


def stroke(id_tail, radius, *points):
    return {"id": f"00000000-0000-4000-8000-{id_tail:012d}",
            "brush": {"radius": radius, "hardness": 0.8},
            "path": [{"x": x, "y": y} for x, y in points]}


def donor(position):
    return {"type": "point", "point": dict(zip(("x", "y"), position))}


def with_masks(recipe, target):
    return recipe | {"masks": {"target": target}}


def add(cli, photo, name, recipe):
    return cli.request(name, ("op", "add", photo["short_id"], "--parameters"), recipe,
                       "--expect-revision", photo["current_revision"])


def native_case(cli, photo, name):
    p = photo["short_id"]
    if name == "skin-transition":
        roi = (1660, 1490, 400, 380)
        treated = (1710, 1540, 270, 220)
        target = mask(cli, p, name, rectangle(treated))
        bad = with_masks(adjustment("skin", correction={"type": "brighten", "ev": 0.9}), target)
        good = with_masks(adjustment("skin", correction={"type": "brighten", "ev": 0.14}), target)
        truth = {"skin_tone_discontinuity": [treated]}
    elif name == "skin-texture":
        roi = (1510, 1020, 560, 495)
        target = mask(cli, p, name, CASES["frequency"]["target"])
        bad = with_masks(adjustment("fixed_frequency", settings={
            "radius": 12, "smoothing": 0.95, "texture": 0.0}), target)
        good = with_masks(adjustment("fixed_frequency", settings={
            "radius": 9, "smoothing": 0.18, "texture": 1.0}), target)
        truth = {"texture_loss": [roi]}
    elif name in {"healing-donor", "native-limit"}:
        roi = (1500, 776, 140, 110)
        safe = {"stroke": stroke(1, 6, (1600, 858)), "donor": donor((1590, 854))}
        radius = 22 if name == "native-limit" else 8
        failed = {"stroke": stroke(2, radius, (1559, 822)), "donor": donor((0.5, 822))}
        fixed = deepcopy(failed)
        fixed["donor"] = ({"type": "auto", "search_radius": 32} if name == "native-limit"
                          else donor((1576, 832)))
        make = lambda *strokes: adjustment("heal", source={"type": "input"}, strokes=list(strokes))
        bad = make(safe, failed)
        good = make(safe, fixed)
        if name == "native-limit":
            target = mask(cli, p, "native-limit-verified-support", rectangle(roi))
            bad, good = with_masks(bad, target), with_masks(good, target)
        truth = {"healing_artifact": [(1559-radius, 822-radius, 2*radius, 2*radius)]}
    elif name == "flyaway-seam":
        roi = tuple(CASES["boundary-flyaway"]["roi"])
        entry = deepcopy(CASES["boundary-flyaway"]["settings"]["strokes"][0])
        bad_entry = deepcopy(entry)
        bad_entry["donor"] = donor((1472, 1030))
        bad_entry["stroke"]["brush"] |= {"radius": 5.0, "hardness": 0.98}
        bad = adjustment("clone", mode="strand", source={"type": "input"}, strokes=[bad_entry])
        good = adjustment("heal", mode="strand", source={"type": "input"}, strokes=[entry])
        truth = {"hair_direction_discontinuity": [(1402, 1034, 65, 20)]}
    elif name == "liquify-background":
        roi = (3060, 2300, 360, 340)
        point = (3221.5, 2460.5)
        displacement = {"mode": "push", "stroke": stroke(3, 82, point), "vector": [62, 0]}
        bad = adjustment("liquify", strokes=[displacement], max_displacement=82)
        good = adjustment("liquify", strokes=[displacement | {"vector": [5, 0]}],
                          max_displacement=12, constraints={"lines": [
                              [{"x": 3240, "y": 2390}, {"x": 3240, "y": 2530}]]})
        truth = {"geometric_deformation": [(3139, 2378, 165, 165)]}
    else:
        raise ValueError(name)
    return add(cli, photo, name, bad), truth, good, roi


def render_roi(cli, label, photo, revision, roi, path):
    flags = [arg for key, value in rect(roi).items() for arg in (f"--{key}", str(value))]
    return cli.run(label, "inspect", "roi", photo, "--revision", revision, *flags, "-o", path)


def setup(cli, paths, name, source):
    photo, = cli.run(f"{name}-import", "import", "--reference", paths[source])
    intent, good, roi = None, None, None
    if source in SUPPLEMENT:
        roi = tuple(SUPPLEMENT[source]["control_roi"])
        definition = rectangle(roi) | {"type": "ellipse"}
        base = mask(cli, photo["short_id"], name, definition)
        target = mask(cli, photo["short_id"], f"{name}-feather", {
            "type": "refine", "input": base, "refinement": {"type": "feather", "radius": 24},
        })
        recipe = exposure(target)
        recipe["parameters"]["ev"] = -0.10
        revision = add(cli, photo, name, recipe)
        truth = {}
    elif name.startswith("patch-"):
        revision, truth, _ = patch_case(cli, photo, name, cli.directory)
        if name == "patch-seam":
            good = deepcopy(revision["graph"]["operations"][-1]["adjustment"])
            good["parameters"]["blend"]["compositing"] = {
                "color": {"exposure": 1.0, "local_color": 0.8},
                "seam": "edge_aware", "seam_radius": 12, "seam_strength": 1.0,
            }
            roi = (HAIR_PATCH[0]-12, HAIR_PATCH[1]-12, HAIR_PATCH[2]+24, HAIR_PATCH[3]+24)
            truth["external_patch_mismatch"] = [HAIR_PATCH]
        elif name == "patch-misaligned":
            good = deepcopy(revision["graph"]["operations"][-1]["adjustment"])
            roi = (SOUTH_HAIR_PATCH[0]-12, SOUTH_HAIR_PATCH[1]-12, SOUTH_HAIR_PATCH[2]+24, SOUTH_HAIR_PATCH[3]+24)
    elif name in {"shoulder-leak", "shoulder-clean", "neck-incomplete", "neck-clean"}:
        revision, truth, intent = local_case(cli, photo, name)
        if truth:
            if name == "shoulder-leak":
                good, roi = exposure(intent["expected"]), (2890, 2170, 470, 490)
            else:
                good = with_masks(adjustment("skin", correction={"type": "brighten", "ev": 0.55}), intent["expected"])
                roi = (1630, 1480, 405, 390)
    else:
        revision, truth, good, roi = native_case(cli, photo, name)
    op = revision["graph"]["operations"][-1]
    return {"photo": photo["short_id"], "photo_id": photo["id"], "source": source, "original": photo["initial_revision"],
            "revision": revision["id"], "operation": op["id"], "bad": op["adjustment"], "good": good, "roi": roi,
            "truth": truth, "intent": intent, "pixels": photo["source"]["width"] * photo["source"]["height"]}


def score(cases, report):
    grouped = {name: [item for item in report["findings"] if item["photo_id"] == case["photo_id"]]
               for name, case in cases.items()}
    results = {}
    for name, case in cases.items():
        found = {}
        items = [item for item in grouped[name] if item["source_region"] is not None]
        for label, truth_boxes in case["truth"].items():
            def iou(item):
                region = box(item["source_region"])
                return max(intersection(region, target) / (area(region) + area(target) - intersection(region, target))
                           for target in truth_boxes)
            hits = [item for item in items if item["issue"] == label and iou(item) > 0.0]
            if hits:
                hit = max(hits, key=iou)
                found[label] = {"finding": hit["id"], "iou": iou(hit),
                                "attributed": hit["operation_id"] == case["operation"],
                                "assessment": hit.get("attribution", [{}])[0].get("assessment"),
                                "source_region": hit["source_region"]}
        results[name] = {"found": found, "missed": sorted(set(case["truth"]) - set(found)),
                         "other_labels": sorted(set(item["issue"] for item in items) - set(case["truth"])),
                         "findings": len(items)}
    hits = [hit for result in results.values() for hit in result["found"].values()]
    misses = sum(len(result["missed"]) for result in results.values())
    controls = [results[name] for name, case in cases.items() if not case["truth"]]
    search = sum(union_area([box(item["source_region"]) for item in grouped[name][:3] if item["source_region"]])
                 for name in cases)
    return {"cases": results, "true_positive_labels": len(hits), "missed_labels": misses,
            "attributed_labels": sum(hit["attributed"] for hit in hits),
            "mean_best_box_iou": sum(hit["iou"] for hit in hits) / max(len(hits), 1),
            "controls_with_findings": sum(control["findings"] > 0 for control in controls),
            "control_count": len(controls), "top_three_roi_union_pixels": search,
            "full_search_pixels": sum(case["pixels"] for case in cases.values())}


def event_record(event):
    return event | {"receipt": str(event["receipt"])}


def baseline_shoulder(binary, output, fixture, runtime):
    output.mkdir()
    cli = CLI(binary, output / "baseline.orp", runtime)
    cli.run("create", "project", "create")
    case = setup(cli, {SHOULDER: fixture}, "shoulder-leak", SHOULDER)
    p, op, old = case["photo"], case["operation"], case["revision"]
    intent = save(output / "intent.json", [case["intent"]])
    report = cli.run("detect", "review", "batch", "--photo", p, "--intent", intent)
    hit = score({"shoulder": case}, report)["cases"]["shoulder"]["found"]["mask_boundary_leakage"]
    start = len(cli.events)
    roi = ",".join(map(str, case["roi"]))
    cli.run("inspect", "review", "inspect", p, hit["finding"], "--revision", old,
            "--operation", op, "--intent", intent, "--artifacts-dir", output)
    cli.run("operation-definition", "op", "list", p, "--revision", old)
    cli.run("effective-coverage", "masks", "effective", p, op, "--revision", old,
            "--roi", roi, "-o", output / "effective.png")
    new = cli.request("update", ("op", "update", p, op, "--parameters"),
                      case["good"], "--expect-revision", old)["id"]
    cli.run("native-comparison", "inspect", "compare", p, "--before", old, "--after", new,
            "--roi", roi, "-o", output / "native.png")
    cli.run("full-comparison", "inspect", "compare", p, "--before", old, "--after", new,
            "--max-edge", "960", "-o", output / "full.png")
    cli.run("restore-accepted", "history", "undo", p, "--expect-revision", new)
    cli.run("choose-correction", "history", "redo", p, "--expect-revision", old)
    checked = cli.run("recheck", "review", "batch", "--photo", p, "--operation", op, "--intent", intent)
    assert checked["matching_findings"] == 0
    return {"cli_interactions_after_detection": len(cli.events) - start,
            "events": [event_record(event) for event in cli.events[start:]]}


def choose(cli, name, case, finding, intent_file, artifacts):
    p, old, op = case["photo"], case["revision"], case["operation"]
    selected = ("--operation", op, "--intent", intent_file)
    start = len(cli.events)
    inspected = cli.run(f"{name}-inspect", "review", "inspect", p, finding["id"], "--revision", old,
                        *selected, "--artifacts-dir", artifacts, "--diagnostics", "--include-operation")
    assert inspected["operation"]["id"] == op
    good = deepcopy(case["good"])
    if name == "patch-misaligned":
        parameters = good["parameters"]
        alignment = cli.request(f"{name}-align", ("external", "align"), {
            "preparation": parameters["preparation"], "candidate": parameters["candidate"], "evidence": True,
        })
        if alignment["reliable_proposal"] is None:
            # Deliberate +3/-2 roll with no change of dimensions. Use three authored correspondences.
            alignment = cli.request(f"{name}-manual-align", ("external", "align"), {
                "preparation": parameters["preparation"], "candidate": parameters["candidate"],
                "mode": {"type": "manual", "model": "translation", "points": [
                    {"candidate": [x+3,y-2], "reference": [x,y]} for x,y in ((32,32),(187,48),(90,164))
                ]}, "evidence": True,
            })
        parameters["blend"]["alignment"] = alignment["proposals"][alignment["reliable_proposal"]]["transform"]
    file = save(cli.directory / f"{name}-trial-definition.json", {
        "photo": p, "operation": op, "expected_revision": old, "adjustment": good,
    })
    trial = cli.run(f"{name}-trial", "review", "trial", file, "--finding", finding["id"], *selected,
                    "--compare-roi", ",".join(map(str, case["roi"])), "--artifacts-dir", artifacts)
    photo = cli.run(f"{name}-check-active", "photos", "show", p)
    assert photo["current_revision"] == old
    result = {"evidence": inspected["artifact"]["path"], "trial": trial["comparison"]["path"],
              "full_comparison": trial["context"]["path"],
              "trial_status": trial["verification"]["verification"][0]["status"]}
    if name == "native-limit":
        assert result["trial_status"] == "still_present"
        cli.run(f"{name}-discard", "review", "discard", file)
        result |= recover(cli, case, inspected, artifacts)
    else:
        accepted = cli.run(f"{name}-accept", "review", "accept", file)
        checked = cli.run(f"{name}-verify", "review", "verify", p, "--before", old,
                          "--finding", finding["id"], *selected)
        result["verification"] = checked["verification"][0]
        result["trial_scan_reused_on_accept"] = all(op["reused"] for op in checked["current"]["operations"])
        result["accepted"] = accepted["id"]
    events = cli.events[start:]
    result["cli_interactions_after_detection"] = sum(not e["phase"].endswith("check-active") for e in events)
    result["instrumented_interactions"] = len(events)
    result["events"] = [event_record(event) for event in events]
    return result


def recover(cli, case, finding, artifacts):
    p, op = case["photo"], case["operation"]
    support = finding["artifact"]["region_mask"]
    assert support["operation_region"] == finding["source_region"]
    accepted = case["revision"]
    recipe = deepcopy(case["bad"])
    recipe["parameters"]["strokes"] = recipe["parameters"]["strokes"][:1]
    clean = cli.request("native-limit-retain-successful-repair", ("op", "update", p, op, "--parameters"),
                        recipe, "--expect-revision", accepted)
    request = finding["recovery"]["prepare"]
    request["revision"] = {"type": "revision", "id": clean["id"]}
    prep = cli.request("native-limit-extract", ("external", "prepare"), request)
    crop = box(prep["manifest"]["crop"])
    pinned = cli.project / prep["manifest"]["image"]["path"]
    independently_processed = artifacts / "native-limit-classical-candidate.png"
    subprocess.run(["magick", str(pinned), "-blur", "0x4", str(independently_processed)], check=True)
    base = mask(cli, p, "native-limit-mask-base", rectangle(box(finding["source_region"])))
    target = cli.request("native-limit-import-exact-mask", ("masks", "resolve", p), {
        "definition": {"type": "patch", "input": base, "path": support["path"],
                       "channel": "gray", "roi": finding["source_region"]},
    })["mask"]["id"]
    candidate = cli.request("native-limit-import-candidate", ("external", "import"), {
        "preparation": prep["id"], "path": str(independently_processed),
    })
    patch = cli.request("native-limit-integrate", ("external", "apply"), {
        "preparation": prep["id"], "candidate": candidate["id"], "expected_revision": clean["id"],
        "masks": {"target": target}, "blend": {"feather_pixels": 6},
    })
    checked = cli.run("native-limit-verify", "review", "verify", p, "--before", accepted,
                      "--operation", op, "--finding", finding["id"])
    assert checked["verification"][0]["status"] == "no_longer_detected"
    old_png, new_png = (artifacts / f"native-limit-{name}.png" for name in ("accepted-native", "reintegrated-native"))
    roi = case["roi"]
    render_roi(cli, "native-limit-before-region", p, accepted, roi, old_png)
    render_roi(cli, "native-limit-after-region", p, patch["id"], roi, new_png)
    before, after = (rgb16(image, roi[2:]) for image in (old_png, new_png))
    differences = np.any(before != after, axis=2)
    with Image.open(support["path"]) as mask_image:
        mask_pixels = np.asarray(mask_image) > 0
    x, y, w, h = box(finding["source_region"])
    x, y = x - roi[0], y - roi[1]
    permitted = np.zeros(differences.shape, dtype=bool)
    permitted[y:y+h, x:x+w] = mask_pixels
    assert np.any(differences & permitted) and not np.any(differences & ~permitted)
    full = artifacts / "native-limit-reintegrated-full.png"
    cli.run("native-limit-after-full", "inspect", "image", p, "--revision", patch["id"],
            "--max-edge", "1200", "-o", full)
    return {"verification": checked["verification"][0], "accepted": patch["id"], "padding_crop": crop,
            "before_crop": str(old_png), "reintegrated_crop": str(new_png), "reintegrated_full": str(full),
            "classical_candidate": str(independently_processed), "unresolved_mask": support["path"],
            "changed_inside_samples": int(np.count_nonzero(differences & permitted)),
            "changed_outside_samples": int(np.count_nonzero(differences & ~permitted))}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--cli", type=Path, required=True)
    parser.add_argument("--baseline-cli", type=Path, required=True)
    parser.add_argument("--fixtures", type=Path, required=True)
    parser.add_argument("--output", type=Path, required=True)
    parser.add_argument("--fetch", action="store_true", help="fetch and verify missing licensed fixtures")
    parser.add_argument("--supplement-only", action="store_true", help="replay the two supplemental controls")
    args = parser.parse_args()
    output = args.output.resolve()
    output.mkdir(parents=True)
    artifacts = output / "evidence"
    artifacts.mkdir()
    runtime = os.environ | CACHE
    cli = CLI(args.cli.resolve(), output / "diagnostics.orp", runtime)
    baseline = CLI(args.baseline_cli.resolve(), cli.project, runtime)
    baseline.directory = output / "r9"
    baseline.directory.mkdir()
    cli.run("create", "project", "create")
    cases = {}
    sources = {
        SHOULDER: ("shoulder-leak", "shoulder-clean", "liquify-background"),
        NECK: ("neck-incomplete", "neck-clean", "skin-transition", "skin-texture", "healing-donor",
               "flyaway-seam", "native-limit"),
        HAIR: ("patch-misaligned", "patch-seam", "patch-clean"),
    }
    if args.supplement_only:
        sources.clear()
    sources.update({name: (name.removesuffix(".jpg") + "-control",) for name in SUPPLEMENT})
    records = CORPUS | SUPPLEMENT
    fixtures = {name: verify_fixture(args.fixtures, name, args.fetch, records[name]).resolve()
                for name in sources}
    for source, names in sources.items():
        for name in names:
            case = cases[name] = setup(cli, fixtures, name, source)
            if source in SUPPLEMENT:
                path = artifacts / f"{name}.png"
                cli.run(f"{name}-full-comparison", "inspect", "compare", case["photo"],
                        "--before", case["original"], "--after", case["revision"], "--max-edge", "900", "-o", path)
                case["comparison"] = str(path)
            print(f"Prepared {name}", flush=True)
    intent = save(output / "intent.json", [case["intent"] for case in cases.values() if case["intent"]])
    batch = ("review", "batch", "--intent", intent, "--limit", "10000")
    r9 = baseline.run("r9-cold", *batch)
    r9_warm = baseline.run("r9-warm", *batch)
    r18 = cli.run("r18-cold", *batch)
    r18_warm = cli.run("r18-warm", *batch)
    for report in (r9, r9_warm, r18, r18_warm):
        verify_report(report)
    scores = {"r9": score(cases, r9), "r18": score(cases, r18)}
    print(json.dumps(scores, indent=2), flush=True)
    save(output / "detection.json", scores)
    by_id = {item["id"]: item for item in r18["findings"]}
    workflows, failures = {}, {}
    for name, case in cases.items():
        found = scores["r18"]["cases"][name]["found"]
        if case["good"] and found:
            finding = by_id[next(iter(found.values()))["finding"]]
            try:
                workflows[name] = choose(cli, name, case, finding, intent, artifacts)
                save(output / f"{name}-workflow.json", workflows[name])
                print(f"Checked {name}: {workflows[name]['verification']['status']}", flush=True)
            except Exception:
                failures[name] = traceback.format_exc()
                print(failures[name], flush=True)
    final = cli.run("r18-final", *batch)
    verify_report(final)
    baseline_workflow = None if args.supplement_only else baseline_shoulder(
        args.baseline_cli.resolve(), output / "r9-shoulder-correction", fixtures[SHOULDER], runtime)
    save(output / "results.json", {
        "fixtures": {name: records[name] | {"path": str(path)} for name, path in fixtures.items()},
        "adult_provenance": ADULT_PROVENANCE, "cases": cases, "detection": scores,
        "corrections": workflows, "workflow_failures": failures, "r9_shoulder_correction": baseline_workflow,
        "performance": {
            "r9": [event_record(event) for event in baseline.events],
            "r18_review": [event_record(event) for event in cli.events if event["phase"].startswith("r18-")],
            "warm_reuse": sum(op["reused"] for photo in r18_warm["photos"] for op in photo["operations"]),
            "final_reuse": sum(op["reused"] for photo in final["photos"] for op in photo["operations"]),
            "total_operations": sum(len(photo["operations"]) for photo in r18["photos"]),
        },
        "binary_sha256": {"r9": sha(args.baseline_cli), "r18": sha(args.cli)},
    })
    return int(bool(failures))


if __name__ == "__main__":
    raise SystemExit(main())
