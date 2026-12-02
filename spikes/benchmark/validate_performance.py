#!/usr/bin/env python3
"""Compare command latency, RSS, and I/O across OpenRetouch release builds."""

import argparse
import json
import os
from pathlib import Path
import platform
import shutil
import subprocess
import tempfile
from time import perf_counter

from benchlib import CASES, CORPUS, HERE, save, sha, verify_fixture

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


class Replay:
    def __init__(self, exe, directory):
        self.exe = exe
        self.directory = directory
        self.directory.mkdir(parents=True)
        self.project = directory / "profile.orp"
        self.env = os.environ | SETTINGS
        self.events = {}
        self.call("create", "project", "create")

    def call(self, phase, *args, cache=None):
        env = self.env if cache is None else self.env | {"OPENRETOUCH_CACHE_MIB": str(cache)}
        command = [str(self.exe), "--json", "--project", str(self.project), *map(str, args)]
        with tempfile.TemporaryFile() as stdout, tempfile.TemporaryFile() as stderr:
            start = perf_counter()
            process = subprocess.Popen(command, env=env, stdout=stdout, stderr=stderr)
            _, status, usage = os.wait4(process.pid, 0)
            process.returncode = os.waitstatus_to_exitcode(status)
            elapsed = perf_counter() - start
            stdout.seek(0)
            try:
                receipt = json.load(stdout)
            except (json.JSONDecodeError, UnicodeDecodeError):
                stderr.seek(0)
                receipt = {"error": {"code": "invalid_receipt",
                                     "message": stderr.read()[-1200:].decode(errors="replace")}}
        record = {
            "command": command[4:], "wall_seconds": round(elapsed, 6),
            "cpu_seconds": round(usage.ru_utime + usage.ru_stime, 6),
            "peak_rss_bytes": usage.ru_maxrss * (1 if platform.system() == "Darwin" else 1024),
            "fs_input_blocks": usage.ru_inblock, "fs_output_blocks": usage.ru_oublock,
        }
        if process.returncode or "error" in receipt:
            record["error"] = receipt.get("error") or {"status": process.returncode}
        self.events[phase] = record
        (self.directory / "measurements.json").write_text(json.dumps(self.events, indent=2) + "\n")
        print(self.directory.name, phase, record, flush=True)
        return receipt.get("result", {}).get("data")

    def request(self, phase, args, value, *options):
        request = save(self.directory / (phase + "-input.json"), value)
        return self.call(phase, *args, request, *options)

    def export(self, phase, photo, extension, *options, cache=None):
        path = self.directory / (phase + "." + extension)
        if self.call(phase, "export", photo, *options, "-o", path, cache=cache):
            self.events[phase]["sha256"] = sha(path)

    def roi(self, phase, photo, area, *options, cache=None):
        flags = [flag for key, number in zip(("x", "y", "width", "height"), area)
                 for flag in ("--" + key, number)]
        path = self.directory / (phase + ".png")
        if self.call(phase, "inspect", "roi", photo, *options, *flags, "-o", path, cache=cache):
            self.events[phase]["sha256"] = sha(path)

    def cold(self):
        # Only this replay owns the disposable cache, and no child is active.
        for name in ("cache-v1", "review-cache-v1"):
            cache = self.project / name
            if cache.is_dir():
                shutil.rmtree(cache)

    def cache_bytes(self):
        return {name: sum(f.stat().st_size for f in (self.project / name).glob("*") if f.is_file())
                for name in ("cache-v1", "review-cache-v1")}


def require_same_output(replay, first, second):
    a, b = (replay.events[phase].get("sha256") for phase in (first, second))
    if not a or a != b:
        raise RuntimeError(f"{first} and {second} did not produce the same output")


def run_portrait(replay, source, area):
    photo, = replay.call("import", "import", "--reference", source)
    short_id = photo["short_id"]
    replay.roi("original-roi", short_id, area, "--revision", "original", cache=0)
    replay.export("original-jpeg", short_id, "jpg", "--revision", "original", cache=0)
    operations = CASES["export-45mp"]["adjustments"]
    revision = None
    for index, adjustment in enumerate(operations):
        revision = replay.request(f"add-{index}", ("op", "add", short_id, "--parameters"), adjustment)
        if revision is None:
            raise RuntimeError(f"Could not apply {adjustment}")
    replay.export("cold-full", short_id, "png")
    replay.export("repeat-full", short_id, "png")
    require_same_output(replay, "cold-full", "repeat-full")
    replay.export("full-icc", short_id, "tif", "--profile", "display-p3", cache=0)
    replay.cold()
    replay.roi("cold-roi", short_id, area)
    replay.roi("repeat-roi", short_id, area)
    require_same_output(replay, "cold-roi", "repeat-roi")
    op = revision["graph"]["operations"][-1]["id"]
    for index, strength in enumerate((0.8, 0.6, 0.9), 1):
        replay.call(f"edit-{index}", "op", "update", short_id, op, "--strength", strength)
        replay.roi(f"edit-{index}-roi", short_id, area)
    replay.call("quality", "inspect", "quality", short_id, "--roi", ",".join(map(str, area)))
    return {"source": str(source), "source_sha256": sha(source), "area": area,
            "events": replay.events, "cache_bytes": replay.cache_bytes()}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--r7", required=True, type=Path)
    parser.add_argument("--baseline", required=True, type=Path)
    parser.add_argument("--cli", required=True, type=Path)
    parser.add_argument("--fixtures", required=True, type=Path)
    parser.add_argument("--output", required=True, type=Path)
    parser.add_argument("--case", action="append", choices=PORTRAITS)
    parser.add_argument("--fetch", action="store_true")
    args = parser.parse_args()
    output = args.output.resolve()
    output.mkdir()
    names = args.case or list(PORTRAITS)
    sources = {name: verify_fixture(args.fixtures.resolve(), name, args.fetch,
                                    SUPPLEMENT.get(name) or CORPUS[name]) for name in names}
    binaries = {key: getattr(args, key).resolve(strict=True) for key in ("r7", "baseline", "cli")}
    report = {
        "host": platform.platform(), "settings": SETTINGS,
        "binaries": {key: {"path": str(exe), "sha256": sha(exe)} for key, exe in binaries.items()},
        "cases": {},
    }
    for name in names:
        report["cases"][name] = {}
        for label, exe in binaries.items():
            replay = Replay(exe, output / Path(name).stem / label)
            report["cases"][name][label] = run_portrait(replay, sources[name], PORTRAITS[name])
            (output / "results.json").write_text(json.dumps(report, indent=2) + "\n")


if __name__ == "__main__":
    main()
