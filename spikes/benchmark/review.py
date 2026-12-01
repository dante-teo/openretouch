#!/usr/bin/env python3
"""Qualify batch review against fixed defects and controls on R7 photos."""

import argparse
from collections import Counter, defaultdict
import json
from pathlib import Path
import os
import subprocess
import sys

from benchlib import CLI, CORPUS, save, sha, verify_fixture

SHOULDER = "marina-7885.jpg"
NECK = "marina-7891.jpg"
HAIR = "red-hair-boundary.jpg"
# Shoulder edge against the bright post in the native R7 upper-arm crop.
SHOULDER_OUTLINE = [
    (2900, 2190), (3135, 2190), (3160, 2275), (3175, 2385),
    (3190, 2510), (3205, 2635), (2910, 2635),
]
NECK_AREA = (1670, 1500, 325, 345)
HAIR_PATCH = (348, 705, 256, 230)
SOUTH_HAIR_PATCH = (362, 1008, 256, 228)


def rect(box):
    return dict(zip(("x", "y", "width", "height"), box))


def polygon(points):
    return {"type": "polygon", "points": [{"x": x, "y": y} for x, y in points]}


def rectangle(box):
    return {"type": "rectangle", "rect": rect(box)}


def mask(cli, photo, name, definition):
    return cli.request(f"mask-{name}", ("masks", "resolve", photo), {
        "revision": {"type": "original"}, "stage": 0, "definition": definition,
    })["mask"]["id"]


def exposure(target):
    return {"type": "localized", "masks": {"target": target},
            "parameters": {"operator": "exposure", "ev": 0.55}}


def local_case(cli, source, name):
    photo = source["short_id"]
    if name in {"shoulder-leak", "shoulder-clean", "excess-feather"}:
        expected = mask(cli, photo, "shoulder", polygon(SHOULDER_OUTLINE))
        forbidden = mask(cli, photo, "post", polygon([
            (3150, 2190), (3335, 2190), (3335, 2635), (3220, 2635),
            (3205, 2510), (3190, 2385), (3175, 2275),
        ]))
        if name == "shoulder-leak":
            target = mask(cli, photo, "leaky", polygon([
                (2900, 2190), (3320, 2190), (3320, 2635), (2910, 2635),
            ]))
            truth = {"mask_boundary_leakage": [(3210, 2280, 110, 325)]}
        elif name == "excess-feather":
            target = mask(cli, photo, "feathered", {
                "type": "refine", "input": expected,
                "refinement": {"type": "feather", "radius": 90},
            })
            truth = {"mask_boundary_leakage": [(3175, 2240, 80, 350)]}
        else:
            target = expected
            truth = {}
        excluded = [forbidden]
    else:
        expected = mask(cli, photo, "neck", rectangle(NECK_AREA))
        target = expected
        truth = {}
        if name == "neck-incomplete":
            x, y, w, _ = NECK_AREA
            target = mask(cli, photo, "partial-neck", rectangle((x, y, w, 178)))
            truth = {"incomplete_coverage": [(x + 15, y + 182, w - 30, 145)]}
        excluded = []

    settings = exposure(target)
    if name.startswith("neck-"):
        settings = {"type": "retouch", "masks": {"target": target},
                    "parameters": {"tool": "skin", "correction": {"type": "brighten", "ev": 0.55}}}
    revision = cli.request(name, ("op", "add", photo, "--parameters"), settings,
                           "--expect-revision", source["current_revision"])
    op = revision["graph"]["operations"][-1]["id"]
    return revision, truth, {"operation": op, "expected": expected, "excluded": excluded}


def patch_case(cli, source, name, output):
    photo = source["short_id"]
    box = HAIR_PATCH if name != "patch-misaligned" else SOUTH_HAIR_PATCH
    operation = {
        "patch-seam": ["-channel", "RGB", "-evaluate", "multiply", "1.28", "+channel"],
        "patch-misaligned": ["-roll", "+3-2"],
        "patch-clean": ["-channel", "RGB", "-evaluate", "multiply", "1.02", "+channel"],
    }[name]
    prepared = cli.request(f"{name}-prepare", ("external", "prepare"), {
        "photo": photo, "crop": rect(box),
    })
    pinned = cli.project / prepared["manifest"]["image"]["path"]
    alternative = output / f"{name}-candidate.png"
    subprocess.run(["magick", str(pinned), *operation, str(alternative)], check=True)
    candidate = cli.request(f"{name}-import", ("external", "import"), {
        "preparation": prepared["id"], "path": str(alternative), "label": name,
    })
    blend = {"feather_pixels": 8 if name == "patch-clean" else 0}
    revision = cli.request(f"{name}-apply", ("external", "apply"), {
        "preparation": prepared["id"], "candidate": candidate["id"],
        "expected_revision": source["current_revision"], "blend": blend,
    })
    truth = {
        "patch-seam": {"external_patch_seam": [box]},
        "patch-misaligned": {"external_patch_misalignment": [box], "external_patch_seam": [box]},
        "patch-clean": {},
    }[name]
    return revision, truth, None


def area(box):
    return box[2] * box[3]


def intersection(a, b):
    w = max(0, min(a[0] + a[2], b[0] + b[2]) - max(a[0], b[0]))
    h = max(0, min(a[1] + a[3], b[1] + b[3]) - max(a[1], b[1]))
    return w * h


def box(region):
    return tuple(region[key] for key in ("x", "y", "width", "height"))


def union_area(regions):
    """Use exact rectangle union area so overlapping findings do not inflate search area."""
    x_edges = sorted({x for r in regions for x in (r[0], r[0] + r[2])})
    total = 0
    for start, end in zip(x_edges, x_edges[1:]):
        intervals = sorted((y, y + h) for x, y, w, h in regions if x < end and x + w > start)
        tip = 0
        for lo, hi in intervals:
            total += (end - start) * max(0, hi - max(lo, tip))
            tip = max(tip, hi)
    return total


def scores(cases, review, sheet_limit):
    results = {}
    for name, case in cases.items():
        candidates = [(i, f) for i, f in enumerate(review["findings"], 1)
                      if f["photo_id"] == case["photo_id"] and f["source_region"]]
        truth = case["truth"]
        detected = {}
        unexpected = Counter()
        for index, finding in candidates:
            issue = finding["issue"]
            region = box(finding["source_region"])
            overlap = max((intersection(region, target) for target in truth.get(issue, [])), default=0)
            if overlap >= min(24, area(region)):
                detected.setdefault(issue, {"rank": index, "finding": finding["id"],
                                            "source_overlap_pixels": overlap})
            else:
                unexpected[issue] += 1
        results[name] = {
            "expected": list(truth), "detected": detected,
            "misses": sorted(set(truth) - set(detected)),
            "unexpected_findings": dict(unexpected),
            "returned_findings": len(candidates),
            "source_pixels": case["pixels"],
            "search_pixels_top_sheet": union_area([
                box(f["source_region"]) for pos, f in candidates if pos <= sheet_limit and f["artifact"]
            ]),
        }
    return results


def verify_report(report):
    failures = [p["error"] for p in report["photos"] if p["error"]]
    failures.extend(op["error"] for p in report["photos"] for op in p["operations"] if op["error"])
    failures.extend(f["evidence_error"] for f in report["findings"] if f["evidence_error"])
    if report["contact_sheet_error"]:
        failures.append(report["contact_sheet_error"])
    if failures:
        raise RuntimeError(failures)


def capture(cli, label, args, expect_report=True):
    data = cli.run(label, *args)
    if expect_report:
        verify_report(data)
    event = cli.events[-1]
    return data, {**event, "receipt": Path(event["receipt"]).name}


def replay_r7(results, executable, runtime, output):
    """Run review against the accepted edits pinned by a completed R7/R8 run."""
    plans = defaultdict(dict)
    benchmark = json.loads(results.read_text())
    case_counts, assessments, check_states = Counter(), Counter(), Counter()
    for name, case in benchmark["cases"].items():
        ref = case["references"]
        targets = {ref.get(key) for key in ("after", "semantic_adjustment_revision", "semantic_protection_revision")}
        targets.discard(None)
        if not targets or not ref.get("project"):
            case_counts["without_edited_revision"] += 1
            continue
        case_counts["with_edited_revision"] += 1
        project = results.parent / ref["project"]
        for revision in sorted(targets):
            plans[project][f"{ref['photo']}={revision}"] = name

    for index, (project, cases) in enumerate(plans.items(), 1):
        targets = [arg for target in cases for arg in ("--target", target)]
        response = subprocess.run(
            [str(executable), "--json", "--project", str(project), "review", "batch", "--limit", "10000", *targets],
            capture_output=True, text=True, env=runtime, check=True,
        )
        report = json.loads(response.stdout)["result"]["data"]
        verify_report(report)
        save(output / f"r7-review-{index:02d}.json", report)
        for photo in report["photos"]:
            for op in photo["operations"]:
                check_states.update(check["status"] for check in op["checks"])
        assessments.update(f["assessment"] for f in report["findings"])
        case_counts["reviewed_revisions"] += len(report["photos"])
    return {"cases": case_counts, "findings_by_assessment": assessments,
            "checks_by_status": check_states, "source_results": str(results.resolve())}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--cli", required=True, type=Path)
    parser.add_argument("--fixtures", required=True, type=Path)
    parser.add_argument("--output", required=True, type=Path)
    parser.add_argument("--r7-replay", type=Path, help="also review the exact revisions in an R7 or R8 results.json")
    args = parser.parse_args()
    output = args.output.resolve()
    output.mkdir(parents=True)
    runtime = os.environ | {"RAYON_NUM_THREADS": "10", "OPENRETOUCH_MEMORY_MIB": "4096",
                            "OPENRETOUCH_CACHE_MIB": "4096", "MAGICK_THREAD_LIMIT": "1"}
    cli = CLI(args.cli.resolve(), output / "review.orp", runtime)
    cli.run("create", "project", "create")
    workload = {
        "shoulder-leak": SHOULDER, "excess-feather": SHOULDER, "shoulder-clean": SHOULDER,
        "neck-incomplete": NECK, "neck-clean": NECK, "patch-seam": HAIR,
        "patch-misaligned": HAIR, "patch-clean": HAIR,
    }
    paths = {name: verify_fixture(args.fixtures, name, False).resolve() for name in set(workload.values())}
    cases, intents = {}, []
    for name, fixture in workload.items():
        source, = cli.run(f"import-{name}", "import", "--reference", paths[fixture])
        if fixture == HAIR:
            revision, truth, intent = patch_case(cli, source, name, output)
        else:
            revision, truth, intent = local_case(cli, source, name)
        if intent:
            intents.append(intent)
        cases[name] = {"photo_id": source["id"], "short_id": source["short_id"], "truth": truth,
                       "revision_id": revision["id"], "pixels": source["source"]["width"] * source["source"]["height"]}
        print(f"prepared {name}", flush=True)

    intent = save(output / "intent.json", intents)
    baseline_paths = []
    preview_seconds = 0.0
    for name, case in cases.items():
        path = output / f"full-{name}.png"
        _, event = capture(cli, f"preview-{name}", ("inspect", "image", case["short_id"],
                           "--revision", case["revision_id"], "--bits", "8", "--max-edge", "1200", "-o", path), False)
        preview_seconds += event["seconds"]
        baseline_paths.append(path)
    ordinary = output / "ordinary-contact.png"
    _, contact_event = capture(cli, "ordinary-contact", (
        "inspect", "contact", ",".join(c["short_id"] for c in cases.values()),
        "--bits", "8", "--columns", "4", "-o", ordinary,
    ), False)

    report_args = ("review", "batch", "--intent", intent, "--limit", "10000")
    cold, cold_event = capture(cli, "review-cold", report_args)
    warm, warm_event = capture(cli, "review-warm", report_args)
    assert [f["id"] for f in cold["findings"]] == [f["id"] for f in warm["findings"]]
    assert all(op["reused"] for p in warm["photos"] for op in p["operations"])
    budget = 12
    with_evidence, artifact_event = capture(cli, "review-native-sheet", (
        *report_args, "--artifacts-dir", output / "findings", "--artifact-limit", budget,
        "--contact-sheet", "--native", "--context", "16",
    ))
    repeated, repeated_event = capture(cli, "review-reused-evidence", (
        *report_args, "--artifacts-dir", output / "findings", "--artifact-limit", budget,
        "--contact-sheet", "--native", "--context", "16",
    ))
    assert all(f["artifact"]["reused"] for f in repeated["findings"] if f["artifact"])
    if repeated["contact_sheet"]:
        assert repeated["contact_sheet"]["reused"]

    evaluated = scores(cases, with_evidence, budget)
    old = cases["shoulder-leak"]
    leaked = intents[0]
    cli.request("correct-shoulder", ("op", "update", old["short_id"], leaked["operation"], "--parameters"),
                exposure(leaked["expected"]), "--expect-revision", old["revision_id"])
    corrected, correction_event = capture(cli, "review-corrected", report_args)
    reused = {p["photo_id"]: p["operations"][0]["reused"] for p in corrected["photos"]}
    assert not reused[old["photo_id"]] and sum(reused.values()) == len(cases) - 1
    assert all(f["photo_id"] != old["photo_id"] for f in corrected["findings"])
    artifact_paths = [Path(f["artifact"]["path"]) for f in with_evidence["findings"] if f["artifact"]]
    contact_path = Path(with_evidence["contact_sheet"]["path"]) if with_evidence["contact_sheet"] else None
    expected = sum(len(case["expected"]) for case in evaluated.values())
    localized = sum(len(case["detected"]) for case in evaluated.values())
    search_pixels = sum(case["search_pixels_top_sheet"] for case in evaluated.values())
    total_pixels = sum(case["source_pixels"] for case in evaluated.values())
    results = {
        "algorithm": cold["algorithm_version"], "cli_sha256": sha(args.cli),
        "fixtures": {key: CORPUS[key] for key in sorted(paths)}, "cases": evaluated,
        "timing": {"cold_measurements": cold_event, "warm_measurements": warm_event,
                   "native_evidence_and_contact": artifact_event, "cached_evidence_and_contact": repeated_event,
                   "recheck_one_corrected_photo": correction_event, "eight_full_previews_seconds": preview_seconds,
                   "ordinary_contact": contact_event},
        "bytes": {"individual_evidence": sum(p.stat().st_size for p in artifact_paths),
                  "review_contact": contact_path.stat().st_size if contact_path else 0,
                  "ordinary_full_previews": sum(p.stat().st_size for p in baseline_paths),
                  "ordinary_contact": ordinary.stat().st_size},
        "summary": {"artifact_limit": budget, "comparison_files": len(artifact_paths),
                    "total_findings": cold["matching_findings"],
                    "expected_issue_labels": expected, "localized_issue_labels": localized,
                    "issue_labels_on_top_sheet": sum(
                        found["rank"] <= budget for case in evaluated.values() for found in case["detected"].values()
                    ),
                    "full_source_search_pixels": total_pixels, "top_sheet_source_search_pixels": search_pixels,
                    "clean_controls_with_findings": sum(
                        c["returned_findings"] > 0 for c in evaluated.values() if not c["expected"]
                    ),
                    "basis": "Known placed defects and matching controls. Review starts with a warmed render cache and a cold diagnostic cache.",
                    "localized_recheck_unchanged_operations_reused": sum(reused.values())},
    }
    if args.r7_replay:
        results["r7_review_replay"] = replay_r7(args.r7_replay, cli.executable, runtime, output)
    save(output / "results.json", results)
    for name, result in evaluated.items():
        print(f"{name}: detected {list(result['detected'])}, missed {result['misses']}, "
              f"unexpected {result['unexpected_findings']}", flush=True)
    print(output / "results.json")
    return 0


if __name__ == "__main__":
    sys.exit(main())
