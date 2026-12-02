"""Compare native liquify output against R7 and R17 on the same authored controls."""

import argparse
import json
import os
import shutil
from pathlib import Path
from tempfile import TemporaryDirectory
import uuid

import numpy as np
from PIL import Image, ImageDraw, PngImagePlugin

from benchlib import CASES, CORPUS, CLI, CliError, identity, save, sha
from measure import rgb16


def rectangle(values):
    return {"type": "rectangle", "rect": dict(zip(("x", "y", "width", "height"), values))}


def point(x, y):
    return {"x": x, "y": y}


def r7_controls(name, directions):
    case = CASES[name]
    cfg = case["settings"]
    points = [((p["x"], p["y"]), (cfg["inward_pixels"] * direction, 0.0))
              for p, direction in zip(cfg["contour"], directions, strict=True)]
    return case["source"], case["roi"], points, cfg["radius"], case["target"], case["protections"]


def local_controls(source, xy, dx, radius, guards=()):
    x, y = xy
    size = 2 * (radius + 26)
    ox, oy = int(x - size / 2), int(y - size / 2)
    roi = [ox, oy, size, size]
    return source, roi, [(xy, (dx, 0.0))], radius, rectangle(roi), [rectangle(g) for g in guards]


PROFILE = {
    "source": "https://commons.wikimedia.org/wiki/File:Woman_profile_portrait_(46363005514).jpg",
    "original": "https://upload.wikimedia.org/wikipedia/commons/9/93/Woman_profile_portrait_%2846363005514%29.jpg",
    "author": "Pedro Ribeiro Simões",
    "license": "CC BY 2.0",
    "license_url": "https://creativecommons.org/licenses/by/2.0/",
    "sha256": "a3db6b3add6d858a12e6c093470a5f8bc460d29a3bf7d6e8a7bd35f49cc26407",
}
PHOTOS = CORPUS | {"profile-simoes.jpg": PROFILE}

CASES_TO_REPLAY = {
    "cheeks-with-overlapping-hair-24mp": r7_controls("face-contour", [1, -1]),
    "standing-waist-24mp": r7_controls("waist-contour", [1, -1]),
    "calf-with-motion-blur": r7_controls("leg-contour", [-1]),
    "seated-upper-arm-near-strap-24mp": r7_controls("upper-arm", [-1]),
    "seated-pattern-and-two-people-24mp": local_controls("people-24mp.jpg", (3510.5, 3900.5), -6, 94),
    "fine-hair-45mp": local_controls("daphne-huber-45mp.jpg", (6110.5, 2350.5), -5, 94),
    "studio-jaw-45mp": local_controls("darey-45mp.jpg", (3452.5, 2058.5), -5, 90),
    "side-profile-and-jacket": local_controls("profile-simoes.jpg", (378.5, 1325.5), 3.5, 38,
                                               [(330, 1240, 150, 65)]),
    "architectural-railing-and-full-figure": local_controls("portrait.jpg", (3039.5, 2138.5), -5.5, 100,
                                             [(3110, 2020, 30, 240)]),
    "grid-protected-line": local_controls("grid.png", (87.5, 72.5), -7.5, 38, [(92, 0, 3, 160)]),
    "grid-two-strokes": ("grid.png", [16, 16, 132, 132],
                         [((71.5, 76.5), (2.5, 0.0)), ((75.5, 76.5), (2.5, 0.0))],
                         44, rectangle((16, 16, 132, 132)), [rectangle((112, 53, 4, 58))]),
}


def grid(path):
    y, x = np.mgrid[:160, :160]
    a = 110 + 18 * np.sin(x * .96) + 20 * np.cos(y * .48)
    a[(x % 24 == 0) | (y % 24 == 0)] += 56
    rgb = np.stack([a, a + 12 * (x % 7 == 0), a + 12 * (y % 5 == 0)], axis=2)
    Image.fromarray(np.uint8(rgb)).save(path)


def mask(cli, photo, definition, phase):
    return cli.request(phase, ("masks", "resolve", photo),
                       {"definition": definition})["mask"]["id"]


def compare_edge(before, after, roi, xy, dx):
    x, y = (int(coord - start) for coord, start in zip(xy, roi[:2]))
    span = min(x - 1, before.shape[1] - x - 2, 28)
    if span < 10 or not 6 <= y < before.shape[0] - 6:
        return None
    source = before[y-6:y+7, x-span:x+span+1].astype(float)
    output = after[y-6:y+7, x-span:x+span+1].astype(float)
    source = np.median(np.diff(source, axis=1), axis=0)
    output = np.median(np.diff(output, axis=1), axis=0)
    axis = np.arange(len(source))
    if np.max(np.linalg.norm(source, axis=1)) < 450:
        return None
    envelope = np.exp(-0.5 * ((axis - span + .5) / 5) ** 2)
    scores = []
    for shift in np.arange(-abs(dx)-5, abs(dx)+5.01, .125):
        candidate = np.stack([np.interp(axis-shift, axis, source[:, c]) for c in range(3)], axis=1)
        scores.append((float(np.mean(envelope[:, None] * (output-candidate) ** 2)), float(shift)))
    return min(scores)[1]


def metrics(before, after, roi, support, protected, points):
    x, y, w, h = roi
    yy, xx = np.mgrid[y:y+h, x:x+w] + .5
    allowed = support.copy()
    brushes = np.zeros(support.shape, dtype=bool)
    for center, radius in points["brushes"]:
        brushes |= np.hypot(xx-center[0], yy-center[1]) < radius + .5
    allowed &= brushes
    changed = np.any(before != after, axis=2)
    detail = []
    for (cx, cy), (dx, _) in points["requested"]:
        i, j = int(cx-x+dx), int(cy-y)
        p = lambda array: array[j-5:j+6, i-5:i+6].astype(float) / 65535
        energy = lambda array: float(np.mean(np.abs(np.diff(array, n=2, axis=1))))
        before_detail = energy(p(before))
        detail.append(energy(p(after)) / before_detail if before_detail > 0 else None)
    return {
        "changed_hard_protected_pixels": int(np.count_nonzero(changed & protected)),
        "changed_outside_authored_support_pixels": int(np.count_nonzero(changed & ~allowed)),
        "native_edge_shift_pixels": [compare_edge(before, after, roi, xy, v[0]) for xy, v in points["requested"]],
        "local_horizontal_detail_ratio_proxy": detail,
    }


def evaluate(engine, executable, path, name, case, directory, evidence):
    _, roi, controls, radius, target, keep = case
    directory.mkdir()
    cli = CLI(executable, directory / "scratch.orp",
              os.environ | {"OPENRETOUCH_CACHE_MIB": "0", "RAYON_NUM_THREADS": "4"})
    cli.run("create", "project", "create")
    photo, = cli.run("import", "import", "--reference", path)
    photo_name = photo["short_id"]
    local = {"target": mask(cli, photo_name, target, "target"), "protections": [
        {"mask": mask(cli, photo_name, definition, "protect"), "mode": "hard", "strength": 1}
        for definition in keep]}
    strokes = []
    centers = []
    for i, ((x, y), (dx, dy)) in enumerate(controls):
        center = x + dx, y + dy
        centers.append((center, radius))
        strokes.append({"mode": "push", "vector": [dx, dy], "falloff": 1.5, "stroke": {
            "id": str(uuid.uuid5(uuid.NAMESPACE_URL, f"openretouch-r15/{name}/{i}")),
            "path": [point(*center)], "brush": {"radius": radius, "hardness": .3},
        }})
    maximum = max(sum(np.hypot(*v) for _, v in controls) * 1.1, 2)
    spec = {"type": "retouch",
            "parameters": {"tool": "liquify", "strokes": strokes, "max_displacement": maximum},
            "masks": local}
    if engine == "r17":
        spec["version"] = 2
    native = ("inspect", "roi", photo_name, "--x", roi[0], "--y", roi[1], "--width", roi[2],
              "--height", roi[3], "--bits", 16)
    before_png = evidence / f"{name}-{engine}-before.png"
    after_png = evidence / f"{name}-{engine}-after.png"
    cli.run("before-native", *native, "--revision", photo["initial_revision"], "-o", before_png)
    before = rgb16(before_png, tuple(roi[2:]))
    result = {"authored_controls": controls, "dimensions": [photo["source"][k] for k in ("width", "height")]}
    try:
        revision = cli.request("add", ("op", "add", photo_name, "--parameters"), spec)
        op_id = revision["graph"]["operations"][-1]["id"]
        cli.run("render-native", *native, "--revision", revision["id"], "-o", after_png)
        report = cli.run("report", "retouch", "report", photo_name, op_id)
    except CliError as error:
        result["error"] = error.error
        return result, before, None
    after = rgb16(after_png, tuple(roi[2:]))
    support = np.zeros(before.shape[:2], dtype=bool)
    protected = support.copy()
    for i, entry in enumerate([{"mask": local["target"]}, *local["protections"]]):
        coverage_png = directory / f"coverage-{i}.png"
        cli.run("coverage", "masks", "export", entry["mask"], "--roi", ",".join(map(str, roi)),
                "-o", coverage_png)
        with Image.open(coverage_png) as im:
            if "mode" in entry:
                protected |= np.asarray(im) >= 32768
            else:
                support = np.asarray(im) > 0
    result["warp"] = report["warp"]
    result["measurements"] = metrics(before, after, roi, support, protected,
                                     {"requested": controls, "brushes": centers})
    result["timing"] = {entry["phase"]: {k: entry[k] for k in ("seconds", "peak_rss_bytes")}
                        for entry in cli.events if entry["phase"] in ("render-native", "report")}
    if engine == "current":
        cli.run("full-compare", "inspect", "compare", photo_name, "--before", photo["initial_revision"],
                "--after", revision["id"], "--max-edge", 1000, "-o", evidence / f"{name}-full-compare.png")
        for view in ("displacement", "grid"):
            cli.run(view, "retouch", "inspect", photo_name, op_id, "--view", view,
                    "--roi", ",".join(map(str, roi)), "-o", evidence / f"{name}-{view}.png")
    return result, before, after


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ("r7", "r17", "cli", "photos", "output"):
        parser.add_argument("--" + name, type=Path, required=True)
    parser.add_argument("--case", action="append", choices=CASES_TO_REPLAY)
    parser.add_argument("--reference", type=Path, action="append", default=[],
                        help="Reuse matching R7 and R17 output from a previous comparison JSON")
    args = parser.parse_args()
    selected = {k: v for k, v in CASES_TO_REPLAY.items() if not args.case or k in args.case}
    evidence = args.output.resolve()
    evidence.mkdir(parents=True)
    binaries = {"r7": args.r7.resolve(strict=True), "r17": args.r17.resolve(strict=True),
                "current": args.cli.resolve(strict=True)}
    report = {"protocol": 1, "binaries_sha256": {k: sha(v) for k, v in binaries.items()}, "cases": {},
              "measurement_notes": {"native_edge_shift": "Local row-median RGB edge registration",
                                    "detail_ratio": "Local second-difference proxy, affected by both mapping and sampling",
                                    "render_timing": "Cold native crop, including source decoding and PNG encoding"}}
    references = {}
    for path in args.reference:
        reference = json.loads(path.read_text())
        for engine in ("r7", "r17"):
            if reference["binaries_sha256"][engine] != report["binaries_sha256"][engine]:
                raise ValueError(f"Reference binary does not match for {engine}: {path}")
        references.update({k: (path.parent, value) for k, value in reference["cases"].items()})
    failed = False
    with TemporaryDirectory(prefix="liquify-", dir=evidence) as directory:
        scratch = Path(directory)
        grid(scratch / "grid.png")

        def run(item):
            name, case = item
            source, roi = case[:2]
            path = scratch / source if source == "grid.png" else args.photos / source
            digest = sha(path)
            if source != "grid.png" and digest != PHOTOS[source]["sha256"]:
                raise ValueError(f"Source checksum mismatch: {source}")
            recipe = identity(case)
            record = {"source": source, "sha256": digest, "roi": roi, "recipe": recipe, "engines": {}}
            reference = references.get(name)
            if reference:
                _, previous = reference
                authored = json.loads(json.dumps(case[2]))
                if (previous["sha256"] != digest or previous["roi"] != roi
                        or previous.get("recipe", recipe) != recipe
                        or any(previous["engines"][engine]["authored_controls"] != authored
                               for engine in ("r7", "r17"))):
                    raise ValueError(f"Reference case does not match the current fixture or controls: {name}")
            if source != "grid.png":
                record["attribution"] = {k: PHOTOS[source][k] for k in ("source", "author", "license", "license_url")
                                         if k in PHOTOS[source]}

            # One unchanged crop and the three engine results at native pixel size.
            center, _ = case[2][0]
            crop_x, crop_y = (int(p - start) for p, start in zip(center, roi[:2]))
            x0, y0 = max(0, crop_x-80), max(0, crop_y-75)
            w, h = min(160, roi[2]-x0), min(150, roi[3]-y0)
            sheet = Image.new("RGB", (4*w, h+24), "#222222")
            draw = ImageDraw.Draw(sheet)
            pre_cleanup = None
            for i, (engine, executable) in enumerate(binaries.items()):
                if reference and engine != "current":
                    previous_directory, previous = reference
                    result = previous["engines"][engine]
                    stem = f"{name}-{engine}"
                    before_path = evidence / f"{stem}-before.png"
                    shutil.copy2(previous_directory / before_path.name, before_path)
                    before = rgb16(before_path, tuple(roi[2:]))
                    after = None
                    if "error" not in result:
                        after_path = evidence / f"{stem}-after.png"
                        shutil.copy2(previous_directory / after_path.name, after_path)
                        after = rgb16(after_path, tuple(roi[2:]))
                else:
                    result, before, after = evaluate(engine, executable, path, name, case,
                                                     scratch / f"{name}-{engine}", evidence)
                if engine == "r17":
                    pre_cleanup = after
                if engine == "current":
                    assert (after is None) == (pre_cleanup is None), name
                    if after is not None:
                        np.testing.assert_array_equal(after, pre_cleanup, err_msg=name)
                record["engines"][engine] = result
                clip = lambda raster: Image.fromarray((raster[y0:y0+h, x0:x0+w] / 257).round().astype(np.uint8))
                if i == 0:
                    sheet.paste(clip(before), (0, 24))
                    draw.text((6, 5), "Before", fill="white")
                if after is not None:
                    sheet.paste(clip(after), ((i+1)*w, 24))
                draw.text(((i+1)*w+6, 5), engine if after is not None else f"{engine} (rejected)", fill="white")
            metadata = PngImagePlugin.PngInfo()
            if attribution := record.get("attribution"):
                metadata.add_itxt("Source", f'{attribution["author"]}, {attribution["source"]}')
                metadata.add_text("License", f'{attribution["license"]}, {attribution["license_url"]}')
                metadata.add_text("Changes", "Native crop with three OpenRetouch liquify variants")
            sheet.save(evidence / f"{name}-native-1-to-1.png", pnginfo=metadata)
            print(name, flush=True)
            return name, record

        # Keep render timing and peak RSS independent of other benchmark cases.
        for item in selected.items():
            try:
                name, record = run(item)
            except FileNotFoundError as error:
                name = item[0]
                record = {"status": "missing_fixture", "error": str(error)}
                print(f"{name}: {error}", flush=True)
            report["cases"][name] = record
            current = record.get("engines", {}).get("current")
            failed |= current is None or "error" in current
            if current and "measurements" in current:
                failed |= any(current["measurements"][key] != 0 for key in (
                    "changed_hard_protected_pixels", "changed_outside_authored_support_pixels"))
            temporary = save(evidence / "results-next.json", report)
            temporary.replace(evidence / "results.json")
    raise SystemExit(int(failed))


if __name__ == "__main__":
    main()
