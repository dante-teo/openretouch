#!/usr/bin/env python3
"""Compare versioned photographic operators using R7, pre-R16, and current binaries."""

import argparse
from collections import Counter
import os
from pathlib import Path

import numpy as np
from PIL import Image, ImageDraw

from benchlib import CASES, CORPUS, save, sha, verify_fixture
from benchmark import BASELINE, Source, machine, rect
from measure import lab, laplacian, linear, luma, rgb16


def photographic(parameters):
    return {"type": "photographic", "parameters": parameters}


R16_FIXTURES = {
    "ISS030-E-286160.jpg": {
        "source": "https://commons.wikimedia.org/wiki/File:ISS030-E-286160.jpg",
        "original": "https://upload.wikimedia.org/wikipedia/commons/f/f8/ISS030-E-286160.jpg",
        "author": "NASA/ISS Crew",
        "license": "Public domain (United States government work)",
        "sha256": "2925821dc6f6cdcb59423864b97d0642e280c491083506b9241f45845f8a7edb",
    },
    "Underexposure_II.jpg": {
        "source": "https://commons.wikimedia.org/wiki/File:Underexposure_II.jpg",
        "original": "https://upload.wikimedia.org/wikipedia/commons/3/34/Underexposure_II.jpg",
        "author": "Karl Thomas Moore",
        "license": "CC BY-SA 4.0",
        "license_url": "https://creativecommons.org/licenses/by-sa/4.0/",
        "sha256": "6ce681735e29970b123641f6cb3c60c8f8be47a06bb59458c576685fb94cebe8",
    },
}


REPLAY = ("color-correction", "noise-reduction", "sharpening", "export-24mp", "export-45mp")
VALIDATION = {name: CASES[name] for name in REPLAY}
VALIDATION.update({
    "iso-6400-night-landscape": {
        "source": "ISS030-E-286160.jpg", "roi": [1660, 1150, 700, 600],
        "adjustments": [photographic({"operator": "detail", "kind": "luminance_noise_reduction",
                                     "amount": 0.55, "radius": 1.25, "threshold": 0.018}),
                        photographic({"operator": "detail", "kind": "chroma_noise_reduction",
                                     "amount": 0.6, "radius": 1.6, "threshold": 0.018})],
    },
    "underexposed-bridge": {
        "source": "Underexposure_II.jpg", "roi": [4100, 2550, 720, 600],
        "adjustments": [photographic({"operator": "tone", "brightness": 0.30,
                                     "shadows": 0.65, "midtones": 0.1,
                                     "highlights": -0.2, "highlight_compression": 0.4})],
    },
    "portrait-24mp": {
        "source": "marina-7885.jpg", "roi": [2700, 960, 512, 512], "full_export": True,
        "adjustments": [photographic({"operator": "detail", "kind": "luminance_noise_reduction",
                                     "amount": 0.45, "radius": 1.2}),
                        photographic({"operator": "detail", "kind": "sharpening",
                                     "amount": 0.3, "radius": 0.85, "threshold": 0.012})],
    },
    "studio-45mp-delivery": {
        **CASES["export-45mp"], "full_export": True,
    },
    "reference-swatches": {
        "source": "freckles-close.jpg", "roi": [0, 0, 597, 400], "adjustments": [],
        "match": {"reference": [165, 95, 60, 50], "subject": [380, 175, 60, 55]},
    },
    "srgb-gamut-compression": {
        "source": "bengali-bride.jpg", "roi": [250, 250, 500, 500], "gamut": True,
        "adjustments": [photographic({"operator": "color", "saturation": 0.68, "hue_degrees": 25})],
    },
    "studio-highlight-rolloff": {
        "source": "daphne-huber-45mp.jpg", "roi": [400, 500, 512, 512],
        "adjustments": [photographic({"operator": "tone", "brightness": 0.65, "shadows": 0.2,
                                     "highlights": -0.15, "highlight_compression": 0.85})],
    },
    "mixed-light-control": {
        "source": "bengali-bride.jpg", "roi": [250, 250, 500, 500],
        "adjustments": [photographic({"operator": "color"})],
    },
    "edge-and-color-noise": {
        "source": "darey-45mp.jpg", "roi": [2350, 3000, 512, 512],
        "adjustments": [photographic({"operator": "detail", "kind": "chroma_noise_reduction",
                                     "amount": 0.6, "radius": 1.5})],
    },
    "directional-light": {
        "source": "african-portrait.jpg", "roi": [1180, 1080, 512, 512],
        "adjustments": [photographic({"operator": "tone", "shadows": 0.45, "blacks": 0.08,
                                     "highlights": -0.15, "midtones": -0.1})],
    },
    "canon-raw": {
        "source": "Canon-EOS-R.CR3", "roi": [2500, 1600, 512, 512],
        "adjustments": [photographic({"operator": "tone", "highlights": -0.4, "contrast": 0.25,
                                     "highlight_compression": 0.7})],
    },
    "sony-raw": {
        "source": "Sony-DSC-R1.SR2", "roi": [1400, 1040, 512, 512],
        "adjustments": [photographic({"operator": "tone", "shadows": 0.25, "highlights": -0.2})],
    },
})


def metrics(before, after):
    old = linear(before)
    new = linear(after)
    old_l, new_l = luma(old), luma(new)
    old_lab, new_lab = lab(old), lab(new)
    a, b = old_lab[..., 1], old_lab[..., 2]
    c, d = new_lab[..., 1], new_lab[..., 2]
    old_c, new_c = np.hypot(a, b), np.hypot(c, d)
    hue = np.abs(np.rad2deg(np.arctan2(a*d - b*c, a*c + b*d)))
    chromatic = np.minimum(old_c, new_c) >= 0.008
    diff = np.any(before != after, axis=2)
    old_hp = np.abs(laplacian(old_l))
    new_hp = np.abs(laplacian(new_l))

    def neighborhood(image):
        planes = [image[1:-1, :-2], image[1:-1, 2:], image[:-2, 1:-1], image[2:, 1:-1]]
        low, high = np.minimum.reduce(planes), np.maximum.reduce(planes)
        center = image[1:-1, 1:-1]
        return high - low, np.maximum(0, np.maximum(center - high, low - center))

    contrast, overshoot = neighborhood(old_l)
    _, new_overshoot = neighborhood(new_l)
    new_excess = np.where(contrast >= 0.04, np.maximum(0, new_overshoot - overshoot), 0)
    flat = contrast < 0.025
    edge = contrast >= 0.04
    high_clip = np.any(after == 65535, axis=2)
    old_high_clip = np.any(before == 65535, axis=2)
    black_clip = np.all(after == 0, axis=2)
    old_black_clip = np.all(before == 0, axis=2)

    def ratio(x, y):
        return float(x.sum(dtype=np.float64) / y.sum(dtype=np.float64)) if np.any(y) else None

    return {
        "changed_pixels": int(diff.sum()),
        "highlight_clipped_pixels": int(high_clip.sum()),
        "new_highlight_clipped_pixels": int((high_clip & ~old_high_clip).sum()),
        "new_black_clipped_pixels": int((black_clip & ~old_black_clip).sum()),
        "median_luminance": float(np.median(new_l)),
        "mean_hue_change_degrees": float(hue[chromatic].mean()) if chromatic.any() else None,
        "mean_chroma_change": float(np.mean(new_c - old_c)),
        "texture_retention": ratio(new_hp, old_hp),
        "flat_luminance_residual_ratio": ratio(new_hp[1:-1, 1:-1][flat], old_hp[1:-1, 1:-1][flat]),
        "flat_chroma_residual_ratio": ratio(
            np.hypot(laplacian(c), laplacian(d))[1:-1, 1:-1][flat],
            np.hypot(laplacian(a), laplacian(b))[1:-1, 1:-1][flat]),
        "edge_detail_ratio": ratio(new_hp[1:-1, 1:-1][edge], old_hp[1:-1, 1:-1][edge]),
        "new_overshoot_pixels": int(np.count_nonzero(new_excess > 0.002)),
        "max_overshoot_increase": float(new_excess.max(initial=0)),
    }


def comparison(paths, title, output):
    panels = [(name, Image.open(path).convert("RGB")) for name, path in paths.items()]
    width = sum(image.width for _, image in panels)
    height = max(image.height for _, image in panels)
    sheet = Image.new("RGB", (width, height + 28), "#242424")
    draw = ImageDraw.Draw(sheet)
    x = 0
    for label, image in panels:
        sheet.paste(image, (x, 28))
        draw.text((x + 8, 7), f"{title} · {label}", fill="#eee")
        x += image.width
    sheet.save(output)


def run(source, fixture, case, label, output):
    edits = case["adjustments"]
    s = Source(output, fixture.name, source, os.environ | {
        "OPENRETOUCH_CACHE_MIB": "0", "RAYON_NUM_THREADS": "4",
    }, None)
    s.import_photo(fixture)
    roi = case["roi"]
    after = s.before
    for adjustment in edits:
        change = dict(adjustment)
        if label == "r16" and change["type"] == "photographic" and not case.get("gamut"):
            change["version"] = 2
        revision = s.cli.request("edit", ("op", "add", s.photo, "--parameters"), change)
        after = revision["id"]

    match = {}
    if swatches := case.get("match"):
        def region(box):
            return {"type": "rectangle", "rect": rect(box)}

        input_file = save(output / "reference-input.json", {"type": "photo", "photo": s.photo})
        subject_region = save(output / "subject-region.json", region(swatches["subject"]))
        reference_region = save(output / "reference-region.json", region(swatches["reference"]))
        reference = s.cli.run("reference-swatch", "samples", "save", "Reference swatch", "--input",
                              input_file, "--region", reference_region, "--space", "oklab")
        settings = {"reference": reference["id"], "region": region(swatches["subject"]),
                    "tone": 0.55, "chroma": 0.55}
        if label == "r16":
            settings.update(version=2, contrast=0.5)
        revision = s.cli.request("match", ("samples", "match", s.photo, "--settings"), settings)
        after = revision["id"]
        match = {"reference": reference["statistics"],
                 "after": s.cli.run("matched-swatch", "samples", "measure", "--input",
                                    input_file, "--region", subject_region, "--space", "oklab"),
                 "parameters": revision["graph"]["operations"][-1]["adjustment"]["parameters"]}

    baseline, native, full = (output / name for name in ("input.png", "native.png", "preview.png"))
    s.native("native-input", s.before, roi, baseline)
    output_flags = ["--gamut-compression"] if label == "r16" and case.get("gamut") else []
    if output_flags:
        x, y, width, height = roi
        s.cli.run("native-edited", "inspect", "roi", s.photo, "--revision", after, "--x", x,
                  "--y", y, "--width", width, "--height", height, "--bits", 16, *output_flags,
                  "-o", native)
    else:
        s.native("native-edited", after, roi, native)
    timing = dict(s.cli.events[-1])
    timing.pop("receipt")
    s.cli.run("full-preview", "inspect", "image", s.photo, "--revision", after,
              "--max-edge", 640, "--bits", 8, *output_flags, "-o", full)
    values = metrics(rgb16(baseline, roi[2:]), rgb16(native, roi[2:]))
    checks = {}
    for name, bounds in case.get("bounds", {}).items():
        if name in values:
            observed = values[name]
            checks[name] = observed is not None and bounds.get("min", -np.inf) <= observed <= bounds.get("max", np.inf)
    result = {"dimensions": s.dimensions, "native_export": timing, "metrics": values, "fixed_checks": checks}
    if match:
        result["reference_match"] = {
            "median_luminance_error": abs(match["reference"]["luminance"]["median"]
                                          - match["after"]["luminance"]["median"]),
            "mean_oklab_error": float(np.linalg.norm(
                np.array(match["reference"]["average_oklab"]) - match["after"]["average_oklab"])),
            "parameters": match["parameters"],
        }
    if case.get("full_export"):
        full_size = output / "full-size.jpg"
        s.cli.run("full-size", "export", s.photo, "--revision", after, "-o", full_size)
        result["full_size_export"] = {k: v for k, v in s.cli.events[-1].items() if k != "receipt"}
        result["full_size_sha256"] = sha(full_size)
        full_size.unlink()
    return result, baseline, native, full


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for flag in ("r7", "previous", "cli", "fixtures", "output"):
        parser.add_argument(f"--{flag}", required=True, type=Path)
    parser.add_argument("--case", action="append", choices=sorted(VALIDATION))
    parser.add_argument("--fetch", action="store_true", help="fetch missing checksum-pinned originals")
    args = parser.parse_args()
    root = args.output.resolve()
    root.mkdir(parents=True)
    versions = {"r7": args.r7.resolve(), "pre-r16": args.previous.resolve(), "r16": args.cli.resolve()}
    report = {"immutable_r7_sha256": sha(BASELINE), "host": machine(),
              "binaries": {label: sha(path) for label, path in versions.items()},
              "settings": {"rayon_threads": 4, "render_cache_mib": 0, "trials": 1}, "cases": {}}
    for name in args.case or VALIDATION:
        recipe = VALIDATION[name]
        case = {"source": recipe["source"], "roi": rect(recipe["roi"]), "versions": {}}
        report["cases"][name] = case
        record = R16_FIXTURES.get(recipe["source"]) or CORPUS[recipe["source"]]
        case["attribution"] = {key: record[key] for key in ("source", "author", "license", "license_url")
                               if key in record}
        try:
            fixture = verify_fixture(args.fixtures, recipe["source"], args.fetch, record)
        except (ValueError, OSError, RuntimeError, subprocess.SubprocessError) as error:
            case.update(status="missing_fixture", error=str(error))
            print(f"{name}: {error}", flush=True)
            continue
        directory = root / name
        directory.mkdir()
        case["source_sha256"] = sha(fixture)
        native, full = {}, {}
        for label, cli in versions.items():
            try:
                result, original, crop, image = run(cli, fixture, recipe, label, directory / label)
                case["versions"][label] = result
                native.setdefault("input", original)
                native[label] = crop
                full[label] = image
                print(f"{name}: {label} complete", flush=True)
            except (ValueError, OSError, RuntimeError, subprocess.SubprocessError) as error:
                case["versions"][label] = {"error": str(error)}
                print(f"{name}: {label}: {error}", flush=True)
        if len(full) != 3:
            case["status"] = "incomplete"
        elif not all(case["versions"]["r16"]["fixed_checks"].values()):
            case["status"] = "failed_bound"
        else:
            case["status"] = "evaluated"
        if full:
            comparison(native, "Native pixels", directory / "native-comparison.png")
            comparison(full, "Full image", directory / "full-comparison.png")
    report["summary"] = dict(Counter(case["status"] for case in report["cases"].values()))
    save(root / "results.json", report)
    return int(any(case["status"] != "evaluated" for case in report["cases"].values()))


if __name__ == "__main__":
    raise SystemExit(main())
