#!/usr/bin/env python3
"""Compare external patch quality across current and historical releases."""

import argparse
import json
import math
import os
from pathlib import Path
import shutil
import struct
import zlib

import numpy as np
from PIL import Image, ImageDraw
from scipy.ndimage import binary_erosion, gaussian_filter, map_coordinates

from benchlib import CLI, CORPUS, CliError, save, sha, verify_fixture
from benchmark import rect
from measure import lab, laplacian, linear, luma, rgb16

HERE = Path(__file__).resolve().parent
FIXTURES = json.loads((HERE / "r17-fixtures.json").read_text())
CASES = {
    "synthetic-1024-to-1254": dict(source=None, crop=(0, 0, 1024, 1024), grid=(1254, 1254),
                                  shift=(9.5, -7.25), angle=3.0, scale=(1.035, 1.035)),
    "synthetic-affine": dict(source=None, crop=(0, 0, 720, 640), grid=(815, 712),
                             shift=(-7.25, 10.5), angle=-2.2, scale=(.97, 1.03), shear=.032),
    "original-placement": dict(source=None, crop=(0, 0, 640, 512), grid=(640, 512),
                                shift=(0, 0), angle=0, scale=(1, 1), control=True),
    "local-distortion": dict(source=None, crop=(0, 0, 720, 640), grid=(720, 640),
                             shift=(0, 0), angle=0, scale=(1, 1), local=True),
    "insufficient-context": dict(source=None, crop=(0, 0, 480, 480), grid=(512, 512),
                                  shift=(26, 12), angle=0, scale=(1, 1), flat=True),
    "repetitive-context": dict(source=None, crop=(0, 0, 480, 480), grid=(480, 480),
                               shift=(9, -5), angle=0, scale=(1, 1), repetitive=True),
    "hair-and-bright-background": dict(source="marina-7891.jpg", crop=(1230, 770, 1024, 1024),
                                       grid=(1254, 1254), shift=(7.4, -5.25), angle=1.8,
                                       scale=(1.022, 1.022), cast=True, full=True),
    "window-structure-and-mixed-light": dict(source="front-portrait.jpg", crop=(2070, 470, 1024, 1024),
                                            grid=(1136, 1120), shift=(-10.25, 5.60), angle=-1.6,
                                            scale=(.991, 1.018), cast=True, full=True),
    "skin-sharpness": dict(source="marina-7891.jpg", crop=(1370, 995, 768, 768), grid=(946, 946),
                           shift=(1.25, -2.5), angle=.8, scale=(1.012, 1.012),
                           cast=True, soften=True, full=True),
    "fashion-corridor": dict(source="liu-yifei-bjiff.jpg", crop=(210, 235, 1024, 1024), grid=(1254, 1254),
                             shift=(8.2, -8.5), angle=2.2, scale=(1.03, 1.03), cast=True, full=True),
    "gown-hair-and-backdrop": dict(source="yang-mi-elle.jpg", crop=(455, 250, 1024, 1024), grid=(1238, 1254),
                                  shift=(-8.75, 6.25), angle=-1.6, scale=(1.014, .986), cast=True, full=True,
                                  hair_refine=True, target=(120, 360, 360, 330)),
}


def png16(path, rgb):
    data = np.asarray(np.round(np.clip(rgb, 0, 1) * 65535), dtype=">u2")
    height, width, _ = data.shape

    def chunk(kind, content):
        return struct.pack(">I", len(content)) + kind + content + struct.pack(">I", zlib.crc32(kind + content))

    rows = b"".join(b"\0" + row.tobytes() for row in data)
    path.write_bytes(b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", struct.pack(">IIBBBBB", width, height, 16, 2, 0, 0, 0))
                     + chunk(b"sRGB", b"\0") + chunk(b"IDAT", zlib.compress(rows, 4)) + chunk(b"IEND", b""))


def srgb(rgb):
    rgb = np.maximum(rgb, 0)
    return np.where(rgb < .0031308, rgb * 12.92, 1.055 * rgb ** (1 / 2.4) - .055)


def make_synthetic(path, case):
    _, _, w, h = case["crop"]
    y, x = np.mgrid[:h, :w]
    if case.get("flat"):
        rgb = np.broadcast_to(np.float32([.32, .36, .42]), (h, w, 3))
    elif case.get("repetitive"):
        grid = (((x // 12) + (y // 12)) % 2) * .4 + .2
        rgb = np.stack([grid, grid, grid], axis=-1)
    else:
        rng = np.random.default_rng(1907)
        canvas = Image.new("RGB", (w, h), "#b9b7ae")
        draw = ImageDraw.Draw(canvas)
        for i in range(210):
            left, top = rng.integers([8, 8], [w - 25, h - 25])
            width, height = rng.integers(5, 68, 2)
            color = tuple(map(int, rng.integers(42, 221, 3)))
            fn = draw.ellipse if i % 4 == 0 else draw.rectangle
            fn((left, top, left + width, top + height), fill=color)
        for i in range(10):
            draw.line((55 + i * 11, 20, 71 + i * 11, h - 20), fill="#475365", width=3)
        rgb = np.asarray(canvas, dtype=np.float32) / 255.0
        rgb += gaussian_filter(rng.normal(0.0, .018, (h, w)), .35)[..., None]
    png16(path, rgb)


def ground_truth(case):
    _, _, w, h = case["crop"]
    rw, rh = case["grid"]
    scale_x, scale_y = case["scale"]
    sine, cosine = math.sin(math.radians(case["angle"])), math.cos(math.radians(case["angle"]))
    linear_part = np.array([[cosine, -sine], [sine, cosine]]) @ np.array(
        [[scale_x, case.get("shear", 0)], [0, scale_y]])
    center = np.array([w, h]) / 2
    offset = center + case["shift"] - linear_part @ center
    nominal = np.diag([w / rw, h / rh])
    return np.c_[linear_part @ nominal, offset]


def simulate(original, case, target, output):
    w, h = case["crop"][2:]
    rw, rh = case["grid"]
    base = linear(rgb16(original, (w, h)))
    y, x = np.mgrid[:h, :w]
    left, top, width, height = target
    weight = np.exp(-((x - left - width * .48) / (width * .23)) ** 4
                    - ((y - top - height * .45) / (height * .24)) ** 4)[..., None]
    # Deterministic traditional edit with a known, confined target.
    soft = gaussian_filter(base, (.9, .9, 0))
    intentional = base if case.get("control") or case.get("repetitive") else base + weight * (
        (soft - base) * .65 + np.float32([.016, .012, .009]))
    if case.get("hair_refine"):
        lum = luma(base)
        # Lift fine dark ridges only on the bright side of the hair boundary.
        envelope = gaussian_filter(lum, 1.35)
        fine = (envelope - lum).clip(0, .037)
        bright_context = np.clip((envelope - .23) / .20, 0, 1)
        intentional = base + weight * (fine * bright_context)[..., None] * .65
    returning = intentional.copy()
    if case.get("soften"):
        returning = gaussian_filter(returning, (.68, .68, 0))
    if case.get("cast"):
        returning *= np.float32([1.24, 1.15, .93]) * (1 + .09 * (x / w - .5))[..., None]
    truth = ground_truth(case)
    cy, cx = np.mgrid[:rh, :rw].astype(np.float32) + .5
    sx, sy = truth @ np.array([cx.flatten(), cy.flatten(), np.ones(rh * rw)])
    if case.get("local"):
        sx += 8.5 * np.exp(-((sx - w * .76) / (w * .17)) ** 4 - ((sy - h * .48) / (h * .25)) ** 4)
    pixels = np.stack([map_coordinates(returning[..., c], [sy - .5, sx - .5], order=3, mode="nearest")
                       for c in range(3)], axis=-1).reshape(rh, rw, 3)
    png16(output, srgb(pixels))
    return base, intentional, weight[..., 0]


def alignment_metrics(actual, truth, case):
    rw, rh = case["grid"]
    cx, cy = np.array([rw, rh]) / 2
    corners = np.array([[cx, cy, 1], [cx * .15, cy * .15, 1], [cx * 1.85, cy * .15, 1],
                        [cx * .15, cy * 1.85, 1], [cx * 1.85, cy * 1.85, 1]])
    error = (actual - truth) @ corners.T
    norm = np.diag([rw / case["crop"][2], rh / case["crop"][3]])
    decompose = lambda t: (np.linalg.norm(t[:, :2] @ norm, axis=0), math.degrees(math.atan2(t[1, 0], t[0, 0])))
    (scales, angle), (true_scales, true_angle) = decompose(actual), decompose(truth)
    return {
        "center_translation_error_px": float(np.linalg.norm(error[:, 0])),
        "max_probe_error_px": float(np.linalg.norm(error, axis=0).max()),
        "scale_error_percent": list(np.abs(scales - true_scales) * 100),
        "rotation_error_degrees": abs(angle - true_angle),
    }


def measurements(old, new, base, truth, support, hard, edit_weight, restoration):
    result = linear(new)
    output_luma, base_luma, reference_luma = luma(result), luma(base), luma(truth)
    # Sample only the stable boundary band to avoid scoring purposeful edits as defects.
    ring = support & ~binary_erosion(support, iterations=8) & (edit_weight < .05)
    color = np.linalg.norm(lab(result) - lab(truth), axis=2)
    pixel_changed = np.any(old != new, axis=2)
    data = {
        "changed_outside_support": int(np.count_nonzero(pixel_changed & ~support)),
        "changed_protected": int(np.count_nonzero(pixel_changed & hard)),
        "new_channel_clipping": int(np.count_nonzero(((new == 65535) & (old < 65535))
                                                    | ((new == 0) & (old > 0)))),
        "pinned_detail_fine_error": float(np.abs(laplacian(output_luma) - laplacian(reference_luma))[restoration].mean()),
    }
    if np.any(ring):
        source_gradient = np.array(np.gradient(reference_luma))
        output_gradient = np.array(np.gradient(output_luma))
        texture_before = np.abs(laplacian(reference_luma))[ring].mean()
        texture_after = np.abs(laplacian(output_luma))[ring].mean()
        data |= {
            "boundary_oklab_mean": float(color[ring].mean()),
            "boundary_luma_mae": float(np.abs(output_luma - base_luma)[ring].mean()),
            "boundary_gradient_mae": float(np.linalg.norm(source_gradient - output_gradient, axis=0)[ring].mean()),
            "boundary_texture_ratio": float(texture_after / max(texture_before, 1e-8)),
            "boundary_texture_mae": float(np.abs(laplacian(output_luma) - laplacian(reference_luma))[ring].mean()),
        }
    detail = binary_erosion(support & ~hard, iterations=4) & (edit_weight < .05)
    if np.any(detail):
        base_detail = np.abs(laplacian(reference_luma))[detail].mean()
        data["resampled_stable_detail_ratio"] = float(np.abs(laplacian(output_luma))[detail].mean() / max(base_detail, 1e-8))
    core = (edit_weight > .75) & support
    if np.any(core):
        data["intent_luma_error"] = float(np.abs(output_luma - reference_luma)[core].mean())
    return data


def sheet(paths, destination, label, max_edge=None):
    images = []
    for name, path in paths.items():
        image = Image.open(path).convert("RGB")
        if max_edge:
            image.thumbnail((max_edge, max_edge), Image.Resampling.LANCZOS)
        images.append((name, image))
    margin = 12
    width = sum(image.width + margin for _, image in images) + margin
    height = max(image.height for _, image in images) + 65
    result = Image.new("RGB", (width, height), "#242424")
    draw = ImageDraw.Draw(result)
    draw.text((margin, margin), label, fill="white")
    x = margin
    for name, image in images:
        draw.text((x, 32), name, fill="#dddddd")
        result.paste(image, (x, 53))
        x += image.width + margin
    result.save(destination)


def acquire(output, case, fixtures, fetch):
    if case["source"] is None:
        path = output / "synthetic.png"
        make_synthetic(path, case)
        return path, {"license": "MIT", "author": "OpenRetouch synthetic fixture", "sha256": sha(path)}
    record = (CORPUS | FIXTURES)[case["source"]]
    return verify_fixture(fixtures, case["source"], fetch, record), record


def native(cmd, photo, revision, crop, path, label):
    x, y, w, h = crop
    cmd.run(label, "inspect", "roi", photo, "--revision", revision, "--x", x, "--y", y,
            "--width", w, "--height", h, "--bits", 16, "-o", path)
    return next(e for e in reversed(cmd.events) if e["phase"] == label)


def define_mask(cmd, photo, name, bounds):
    return cmd.request(name, ("masks", "resolve", photo),
                       {"definition": {"type": "rectangle", "rect": rect(bounds)}})["mask"]["id"]


def compare_compositing(cmd, photo, definition, revision, operation, case, directory, native_path, measure):
    path_grid = {"Aligned + multiband + detail": native_path} if case.get("soften") else {"Aligned + multiband": native_path}
    alternatives = {"alpha": {"seam": "alpha"}}
    if case.get("hair_refine"):
        alternatives["edge-aware"] = {"seam": "edge_aware"}
    if case.get("soften"):
        alternatives["without-restoration"] = {"detail_restore": None}
    measured = {}
    for name, settings in alternatives.items():
        blend = definition["blend"]
        patched = blend | {"compositing": blend["compositing"] | settings}
        updated = cmd.request("ablation-" + name, ("external", "apply"), definition | {
            "replace": operation, "expected_revision": revision, "blend": patched,
        })
        revision = updated["id"]
        path = directory / f"{name}-native.png"
        native(cmd, photo, revision, case["crop"], path, "ablation-render-" + name)
        path_grid[name] = path
        measured[name] = measure(path)
    sheet(path_grid, directory / "compositing-comparison.png", "R17 compositing controls | same pixels and alignment")
    return measured


def run_case(directory, label, case, binaries, fixtures, fetch):
    source, fixture = acquire(directory, case, fixtures, fetch)
    x, y, w, h = case["crop"]
    target = case.get("target", (int(w * .27), int(h * .28), int(w * .44), int(h * .43)))
    hard = (target[0] + target[2] - 32, target[1] + 12, 14, target[3] - 28)
    detail = (target[0] + 18, target[1] + 12, 40, target[3] - 28)
    truth = ground_truth(case)
    restoration = np.zeros((h, w), dtype=bool)
    dx, dy, dw, dh = detail
    restoration[dy:dy + dh, dx:dx + dw] = True
    candidates = directory / "external-return.png"
    outputs = {"native": {}, "full": {}}
    data = {"fixture": fixture, "case": case, "ground_truth": truth.tolist(), "engines": {}}
    env = os.environ | {"OPENRETOUCH_CACHE_MIB": "0", "RAYON_NUM_THREADS": "6"}
    for variant, cli in binaries.items():
        work = directory / variant
        work.mkdir()
        project = work / "input.orp"
        cmd = CLI(cli, project, env)
        cmd.run("create", "project", "create")
        info, = cmd.run("import", "import", "--reference", source)
        photo = info["short_id"]
        # Keep an existing accepted operation ahead of the patch.
        prior = cmd.run("prior", "op", "exposure", photo, "--ev", "-0.05")
        before = prior["id"]
        target_id = define_mask(cmd, photo, "target", (x + target[0], y + target[1], *target[2:]))
        hard_id = define_mask(cmd, photo, "hard", (x + hard[0], y + hard[1], *hard[2:]))
        detail_id = define_mask(cmd, photo, "detail", (x + detail[0], y + detail[1], *detail[2:]))
        local = {"target": target_id, "protections": [{"mask": hard_id, "strength": 1, "mode": "hard"}]}
        prep = cmd.request("prepare", ("external", "prepare"), {
            "photo": photo, "crop": rect(case["crop"]), "masks": local, "output": {"bits": 16},
        })
        original = project / prep["manifest"]["image"]["path"]
        if not candidates.is_file():
            base, intended, edit_weight = simulate(original, case, target, candidates)
            shutil.copy2(original, directory / "input-native.png")
            outputs["native"]["Pinned input"] = directory / "input-native.png"
        before_png = work / "before.png"
        native(cmd, photo, before, case["crop"], before_png, "native-before")
        raw_mask = np.asarray(Image.open(project / prep["manifest"]["effective_mask"]["path"])) > 0
        hard_mask = np.zeros((h, w), bool)
        hx, hy, hw, hh = hard
        hard_mask[hy:hy + hh, hx:hx + hw] = True
        candidate = cmd.request("candidate", ("external", "import"), {
            "preparation": prep["id"], "path": str(candidates),
        })
        registration = None
        base_placement = np.diag([w / case["grid"][0], h / case["grid"][1]])
        actual = np.c_[base_placement, [0, 0]]
        blend = {"feather_pixels": 2, "luminance_match": .65, "color_match": .45} if case.get("cast") else {"feather_pixels": 2}
        if variant in ("pre-cleanup", "current"):
            registration = cmd.request("register", ("external", "align"), {
                "preparation": prep["id"], "candidate": candidate["id"], "evidence": True,
            })
            proposal = registration["proposals"][0]
            actual = np.asarray(proposal["transform"]["matrix"])
            if variant == "current":
                shutil.copy2(project / proposal["evidence"]["artifact"]["path"], directory / "alignment.png")
            color = {"exposure": 1, "white_balance": 1, "illumination": .55, "local_color": .50} if case.get("cast") else {}
            restore_settings = {"masks": {"target": detail_id}, "strength": .65, "feather_pixels": 5} if case.get("soften") else None
            blend = {"alignment": proposal["transform"], "compositing": {
                "color": color, "seam": "multiband", "seam_radius": 8, "seam_strength": .92,
                "sharpness_match": .65 if case.get("soften") else 0,
                "detail_restore": restore_settings,
            }}
            after_probe = cmd.run("check-alignment-nonmutating", "photos", "show", photo)
            if after_probe["current_revision"] != before:
                raise ValueError("registration advanced the revision")
        definition = {"preparation": prep["id"], "candidate": candidate["id"], "expected_revision": before, "blend": blend}
        if variant == "pre-cleanup":
            definition["version"] = 2
        # A failed proposal stays unapplied. The original-placement data above is still measured.
        if registration and registration["status"] in ("ambiguous", "insufficient_context"):
            event = next(e for e in cmd.events if e["phase"] == "register")
            data["engines"][variant] = {
                "alignment": alignment_metrics(actual, truth, case),
                "status": registration["status"],
                "reliable_proposal": registration["reliable_proposal"],
                "registration_with_evidence": {k: event[k] for k in ("seconds", "peak_rss_bytes")},
            }
            continue
        revision = cmd.request("apply", ("external", "apply"), definition)
        after = revision["id"]
        operation = revision["graph"]["operations"][-1]["id"]
        native_path = directory / f"{variant}-native.png"
        render = native(cmd, photo, after, case["crop"], native_path, "native-after")
        original_pixels = rgb16(before_png, (w, h))
        def measure(path):
            return measurements(original_pixels, rgb16(path, (w, h)), base, intended, raw_mask, hard_mask,
                                edit_weight, restoration)
        performance = {k: render[k] for k in ("seconds", "peak_rss_bytes")}
        reports = {
            "alignment": alignment_metrics(actual, truth, case),
            "composite": measure(native_path),
            "input_pixels_sha256": sha(before_png),
            "output_pixels_sha256": sha(native_path),
            "native_render": performance,
        }
        if registration:
            reports["status"] = registration["status"]
            reports["reliable_proposal"] = registration["reliable_proposal"]
            reports["residual_pixels"] = proposal["rms_residual_pixels"]
            reports["inliers"] = proposal["inliers"]
            reports["local_regions"] = dict((s, sum(r["status"] == s for r in proposal["regions"]))
                                            for s in ("consistent", "displaced", "unresolved", "excluded"))
            event = next(e for e in cmd.events if e["phase"] == "register")
            reports["registration_with_evidence"] = {k: event[k] for k in ("seconds", "peak_rss_bytes")}
            if case.get("local"):
                review = cmd.run("batch-review", "review", "batch", "--photo", photo, "--operation", operation)
                reports["batch_review_findings"] = [
                    f for f in review["findings"] if f["issue"] in
                    ("external_patch_misalignment", "external_patch_seam")
                ]
            if variant == "current" and case.get("full"):
                for view in ("masks", "diagnostics"):
                    evidence = cmd.run(view, "external", "evidence", photo, operation, "--view", view)
                    shutil.copy2(project / evidence["artifact"]["path"], directory / f"{view}.png")
            if case.get("hair_refine") or case.get("soften"):
                reports["compositing_variants"] = compare_compositing(
                    cmd, photo, definition, after, operation, case,
                    directory if variant == "current" else work, native_path, measure)
        data["engines"][variant] = reports
        outputs["native"][variant.upper()] = native_path
        if case.get("full"):
            if not outputs["full"]:
                whole_before = directory / "full-input.png"
                cmd.run("full-before", "inspect", "image", photo, "--revision", before, "--max-edge", 1300,
                        "--bits", 8, "-o", whole_before)
                outputs["full"]["Pinned input"] = whole_before
            whole_after = directory / f"{variant}-full.png"
            cmd.run("full-after", "inspect", "image", photo, "--revision", after, "--max-edge", 1300,
                    "--bits", 8, "-o", whole_after)
            outputs["full"][variant.upper()] = whole_after
    sheet(outputs["native"], directory / "native-comparison.png", f"{label} | 1:1 crop")
    if outputs["full"]:
        sheet(outputs["full"], directory / "full-comparison.jpg", label, max_edge=880)
    if "pre-cleanup" in binaries and "current" in data["engines"] and "composite" in data["engines"]["current"]:
        data["native_delta_from_pre_cleanup"] = compare_native_outputs(case, directory)
    data["acceptance"] = validate_case(case, data["engines"], data.get("native_delta_from_pre_cleanup"))
    data["artifacts"] = {p.name: sha(p) for p in directory.iterdir() if p.is_file()}
    return data

def compare_native_outputs(case, directory):
    size = case["crop"][2:]
    reference = rgb16(directory / "pre-cleanup-native.png", size).astype(np.int32)
    current = rgb16(directory / "current-native.png", size).astype(np.int32)
    delta = np.abs(current - reference)
    return {
        "changed_pixels": int(np.any(delta != 0, axis=2).sum()),
        "maximum_channel_delta_lsb": int(delta.max()),
        "mean_channel_delta_lsb": float(delta.mean()),
    }


def validate_case(case, engines, native_delta):
    current = engines["current"]
    reference = engines.get("pre-cleanup")
    measurements = current.get("composite", {})
    error = current["alignment"]
    if case.get("flat") or case.get("repetitive"):
        checks = {"rejects_unqualified_fit": current["reliable_proposal"] is None}
        if reference:
            checks["unchanged_qualification"] = current["status"] == reference["status"]
        return checks
    checks = {
        "correct_global_model": error["max_probe_error_px"] < 1.5,
        "protected_pixels": measurements.get("changed_protected") == 0,
        "outside_support_pixels": measurements.get("changed_outside_support") == 0,
    }
    if reference:
        checks["unchanged_qualification"] = current["status"] == reference["status"]
        checks["unchanged_alignment"] = error == reference["alignment"]
        if case.get("cast"):
            # Excluding unsupported samples changes the robust color fit. Keep the
            # pixel delta sub-8-bit and use an absolute boundary budget so near-zero
            # reference errors do not magnify a difference below four 16-bit steps.
            checks["near_identical_pre_cleanup_output"] = (
                native_delta["maximum_channel_delta_lsb"] <= 16
                and native_delta["mean_channel_delta_lsb"] <= 1
            )
            checks["retained_pre_cleanup_boundary_quality"] = all(
                measurements[metric] - reference["composite"][metric] <= 4 / 65535
                for metric in ("boundary_oklab_mean", "boundary_luma_mae", "boundary_gradient_mae")
            )
        else:
            checks["exact_pre_cleanup_output"] = current["output_pixels_sha256"] == reference["output_pixels_sha256"]
    if case.get("local"):
        found = {f["issue"] for f in current["batch_review_findings"]}
        checks["review_reports_alignment_and_seams"] = {"external_patch_misalignment", "external_patch_seam"} <= found
        checks["local_distortion_reported"] = (current["status"] == "local_inconsistency"
                                               and current["local_regions"]["displaced"] > 0
                                               and current["reliable_proposal"] is None)
    else:
        checks["qualified_with_no_local_distortion"] = current["status"] == "qualified"
    if case.get("control"):
        checks["retains_original_placement"] = error["max_probe_error_px"] < 0.05
    if case.get("cast") and measurements:
        for metric in ("boundary_oklab_mean", "boundary_luma_mae", "boundary_gradient_mae"):
            checks[metric + "_improves"] = all(
                measurements[metric] < engines[v]["composite"][metric] for v in ("r7", "previous"))
    return checks


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--r7", type=Path, required=True)
    parser.add_argument("--previous", type=Path, required=True, help="Release before external registration (0.13.0)")
    parser.add_argument("--pre-cleanup", type=Path, help="Qualified external registration release (0.14.0)")
    parser.add_argument("--cli", type=Path, required=True)
    parser.add_argument("--fixtures", type=Path, required=True)
    parser.add_argument("--output", type=Path, required=True)
    parser.add_argument("--case", action="append", choices=CASES)
    parser.add_argument("--fetch", action="store_true")
    args = parser.parse_args()
    args.output = args.output.resolve()
    args.output.mkdir(parents=True)
    binaries = {name: path.resolve(strict=True) for name, path in (
        ("r7", args.r7), ("previous", args.previous), ("pre-cleanup", args.pre_cleanup), ("current", args.cli)) if path}
    report = {"binaries": {name: sha(path) for name, path in binaries.items()}, "cases": {}}
    for label in args.case or CASES:
        directory = args.output / label
        directory.mkdir()
        try:
            result = run_case(directory, label, CASES[label], binaries, args.fixtures.resolve(), args.fetch)
        except FileNotFoundError as exc:
            result = {"unevaluated": str(exc)}
        except CliError as exc:
            result = {"unevaluated": exc.error}
        save(directory / "case.json", result)
        report["cases"][label] = result
        print(label, json.dumps({k: v.get("status", v.get("alignment")) for k, v in result.get("engines", {}).items()}
                                 or result), flush=True)
    # Paths in CLI receipts are retained and the generated project files can be removed after review.
    save(args.output / "results.json", report)
    return int(any("unevaluated" in v or not all(v["acceptance"].values()) for v in report["cases"].values()))


if __name__ == "__main__":
    raise SystemExit(main())
