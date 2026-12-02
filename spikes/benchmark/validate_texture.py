#!/usr/bin/env python3
"""Compare adaptive texture to the R7 and pre-cleanup R17 binaries on native portrait pixels."""

import argparse
import os
from pathlib import Path
import statistics
import subprocess
import tempfile

import numpy as np
from PIL import Image, ImageDraw

from benchmark import Source, region
from benchlib import CASES, save, sha, verify_fixture
from measure import lab, linear, luma, rgb16
from validate_harmonization import PORTRAITS, color_edge, coordinates, verify_style


STYLE_CASES = {
    "cheek-pores": ("skin-smooth", .36, .68, .0),
    "makeup-and-jewelry": ("makeup-protected-smoothing", .30, .60, .08),
    "frequency": ("frequency", .27, 1.0, .0),
}
ADDITIONAL = {
    "freckles-close": (PORTRAITS["balanced-freckles"], .28, .94, .10),
    "directional-chest": (PORTRAITS["chest-directional"], .38, .90, .20),
    "shoulder-arm": (PORTRAITS["shoulder-arm"], .38, .88, .16),
    "grainy-mixed-light": (PORTRAITS["mixed-light"], .28, .63, .14),
    "redhead-cheek": (PORTRAITS["cheek-redness"], .45, .88, .25),
    "studio-beard": (dict(
        source="darey-45mp.jpg", roi=(.325, .084, .341, .279),
        target=[(.40,.169),(.43,.142),(.535,.136),(.593,.158),(.606,.189),
                (.566,.23),(.529,.254),(.462,.257),(.416,.222),(.396,.196)],
        protected=[(.409,.174,.176,.022),(.435,.224,.145,.043),(.383,.162,.035,.046)],
        references=[(.46,.146,.05,.025),(.56,.194,.025,.029)], strength=.65,
    ), .39, .83, .2),
    "polished-control": (dict(
        source="daphne-huber-45mp.jpg", roi=(.51,.06,.32,.51),
        target=[(.602,.19),(.652,.159),(.701,.19),(.73,.25),(.723,.355),
                (.687,.437),(.639,.427),(.602,.354),(.586,.276)],
        protected=[(.59,.244,.141,.057),(.62,.351,.09,.06),(.586,.171,.038,.118)],
        references=[(.626,.194,.05,.037),(.659,.307,.033,.024)], strength=.50,
    ), .20, 1.0, .0),
}
VIEWS = ("compare", "low-frequency", "high-frequency", "smoothing-mask",
         "luminance-difference", "texture-loss", "over-retouch", "dodge-proposal", "burn-proposal")
DETAIL_CENTERS = {
    "cheek-pores": (.68, .46),
    "frequency": (.68, .46),
    "makeup-and-jewelry": (.27, .53),
    "studio-beard": (.72, .58),
    "shoulder-arm": (.39, .36),
    "polished-control": (.30, .405),
}


def cases(fixtures):
    spot = CASES["heal-auto"] | {"spot_probe": CASES["heal-auto"]["probes"]["repair_center"]}
    yield ("micro-forehead-spot", spot, {"tool":"skin", "correction":{
        "type":"tone_even", "radius":5, "amount":.75}},
        {"separation_radius":3,"smoothing_radius":25,"micro_tone":.75})

    for name, (key, amount, preservation, micro) in STYLE_CASES.items():
        case = CASES[key]
        settings = case["settings"].get("correction", case["settings"].get("settings"))
        radius = settings["radius"]
        adaptive = {"separation_radius": radius, "smoothing_radius": radius*3,
                    "smoothing": amount, "texture_preservation": preservation, "micro_tone": micro}
        yield name, case, case["settings"], adaptive
    for name, (case, amount, preservation, micro) in ADDITIONAL.items():
        case = coordinates(case, fixtures / case["source"])
        radius = int(np.clip(round(min(case["roi"][2:]) / 70), 2, 24))
        legacy = {"tool": "skin", "correction": {"type": "smooth", "radius": radius, "amount": amount}}
        yield name, case, legacy, {"smoothing": amount, "texture_preservation": preservation, "micro_tone": micro}


def low(x, radius):
    for axis in (0, 1):
        x = x.swapaxes(0, axis)
        p = np.pad(x, ((radius + 1, radius), (0, 0)), mode="edge")
        p[0] = 0
        p = np.cumsum(p, axis=0, dtype=np.float64)
        width = 2 * radius + 1
        x = ((p[width:] - p[:-width]) / width).swapaxes(0, axis)
    return x


def measurement(original, edited, target, locked, case):
    active = target & ~locked
    assert active.any() and locked.any()
    a, b = linear(original), linear(edited)
    ya, yb = luma(a), luma(b)
    # Exposure-normalized texture helps keep the fine-detail scores comparable across lights.
    ea, eb = np.log2(np.maximum(ya, .006)), np.log2(np.maximum(yb, .006))
    near_a, near_b = low(ea, 1), low(eb, 1)
    next_a, next_b = low(ea, 3), low(eb, 3)
    far_a, far_b = low(ea, 12), low(eb, 12)
    structure_a, structure_b = low(ea, 28), low(eb, 28)
    def rms(x):
        return float(np.sqrt(np.mean(np.square(x[active]))))

    def ratio(x, y):
        return rms(y) / max(rms(x), 1e-8)


    def amplitude(values):
        band = 4*values[1:-1,1:-1]-values[:-2,1:-1]-values[2:,1:-1]-values[1:-1,:-2]-values[1:-1,2:]
        return float(np.abs(band)[active[1:-1,1:-1]].mean())
    changed = np.any(original != edited, axis=-1)
    # Compare chromaticity at the original luminance to separate color drift from exposure.
    chromaticity = b * (np.maximum(ya, .00001)/np.maximum(yb, .00001))[..., None]
    ab = (lab(chromaticity) - lab(a))[..., 1:]
    result = {
        "texture_retention_r7": amplitude(yb)/max(amplitude(ya), 1e-8),
        "single_pixel_residual_ratio": ratio(ea-near_a, eb-near_b),
        "fine_band_ratio": ratio(near_a-next_a, near_b-next_b),
        "local_tonal_band_ratio": ratio(next_a-far_a, next_b-far_b),
        "broad_structure_ev_rms": rms(structure_b-structure_a),
        "edge_luma_jump_p95": color_edge(ya[..., None], yb[..., None], target, locked),
        "normalized_chroma_mae": float(np.linalg.norm(ab[active], axis=-1).mean()),
        "hard_protected_samples": int(locked.sum()),
        "outside_samples": int((~target & ~locked).sum()),
        "hard_protected_changed": int((changed & locked).sum()),
        "outside_changed": int((changed & ~target & ~locked).sum()),
        "newly_clipped": int((np.any(edited == 65535, axis=-1) & ~np.any(original == 65535, axis=-1)).sum()),
    }
    if point := case.get("spot_probe"):
        x, y, w, h = case["roi"]
        yy, xx = np.ogrid[y:y+h, x:x+w]
        distance = np.hypot(xx - point[0], yy - point[1])
        center = (distance <= 3) & active
        ring = (distance >= 6) & (distance <= 10) & active
        for key, y in zip(("before", "after"), (ya, yb)):
            result[f"spot_contrast_{key}"] = float(np.abs(y[center] - y[ring].mean()).mean())
    return result


def local_masks(source, case):
    return {
        "target": source.mask(case["target"]),
        "accept_review": True,
        "protections": [{"mask": source.mask(mask), "mode": "hard", "strength": 1}
                        for mask in case["protections"]],
    }


def coverage(source, roi, masks, out):
    support = source.mask_pixels(masks["target"], roi, out / "support.png") > 0
    protected = np.zeros_like(support)
    for i, protection in enumerate(masks["protections"]):
        protected |= source.mask_pixels(protection["mask"], roi, out / f"protected-{i}.png") >= 32768
    return support, protected


def run(source, fixture, case, recipe, evidence, out):
    source.import_photo(fixture)
    roi = case["roi"]
    cmd = source.cli
    masks = local_masks(source, case)
    before = out / "before.png"
    source.native("warm-input", source.before, roi, before)
    adjustment = {"type": "retouch", "parameters": recipe, "masks": masks}
    version = cmd.request("operation", ("op", "add", source.photo, "--parameters"),
                          adjustment, "--expect-revision", source.before, "--strength", case.get("strength", 1))
    revision = version["id"]
    operation = version["graph"]["operations"][-1]["id"]
    after = out / "after.png"
    source.native("after-native", revision, roi, after)
    timing = cmd.events[-1]
    support, protected = coverage(source, roi, masks, out)
    w, h = roi[2:]
    result = measurement(rgb16(before, (w,h)), rgb16(after, (w,h)), support, protected, case)
    result["timing"] = {k: timing[k] for k in ("seconds", "peak_rss_bytes")}
    result["report"] = cmd.run("report", "retouch", "report", source.photo, operation, "--revision", revision)
    result["checksums"] = {p.name: sha(p) for p in (before, after)}
    for view in evidence:
        cmd.run(view, "retouch", "inspect", source.photo, operation, "--revision", revision,
                "--roi", region(roi), "--view", view, "-o", out / f"{view}.png")
    return result


def verify_recovery(source, fixture, case, out):
    source.import_photo(fixture)
    cmd = source.cli
    roi = case["roi"]
    masks = local_masks(source, case)

    def add(label, adjustment):
        return cmd.request(label, ("op", "add", source.photo, "--parameters"), adjustment)

    softened = add("soften", {"type": "retouch", "masks": masks,
        "parameters": {"tool": "fixed_frequency", "settings": {"radius": 6, "texture": .55}}})
    edited = add("grade", {"type": "photographic",
        "parameters": {"operator": "white_balance", "kelvin": 5850, "tint": .1}})
    before, after = out / "graded-soft.png", out / "graded-recovered.png"
    source.native("graded-soft", edited["id"], roi, before)
    recovery = add("recover", {"type": "retouch", "masks": masks, "parameters": {
        "tool": "frequency", "settings": {
            "separation_radius": 6, "texture_recovery": 1,
            "recovery_source": {"revision": softened["id"],
                "operation": softened["graph"]["operations"][-1]["id"]},
        }}})
    source.native("graded-recovered", recovery["id"], roi, after)
    support, locked = coverage(source, roi, masks, out)
    result = measurement(rgb16(before, roi[2:]), rgb16(after, roi[2:]), support, locked, case)
    operation = recovery["graph"]["operations"][-1]["id"]
    result["report"] = cmd.run("report", "retouch", "report", source.photo, operation)
    assert result["report"]["texture"]["recovery_input_stage_key"]
    assert result["fine_band_ratio"] > 1.005, result
    assert result["normalized_chroma_mae"] < 0.00002, result
    assert result["broad_structure_ev_rms"] < .006, result
    assert result["outside_changed"] == result["hard_protected_changed"] == result["newly_clipped"] == 0
    cmd.run("recovery-comparison", "retouch", "inspect", source.photo, operation, "--roi", region(roi),
            "-o", out / "native-comparison.png")
    cmd.run("bypass-recovery", "op", "update", source.photo, operation, "--enabled", "false")
    grade = cmd.run("bypass-softening", "op", "update", source.photo,
                    softened["graph"]["operations"][-1]["id"], "--enabled", "false")
    reference = out / "grade-only.png"
    source.native("grade-only", grade["id"], roi, reference)
    comparison = measurement(rgb16(reference, roi[2:]), rgb16(after, roi[2:]), support, locked, case)
    result["fine_band_ratio_to_grade_only"] = comparison["fine_band_ratio"]
    assert result["fine_band_ratio_to_grade_only"] < 1.01, result
    return result


def contact(out, labels):
    for name in labels:
        root = out / name
        images = [root / "current" / "before.png", root / "r7" / "after.png",
                  root / "r17" / "after.png", root / "current" / "after.png"]
        with Image.open(images[0]) as first:
            width, height = first.size
        sizes = dict(context=(width, height), detail=(min(272, width), min(228, height)))
        for mode, (w,h) in sizes.items():
            # Keep the selected detail at 1:1. The full native PNGs carry the rest of the ROI.
            view = Image.new("RGB", (4*w + 18, h+28), "#222222")
            for i, (label, path) in enumerate(zip(("Original", "R7", "R17", "Current"), images)):
                with Image.open(path) as image:
                    cx, cy = DETAIL_CENTERS.get(name, (.5, .5))
                    x = max(0, min(width-w, round(cx*width-w/2)))
                    y = max(0, min(height-h, round(cy*height-h/2)))
                    view.paste(image.crop((x,y,x+w,y+h)).convert("RGB"), (i*(w+6), 28))
                ImageDraw.Draw(view).text((i*(w+6)+5, 7), label, fill="white")
            if mode == "context":
                view.thumbnail((1800, 850))
            view.save(root / f"{mode}.jpg", quality=95)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for flag in ("baseline", "r17", "cli", "fixtures", "output"):
        parser.add_argument("--"+flag, type=Path, required=True)
    parser.add_argument("--case", action="append")
    parser.add_argument("--vision-config", type=Path)
    args = parser.parse_args()
    args.output.mkdir(parents=True)
    args.output = args.output.resolve()
    stages = {"r7": args.baseline.resolve(), "r17": args.r17.resolve(), "current": args.cli.resolve()}
    env = os.environ | {"OPENRETOUCH_MEMORY_MIB": "4096", "OPENRETOUCH_CACHE_MIB": "1024",
                        "RAYON_NUM_THREADS": "10", "MAGICK_THREAD_LIMIT": "1"}
    results = {"immutable_r7_results_sha256": sha(Path(__file__).with_name("baseline-v0.3.0.json")),
               "binaries": {name: {"sha256": sha(path), "version": subprocess.check_output(
        [path, "--version"], text=True).strip()} for name,path in stages.items()},
        "cases": {}}
    for name, case, legacy, adaptive in cases(args.fixtures):
        if args.case and name not in args.case:
            continue
        fixture = verify_fixture(args.fixtures, case["source"], False).resolve()
        result = results["cases"][name] = {"source": case["source"], "source_sha256": sha(fixture), "roi": case["roi"], "stages": {}}
        def parameters(stage):
            if stage == "r7":
                return legacy
            if stage == "r17":
                return {"tool": "frequency_v2", "settings": adaptive}
            return {"tool": "frequency", "settings": adaptive}

        for stage, cli in stages.items():
            out = args.output / name / stage
            out.mkdir(parents=True)
            with tempfile.TemporaryDirectory(dir=out) as scratch:
                src = Source(Path(scratch), case["source"], cli, env, None)
                evidence = ()
                if stage == "current":
                    evidence = VIEWS if name in {"micro-forehead-spot", "frequency",
                                                 "makeup-and-jewelry", "redhead-cheek"} else ("luminance-difference",)
                result["stages"][stage] = run(src, fixture, case, parameters(stage),
                                              evidence, out)
            m = result["stages"][stage]
            print(name, stage, f"fine={m['fine_band_ratio']:.4f}", f"tone={m['local_tonal_band_ratio']:.4f}",
                  f"texture={m['texture_retention_r7']:.4f}", m["timing"], flush=True)
        dimensions = case["roi"][2:]
        np.testing.assert_array_equal(
            rgb16(args.output / name / "r17" / "after.png", dimensions),
            rgb16(args.output / name / "current" / "after.png", dimensions),
            err_msg=name,
        )
        old, new = [result["stages"][stage] for stage in ("r7", "current")]
        assert new["hard_protected_changed"] == new["outside_changed"] == 0, name
        assert new["newly_clipped"] <= old["newly_clipped"], name
        if case.get("spot_probe"):
            assert new["spot_contrast_after"] < new["spot_contrast_before"], name
        if name in STYLE_CASES:
            bounds = case["bounds"]["texture_retention"]
            result["r7_texture_bound_passed"] = bounds["min"] <= new["texture_retention_r7"] <= bounds["max"]
    if not results["cases"]:
        parser.error("no cases matched")
    contact(args.output, results["cases"])
    pairs = [(r["stages"]["r17"]["timing"], r["stages"]["current"]["timing"])
             for r in results["cases"].values()]
    results["median_runtime_ratio"] = statistics.median(new["seconds"]/old["seconds"] for old,new in pairs)
    results["largest_peak_rss_increase"] = max(new["peak_rss_bytes"]-old["peak_rss_bytes"] for old,new in pairs)
    if "redhead-cheek" in results["cases"]:
        recipe = ADDITIONAL["redhead-cheek"][0]
        fixture = verify_fixture(args.fixtures, recipe["source"], False).resolve()
        out = args.output / "pinned-recovery"
        out.mkdir()
        with tempfile.TemporaryDirectory(dir=out) as scratch:
            src = Source(Path(scratch), recipe["source"], stages["current"], env, None)
            results["recovery"] = verify_recovery(src, fixture, coordinates(recipe, fixture), out)
        print("Pinned photographic recovery checked", flush=True)
    save(args.output / "results.json", results)
    if args.vision_config:
        print("Checking adaptive texture and harmonization in a shared style", flush=True)
        with tempfile.TemporaryDirectory(dir=args.output) as scratch:
            photos = verify_style(args, Path(scratch) / "texture-style", adaptive_texture=True)
            style = {photo: {
                "initial": item["texture_full"], "half_strength": item["texture_half"],
                "zero_strength_source_pixels_equal": True,
                "review_findings": item["texture_review"]["findings"],
            } for photo, item in photos.items()}
        save(args.output / "style-results.json", style)
    if not all(r.get("r7_texture_bound_passed", True) for r in results["cases"].values()):
        raise SystemExit("An adaptive texture recipe missed its unchanged R7 texture bound")


if __name__ == "__main__":
    main()
