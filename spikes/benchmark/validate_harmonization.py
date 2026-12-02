#!/usr/bin/env python3
"""Compare explicitly authored skin edits on checksummed real portraits."""

import argparse
import json
import os
import shutil
from uuid import uuid4
from pathlib import Path

import numpy as np
from PIL import Image, ImageDraw, ImageOps

from benchmark import Source, rect, region
from benchlib import CLI, CORPUS, save, sha, verify_fixture
from measure import lab, linear, luma, rgb16


NECK_CASES = ("neck-chroma", "neck-chroma-feathered")
# Source-relative coordinates on the upright image. These hand-placed selections
# isolate the color operator from changes in semantic inference between releases.
PORTRAITS = {
    "chest-directional": dict(
        source="bonanni.jpg", roi=(.345,.215,.49,.59),
        target=[(.44,.395),(.49,.409),(.542,.39),(.592,.42),(.71,.414),
                (.75,.429),(.784,.505),(.722,.534),(.594,.568),(.355,.577),(.389,.48)],
        references=[(.429,.272,.047,.052), (.515,.266,.048,.042)],
        protected=[(.445,.45,.145,.085), (.685,.534,.071,.025)],
        strength=.62, scale=145, transition=50,
    ),
    "shoulder-arm": dict(
        source="marina-7885.jpg", roi=(.35,.245,.30,.71),
        target=[(.424,.431),(.457,.443),(.495,.469),(.516,.54),(.537,.647),
                (.547,.731),(.573,.821),(.584,.945),(.535,.941),(.501,.849),
                (.483,.744),(.469,.625),(.443,.547),(.424,.506)],
        references=[(.322,.327,.037,.036), (.369,.337,.03,.035)],
        protected=[(.423,.456,.027,.101), (.503,.426,.025,.103)],
        strength=.66, scale=110, transition=37,
    ),
    "cheek-redness": dict(
        source="redhead.jpg", roi=(.37,.275,.415,.49),
        target=[(.431,.49),(.479,.494),(.52,.526),(.529,.569),(.512,.615),
                (.477,.646),(.431,.621),(.414,.563)],
        references=[(.493,.283,.056,.064), (.556,.277,.055,.065)],
        protected=[(.474,.469,.046,.041), (.503,.612,.031,.021)],
        strength=.71, scale=50, transition=28, chroma=.69, limit=.023,
    ),
    "mixed-light": dict(
        source="front-portrait.jpg", roi=(.335,.18,.26,.43),
        target=[(.421,.256),(.491,.239),(.527,.273),(.544,.339),(.539,.425),
                (.504,.511),(.456,.537),(.425,.488),(.41,.412),(.408,.325)],
        references=[(.459,.443,.038,.036), (.479,.274,.033,.026)],
        tones=["shadows", "highlights"],
        protected=[(.427,.28,.106,.045), (.469,.382,.05,.047)],
        strength=.54, scale=77, transition=32, chroma=.72, limit=.022,
    ),
    "makeup-and-jewelry": dict(
        source="bengali-bride.jpg", roi=(.036,.48,.84,.514),
        target=[(.121,.865),(.237,.804),(.279,.826),(.332,.85),(.642,.844),
                (.788,.914),(.849,.953),(.712,.984),(.214,.995),(.11,.931)],
        references=[(.234,.603,.049,.03), (.444,.619,.04,.033)],
        protected=[(.272,.856,.347,.138), (.626,.847,.036,.108), (.235,.827,.04,.083)],
        strength=.47, scale=46, transition=19, chroma=.48, limit=.018,
    ),
    "two-complexions": dict(
        source="people-24mp.jpg", roi=(.171,.174,.716,.405),
        target=[(.746,.401),(.799,.405),(.801,.424),(.785,.456),(.759,.48),
                (.732,.498),(.723,.482),(.746,.448)],
        references=[(.705,.218,.042,.011), (.696,.48,.033,.026)],
        protected=[(.18,.195,.294,.338), (.771,.442,.02,.019)],
        strength=.59, scale=48, transition=26, limit=.028,
    ),
    "balanced-freckles": dict(
        source="freckles-close.jpg", roi=(.14,.26,.61,.56),
        target=[(.28,.379),(.569,.375),(.651,.48),(.616,.679),(.351,.696),(.258,.574)],
        references=[(.333,.466,.105,.099), (.437,.474,.103,.099)],
        protected=[(.339,.548,.033,.041)],
        strength=.64, scale=72, transition=19, limit=.023,
    ),
}


def ellipse(box):
    return {"type": "ellipse", "rect": rect(box)}


def coordinates(case, path):
    with Image.open(path) as image:
        w, h = ImageOps.exif_transpose(image).size

    def box(values):
        x, y, width, height = values
        return [round(x*w), round(y*h), round(width*w), round(height*h)]

    def point(value):
        x, y = value
        return {"x": round(x*w), "y": round(y*h)}

    return dict(case, roi=box(case["roi"]),
                target={"type": "polygon", "points": list(map(point, case["target"]))},
                probes=[box(values) for values in case["references"]],
                references=[ellipse(box(values)) for values in case["references"]],
                protections=[ellipse(box(values)) for values in case["protected"]])


def neck_recipe(name, r7_cases):
    case = r7_cases[name]
    return dict(case, references=[case["reference"]], probes=[case["probes"]["reference"]])


def color_edge(before, after, support, protection):
    jumps = []
    for axis in (0, 1):
        crosses = np.diff(support, axis=axis)
        # Quantify transitions at authored hard protections as well as the outer edge.
        crosses |= np.diff(protection, axis=axis)
        jumps.extend(np.linalg.norm(np.diff(after-before, axis=axis), axis=2)[crosses])
    return float(np.percentile(jumps, 95)) if jumps else None


def metrics(before, after, target, protect, swatches):
    active = target & ~protect
    a, b = linear(before), linear(after)
    la, lb = luma(a), luma(b)
    ab, bb = lab(a)[..., 1:], lab(b)[..., 1:]
    y_a, y_b = la[active], lb[active]
    swatch = np.mean(swatches, axis=0)
    changed = np.any(before != after, axis=-1)
    spread = lambda v: float(np.linalg.norm(np.percentile(v, 90, axis=0)
                                          - np.percentile(v, 10, axis=0)))

    def texture(y):
        band = 4*y[1:-1,1:-1]-y[:-2,1:-1]-y[2:,1:-1]-y[1:-1,:-2]-y[1:-1,2:]
        return float(np.mean(np.abs(band)[active[1:-1,1:-1]]))

    return {
        "chroma_distance_before": float(np.linalg.norm(np.mean(ab[active], axis=0) - swatch)),
        "chroma_distance_after": float(np.linalg.norm(np.mean(bb[active], axis=0) - swatch)),
        "delta_ab_mean": float(np.mean(np.linalg.norm((bb-ab)[active], axis=1))),
        "luminance_mae": float(np.abs(y_a-y_b).mean()),
        "chroma_p10_p90_spread_ratio": spread(bb[active]) / max(spread(ab[active]), 1e-8),
        "texture_retention": texture(lb)/max(texture(la), 1e-8),
        "color_boundary_step_p95": color_edge(ab, bb, target, protect),
        "new_high_clip_pixels": int(np.count_nonzero(active & (after == 65535).any(axis=2)
                                                       & ~(before == 65535).any(axis=2))),
        "new_black_clip_pixels": int(np.count_nonzero(active & (after == 0).all(axis=2)
                                                       & ~(before == 0).all(axis=2))),
        "protected_pixels": int(np.count_nonzero(protect)),
        "protected_changed_pixels": int(np.count_nonzero(changed & protect)),
        "outside_support_changed_pixels": int(np.count_nonzero(changed & ~target)),
    }


def run(directory, cli, path, case, operator):
    source = Source(directory, path.name, cli, dict(os.environ), None)
    source.import_photo(path)
    target = source.mask(case["target"])
    if (feather := case.get("feather_pixels")):
        target = source.mask({"type": "refine", "input": target,
                              "refinement": {"type": "feather", "radius": feather}}, "feather")
    protections = [source.mask(item) for item in case["protections"]]
    references = [source.mask(item) for item in case["references"]]
    settings = {"type": "chroma_match", "reference": {"type": "region", "mask": references[0]},
                "limit": case.get("settings", {}).get("correction", {}).get("limit", case.get("limit", .035))}
    adaptive = operator != "chroma_match"
    if adaptive:
        tones = case.get("tones", ["auto"] * len(references))
        settings = {"type": operator, "settings": {
            "references": [{"source": {"type": "region", "masks": {"target": m}}, "tone": tone}
                           for m, tone in zip(references, tones)],
            "scale": case.get("scale", 56), "transition": case.get("transition", 18),
            "chroma": case.get("chroma", .85), "limit": settings["limit"],
        }}
    adjustment = {"type": "retouch", "masks": {"target": target, "protections": [
        {"mask": m, "mode": "hard", "strength": 1} for m in protections
    ]}, "parameters": {"tool": "skin", "correction": settings}}
    request = source.cli
    revision = request.request("add", ("op", "add", source.photo, "--parameters"), adjustment,
                               "--expect-revision", source.before, "--strength", case["strength"])
    after = revision["id"]
    operation = revision["graph"]["operations"][-1]["id"]
    roi = case["roi"]
    source.native("before", source.before, roi, directory/"before.png")
    # Warm input stage, cold edited stage. Render first to measure the edit path.
    source.native("after", after, roi, directory/"after.png")
    timing = request.events[-1]
    report = request.run("report", "retouch", "report", source.photo, operation, "--revision", after)
    source.comparison(directory, after)
    for view in ["compare", "effect", "chroma-difference", "luminance-difference"] if adaptive else ["compare"]:
        request.run(view, "retouch", "inspect", source.photo, operation, "--revision", after,
                    "--view", view, "--roi", region(roi), "--bits", 16,
                    "-o", directory/f"{view}.png")
    target_pixels = source.mask_pixels(target, roi, directory/"target.png") > 0
    protect = np.zeros_like(target_pixels)
    for i, mask in enumerate(protections):
        protect |= source.mask_pixels(mask, roi, directory/f"protect-{i}.png") >= 32768
    swatches = []
    for i, (ref, probe) in enumerate(zip(references, case["probes"])):
        p = directory/f"reference-{i}.png"
        source.native(f"reference-{i}", source.before, probe, p)
        cover = source.mask_pixels(ref, probe, directory/f"swatch-{i}.png") >= 32768
        swatches.append(lab(linear(rgb16(p, probe[2:])))[cover, 1:].mean(axis=0))
    result = metrics(rgb16(directory/"before.png", roi[2:]), rgb16(directory/"after.png", roi[2:]),
                     target_pixels, protect, swatches)
    result["working_luminance_mae"] = report["mean_absolute_luminance_delta"]
    result["render_seconds"] = timing["seconds"]
    result["peak_rss_bytes"] = timing["peak_rss_bytes"]
    if adaptive:
        save(directory/"distributions.json", report["harmonization"])
    return result


def contact_sheet(root, names, native):
    width = 410
    row_height = 304 if native else 255
    image = Image.new("RGB", (width*3, 28 + row_height*len(names)), "#202020")
    draw = ImageDraw.Draw(image)
    for index, title in enumerate(("Original", "R7 uniform color match", "Current adaptive correction")):
        draw.text((index*width+8, 8), title, fill="white")
    for index, name in enumerate(names):
        destination_y = 28 + index*row_height
        path = root/name
        draw.text((8, destination_y+5), name, fill="white")
        for column in range(3):
            release = "current" if column == 2 else "r7"
            if native:
                filename = "before.png" if column == 0 else "after.png"
                with Image.open(path/release/filename) as source:
                    panel = source.convert("RGB")
            else:
                with Image.open(path/release/"full-pair.png") as source:
                    half = source.width//2
                    bounds = (0, 0, half-2, source.height) if column == 0 else (
                        half+2, 0, source.width, source.height)
                    panel = source.crop(bounds).convert("RGB")
            panel.thumbnail((width-12, row_height-30))
            x = column*width + (width-panel.width)//2
            image.paste(panel, (x, destination_y+24))
    name = "native-crops" if native else "full-image-context"
    image.save(root/f"{name}.jpg", quality=93)


def verify_style(args, root, adaptive_texture=False):
    """Exercise R8 boundaries and R10 strength on two independently bound portraits."""
    root.mkdir(parents=True)
    cli = CLI(args.cli.resolve(), root/"styles.orp", dict(os.environ))
    cli.run("style-project", "project", "create")
    vision = json.loads(args.vision_config.read_text())
    for key in ("worker", "models", "litert", "onnx", "mediapipe"):
        vision[key] = str((args.vision_config.resolve().parent / vision[key]).resolve())
    worker = root/"validation-worker"
    shutil.copy2(vision["worker"], worker)
    vision["worker"] = str(worker)
    installation = cli.request("vision-install", ("vision", "install"), vision)
    photos = {}
    for name in ("chest-directional", "shoulder-arm"):
        recipe = PORTRAITS[name]
        fixture = verify_fixture(args.fixtures.resolve(), recipe["source"], False)
        case = coordinates(recipe, fixture)
        imported, = cli.run("import", "import", "--reference", fixture)
        photo = imported["short_id"]
        analysis = cli.request("analyze", ("vision", "analyze", photo),
                               {"installation": installation["id"]})
        subjects = [s for s in analysis["subjects"] if s.get("face_landmarks") and s.get("bounds")]
        subject = max(subjects, key=lambda s: s["bounds"]["width"]*s["bounds"]["height"])["id"]
        cli.request("bind-role", ("subjects", "bind-role", photo),
                    {"subject": subject, "name": "portrait"})

        def resolve(definition):
            return cli.request("mask", ("masks", "resolve", photo),
                               {"revision": {"type":"original"}, "definition": definition})["mask"]["id"]

        target = resolve(case["target"])
        refined = resolve({"type":"refine", "input":target, "refinement":{
            "type":"boundary", "profile":"skin", "radius":12, "roi":rect(case["roi"]),
        }})
        reference = resolve(case["references"][0])
        protect = {"accessories": resolve(case["protections"][0])}
        for label in ("hair", "clothing"):
            coarse = resolve({"type":"subject_region", "subject":subject, "region":label,
                              "accept_proposal":True})
            protect[label] = resolve({"type":"refine", "input":coarse, "refinement":{
                "type":"boundary", "profile":label, "roi":rect(case["roi"]),
            }})
        if name == "chest-directional":
            # A hand-drawn guard covers the stray-hair area flagged during native R9 review.
            x, y, w, h = case["roi"]
            guard = resolve({"type":"rectangle", "rect":rect([
                x, y, round(w*.15), h,
            ])})
            protect["hair"] = resolve({"type":"combine", "operator":"union",
                                      "inputs":[protect["hair"], guard]})
        for label, mask in {"body_skin":refined, "cheeks":reference, **protect}.items():
            cli.request("bind-region", ("subjects", "bind-region", photo),
                        {"subject":subject, "region":label, "mask":mask})
        photos[photo] = dict(target=refined, reference=reference, protections=protect,
                             roi=case["roi"], intent=target, initial=imported["initial_revision"])

    style = str(uuid4())
    preset = {
        "version":1, "edition":1, "id":style, "name":"Current portrait validation",
        "items":[{
            "slot_id":str(uuid4()), "enabled":True, "strength":.66,
            "semantic":{"target":{"role":"portrait", "region":"body_skin"},
                        "protections":[{"region":{"role":"portrait", "region":label},
                                        "mode":"hard", "strength":1}
                                       for label in ("accessories", "hair", "clothing")]},
            "adjustment":{"type":"retouch", "parameters":{"tool":"skin", "correction":{
                "type":"harmonize", "settings":{"scale":120, "transition":46, "references":[
                    {"source":{"type":"semantic","region":{"role":"portrait","region":"cheeks"}}}
                ]}
            }}},
        }],
    }
    if adaptive_texture:
        preset["items"].append({
            "slot_id": str(uuid4()), "enabled": True, "strength": .64,
            "semantic": preset["items"][0]["semantic"],
            "adjustment": {"type":"retouch", "parameters":{"tool":"frequency","settings":{
                "smoothing":.36, "texture_preservation":.85, "micro_tone":.25,
            }}},
        })
    cli.request("import-preset", ("presets", "import"), preset)
    ids = ",".join(photos)
    applied = cli.run("apply-style", "styles", "apply", style, ids)
    for photo, result in zip(photos, applied):
        assert not result["issues"], result["issues"]
        item = photos[photo]
        op, *extra = result["revision"]["graph"]["operations"]
        assert len(extra) == int(adaptive_texture)
        assert op["adjustment"]["masks"]["target"] == item["target"]
        bound = op["adjustment"]["parameters"]["correction"]["settings"]["references"][0]["source"]
        assert bound["masks"]["target"] == item["reference"]
        item["op"] = op["id"]
        full = cli.run("full-report", "retouch", "report", photo, item["op"])
        assert full["changed_pixels"] > 0
        item["full_strength"] = full
        intent = save(root/f"{photo}-review-intent.json", [{
            "operation":item["op"], "expected":item["intent"],
            "excluded":list(item["protections"].values()),
        }])
        made = cli.run("review", "review", "batch", "--photo", photo,
                       "--operation", item["op"], "--intent", intent, "--limit", 100)
        assert not any(entry["issue"] in ("protection_violation", "outside_mask_change")
                       for entry in made["findings"])
        item["review"] = made
        if made["findings"]:
            top = made["findings"][0]
            evidence = cli.run("review-evidence", "review", "inspect", photo, top["id"],
                               "--revision", full["revision_id"], "--operation", item["op"],
                               "--intent", intent, "--context", 28, "--artifacts-dir", root/"findings")
            item["review_evidence"] = evidence["artifact"]["path"]

        if adaptive_texture:
            texture, = extra
            assert texture["adjustment"]["masks"] == op["adjustment"]["masks"]
            item["texture_op"] = texture["id"]
            item["texture_full"] = cli.run("texture-full", "retouch", "report", photo, texture["id"])
            assert item["texture_full"]["changed_pixels"] > 0
            item["texture_review"] = cli.run("texture-review", "review", "batch", "--photo", photo,
                                              "--operation", texture["id"], "--limit", 20)
            assert not any(entry["issue"] in ("protection_violation", "outside_mask_change")
                           for entry in item["texture_review"]["findings"])

    worker.rename(root/"validation-worker.offline")
    cli.run("half-strength", "styles", "set", style, "--strength", ".5")
    for photo, item in photos.items():
        half = cli.run("half-report", "retouch", "report", photo, item["op"])
        assert abs(half["harmonization"]["effective_operation_strength"] - .33) < 1e-6
        assert half["mean_oklab_chroma_delta"] < item["full_strength"]["mean_oklab_chroma_delta"]
        item["half_strength"] = half
        if adaptive_texture:
            texture_half = cli.run("texture-half", "retouch", "report", photo, item["texture_op"])
            assert abs(texture_half["texture"]["effective_operation_strength"] - .32) < 1e-6
            assert texture_half["mean_absolute_luminance_delta"] < item["texture_full"]["mean_absolute_luminance_delta"]
            item["texture_half"] = texture_half
    first = next(iter(photos))
    override = photos[first]["texture_op"] if adaptive_texture else photos[first]["op"]
    cli.run("override-operation", "op", "update", first, override, "--strength", ".4")
    before = [cli.run("before-resync", "history", "show", photo) for photo in photos]
    again = cli.run("reapply", "styles", "apply", style, ids)
    assert [row["revision"] for row in again] == before
    cli.run("zero-strength", "styles", "set", style, "--strength", 0)
    for photo, item in photos.items():
        x, y, w, h = item["roi"]
        images = []
        for revision in ("original", "current"):
            path = root/f"{photo}-{revision}-zero.png"
            cli.run("zero-image", "inspect", "roi", photo, "--revision", revision,
                    "--x", x, "--y", y, "--width", w, "--height", h, "--bits", 16, "-o", path)
            images.append(rgb16(path, (w, h)))
        assert np.array_equal(*images), "a zero-strength style changed native pixels"
    return photos


def check_correction(name, measurements):
    movement = measurements["delta_ab_mean"]
    if name == "balanced-freckles":
        if movement > .001:
            raise RuntimeError(f"{name} moved already balanced skin by {movement:.6f} OKLab")
        return

    if movement < .001:
        raise RuntimeError(f"{name} produced too little chromatic change: {movement:.6f} OKLab")
    if name == "mixed-light" and movement > .006:
        raise RuntimeError(f"{name} moved the original lighting colors by {movement:.6f} OKLab")

    minimum_gain = {"neck-chroma": .005, "neck-chroma-feathered": .004}.get(name)
    if minimum_gain is not None:
        gain = measurements["chroma_distance_before"] - measurements["chroma_distance_after"]
        if gain < minimum_gain:
            raise RuntimeError(f"{name} reduced swatch distance by only {gain:.6f} OKLab")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for key in ["baseline", "r17", "cli", "fixtures", "output"]:
        parser.add_argument(f"--{key}", type=Path, required=True)
    parser.add_argument("--vision-config", type=Path)
    parser.add_argument("--style-only", action="store_true")
    parser.add_argument("--case", choices=[*NECK_CASES, *PORTRAITS], action="append")
    args = parser.parse_args()
    if args.style_only and not args.vision_config:
        parser.error("--style-only requires --vision-config")
    root = args.output.resolve()
    root.mkdir(parents=True)
    r7_cases = json.loads(Path(__file__).with_name("cases.json").read_text())
    result = {"r7_baseline_sha256": sha(Path(__file__).with_name("baseline-v0.3.0.json")),
              "r7_binary_sha256": sha(args.baseline), "r17_binary_sha256": sha(args.r17),
              "current_binary_sha256": sha(args.cli),
              "cases": {}}
    names = [] if args.style_only else args.case or [*NECK_CASES, *PORTRAITS]
    for name in names:
        recipe = neck_recipe(name, r7_cases) if name in NECK_CASES else PORTRAITS[name]
        fixture = verify_fixture(args.fixtures.resolve(), recipe["source"], False)
        case = recipe if name in NECK_CASES else coordinates(recipe, fixture)
        values = {label: run(root/name/label, exe.resolve(), fixture, case, operator)
                  for label, exe, operator in [("r7", args.baseline, "chroma_match"),
                                                ("r17", args.r17, "harmonize_v2"),
                                                ("current", args.cli, "harmonize")]}
        checks = values["current"]
        dimensions = case["roi"][2:]
        np.testing.assert_array_equal(rgb16(root/name/"r17"/"after.png", dimensions),
                                      rgb16(root/name/"current"/"after.png", dimensions),
                                      err_msg=name)
        if not (checks["working_luminance_mae"] < 1e-6
                and checks["protected_pixels"] > 0 and checks["protected_changed_pixels"] == 0
                and checks["outside_support_changed_pixels"] == 0
                and checks["new_high_clip_pixels"] == checks["new_black_clip_pixels"] == 0
                and .985 < checks["texture_retention"] < 1.015):
            raise RuntimeError(f"{name} failed luminance, texture, clipping or protection bounds: {checks}")
        check_correction(name, checks)
        result["cases"][name] = {"source_sha256": CORPUS[recipe["source"]]["sha256"], **values}
        if name in NECK_CASES:
            legacy = root/name/"current-legacy"
            run(legacy, args.cli.resolve(), fixture, case, "chroma_match")
            dimensions = case["roi"][2:]
            actual = rgb16(legacy/"after.png", dimensions)
            expected = rgb16(root/name/"r7"/"after.png", dimensions)
            if not np.array_equal(actual, expected):
                raise RuntimeError(f"{name}: legacy chroma_match pixels no longer match R7")
            result["cases"][name]["uniform_native_exact"] = True
        print(f"{name}: {values['r7']['color_boundary_step_p95']:.6f} → "
              f"{checks['color_boundary_step_p95']:.6f} boundary OKLab delta", flush=True)
    if names:
        contact_sheet(root, names, native=True)
        contact_sheet(root, names, native=False)
    if args.vision_config:
        result["style"] = verify_style(args, root/"style")
        print("Refined masks and shared style strength validated on two portraits", flush=True)
    save(root/"results.json", result)


if __name__ == "__main__":
    main()
