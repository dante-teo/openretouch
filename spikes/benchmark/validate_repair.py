"""Compare three repair engines on native crops with deliberately introduced defects."""

import argparse
from dataclasses import dataclass
import os
from pathlib import Path
from tempfile import TemporaryDirectory
import uuid

import numpy as np
from PIL import Image, ImageDraw

from benchlib import CLI, CliError, save, sha
from measure import rgb16


@dataclass(frozen=True)
class Case:
    name: str
    source: str
    point: tuple[int, int]
    radius: int
    tool: str
    donor: tuple[float, float] | None = None
    protected: tuple[int, int] | None = None
    second: tuple[int, int] | None = None
    search_radius: int = 56


CASES = (
    Case("near-beauty-mark", "astronaut.png", (210, 128), 5, "heal",
         protected=(214, 129), second=(211, 139), search_radius=27),
    Case("eyebrow-boundary", "astronaut.png", (202, 99), 4, "heal", (229, 99)),
    Case("near-lip", "astronaut.png", (229, 157), 5, "heal", (220, 158)),
    Case("hairline", "astronaut.png", (259, 101), 5, "heal", (252, 97)),
    Case("uneven-skin", "astronaut.png", (236, 127), 6, "heal", (205, 124)),
    Case("textured-clothing", "astronaut.png", (248, 201), 5, "clone", (232.25, 200.75)),
    Case("background-dust", "astronaut.png", (292, 160), 5, "inpaint"),
    Case("fine-grained-brick", "brick.png", (183, 163), 5, "heal"),
    Case("architectural-line", "controlled.png", (63, 60), 5, "inpaint"),
    Case("smooth-studio", "controlled.png", (105, 85), 6, "heal", (105, 42)),
    Case("24mp-native", "camera-24mp.png", (175, 1250), 8, "heal", (200, 1265)),
    Case("45mp-camera-canvas", "camera-45mp.png", (175, 1250), 8, "heal", (200, 1265)),
)


def fixtures(photos, work, sources):
    for source in ("astronaut.png", "brick.png", "camera-24mp.png"):
        if source in sources:
            yield source, photos / source
    if "controlled.png" in sources:
        yield controlled_fixture(work)
    if "camera-45mp.png" in sources:
        yield large_fixture(photos, work)


def controlled_fixture(work):
    axis = np.arange(160)
    x, y = np.meshgrid(axis, axis)
    scene = np.full(x.shape, 118.0) + 0.27 * y + 0.0035 * (x - 70) ** 2
    scene[:, 62:65] += 74
    scene[:, 45:46] -= 23
    control = work / "controlled.png"
    Image.fromarray(np.uint8(scene)).convert("RGB").save(control)
    return control.name, control


def large_fixture(photos, work):
    # The 45 MP stress fixture keeps source pixels at native scale in the repair ROI.
    canvas_path = work / "camera-45mp.png"
    with Image.open(photos / "camera-24mp.png") as frame:
        canvas = Image.new("RGB", (8216, 5477))
        for x0, y0 in ((0, 0), (frame.width, 0), (0, frame.height), (frame.width, frame.height)):
            canvas.paste(frame, (x0, y0))
        canvas.save(canvas_path)
    return canvas_path.name, canvas_path


def rect(value):
    return dict(zip(("x", "y", "width", "height"), value))


def point(xy):
    return {"x": xy[0] + .5, "y": xy[1] + .5}


def support_masks(case, roi):
    x, y, w, h = roi
    gx, gy = np.meshgrid(np.arange(x, x + w), np.arange(y, y + h))
    distances = [np.hypot(gx - p[0], gy - p[1]) for p in filter(None, (case.point, case.second))]
    d = np.minimum.reduce(distances)
    intended = d < case.radius + .5
    defect = d < min(3.25, case.radius - .5)
    blocked = np.zeros((h, w), dtype=bool)
    if case.protected:
        blocked = (np.abs(gx - case.protected[0]) <= 1) & (np.abs(gy - case.protected[1]) <= 1)
    return d, intended, defect & ~blocked, blocked


def prepare(case, source, work):
    cx, cy = case.point
    with Image.open(source) as frame:
        image = frame.convert("RGB")
    x, y = max(0, cx - 22), max(0, cy - 22)
    roi = (x, y, min(60, image.width - x), min(60, image.height - y))
    clean = np.asarray(image.crop((x, y, x + roi[2], y + roi[3]))).copy()
    d, _, defect, blocked = support_masks(case, roi)
    clean[blocked] = np.rint(clean[blocked] * .7).astype(np.uint8)
    changed = clean.copy()
    strength = np.clip((3.25 - d[defect]) / 2.0, .08, 1)
    changed[defect] = np.rint(
        (1 - strength[:, None]) * clean[defect] + strength[:, None] * [35, 23, 23]
    ).astype(np.uint8)
    image.paste(Image.fromarray(changed), (x, y))
    path = work / f"{case.name}.png"
    image.save(path)
    return path, roi, clean, changed, image.size


def add_mask(cli, photo, bounds):
    value = cli.request("mask", ("masks", "resolve", photo),
                        {"definition": {"type": "rectangle", "rect": rect(bounds)}})
    return value["mask"]["id"]


def stroke(case, center, index):
    entry = {
        "id": str(uuid.uuid5(uuid.NAMESPACE_URL, f"openretouch-r13/{case.name}/{index}")),
        "brush": {"radius": case.radius, "hardness": .78},
        "path": [point(center)],
    }
    if case.tool == "inpaint":
        return entry
    donor = ({"type": "auto", "search_radius": case.search_radius} if case.donor is None else
             {"type": "point", "point": point(case.donor)})
    return {"stroke": entry, "donor": donor}


def measure(case, roi, clean, before, after):
    _, support, defect, protected = support_masks(case, roi)
    samples = support & ~defect & ~protected
    edited = np.any(before != after, axis=2)
    clean_linear = linear(clean.astype(np.uint16) * 257)
    before_linear = linear(before)
    after_linear = linear(after)

    def luma(pixels):
        return pixels @ [.2126, .7152, .0722]

    reference_luma, before_luma, after_luma = map(luma, (clean_linear, before_linear, after_linear))
    gradients = []
    fine = []
    for axis in (0, 1):
        left = np.take(support, range(support.shape[axis] - 1), axis=axis)
        right = np.take(support, range(1, support.shape[axis]), axis=axis)
        error = np.diff(after_luma, axis=axis) - np.diff(reference_luma, axis=axis)
        gradients.append(np.abs(error[left ^ right]))
        before_f = np.diff(before_luma, axis=axis)
        after_f = np.diff(after_luma, axis=axis)
        valid = np.take(samples, range(samples.shape[axis] - 1), axis=axis) & np.take(
            samples, range(1, samples.shape[axis]), axis=axis)
        fine.extend(zip(before_f[valid], after_f[valid]))
    texture = np.asarray(fine)
    return {
        "defect_mae_before": float(np.mean(np.abs(clean_linear[defect] - before_linear[defect]))),
        "defect_mae_after": float(np.mean(np.abs(clean_linear[defect] - after_linear[defect]))),
        "interior_luma_mae": float(np.mean(np.abs(after_luma[support] - reference_luma[support]))),
        "boundary_gradient_mae": float(np.mean(np.concatenate(gradients))),
        "intact_texture_gradient_before": float(np.mean(np.abs(texture[:, 0]))),
        "intact_texture_gradient_after": float(np.mean(np.abs(texture[:, 1]))),
        "protected_changes": int(np.count_nonzero(edited & protected)),
        "outside_support_changes": int(np.count_nonzero(edited & ~support)),
    }


def linear(rgb):
    normalized = rgb.astype(np.float64) / 65535
    return np.where(normalized <= .04045, normalized / 12.92, ((normalized + .055) / 1.055) ** 2.4)


def evaluate(cli_path, engine, case, path, roi, dimensions, directory, evidence):
    qualified = engine != "r7"
    directory.mkdir()
    cli = CLI(cli_path, directory / "scratch.orp", os.environ | {
        "OPENRETOUCH_CACHE_MIB": "0", "RAYON_NUM_THREADS": "4",
    })
    cli.run("create", "project", "create")
    photo, = cli.run("import", "import", "--reference", path)
    name = photo["short_id"]
    params = {"tool": case.tool, "strokes": [
        stroke(case, p, i) for i, p in enumerate(filter(None, (case.point, case.second)))
    ]}
    if case.tool != "inpaint":
        params["source"] = {"type": "input"}
    spec = {"type": "retouch", "parameters": params}
    if engine == "r17":
        spec["version"] = 2
    if (case.donor is None and case.tool == "heal") or case.protected:
        if qualified and case.protected:
            # Legacy cases keep the same destination/protection with no separate donor selection.
            donor_region = add_mask(cli, name, (0, 0, *dimensions))
            params["donor_masks"] = {"target": donor_region}
        target = add_mask(cli, name, (0, 0, *dimensions))
        spec["masks"] = {"target": target}
        if case.protected:
            px, py = case.protected
            keep = add_mask(cli, name, (px - 1, py - 1, 3, 3))
            spec["masks"]["protections"] = [{"mask": keep, "mode": "hard", "strength": 1.0}]
            if qualified:
                params["donor_masks"]["protections"] = spec["masks"]["protections"]
    output = directory / "after.png"
    baseline = directory / "before.png"
    x, y, w, h = roi
    native = ("inspect", "roi", name, "--x", x, "--y", y, "--width", w, "--height", h, "--bits", 16)
    cli.run("baseline", *native, "-o", baseline)
    before = rgb16(baseline, roi[2:])
    try:
        revision = cli.request("add", ("op", "add", name, "--parameters"), spec)
        operation = revision["graph"]["operations"][-1]["id"]
        report = cli.run("report", "retouch", "report", name, operation)
        cli.run("native", *native, "-o", output)
        pixels = rgb16(output, roi[2:])
        if qualified:
            for view in ("effect", "repair-seams"):
                cli.run(view, "retouch", "inspect", name, operation, "--view", view,
                        "--roi", ",".join(map(str, roi)), "-o", evidence / f"{case.name}-{engine}-{view}.png")
    except CliError as error:
        return {"error": error.error}, before, None
    return {"report": report, "timing": {
        event["phase"]: {k: event[k] for k in ("seconds", "peak_rss_bytes")}
        for event in cli.events if event["phase"] in ("report", "native")
    }}, before, pixels


def sheet_row(sheet, case, row, frames):
    draw = ImageDraw.Draw(sheet)
    draw.text((4, 90 * row + 32), case.name, fill="white")
    for i, (label, pixels) in enumerate(frames):
        x = 160 + 84 * i
        draw.text((x, 90 * row + 3), label, fill="white")
        if pixels is not None:
            sheet.paste(Image.fromarray(pixels), (x, 90 * row + 18))
        else:
            draw.text((x, 90 * row + 32), "Needs review", fill="white")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for arg in ("r7", "r17", "cli", "photos", "output"):
        parser.add_argument("--" + arg, type=Path, required=True)
    parser.add_argument("--case", action="append", choices=[case.name for case in CASES])
    args = parser.parse_args()
    cases = [case for case in CASES if not args.case or case.name in args.case]
    evidence = args.output.resolve()
    evidence.mkdir(parents=True)
    binaries = {"r7": args.r7.resolve(strict=True), "r17": args.r17.resolve(strict=True),
                "current": args.cli.resolve(strict=True)}
    comparison = {"version": 1, "binaries_sha256": {k: sha(v) for k, v in binaries.items()}, "cases": {}}
    sheet = Image.new("RGB", (584, 90 * len(cases)), "#242424")
    with TemporaryDirectory(prefix="repair-", dir=evidence) as temporary:
        work = Path(temporary)
        sources = dict(fixtures(args.photos, work, {case.source for case in cases}))
        comparison["fixtures_sha256"] = {k: sha(v) for k, v in sources.items()}
        for row, case in enumerate(cases):
            path, roi, clean, before, dimensions = prepare(case, sources[case.source], work)
            record = {"source": case.source, "dimensions": dimensions, "roi": roi, "engines": {}}
            frames = [("Clean", clean), ("Defect", before)]
            pre_cleanup = None
            for engine, executable in binaries.items():
                result, before_native, after = evaluate(executable, engine, case, path, roi, dimensions,
                                         work / f"{case.name}-{engine}", evidence)
                if after is not None:
                    result["metrics"] = measure(case, roi, clean, before_native, after)
                    assert result["metrics"]["protected_changes"] == 0
                    assert result["metrics"]["outside_support_changes"] == 0
                if engine == "r17":
                    pre_cleanup = after
                if engine == "current":
                    assert (pre_cleanup is None) == (after is None), case.name
                    if after is not None:
                        np.testing.assert_array_equal(after, pre_cleanup, err_msg=case.name)
                record["engines"][engine] = result
                frames.append((engine, None if after is None else np.rint(after / 257).astype(np.uint8)))
            sheet_row(sheet, case, row, frames)
            comparison["cases"][case.name] = record
            print(case.name, flush=True)
    sheet.save(evidence / "native-comparison.png")
    save(evidence / "results.json", comparison)


if __name__ == "__main__":
    main()
