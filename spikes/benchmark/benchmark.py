#!/usr/bin/env python3
"""Run the OpenRetouch photographic benchmark or compare saved runs."""

import argparse
from collections import Counter
from datetime import datetime, timezone
from importlib import import_module
import json
import os
from pathlib import Path
import platform
import shutil
import subprocess
import sys
import traceback

import numpy as np
import PIL
from PIL import Image, ImageDraw

from benchlib import (CURRENT_CASES as CASES, CORPUS, HERE, RAW_FORMATS, ROOT, VERSION, CLI,
                      CliError, MissingDependency, compare, identity, metric, save, sha, verify_fixture)
from qualification import SUITES, qualify, required_cases, required_fixtures
from measure import contact, lab, linear, mask_overlay, pixel_metrics, rgb16, save_rgb

sys.path.insert(0, str(ROOT / "spikes/vision"))
r3 = import_module("validate-r3")

ENVIRONMENT = {"OPENRETOUCH_MEMORY_MIB": "4096", "OPENRETOUCH_CACHE_MIB": "4096",
               "RAYON_NUM_THREADS": "10", "MAGICK_THREAD_LIMIT": "1", "LC_ALL": "C"}
COORDINATES = ("x", "y", "width", "height")
BASELINE = HERE / "baseline-v0.3.0.json"


def read(path):
    return json.loads(path.read_text())


def rect(values):
    return dict(zip(COORDINATES, values))


def region(values):
    return ",".join(map(str, values))


def capture(executable, *args, env=None):
    return subprocess.check_output([str(executable), *args], text=True, env=env).strip()


def machine():
    os_info = platform.mac_ver()[0] or platform.release()
    if platform.system() == "Darwin":
        cpu = capture("sysctl", "-n", "machdep.cpu.brand_string")
        memory = int(capture("sysctl", "-n", "hw.memsize"))
    else:
        cpu = platform.processor() or platform.machine()
        memory = os.sysconf("SC_PAGE_SIZE") * os.sysconf("SC_PHYS_PAGES")
    return {"system": platform.system(), "os_version": os_info, "kernel": platform.release(),
            "machine": platform.machine(), "cpu": cpu, "logical_cpus": os.cpu_count(), "ram_bytes": memory}


def environment(cli, vision, engine_commit, env):
    doctor = json.loads(capture(cli, "--json", "doctor", env=env))["result"]["data"]
    raw = doctor.pop("rawtherapee_path")
    vision_files = {}
    if vision:
        for key in ("worker", "litert", "onnx", "mediapipe"):
            path = Path(vision[key])
            vision_files[key] = sha(path) if path.is_file() else None
        model_root = Path(vision["models"])
        vision_files["models"] = {str(p.relative_to(model_root)): sha(p) for p in sorted(model_root.glob("*"))
                                  if p.is_file() and p.suffix in {".task", ".onnx", ".tflite"}}
        vision_files["provider"] = vision.get("provider", "cpu")
    raw_files = {}
    if raw:
        for path in [Path(raw), Path(raw).with_name("rawtherapee-cli-bin")]:
            if path.is_file():
                raw_files[path.name] = sha(path)
    tools = {"python": platform.python_version(), "pillow": PIL.__version__, "numpy": np.__version__,
             "imagemagick": capture("magick", "-version").splitlines()[0]}
    return {"openretouch_version": capture(cli, "--version"), "cli_sha256": sha(cli),
            "engine_commit": engine_commit,
            "timing_conditions": {"host": machine(), "settings": ENVIRONMENT, "cli_doctor": doctor,
                                  "vision": vision_files, "raw": raw_files, "tools": tools}}


class Source:
    def __init__(self, root, name, cli, env, vision):
        directory = root / "sources" / Path(name).stem
        directory.mkdir(parents=True)
        cache_root = directory / "cache"
        self.cli = CLI(cli, directory / "source.json",
                       env | {"OPENRETOUCH_CACHE_DIR": str(cache_root.resolve())})
        self.cache = cache_root / "cache-v1"
        self.vision = vision
        self.analysis = None
        self.analysis_events = []
        self.vision_error = None
        self.masks = {}

    @property
    def dimensions(self):
        return [self.imported["source"][key] for key in ("width", "height")]

    def import_photo(self, path):
        self.cli.run("create", "project", "create")
        self.imported, = self.cli.run("import", "import", path)
        self.photo = self.imported["short_id"]
        self.before = self.imported["initial_revision"]

    def native(self, label, revision, roi, path, env=None):
        x, y, w, h = roi
        return self.cli.run(label, "inspect", "roi", self.photo, "--revision", revision, "--x", x,
                            "--y", y, "--width", w, "--height", h, "--bits", 16, "-o", path, env=env)

    def comparison(self, directory, revision):
        self.cli.run("full-pair", "inspect", "compare", self.photo, "--before", self.before,
                     "--after", revision, "--max-edge", 1000, "--bits", 8, "-o", directory / "full-pair.png")

    def preview(self, path):
        self.cli.run("corpus-preview", "inspect", "image", self.photo, "--revision", self.before,
                     "--max-edge", 440, "--bits", 8, "-o", path)

    def analyze(self):
        if self.vision_error:
            raise self.vision_error
        if not self.vision or any(not Path(self.vision[key]).exists()
                                  for key in ("worker", "models", "litert", "onnx", "mediapipe")):
            raise MissingDependency("Vision worker, runtime, or model directory is unavailable")
        if self.analysis is None:
            try:
                installed = self.cli.request("vision-install", ("vision", "install"), self.vision)
                definition = {"installation": installed["id"]}
                start = len(self.cli.events)
                analysis = self.cli.request("semantic-cold", ("vision", "analyze", self.photo), definition)
                cached = self.cli.request("semantic-warm", ("vision", "analyze", self.photo), definition)
            except (RuntimeError, OSError) as error:
                self.vision_error = error
                raise
            self.analysis_events = self.cli.events[start:]
            self.analysis_cache_hit = analysis["id"] == cached["id"]
            self.analysis = analysis
        return self.analysis

    def mask(self, definition, phase="resolve-mask"):
        signature = identity(definition)
        if signature not in self.masks:
            spec = {"revision": {"type": "revision", "id": self.before}, "stage": 0, "definition": definition}
            self.masks[signature] = self.cli.request(phase, ("masks", "resolve", self.photo), spec)["mask"]["id"]
        return self.masks[signature]

    def mask_pixels(self, mask, roi, path):
        self.cli.run("export-mask", "masks", "export", mask, "--roi", region(roi), "-o", path)
        with Image.open(path) as image:
            return np.asarray(image)

    def set_original(self):
        photo = self.cli.run("show-photo", "photos", "show", self.photo)
        current = photo["current_revision"]
        while current != self.before:
            current = self.cli.run("restore-original", "history", "undo", self.photo,
                                   "--expect-revision", current)["id"]

    def cache_entries(self):
        return {entry.name: entry.stat().st_size for entry in self.cache.glob("*")
                if entry.is_file() and entry.name != "budget.lock"}

    def clear_cache(self):
        if self.cache.exists():
            shutil.rmtree(self.cache)


def semantic(source, case, directory, result, args):
    analysis = source.analyze()
    ref = case["reference"]
    subject = r3.choose_subject(analysis["subjects"], ref["subject"])
    if not subject:
        raise ValueError(f"Expected subject selector {ref['subject']} could not be resolved")
    item = {"type": "subject_region", "subject": subject["id"], "region": ref["region"], "accept_proposal": True}
    result["references"].update(analysis=analysis["id"], subject=subject["id"], model_instances=analysis["models_used"])
    result["timing"] = source.analysis_events
    measurements = {f"inference_{key}": value for key, value in analysis["timing"].items()
                    if key.endswith(("_ms", "_rss_bytes"))}
    metrics = result["metrics"]
    for key, value in measurements.items():
        metrics[key] = metric(value, "performance", "lower", rel_tol=.25)
    metrics["analysis_cache_miss"] = metric(int(not source.analysis_cache_hit), "correctness", "lower", bounds={"max": 0})
    roi = case.get("roi", ref.get("roi", [0, 0, *source.dimensions]))
    if case.get("expected_error"):
        error = source.cli.request("resolve-rejected", ("masks", "resolve", source.photo),
                                   {"definition": item}, expect_error=case["expected_error"])
        result["references"].update(rejection=error, roi=roi)
        source.native("rejected-native", source.before, roi, directory / "native-before.png")
        metrics["expected_rejection_missing"] = metric(0, "correctness", "lower", bounds={"max": 0})
        return
    coarse = source.mask(item, "resolve-semantic")
    refinement = case["refinement"]
    phase = "guided"
    if args.mask_refinement == "boundary":
        profile = {"person": "silhouette", "hair": "hair", "lips": "detail",
                   "clothing": "clothing"}.get(ref["region"], "skin")
        refinement = {"type": "boundary", "profile": profile}
        phase = "boundary-refinement"
    refined = source.mask({"type": "refine", "input": coarse, "refinement": refinement}, phase)
    result["references"]["refinement"] = refinement
    boundary = ref.get("boundary_roi", ref.get("roi"))
    if not boundary:
        width, height = source.dimensions
        box = subject["bounds"]
        left = max(0, int(box["x"]) - 150)
        top = max(0, int(box["y"]) - 150)
        boundary = [left, top, min(900, width-left), min(900, height-top)]
    result["references"].update(reference_roi=roi, roi=boundary, coarse_mask=coarse, refined_mask=refined)
    x, y, w, h = roi
    traced = Image.new("1", (w, h))
    vw, vh = ref["view_size"]
    ImageDraw.Draw(traced).polygon([(round(px * w / vw), round(py * h / vh)) for px, py in ref["outline"]], fill=1)
    traced.save(directory / "reference.png")
    annotation = np.asarray(traced, dtype=bool)
    for phase, mask in (("coarse", coarse), ("refined", refined)):
        values = source.mask_pixels(mask, roi, directory / f"{phase}.png")
        binary = values >= 32768
        score = r3.review_mask(binary, annotation, ref["tolerance_px"])
        if args.semantic_edits:
            score["missing_fraction"] = float(np.count_nonzero(annotation & ~binary) / annotation.sum())
            score["soft_leakage"] = float(values[~annotation].sum() / max(1, values.sum()))
        for key, value in score.items():
            name = f"{phase}_{key}"
            lower = key in {"leakage", "missing_fraction", "soft_leakage"}
            metrics[name] = metric(value, "heuristic", "lower" if lower else "higher",
                                   abs_tol=.005, bounds=case.get("bounds", {}).get(name))
    bx, by, bw, bh = boundary
    before = directory / "native-before.png"
    source.native("semantic-native", source.before, boundary, before)
    rgb = rgb16(before, (bw, bh))
    coarse_roi = source.mask_pixels(coarse, boundary, directory / "native-coarse-mask.png") >= 32768
    refined_roi = source.mask_pixels(refined, boundary, directory / "native-refined-mask.png") >= 32768
    for phase, mask in (("coarse", coarse_roi), ("refined", refined_roi)):
        mask_overlay(directory / f"native-{phase}-overlay.png", rgb, mask, np.zeros((bh, bw), dtype=bool))
    ref_roi = annotation[by-y:by-y+bh, bx-x:bx-x+bw]
    save_rgb(directory / "difference.png", np.stack([refined_roi & ~ref_roi, refined_roi & ref_roi,
                                                     ref_roi & ~refined_roi], axis=2).astype(float))
    if args.semantic_edits:
        semantic_edit_probe(source, directory, result, rgb, ref_roi, refined_roi,
                            protect_lips=ref["region"] == "lips")
    overlays = []
    for phase, mask in (("coarse", coarse), ("refined", refined)):
        output = directory / f"full-{phase}.png"
        source.cli.run("full-mask-overlay", "masks", "overlay", mask, "--bits", 8, "-o", output)
        with Image.open(output) as image:
            view = image.convert("RGB")
        view.thumbnail((820, 820))
        overlays.append(view)
        output.unlink()
    sheet = Image.new("RGB", (sum(panel.width for panel in overlays), max(p.height for p in overlays)))
    for offset, panel in zip((0, overlays[0].width), overlays):
        sheet.paste(panel, (offset, 0))
    sheet.save(directory / "full-pair.png")


def semantic_edit_probe(source, directory, result, rgb, ref_roi, refined_roi, *, protect_lips):
    references, metrics = result["references"], result["metrics"]
    boundary, refined = references["roi"], references["refined_mask"]
    size = tuple(boundary[2:])
    # Probe pixel leakage with a real localized exposure adjustment at native size.
    adjustment = {"type": "localized", "parameters": {"operator": "exposure", "ev": .5},
                  "masks": {"target": refined, "accept_review": True}}
    after = source.cli.request("add-semantic-adjustment", ("op", "add", source.photo, "--parameters"),
                               adjustment, "--expect-revision", source.before)["id"]
    output = directory / "native-after.png"
    source.native("native-semantic-adjustment", after, boundary, output)
    edited = rgb16(output, size)
    delta = np.linalg.norm(lab(linear(edited)) - lab(linear(rgb)), axis=2)
    outside = delta[~ref_roi]
    inside = delta[ref_roi]
    for name, value, direction in [
        ("edit_outside_mean_oklab_delta", outside.mean() if outside.size else None, "lower"),
        ("edit_inside_mean_oklab_delta", inside.mean() if inside.size else None, "observe"),
    ]:
        metrics[name] = metric(float(value) if value is not None else None, "heuristic", direction,
                               abs_tol=.0001)
    changed = np.any(rgb != edited, axis=2)
    # Quantized coverage of 0 or 1 can include an unquantized sub-LSB weight.
    # The exact flat-field locality and hard protections are separately tested by R7.
    metrics["edit_no_visible_change"] = metric(int(not changed.any()), "correctness", "lower", bounds={"max": 0})
    save_rgb(directory / "native-edit-difference.png", np.repeat(np.clip(delta * 8, 0, 1)[..., None], 3, axis=2))
    save_rgb(directory / "native-edit-pair.png", np.concatenate([rgb, edited], axis=1) / 65535)
    references["semantic_adjustment_revision"] = after
    source.set_original()
    if protect_lips:
        target = source.mask({"type": "rectangle", "rect": rect(boundary)})
        adjustment["masks"] = {"target": target, "accept_review": True,
                               "protections": [{"mask": refined, "mode": "hard", "strength": 1}]}
        protected = source.cli.request("add-semantic-protection", ("op", "add", source.photo, "--parameters"),
                                       adjustment, "--expect-revision", source.before)["id"]
        output = directory / "native-protected.png"
        source.native("native-semantic-protection", protected, boundary, output)
        same = (rgb16(output, size) == rgb).all(axis=2)
        metrics["hard_protection_changed_pixels"] = metric(int(np.count_nonzero(refined_roi & ~same)),
                                                           "correctness", "lower", bounds={"max": 0})
        metrics["protection_reference_covered_fraction"] = metric(float(refined_roi[ref_roi].mean()),
                                                                   "heuristic", "higher", abs_tol=.005)
        metrics["protection_nonreference_blocked_fraction"] = metric(float(refined_roi[~ref_roi].mean()),
                                                                    "heuristic", "lower", abs_tol=.005)
        references["semantic_protection_revision"] = protected
        source.set_original()


def edit(source, case, directory, result):
    roi = case["roi"]
    metrics = result["metrics"]
    target = case.get("target")
    if not target and case.get("protections"):
        target = {"type": "rectangle", "rect": rect(roi)}
    target_id = source.mask(target) if target else None
    protection_ids = [source.mask(mask) for mask in case.get("protections", [])]
    if case.get("feather_pixels"):
        feather = {"type": "refine", "input": target_id,
                   "refinement": {"type": "feather", "radius": case["feather_pixels"]}}
        target_id = source.mask(feather, "feather")
    local = {"target": target_id, "accept_review": True,
             "protections": [{"mask": m, "mode": "hard", "strength": 1} for m in protection_ids]} if target_id else None
    result["references"].update(target_mask=target_id, protection_masks=protection_ids)
    settings = case.get("settings")
    reference = None
    if case.get("reference"):
        ref_mask = source.mask(case["reference"])
        correction = settings["correction"]
        chroma_reference = correction["reference"] | {"mask": ref_mask}
        settings = settings | {"correction": correction | {"reference": chroma_reference}}
        result["references"]["color_reference_mask"] = ref_mask
        ref_roi = case["probes"]["reference"]
        output = directory / "color-reference.png"
        source.native("reference", source.before, ref_roi, output)
        cover = source.mask_pixels(ref_mask, ref_roi, directory / "reference-coverage.png") >= 32768
        reference = output, ref_roi[2:], cover
    cmd = source.cli
    kind = case["kind"]
    if kind == "reshape":
        analysis = source.analyze()
        result["timing"] = source.analysis_events
        subject = r3.choose_subject(analysis["subjects"], "only")
        if subject is None or not subject["pose_landmarks"]:
            raise ValueError("Expected one independently identified subject with pose landmarks")
        subject_id = subject["id"]
        result["references"].update(analysis=analysis["id"], subject=subject_id)
        if case.get("laterality"):
            cmd.request("laterality", ("subjects", "correct-laterality", source.photo),
                        {"subject": subject_id, "laterality": case["laterality"]})
        revision = cmd.request("reshape", ("retouch", case.get("command", "reshape"), source.photo),
                               {**settings, "subject": subject_id, "masks": local},
                               "--expect-revision", source.before, expect_error=case.get("expected_error"))
        if case.get("expected_error"):
            photo = cmd.run("check-revision", "photos", "show", source.photo)
            unchanged = int(photo["current_revision"] != source.before)
            metrics["rejected_revision_changed"] = metric(unchanged, "correctness", "lower", bounds={"max": 0})
            result["references"]["rejection"] = revision
            source.native("rejected-native", source.before, roi, directory / "native-before.png")
            return
    elif kind == "external":
        prepared = cmd.request("external-prepare", ("external", "prepare"),
                               {"photo": source.photo, "crop": rect(case["patch"]), "masks": local})
        path = directory / "candidate.png"
        original = cmd.extract_asset(prepared["manifest"]["image"]["path"])
        subprocess.run(["magick", str(original), *case["candidate"], str(path)], check=True)
        candidate = cmd.request("external-import", ("external", "import"),
                                {"preparation": prepared["id"], "path": str(path), "label": "Fixed local correction"})
        revision = cmd.request("external-apply", ("external", "apply"),
                               {"preparation": prepared["id"], "candidate": candidate["id"],
                                "expected_revision": source.before, "blend": case["blend"]})
        result["references"].update(preparation=prepared["manifest"], candidate=candidate["id"])
    else:
        if settings["tool"] == "skin" and settings["correction"]["type"] == "smooth":
            correction = settings["correction"]
            settings = {"tool": "fixed_frequency", "settings": {
                "radius": correction["radius"], "smoothing": correction.get("amount", 0.35),
            }}
        elif settings["tool"] == "frequency" and "radius" in settings["settings"]:
            settings = {**settings, "tool": "fixed_frequency"}
        adjustment = {"type": "retouch", "parameters": settings}
        if local:
            adjustment["masks"] = local
        revision = cmd.request("add-retouch", ("op", "add", source.photo, "--parameters"), adjustment,
                               "--expect-revision", source.before, "--strength", case.get("strength", 1))
    after = revision["id"]
    operation = revision["graph"]["operations"][-1]["id"]
    result["references"].update(after=after, operations=[operation])
    report = None
    if kind != "external":
        report = cmd.run("retouch-report", "retouch", "report", source.photo, operation, "--revision", after)
        result["references"].update(input_stage=report["input_stage"], input_stage_key=report["input_stage_key"],
                                    renderer_support=report["support"], renderer_affected=report["affected"])
        for name, value in [("working_luminance_mae", report["mean_absolute_luminance_delta"]),
                            ("working_oklab_chroma_delta", report["mean_oklab_chroma_delta"]),
                            ("working_changed_pixels", report["changed_pixels"])]:
            rules = case.get("bounds", {}).get(name)
            metrics[name] = metric(value, "correctness" if rules else "heuristic",
                                   "lower" if rules else "observe", abs_tol=1e-7, bounds=rules)
        for view in case.get("views", []):
            cmd.run(view, "retouch", "inspect", source.photo, operation, "--revision", after,
                    "--view", view, "--roi", region(roi), "--bits", 8, "-o", directory / f"{view}.png")
    target_pixels = source.mask_pixels(target_id, roi, directory / "target.png") > 0 if target_id else None
    protect = sample_protections(source, protection_ids, roi, directory, metrics)
    donor = None
    if report:
        selected = next((entry for entry in report["donors"] if entry.get("selected", True)), None)
        if selected:
            donor = selected["point"]
    if donor is None and case.get("probes", {}).get("manual_donor"):
        donor = dict(zip(("x", "y"), case["probes"]["manual_donor"]))
    warp = report["warp"] if report else None
    anatomy = warp.get("anatomy") if warp else None
    if report and report["affected"]:
        affected = report["affected"]
        ox, oy, ow, oh = roi
        ax, ay, aw, ah = (affected[key] for key in COORDINATES)
        escaped_roi = int(ax < ox or ay < oy or ax + aw > ox + ow or ay + ah > oy + oh)
        metrics["affected_bounds_escape_roi"] = metric(escaped_roi, "correctness", "lower", bounds={"max": 0})
    if anatomy:
        for name, value in {
            "requested_inward_pixels": anatomy["requested_inward_pixels"],
            "achieved_inward_pixels": anatomy["mean_inward_pixels"],
            "anchor_motion_pixels": anatomy.get("maximum_anchor_motion_pixels", anatomy.get("maximum_joint_motion_pixels")),
            "contour_request_error_pixels": max(abs(anatomy[key] - anatomy["requested_inward_pixels"])
                                                for key in ("minimum_inward_pixels", "maximum_inward_pixels")),
            "invalid_warp_samples": warp["invalid_samples"] + warp["invalid_cells"],
            "min_warp_jacobian": warp["min_jacobian"], "max_warp_jacobian": warp["max_jacobian"],
        }.items():
            rules = case.get("bounds", {}).get(name)
            metrics[name] = metric(value, "correctness", "lower" if rules else "observe", abs_tol=.05, bounds=rules)
    if kind == "external":
        coverage = cmd.run("external-evidence", "external", "evidence", source.photo, operation,
                           "--revision", after, "--view", "masks")
        result["references"]["patch_coverage"] = coverage
        shutil.copy2(cmd.project / coverage["artifact"]["path"], directory / "patch-coverage.png")
    capture_pixels(source, case, directory, result, after, target_pixels, protect, reference, donor, anatomy)


def sample_protections(source, protection_ids, roi, directory, metrics):
    w, h = roi[2:]
    protect = np.zeros((h, w), dtype=bool)
    for index, protection in enumerate(protection_ids, 1):
        covered = source.mask_pixels(protection, roi, directory / f"protect-{index}.png") >= 32768
        metrics[f"protected_mask_{index}_sample_pixels"] = metric(
            int(np.count_nonzero(covered)), "correctness", bounds={"min": 1}
        )
        protect |= covered
    return protect


def capture_pixels(source, case, directory, result, after, target=None, protect=None,
                   reference=None, donor=None, anatomy=None):
    roi = case["roi"]
    w, h = roi[2:]
    before_path, after_path = directory / "native-before.png", directory / "native-after.png"
    source.native("native-before", source.before, roi, before_path)
    source.native("native-after", after, roi, after_path)
    source.comparison(directory, after)
    if target is None:
        target = np.ones((h, w), dtype=bool)
    if protect is None:
        protect = np.zeros((h, w), dtype=bool)
    raw = pixel_metrics(directory, case, before_path, after_path, target, protect, reference, donor, anatomy)
    for name, value in raw.items():
        bounds = case.get("bounds", {}).get(name)
        exact = name in ("protected_changed_pixels", "outside_support_changed_pixels")
        if exact and (name != "protected_changed_pixels" or case.get("protections")):
            bounds = {"max": 0}
        if name == "target_changed_pixels":
            bounds = {"min": 1}
        direction = "observe"
        if name in {"boundary_jump_p95", "new_high_clip_fraction", "new_black_clip_fraction",
                    "background_rgb_mae", "profile_request_error_pixels"} or exact:
            direction = "lower"
        if name.endswith("_gain"):
            direction = "higher"
        result["metrics"][name] = metric(value, "correctness" if exact or name == "target_changed_pixels" else "heuristic",
                                        direction, abs_tol=0 if exact else .0005, bounds=bounds)


def global_edit(source, case, directory, result):
    after = source.before
    for adjustment in case.get("adjustments", []):
        rev = source.cli.request("add-photographic", ("op", "add", source.photo, "--parameters"),
                                 adjustment, "--expect-revision", after)
        after = rev["id"]
    if case["kind"] == "raw":
        rev = source.cli.request("raw-develop", ("raw", "develop", source.photo, "--settings"),
                                 case["settings"], "--expect-revision", after)
        after = rev["id"]
        result["references"]["raw_develop"] = rev["graph"]["raw_develop"]
    result["references"].update(after=after, operations=[op["id"] for op in rev["graph"]["operations"]])
    if case["kind"] == "render":
        source.clear_cache()
        source.native("cold-native", after, case["roi"], directory / "cold-native.png")
        source.native("warm-native", after, case["roi"], directory / "repeat-native.png")
        source.clear_cache()
        cold, warm = [directory / f"{phase}-full.png" for phase in ("cold", "warm")]
        cold_state = source.cache_entries()
        source.cli.run("cold-export", "export", source.photo, "--revision", after, "--bits", 16, "-o", cold)
        sample_state = source.cache_entries()
        source.cli.run("warm-export", "export", source.photo, "--revision", after, "--bits", 16, "-o", warm)
        warm_state = source.cache_entries()
        warm_roi = directory / "warm-native.png"
        source.native("warm-native-64mib", after, case["roi"], warm_roi, {"OPENRETOUCH_MEMORY_MIB": "64"})
        dims = case["roi"][2:]
        exact = np.array_equal(rgb16(warm_roi, dims), rgb16(warm, dims, crop=case["roi"]))
        roi_state = source.cache_entries()
        result["references"]["cache"] = {"before_cold": cold_state, "before_warm": sample_state,
                                         "after_warm": warm_state, "after_warm_roi": roi_state}
        native_identical = sha(directory / "cold-native.png") == sha(directory / "repeat-native.png")
        for name, value in {"native_repeat_mismatches": int(not native_identical),
                            "warm_roi_mismatches": int(not exact), "export_hash_mismatches": int(sha(cold) != sha(warm)),
                            "cache_unpopulated": int(not sample_state),
                            "warm_cache_layout_changed": int(sample_state != warm_state),
                            "warm_roi_replaced_cache_entries": int(any(roi_state.get(key) != size
                                                                        for key, size in warm_state.items()))}.items():
            result["metrics"][name] = metric(value, "correctness", "lower", bounds={"max": 0})
    capture_pixels(source, case, directory, result, after)


def run_case(source, name, case, root, result, args):
    directory = root / "cases" / name
    directory.mkdir(parents=True)
    start = len(source.cli.events)
    try:
        source.set_original()
        result["references"].update(photo=source.imported["id"], before=source.before,
                                    roi=case.get("roi"), project=str(source.cli.project.relative_to(root)))
        kind = case["kind"]
        if kind == "semantic":
            semantic(source, case, directory, result, args)
        elif kind in ("global", "raw", "render"):
            global_edit(source, case, directory, result)
        else:
            edit(source, case, directory, result)
        for key, bounds in case.get("bounds", {}).items():
            if key not in result["metrics"]:
                result["metrics"][key] = metric(None, bounds=bounds)
        statuses = {m["status"] for m in result["metrics"].values() if m["bounds"]}
        if "fail" in statuses:
            result["status"] = "failed"
        elif "unevaluated" in statuses:
            result["status"] = "unevaluated"
        else:
            result["status"] = "evaluated"
    except MissingDependency as error:
        result.update(status="unsupported", error=str(error))
    except CliError as error:
        result.update(status="unsupported" if error.error["code"] == "unsupported" else "failed", error=error.error)
    except (KeyError, ValueError, RuntimeError, OSError, subprocess.SubprocessError) as error:
        result.update(status="failed", error=str(error))
        traceback.print_exc()
    phases = result.pop("timing", []) + [
        event for event in source.cli.events[start:] if event not in source.analysis_events
    ]
    result["phases"] = [
        {"name": event["phase"], "status": event.get("status", "unevaluated")}
        for event in phases
    ]
    phase_counts = Counter()
    for entry in phases:
        phase = entry["phase"]
        if phase not in {"add-retouch", "retouch-report", "resolve-semantic", "guided", "feather", "semantic-warm",
                         "semantic-cold", "native-after", "cold-export", "warm-export", "warm-native-64mib",
                         "boundary-refinement", "native-semantic-adjustment", "native-semantic-protection",
                         "raw-develop", "external-apply", "external-prepare", "reshape", "cold-native",
                         "warm-native", "add-photographic"}:
            continue
        phase_counts[phase] += 1
        label = phase.replace("-", "_") + (f"_{phase_counts[phase]}" if phase_counts[phase] > 1 else "")
        for field, tolerance in [("seconds", .25), ("peak_rss_bytes", .1)]:
            result["metrics"][f"{label}_{field}"] = metric(entry[field], "performance", "lower",
                                                           abs_tol=.05 if field == "seconds" else 0, rel_tol=tolerance)
    result["receipts"] = list(dict.fromkeys(
        str(event["receipt"].relative_to(root))
        for event in [*phases, *source.analysis_events] if "receipt" in event
    ))
    result["evidence"] = {p.stem: {"path": str(p.relative_to(root)), "sha256": sha(p)}
                          for p in sorted(directory.glob("*.png"))}
    save(directory / "case.json", result)
    detail = result.get("error") or ", ".join(key for key, value in result["metrics"].items()
                                             if value["bounds"] and value["status"] in {"fail", "unevaluated"})
    print(f"{name}: {result['status']}" + (f" ({detail})" if detail else ""), file=sys.stderr, flush=True)


def case_record(case):
    source = case["source"]
    digest = CORPUS[source]["sha256"]
    return {"source": source, "source_sha256": digest, "fingerprint": identity([VERSION, case, digest]),
            "intent": case["intent"], "expected": case["expected"], "status": "unevaluated",
            "references": {}, "metrics": {}, "evidence": {},
            "visual_assessment": {"status": "unevaluated", "reason": "Inspect the native pair and diagnostics"}}


def execute(args):
    cli = Path(shutil.which(args.cli) or args.cli).resolve(strict=True)
    args.fixtures = args.fixtures.resolve()
    selected = dict.fromkeys(args.case or required_cases(args.required_suite))
    fixtures = (required_fixtures(args.required_suite, selected)
                if not args.case else dict.fromkeys(CASES[name]["source"] for name in selected))
    root = args.output.resolve()
    root.mkdir(parents=True)
    (root / "corpus").mkdir()
    config = read(args.vision_config) if args.vision_config else None
    if config:
        for key in ("worker", "models", "litert", "onnx", "mediapipe"):
            config[key] = str((args.vision_config.parent / config[key]).resolve())
    settings = os.environ | ENVIRONMENT
    # The benchmark owns these controls so environment-specific overrides cannot silently change the workload.
    settings.pop("OPENRETOUCH_STAGE_MIB", None)
    os.environ.update(ENVIRONMENT)
    metadata = environment(cli, config, args.engine_commit, settings)
    results = {"protocol": VERSION, "utc": datetime.now(timezone.utc).isoformat(),
               "evidence_root": os.path.relpath(root, ROOT), "environment": metadata,
               "corpus": {}, "cases": {}}
    photos = results["corpus"]
    cases = results["cases"]
    for name in selected:
        cases[name] = case_record(CASES[name])
    preview_dir = root / "corpus"
    for photo in fixtures:
        checked = photos[photo] = {"sha256": CORPUS[photo]["sha256"], "status": "unevaluated"}
        names = sorted((name for name in selected if CASES[name]["source"] == photo),
                       key=lambda name: CASES[name]["kind"] != "render")
        source = None
        try:
            path = verify_fixture(args.fixtures, photo, args.fetch)
            checked["checksum"] = "verified"
            if Path(photo).suffix.lower() in RAW_FORMATS and not metadata["timing_conditions"]["raw"]:
                raise MissingDependency("Set OPENRETOUCH_RAWTHERAPEE to the RawTherapee 5.13 CLI")
            source = Source(root, photo, cli, settings, config)
            source.import_photo(path)
            checked.update(status="evaluated", dimensions=source.dimensions,
                           source_blake3=source.imported["asset_hash"], revision=source.before,
                           import_timing={field: source.cli.events[-1][field] for field in ("seconds", "peak_rss_bytes")})
            if source.imported.get("raw_baseline"):
                raw = source.imported["raw_baseline"]
                checked["raw_backend"] = {key: raw[key] for key in ("backend", "backend_version", "backend_blake3")}
        except MissingDependency as error:
            checked.update(status="unsupported", error=str(error))
        except FileNotFoundError as error:
            checked.update(status="unevaluated", error=str(error))
        except CliError as error:
            checked.update(status="unsupported" if error.error["code"] == "unsupported" else "failed", error=error.error)
        except (ValueError, RuntimeError, OSError, subprocess.SubprocessError) as error:
            checked.update(status="failed", error=str(error))
            traceback.print_exc()
        if checked["status"] != "evaluated":
            for name in names:
                cases[name].update(status=checked["status"], error=checked["error"])
            print(f"{photo}: {checked['status']} ({checked['error']})", file=sys.stderr, flush=True)
            continue
        print(f"{photo}: verified and imported {source.dimensions}", file=sys.stderr, flush=True)
        for index, name in enumerate(names):
            cases[name]["timing_predecessors"] = names[:index]
            run_case(source, name, CASES[name], root, cases[name], args)
        try:
            preview = preview_dir / f"{photo}.png"
            source.preview(preview)
            checked["preview"] = str(preview.relative_to(root))
            checked["preview_sha256"] = sha(preview)
        except (CliError, OSError, RuntimeError, subprocess.SubprocessError) as error:
            checked.update(status="failed", error=f"Preview failed: {error}")
        source.clear_cache()
        if not names:
            # Keep the checked source identity and receipts. Only benchmark-case projects need to be reopened.
            shutil.rmtree(source.cli.project)
    for label, entries in (
        ("cases", [(name, root / data["evidence"]["full-pair"]["path"])
                   for name, data in cases.items() if "full-pair" in data["evidence"]]),
        ("corpus", [(photo, root / data["preview"]) for photo, data in photos.items() if "preview" in data]),
    ):
        if entries:
            output = root / f"{label}-contact.jpg"
            contact(entries, output, 3 if label == "cases" else 5)
            results.setdefault("evidence", {})[label] = {"path": output.name, "sha256": sha(output)}
    results["summary"] = {"cases": dict(Counter(v["status"] for v in cases.values())),
                          "corpus": dict(Counter(v["status"] for v in photos.values())),
                          "checks": dict(Counter(m["status"] for c in cases.values() for m in c["metrics"].values()))}
    if args.required_suite:
        results["qualification"] = qualify(results, args.required_suite)
    path = save(root / "results.json", results)
    print(json.dumps({"results": str(path), **results["summary"]}))
    if args.required_suite:
        return int(results["qualification"]["status"] != "evaluated")
    return int(any(item["status"] != "evaluated" for item in [*photos.values(), *cases.values()]))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    commands = parser.add_subparsers(dest="command", required=True)
    run = commands.add_parser("run", help="execute all cases or repeat --case")
    run.add_argument("--required-suite", choices=SUITES, help="require all evidence in the named suite")
    run.add_argument("--case", action="append", choices=sorted(CASES))
    run.add_argument("--cli", default="openretouch")
    run.add_argument("--fixtures", type=Path, required=True)
    run.add_argument("--fetch", action="store_true", help="fetch missing originals and verify SHA-256")
    run.add_argument("--vision-config", type=Path)
    run.add_argument("--mask-refinement", choices=("guided", "boundary"), default="guided",
                     help="Use the original R7 recipe or run the R8 refinement on the same traces")
    run.add_argument("--semantic-edits", action="store_true",
                     help="Render and measure a native localized adjustment for each semantic mask")
    run.add_argument("--engine-commit", help="source commit of the binary passed to --cli")
    run.add_argument("--output", type=Path, required=True, help="new output directory")
    fetch = commands.add_parser("fetch", help="fetch and verify all licensed originals")
    fetch.add_argument("fixtures", type=Path)
    comparison = commands.add_parser("compare", help="compare a run with the immutable v0.3.0 baseline")
    comparison.add_argument("results", type=Path)
    comparison.add_argument("--baseline", type=Path, default=BASELINE)
    comparison.add_argument("--required-suite", choices=SUITES, help="fail if candidate qualification is incomplete")
    comparison.add_argument("--tolerances", type=Path)
    comparison.add_argument("--output", type=Path, required=True, help="new comparison JSON")
    commands.add_parser("list", help="list the fixed case definitions")
    args = parser.parse_args()
    if args.command == "list":
        print(json.dumps(CASES, indent=2))
        return 0
    if args.command == "fetch":
        for name in CORPUS:
            print(verify_fixture(args.fixtures, name, True), flush=True)
        return 0
    if args.command == "compare":
        baseline, current = read(args.baseline), read(args.results)
        report = compare(baseline, current, read(args.tolerances) if args.tolerances else {})
        report.update(baseline_results=str(args.baseline.resolve()), current_results=str(args.results.resolve()),
                      baseline_evidence_root=baseline["evidence_root"], current_evidence_root=current["evidence_root"])
        if args.required_suite:
            report["qualification"] = qualify(current, args.required_suite)
        save(args.output, report)
        summary = Counter(check["status"] for case in report["cases"].values() for check in case["checks"].values())
        print(json.dumps({"comparison": str(args.output.resolve()), "checks": summary}))
        if args.required_suite and report["qualification"]["status"] != "evaluated":
            return 1
        return int(bool(summary["regressed"])
                   or any(case["status"] == "regressed" for case in report["cases"].values())
                   or any(photo["baseline"] == "evaluated" and photo["current"] in {"failed", "unsupported"}
                          for photo in report["corpus"].values()))
    return execute(args)


if __name__ == "__main__":
    sys.exit(main())
