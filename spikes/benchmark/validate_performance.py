#!/usr/bin/env python3
"""Compare command latency, RSS, and I/O across OpenRetouch release builds."""

import argparse
import errno
from concurrent.futures import ThreadPoolExecutor, wait
from contextlib import closing
from hashlib import sha256
from io import BytesIO
import json
import os
from pathlib import Path
import platform
import select
import selectors
import shutil
import signal
from statistics import median
import subprocess
import tempfile
from time import perf_counter
from uuid import NAMESPACE_URL, UUID, uuid5

from PIL import Image, ImageCms

from benchlib import CASES, CORPUS, HERE, identity, parse_receipt, save, sha, verify_fixture

CACHE_CATEGORIES = ("cache-v1", "review-cache-v1", "inspection-v1")
SETTINGS = {"OPENRETOUCH_CACHE_MIB": "512", "OPENRETOUCH_MEMORY_MIB": "3072",
            "RAYON_NUM_THREADS": "4"}
SUPPLEMENT = json.loads((HERE / "r18-fixtures.json").read_text())
PORTRAITS = {
    "marina-7891.jpg": (1450, 970, 512, 512),
    "people-24mp.jpg": tuple(CASES["export-24mp"]["roi"]),
    "daphne-huber-45mp.jpg": tuple(CASES["export-45mp"]["roi"]),
    "liu-yifei-portrait.jpg": tuple(SUPPLEMENT["liu-yifei-portrait.jpg"]["control_roi"]),
    "yang-mi-elle.jpg": tuple(SUPPLEMENT["yang-mi-elle.jpg"]["control_roi"]),
}


def wait_for_exit(pid, timeout):
    """Observe exit without reaping: wait4 still owns status and resource usage."""
    if hasattr(select, "kqueue"):
        with closing(select.kqueue()) as queue:
            event = select.kevent(pid, filter=select.KQ_FILTER_PROC,
                                  flags=select.KQ_EV_ADD, fflags=select.KQ_NOTE_EXIT)
            try:
                events = queue.control([event], 1, timeout)
            except ProcessLookupError:
                return False  # Registration lost the exit race; check wait4(WNOHANG).
            if events and events[0].flags & select.KQ_EV_ERROR and events[0].data:
                if events[0].data == errno.ESRCH:
                    return False
                raise OSError(events[0].data, "cannot observe replay process exit")
            return bool(events)
    fd = os.pidfd_open(pid)
    try:
        with selectors.DefaultSelector() as selector:
            selector.register(fd, selectors.EVENT_READ)
            return bool(selector.select(timeout))
    finally:
        os.close(fd)


class Replay:
    def __init__(self, exe, directory, timeout=600):
        self.exe = exe
        self.directory = directory
        self.directory.mkdir(parents=True)
        self.project = directory / "profile.orp"
        self.cache = (directory / "cache").resolve()
        self.env = os.environ | SETTINGS | {"OPENRETOUCH_CACHE_DIR": str(self.cache)}
        self.timeout = timeout
        self.events = {}

    def persist(self):
        (self.directory / "measurements.json").write_text(json.dumps(self.events, indent=2) + "\n")

    def check(self, phase, condition, message):
        if not condition:
            self.events[phase].update(status="failed", error=message)
            self.persist()
            raise RuntimeError(f"{phase}: {message}")

    def call(self, phase, *args, cache=None, kind=None, expect_error=None):
        env = self.env if cache is None else self.env | {"OPENRETOUCH_CACHE_MIB": str(cache)}
        command = [str(self.exe), "--json", "--project", str(self.project), *map(str, args)]
        record = self.events[phase] = {"command": command[4:], "status": "failed", "cache_mib": int(env["OPENRETOUCH_CACHE_MIB"])}
        start = perf_counter()
        try:
            with tempfile.TemporaryFile() as stdout, tempfile.TemporaryFile() as stderr:
                process = subprocess.Popen(command, env=env, stdin=subprocess.DEVNULL,
                                           stdout=stdout, stderr=stderr, start_new_session=True)

                def stop():
                    try:
                        os.killpg(process.pid, signal.SIGKILL)
                    except ProcessLookupError:
                        pass

                try:
                    ready = wait_for_exit(process.pid, self.timeout)
                except BaseException:
                    # Observation never reaps. Kill descendants before releasing the PID.
                    stop()
                    _, status, _ = os.wait4(process.pid, 0)
                    record["exit_status"] = process.returncode = os.waitstatus_to_exitcode(status)
                    raise
                try:
                    pid, status, usage = os.wait4(process.pid, 0 if ready else os.WNOHANG)
                    expired = not pid
                    if expired:
                        stop()
                        _, status, usage = os.wait4(process.pid, 0)
                except BaseException:
                    # An interruption can land just after wait4 reaps the child.
                    # Never signal a process group by a potentially recycled PID.
                    try:
                        pid, status, _ = os.wait4(process.pid, os.WNOHANG)
                    except ChildProcessError:
                        pass
                    else:
                        if not pid:
                            stop()
                            _, status, _ = os.wait4(process.pid, 0)
                        record["exit_status"] = process.returncode = os.waitstatus_to_exitcode(status)
                    raise
                process.returncode = os.waitstatus_to_exitcode(status)
                record.update(wall_seconds=round(perf_counter() - start, 6),
                              cpu_seconds=round(usage.ru_utime + usage.ru_stime, 6),
                              peak_rss_bytes=usage.ru_maxrss * (1 if platform.system() == "Darwin" else 1024),
                              fs_input_blocks=usage.ru_inblock, fs_output_blocks=usage.ru_oublock,
                              stdout_bytes=stdout.tell(), stderr_bytes=stderr.tell(),
                              exit_status=process.returncode)
                if expired:
                    raise TimeoutError(f"{phase} exceeded {self.timeout:g}s")
                if process.returncode < 0:
                    raise RuntimeError(f"{phase} interrupted by signal {-process.returncode}")
                if env.get("OPENRETOUCH_RENDER_PROFILE") == "1":
                    stderr.seek(0)
                    prefix = b"openretouch.render_profile "
                    record["render_profiles"] = [
                        json.loads(line[len(prefix):]) for line in stderr if line.startswith(prefix)
                    ]
                stdout.seek(0)
                try:
                    receipt = parse_receipt(stdout.read(), process.returncode, phase)
                except ValueError as error:
                    stderr.seek(max(0, record["stderr_bytes"] - 1200))
                    raise ValueError(f"{error}: {stderr.read().decode(errors='replace')}") from error
            record["receipt"] = save(self.directory / (phase + "-receipt.json"), receipt).name
            if process.returncode:
                error = receipt["error"]
                if expect_error and error["code"] == expect_error:
                    record["status"] = "evaluated"
                    return error
                raise RuntimeError(f"{phase} exited {process.returncode}: {error['code']}: {error['message']}")
            if expect_error:
                raise RuntimeError(f"{phase} succeeded, expected {expect_error}")
            result = receipt["result"]
            if kind is not None and result["kind"] != kind:
                raise ValueError(f"{phase} returned {result['kind']}, expected {kind}")
            record["status"] = "evaluated"
            return result["data"]
        except BaseException as error:
            record["error"] = str(error) or type(error).__name__
            raise
        finally:
            record.setdefault("wall_seconds", round(perf_counter() - start, 6))
            self.persist()

    def request(self, phase, args, value, *options, kind=None, cache=None):
        request = save(self.directory / (phase + "-input.json"), value)
        return self.call(phase, *args, request, *options, kind=kind, cache=cache)

    def output(self, phase, command, photo, revision, path, *, cache=None, size=None, icc=False,
               before=None, contact=False):
        selection = ("--before", before, "--after", revision) if before else ("--revision", revision)
        job = self.call(phase, *command, *selection, "-o", path, cache=cache, kind="job")
        try:
            artifact = job["artifact"]
            plan = job["plan"]["kind"]
            targets = [plan["before"], plan["after"]] if before else plan["targets"] if contact else [plan["target"]]
            expected_revisions = [before, revision] if before else [revision]
            if (job["status"] != "succeeded" or job.get("error") is not None
                    or [target["revision_id"] for target in targets] != expected_revisions
                    or any(target["photo_id"] != photo["id"] for target in targets)):
                raise ValueError("job receipt does not describe a successful output of the pinned revision")
            check_image(path, artifact, size=size, icc=icc)
            self.events[phase].update(sha256=sha(path), artifact_bytes=path.stat().st_size)
            if contact:
                self.events[phase]["panel_sha256"] = contact_panel_digest(path, artifact)
        except (AttributeError, KeyError, OSError, SyntaxError, TypeError, ValueError) as error:
            self.check(phase, False, str(error))
        self.persist()

    def export(self, phase, photo, revision, extension, *options, cache=None, icc=False):
        command = ("export", photo["short_id"], *options)
        self.output(phase, command, photo, revision, self.directory / (phase + "." + extension),
                    cache=cache, icc=icc)

    def roi(self, phase, photo, revision, area, *, cache=None):
        flags = [flag for key, number in zip(("x", "y", "width", "height"), area)
                 for flag in ("--" + key, number)]
        self.output(phase, ("inspect", "roi", photo["short_id"], *flags), photo, revision,
                    self.directory / (phase + ".png"), cache=cache, size=area[2:])

    def cold(self):
        # Only this replay owns the disposable cache, and no child is active.
        for name in CACHE_CATEGORIES:
            for root in (self.cache, self.project):
                cache = root / name
                if cache.is_dir():
                    shutil.rmtree(cache)

    def cache_bytes(self):
        return {name: sum(f.stat().st_size for root in (self.cache, self.project)
                          for f in (root / name).glob("*") if f.is_file())
                for name in CACHE_CATEGORIES}


def contact_panel_digest(path, artifact):
    # Contact captions include the project-specific short photo ID. Verify the
    # raw artifact independently and use its mapped image panel for cross-run parity.
    panel, = artifact["mappings"]
    rect = panel["artifact"]
    x, y, width, height = (int(rect[key]) for key in ("x", "y", "width", "height"))
    with Image.open(path) as image:
        if not (width > 0 and height > 0 and 0 <= x <= image.width - width and 0 <= y <= image.height - height):
            raise ValueError("contact panel does not fit the verified image")
        pixels = image.crop((x, y, x + width, y + height))
        return identity([image.size, [x, y, width, height], image.mode, sha256(pixels.tobytes()).hexdigest()])


def output_mismatches(trials_before, trials_after):
    mismatches = []
    for left, right in zip(trials_before, trials_after, strict=True):
        a, b = left["events"], right["events"]
        for phase in sorted(a.keys() | b.keys()):
            first, second = a.get(phase, {}), b.get(phase, {})
            fields = ("panel_sha256" if phase == "contact" else "sha256", "statistics_sha256")
            for digest in fields:
                before, after = first.get(digest), second.get(digest)
                if before != after or digest == "panel_sha256" and before is None:
                    mismatches.append({"trial": left["index"], "phase": phase,
                                       "baseline": before, "candidate": after})
    return mismatches


def check_image(path, artifact, *, size=None, icc=False):
    if Path(artifact["path"]).resolve() != path.resolve():
        raise ValueError("receipt output path differs from the requested path")
    expected_format = {".png": "PNG", ".jpg": "JPEG", ".tif": "TIFF", ".tiff": "TIFF"}[path.suffix]
    with Image.open(path) as image:
        if (image.format != expected_format or image.size != (artifact["width"], artifact["height"])
                or (size and image.size != size)):
            raise ValueError("output format or dimensions differ from the request and receipt")
        if icc:
            profile = image.info.get("icc_profile")
            digest = artifact.get("icc_blake3")
            if not profile or not isinstance(digest, str) or len(digest) != 64:
                raise ValueError("ICC export is missing its embedded profile or receipt digest")
            try:
                ImageCms.getOpenProfile(BytesIO(profile))
            except ImageCms.PyCMSError as error:
                raise ValueError("ICC export has an invalid embedded profile") from error
        image.verify()
    with Image.open(path) as image:
        image.load()


def batch_delivery(replay, photo, revision):
    output = replay.directory / "deliveries"
    output.mkdir()
    mark = replay.directory / "mark.svg"
    mark.write_text('<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 40 16">'
                    '<path d="M2 2h36v12H2z" fill="none" stroke="white" stroke-width="2"/></svg>')
    asset = replay.call("batch-watermark", "watermarks", "import", mark, kind="watermark_asset")
    deliveries = []
    sizes = ((1600, "jpeg", {"sharpening": .18, "watermarks": [{
        "asset": asset, "position": {"type": "anchor", "anchor": "bottom_right"},
        "size": {"type": "fraction", "width": .18}, "opacity": .4,
    }]}), (2800, "tiff", {"profile": {"type": "display_p3"}, "bits": 16}),
             (960, "png", {"bits": 8}))
    for edge, format, options in sizes:
        preset = str(uuid5(NAMESPACE_URL, f"openretouch-benchmark/{edge}/{format}"))
        settings = options | {"resize": {"max_long_edge": edge}}
        replay.request(f"batch-preset-{edge}", ("export-presets", "import"),
                       {"version": 1, "id": preset, "name": f"Delivery {edge}",
                        "format": format, "options": settings}, kind="export_preset")
        deliveries.append({"preset": preset, "directory": str(output), "name": f"delivery-{edge}"})
    result = replay.request("batch-delivery", ("batch", "plan"), {"deliveries": deliveries},
                            "--run", "--details", kind="batch", cache=0)
    try:
        item, = result["photos"]
        jobs = item["export_jobs"]
        replay.check("batch-delivery", result["status"] == item["status"] == "completed"
                     and item["photo"] == photo["id"] and item["result_revision"] == revision
                     and len(jobs) == len(sizes) and all(jobs) and not any(item["output_errors"]),
                     "batch receipt must contain every completed delivery of the intended revision")
        files = []
        for (edge, _, _), planned, job in zip(sizes, item["outputs"], jobs, strict=True):
            phase = f"batch-verify-{edge}"
            artifact = replay.call(phase, "jobs", "verify", job, kind="artifact")
            path = Path(planned["path"])
            replay.check(phase, max(artifact["width"], artifact["height"]) == edge
                         and artifact["mappings"][0]["revision_id"] == revision,
                         "batch artifact must match the planned dimensions and revision")
            check_image(path, artifact, icc=True)
            files.append([path.name, sha(path)])
        replay.events["batch-delivery"].update(sha256=identity(files),
                                              artifact_bytes=sum(path.stat().st_size for path in output.iterdir()))
        replay.persist()
    except (AttributeError, KeyError, OSError, SyntaxError, TypeError, ValueError) as error:
        replay.check("batch-delivery", False, str(error))


def require_same_output(replay, first, second):
    a, b = (replay.events[phase].get("sha256") for phase in (first, second))
    replay.check(second, a and a == b, f"output differs from {first}")


def running_job(replay, path, running):
    command = [str(replay.exe), "--json", "--project", str(replay.project), "jobs", "list"]
    deadline = perf_counter() + min(replay.timeout, 10)
    polls = 0
    while True:
        if running.done():
            running.result()
            raise RuntimeError("render finished before cancellation could be requested")
        remaining = deadline - perf_counter()
        if remaining <= 0:
            raise TimeoutError(f"no running export for {path} after {polls} job lookups")
        polls += 1
        try:
            proc = subprocess.run(command, capture_output=True, timeout=remaining, env=replay.env)
        except subprocess.TimeoutExpired as error:
            raise TimeoutError(f"no running export for {path} after {polls} job lookups") from error
        envelope = parse_receipt(proc.stdout, proc.returncode, "cancellation job lookup")
        if proc.returncode:
            raise RuntimeError(f"could not find the running job: {envelope['error']}")
        matching = [job for job in envelope["result"]["data"]["items"]
                    if job["status"] == "running" and job["plan"].get("path") == str(path)]
        if matching and not running.done():
            job, = matching
            return job, polls
        wait([running], timeout=.025)


def cancel_and_recover(replay, photo, revision):
    path = replay.directory / "interrupted.png"
    worker = Replay(replay.exe, replay.directory / "cancel-worker", min(replay.timeout, 60))
    worker.project = replay.project
    worker.env = replay.env.copy()
    worker.cache = replay.cache
    with ThreadPoolExecutor(max_workers=1) as pool:
        running = pool.submit(worker.call, "cancel-render", "export", photo["short_id"],
                              "--revision", revision, "-o", path, cache=0, expect_error="canceled")
        job, polls = running_job(replay, path, running)
        canceled = replay.call("cancel-request", "jobs", "cancel", job["id"], kind="job")
        acknowledged = perf_counter()
        replay.check("cancel-request", canceled["id"] == job["id"] and canceled["status"] == "canceled",
                     "cancellation did not acknowledge the running job")
        error = running.result()
        latency = perf_counter() - acknowledged
    replay.events["cancel-render"] = worker.events["cancel-render"] | {
        "receipt": "cancel-worker/" + worker.events["cancel-render"]["receipt"],
        "acknowledgment_to_exit_seconds": round(latency, 6), "job_lookup_commands": polls,
    }
    replay.check("cancel-render", error["job_id"] == job["id"] and not path.exists(),
                 "canceled job unexpectedly published or identified a different job")
    recovered = replay.call("cancel-retry", "jobs", "retry", job["id"], kind="job")
    replay.check("cancel-retry", recovered["id"] == job["id"] and recovered["status"] == "succeeded"
                 and recovered["attempt"] == job["attempt"] + 1,
                 "retry did not complete a new attempt")
    check_image(path, recovered["artifact"], icc=True)
    replay.events["cancel-retry"].update(sha256=sha(path), artifact_bytes=path.stat().st_size)
    replay.persist()


def verify_revision(replay, phase, photo, previous, revision, operation_ids, strength):
    try:
        revision_id = revision["id"]
        UUID(revision_id)
        operations = revision["graph"]["operations"]
        ids = [op["id"] for op in operations]
        for operation_id in ids:
            UUID(operation_id)
        valid = (revision["photo_id"] == photo["id"] and revision_id != previous
                 and revision["parent_id"] == previous and len(ids) == len(set(ids))
                 and ids[:len(operation_ids)] == operation_ids
                 and len(ids) == len(operation_ids) + (phase.startswith("add-"))
                 and operations[-1]["enabled"] is True and operations[-1]["strength"] == strength)
    except (KeyError, TypeError, ValueError, IndexError, AttributeError):
        valid = False
    replay.check(phase, valid, "revision receipt does not match the intended edit")
    return revision_id, ids


def run_portrait(replay, source, area, *, quality=True, delivery=False, previews=False, cancellation=False):
    replay.call("create", "project", "create", kind="project")
    photos = replay.call("import", "import", "--reference", source, kind="imported")
    replay.check("import", isinstance(photos, list) and len(photos) == 1,
                 "import receipt must identify one photo")
    photo, = photos
    try:
        short_id = photo["short_id"]
        UUID(photo["id"])
        original = photo["initial_revision"]
        UUID(original)
        imported = isinstance(short_id, str) and bool(short_id) and photo["current_revision"] == original
    except (KeyError, ValueError, TypeError, AttributeError):
        imported = False
    replay.check("import", imported, "import receipt must pin the original revision")
    revision, operations, definitions = original, [], []
    replay.roi("original-roi", photo, original, area, cache=0)
    replay.export("original-jpeg", photo, original, "jpg", cache=0)
    for index, adjustment in enumerate(CASES["export-45mp"]["adjustments"]):
        phase = f"add-{index}"
        result = replay.request(phase, ("op", "add", short_id, "--parameters"), adjustment,
                                "--expect-revision", revision, kind="revision")
        revision, operations = verify_revision(replay, phase, photo, revision, result, operations, 1.0)
        current = result["graph"]["operations"]
        replay.check(phase, current[:-1] == definitions, "operation add changed the existing definition")
        definitions = current
    replay.export("cold-full", photo, revision, "png")
    replay.export("repeat-full", photo, revision, "png")
    require_same_output(replay, "cold-full", "repeat-full")
    replay.export("full-icc", photo, revision, "tif", "--profile", "display-p3", cache=0, icc=True)
    replay.cold()
    replay.roi("cold-roi", photo, revision, area)
    replay.roi("repeat-roi", photo, revision, area)
    require_same_output(replay, "cold-roi", "repeat-roi")
    for index, strength in enumerate((0.8, 0.6, 0.9), 1):
        phase = f"edit-{index}"
        result = replay.call(phase, "op", "update", short_id, operations[-1], "--strength", strength,
                             "--expect-revision", revision, kind="revision")
        revision, operations = verify_revision(replay, phase, photo, revision, result, operations, strength)
        current = result["graph"]["operations"]
        expected = [*definitions[:-1], definitions[-1] | {"strength": strength}]
        replay.check(phase, current == expected, "strength update changed another operation field")
        definitions = current
        replay.roi(f"edit-{index}-roi", photo, revision, area)
    if previews:
        for phase, command, flags in (
            ("preview", ("inspect", "image", short_id, "--max-edge", 1000), {}),
            ("comparison", ("inspect", "compare", short_id, "--max-edge", 1000), {"before": original}),
            ("contact", ("inspect", "contact", short_id, "--cell", 320), {"contact": True}),
        ):
            replay.output(phase, command, photo, revision, replay.directory / (phase + ".png"), **flags)
    if delivery:
        batch_delivery(replay, photo, revision)
    if cancellation:
        cancel_and_recover(replay, photo, revision)
    if quality:
        report = replay.call("quality", "inspect", "quality", short_id, "--revision", revision,
                             "--roi", ",".join(map(str, area)), kind="quality_inspection")
        try:
            mapping = report["after"]["mapping"]
            measured = mapping["photo_id"] == photo["id"] and mapping["revision_id"] == revision
        except (KeyError, TypeError):
            measured = False
        replay.check("quality", measured, "quality receipt must describe the pinned revision")
        statistics = replay.request("statistics", ("samples", "measure", "--input"),
                                    {"type": "photo", "photo": short_id, "revision": {"type": "original"}},
                                    kind="statistics")
        replay.check("statistics", isinstance(statistics, dict) and "channels" in statistics,
                     "statistics receipt has no measured channels")
        replay.events["statistics"]["statistics_sha256"] = identity(statistics)
        replay.persist()
    else:
        replay.events["quality"] = {"status": "unsupported", "reason": "R7 predates inspect quality"}
        replay.events["statistics"] = {"status": "unevaluated",
                                       "reason": "statistics measured against the current comparison baseline"}
        replay.persist()
    return {"status": "evaluated", "source": str(source), "source_sha256": sha(source), "area": area,
            "events": replay.events, "cache_bytes": replay.cache_bytes()}


MEASUREMENTS = ("wall_seconds", "cpu_seconds", "peak_rss_bytes", "fs_input_blocks",
                "fs_output_blocks", "stdout_bytes", "stderr_bytes", "artifact_bytes",
                "acknowledgment_to_exit_seconds", "job_lookup_commands")


def summarize(trials):
    phases = {}
    for trial in trials:
        for phase, event in trial["events"].items():
            if event["status"] != "evaluated":
                continue
            samples = phases.setdefault(phase, {metric: [] for metric in MEASUREMENTS})
            for metric, values in samples.items():
                if metric in event:
                    values.append(event[metric])
    return {
        phase: {metric: {"samples": len(values), "median": median(values),
                         "median_absolute_deviation": median(abs(value - median(values)) for value in values)}
                for metric, values in metrics.items() if values}
        for phase, metrics in phases.items()
    }


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--r7", type=Path, help="optional immutable R7 reference binary")
    parser.add_argument("--baseline", required=True, type=Path)
    parser.add_argument("--cli", required=True, type=Path)
    parser.add_argument("--fixtures", required=True, type=Path)
    parser.add_argument("--output", required=True, type=Path)
    parser.add_argument("--case", action="append", choices=PORTRAITS)
    parser.add_argument("--fetch", action="store_true")
    parser.add_argument("--cancellation", action="store_true", help="cancel and retry a full render on each trial")
    parser.add_argument("--delivery", action="store_true", help="measure three verified batch derivatives at cache off")
    parser.add_argument("--profile-stages", action="store_true", help="collect per-job stage timings from supporting builds")
    parser.add_argument("--previews", action="store_true", help="measure inspection preview, comparison and contact sheet")
    parser.add_argument("--runs", type=int, default=1, help="recorded trials per case and binary")
    parser.add_argument("--warmups", type=int, default=0, help="unrecorded warmup trials per case and binary")
    parser.add_argument("--require-output-parity", action="store_true", help="require baseline and candidate digests to match")
    parser.add_argument("--timeout", type=float, default=600, help="maximum seconds per CLI command")
    args = parser.parse_args()
    output = args.output.resolve()
    output.mkdir()
    names = list(dict.fromkeys(args.case or PORTRAITS))
    if not 0 < args.timeout < float("inf"):
        parser.error("--timeout must be finite and positive")
    if args.runs < 1 or args.warmups < 0:
        parser.error("--runs must be positive and --warmups must be nonnegative")
    binaries = {key: getattr(args, key).resolve(strict=True) for key in ("r7", "baseline", "cli") if getattr(args, key)}
    report = {
        "host": platform.platform(), "settings": SETTINGS, "runs": args.runs,
        "warmups": args.warmups, "cache_condition": "empty application cache; OS pages may be warm",
        "measurement_order": "rotating binary order across trials",
        "binaries": {key: {"path": str(exe), "sha256": sha(exe)} for key, exe in binaries.items()},
        "cases": {},
    }
    report_path = output / "results.json"

    def checkpoint():
        report_path.write_text(json.dumps(report, indent=2) + "\n")

    failed = False
    for name in names:
        case = report["cases"][name] = {}
        try:
            source = verify_fixture(args.fixtures.resolve(), name, args.fetch, SUPPLEMENT.get(name) or CORPUS[name])
        except (OSError, ValueError, subprocess.SubprocessError) as error:
            case["fixture"] = {"status": "failed", "error": str(error)}
            failed = True
            checkpoint()
            continue
        for label in binaries:
            case[label] = {"status": "unevaluated", "trials": []}
        labels = list(binaries)
        for trial in range(args.warmups + args.runs):
            warmup = trial < args.warmups
            offset = trial % len(labels)
            for label in labels[offset:] + labels[:offset]:
                implementation = case[label]
                directory = output / Path(name).stem / f"trial-{trial + 1}" / label
                replay = Replay(binaries[label], directory, args.timeout)
                if args.profile_stages:
                    replay.env["OPENRETOUCH_RENDER_PROFILE"] = "1"
                try:
                    record = run_portrait(replay, source, PORTRAITS[name], quality=label != "r7",
                                          delivery=args.delivery and label != "r7", previews=args.previews,
                                          cancellation=args.cancellation and label != "r7")
                except (RuntimeError, OSError, ValueError, KeyError, TypeError, KeyboardInterrupt) as error:
                    record = {"status": "failed", "error": str(error) or type(error).__name__,
                              "events": replay.events}
                    failed = True
                    if isinstance(error, KeyboardInterrupt):
                        implementation["trials"].append(record | {"warmup": warmup})
                        implementation["status"] = "failed"
                        checkpoint()
                        return 130
                implementation["trials"].append(record | {"warmup": warmup, "index": trial + 1})
                if implementation["status"] != "failed":
                    implementation["status"] = record["status"]
                checkpoint()
                print(name, trial + 1, label, record["status"], record.get("error", ""), flush=True)
        for label in labels:
            record = case[label]
            record["summary"] = summarize([trial for trial in record["trials"] if not trial["warmup"]])
        if args.require_output_parity:
            mismatches = output_mismatches(case["baseline"]["trials"], case["cli"]["trials"])
            case["parity"] = {"status": "failed" if mismatches else "evaluated",
                              "mismatches": mismatches}
            failed |= bool(mismatches)
        checkpoint()
    return int(failed)


if __name__ == "__main__":
    raise SystemExit(main())
