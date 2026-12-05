"""Process receipts, corpus verification, and benchmark comparison."""

import hashlib
import json
import math
from pathlib import Path
import platform
import re
import shutil
import subprocess
import tempfile
from time import perf_counter

ROOT = Path(__file__).resolve().parents[2]
HERE = Path(__file__).resolve().parent
VERSION = 1
RAW_FORMATS = {".arw", ".cr2", ".cr3", ".dng", ".nef", ".orf", ".raf", ".rw2", ".sr2"}
CORPUS = json.loads((HERE / "corpus.json").read_text())["photos"]
REFERENCES = json.loads((ROOT / "spikes/vision/r3-references.json").read_text())["photos"]
CASES = json.loads((HERE / "cases.json").read_text())
for source, record in REFERENCES.items():
    for ref in record["cases"]:
        CASES["mask-" + ref["name"]] = {
            "source": source, "kind": "semantic", "reference": ref,
            "intent": f"Segment and refine {ref['name']} against a hand-traced reference.",
            "expected": "Measure coarse and guided masks against the same native trace and report any loss.",
            "refinement": {"type": "guided", "radius": 24, "epsilon": .002},
            "bounds": {"coarse_" + name: {"min": limit} for name, limit in ref["fixture_floor"].items()},
        }
CASES["mask-rear-face-rejection"] = {
    "source": "rear-dress.jpg", "kind": "semantic", "roi": [330, 0, 740, 540],
    "reference": {"subject": "only", "region": "face"}, "expected_error": "mask_needs_review",
    "intent": "Ask for a face when it is cropped out of a rear-view photograph.",
    "expected": "Return mask_needs_review without creating a mask.",
}

# The original case definitions are also inputs to the pinned R7/R17
# comparison scripts. Only current qualification uses these authored updates.
CURRENT_CASES = CASES.copy()
for name, recipe in json.loads((HERE / "core-recipes.json").read_text()).items():
    CURRENT_CASES[name] = CASES[name] | recipe

UA = "OpenRetouch photographic benchmark (github.com/dante-teo/openretouch)"


def sha(path):
    with path.open("rb") as handle:
        return hashlib.file_digest(handle, "sha256").hexdigest()


def identity(value):
    return hashlib.sha256(json.dumps(value, sort_keys=True, separators=(",", ":")).encode()).hexdigest()


def save(path, value):
    with path.open("x") as handle:
        json.dump(value, handle, indent=2, allow_nan=False)
        handle.write("\n")
    return path


def verify_fixture(directory, name, fetch, record=None):
    if record is None:
        record = CORPUS[name]
    path = directory / name
    if not path.is_file() and fetch:
        directory.mkdir(parents=True, exist_ok=True)
        with tempfile.TemporaryDirectory(dir=directory) as scratch:
            downloaded = Path(scratch) / name
            subprocess.run(["curl", "-fLsS", "--retry", "3", "--retry-max-time", "45",
                            "--connect-timeout", "15", "-A", UA, "-o", str(downloaded),
                            record["original"]], check=True, timeout=180)
            if sha(downloaded) != record["sha256"]:
                raise ValueError(f"Download SHA-256 differs for {name}")
            # Exclusive install. Concurrent fetchers cannot replace a verified original.
            try:
                path.hardlink_to(downloaded)
            except FileExistsError:
                pass
    if not path.is_file():
        raise FileNotFoundError(f"Fixture {name} is missing")
    if sha(path) != record["sha256"]:
        raise ValueError(f"Fixture SHA-256 differs for {name}")
    return path


class MissingDependency(RuntimeError):
    pass


class CliError(RuntimeError):
    def __init__(self, error):
        self.error = error
        super().__init__(error.get("message", str(error)))


def parse_receipt(stdout, returncode, phase):
    try:
        envelope = json.loads(stdout)
    except (json.JSONDecodeError, UnicodeDecodeError):
        raise ValueError(f"{phase} returned malformed JSON (exit {returncode})") from None
    if not isinstance(envelope, dict) or envelope.get("schema_version") != VERSION:
        raise ValueError(f"{phase} returned an invalid protocol envelope")
    if returncode:
        error = envelope.get("error")
        if (envelope.get("status") != "error" or "result" in envelope
                or not isinstance(error, dict) or not isinstance(error.get("code"), str)
                or not isinstance(error.get("message"), str)):
            raise ValueError(f"{phase} exited {returncode} without a valid error receipt")
    else:
        result = envelope.get("result")
        if (envelope.get("status") != "ok" or "error" in envelope
                or not isinstance(result, dict) or not isinstance(result.get("kind"), str)
                or "data" not in result or result["data"] is None):
            raise ValueError(f"{phase} returned an invalid success receipt")
    return envelope


class CLI:
    def __init__(self, executable, project, env):
        self.executable = executable
        self.project = project
        self.env = env
        self.directory = project.parent
        self.events = []

    def run(self, phase, *args, expect_error=None, env=None, timeout=600):
        command = [str(self.executable), "--json", "--project", str(self.project), *map(str, args)]
        if platform.system() == "Darwin":
            wrapper, rss_pattern, scale = ["time", "-l"], r"^\s*(\d+)\s+maximum resident set size", 1
        else:
            wrapper, rss_pattern, scale = ["time", "-f", "peak_rss_kib %M"], r"^peak_rss_kib (\d+)", 1024
        if not shutil.which("time"):
            wrapper = []
        start = perf_counter()
        entry = {"phase": phase, "status": "failed", "peak_rss_bytes": None, "stdout_bytes": 0}
        self.events.append(entry)
        try:
            proc = subprocess.run([*wrapper, *command], text=True, capture_output=True,
                                  env=self.env | (env or {}), timeout=timeout)
        finally:
            entry["seconds"] = round(perf_counter() - start, 6)
        rss = re.search(rss_pattern, proc.stderr, re.MULTILINE)
        entry.update(exit_status=proc.returncode, peak_rss_bytes=int(rss[1]) * scale if rss else None,
                     stdout_bytes=len(proc.stdout.encode("utf-8")))
        try:
            envelope = parse_receipt(proc.stdout, proc.returncode, phase)
        except ValueError as error:
            raise RuntimeError(f"{error}: {proc.stderr[-1200:]}") from error
        entry["receipt"] = save(self.directory / f"{len(self.events):03d}-{phase}.json", envelope)
        if proc.returncode:
            error = envelope["error"]
            if error["code"] == expect_error:
                entry["status"] = "evaluated"
                return error
            raise CliError(error)
        if expect_error:
            raise ValueError(f"{phase} succeeded, expected {expect_error}")
        entry["status"] = "evaluated"
        return envelope["result"]["data"]

    def extract_asset(self, asset):
        target = self.directory / "extracted" / asset
        if not target.exists():
            target.parent.mkdir(parents=True, exist_ok=True)
            self.run("extract-asset", "project", "extract-asset", asset, target)
        return target

    def request(self, phase, args, data, *options, **kwargs):
        path = save(self.directory / f"{len(self.events)+1:03d}-{phase}-input.json", data)
        return self.run(phase, *args, path, *options, **kwargs)


def metric(value, kind="heuristic", direction="observe", abs_tol=0.0, rel_tol=0.0, bounds=None):
    evaluated = value is not None and math.isfinite(value)
    bounds = bounds or {}
    passed = evaluated and ("min" not in bounds or value >= bounds["min"]) and (
        "max" not in bounds or value <= bounds["max"])
    return {"value": value if evaluated else None,
            "category": kind, "direction": direction, "absolute_tolerance": abs_tol,
            "relative_tolerance": rel_tol, "bounds": bounds,
            "status": ("pass" if passed else "fail") if bounds and evaluated else (
                "measured" if evaluated else "unevaluated")}


def timing_history(cases, name):
    case = cases[name]
    predecessors = case.get("timing_predecessors")
    if predecessors is None:
        # Legacy reports preserve execution order in the numbered CLI receipts.
        order = []
        for other, record in cases.items():
            if record["source"] != case["source"]:
                continue
            for receipt in record.get("receipts", []):
                match = re.fullmatch(r"(\d+)-show-photo\.json", Path(receipt).name)
                if match:
                    order.append((int(match[1]), other))
                    break
            else:
                return None
        ordered = [other for _, other in sorted(order)]
        predecessors = ordered[:ordered.index(name)]
    history = []
    for predecessor in predecessors:
        previous = cases.get(predecessor)
        if previous is None or "error" in previous:
            return None
        references = previous.get("references", {})
        refinement = references.get("refinement", CASES.get(predecessor, {}).get("refinement"))
        # Revision IDs vary across runs. Their presence identifies probes
        # that rendered and populated the stage cache before this case.
        probes = ("semantic_adjustment_revision" in references,
                  "semantic_protection_revision" in references)
        history.append((predecessor, previous["fingerprint"], refinement, probes))
    return history


def completed_case(case):
    return case["status"] == "evaluated" or (
        case["status"] in {"failed", "unevaluated"} and "error" not in case and bool(case["metrics"])
    )


def compare(baseline, current, overrides):
    if baseline["protocol"] != current["protocol"]:
        raise ValueError("Benchmark result protocols differ")
    # A new worker binary can be the optimization under test. Keep its identity in
    # each run, but compare performance on the same models and native libraries.
    old_conditions = baseline["environment"]["timing_conditions"]
    new_conditions = current["environment"]["timing_conditions"]
    shared = {key for key in old_conditions.keys() | new_conditions.keys() if key not in {"raw", "vision"}}
    conditions = all(old_conditions.get(key) == new_conditions.get(key) for key in shared)
    result = {"comparable_performance_conditions": conditions, "cases": {}, "corpus": {}}
    for name, old in baseline["cases"].items():
        new = current["cases"].get(name)
        item = {"before_status": old["status"], "after_status": new["status"] if new else "unevaluated",
                "baseline_evidence": old["evidence"], "current_evidence": new["evidence"] if new else {},
                "checks": {}}
        result["cases"][name] = item
        compatible = bool(new and old["fingerprint"] == new["fingerprint"])
        ran_at_baseline = completed_case(old)
        lost_support = compatible and ran_at_baseline and new["status"] == "unsupported"
        if lost_support or (new and old["status"] == "evaluated" and new["status"] in {"failed", "unsupported"}):
            item["status"] = "regressed"
        elif not new or new["status"] == "unevaluated":
            item["status"] = "unevaluated"
        elif old["status"] in {"failed", "unsupported"} and new["status"] == "evaluated":
            item["status"] = "improved"
        else:
            item["status"] = new["status"]
        item["compatible_definition"] = compatible
        old_history = timing_history(baseline["cases"], name) if compatible else None
        matching_history = old_history is not None and old_history == timing_history(current["cases"], name)
        case_conditions = conditions and matching_history
        timed_cases = [name] + [predecessor for predecessor, *_ in old_history or []]
        case_kinds = {CASES.get(case_name, {}).get("kind") for case_name in timed_cases}
        if "raw" in case_kinds:
            case_conditions &= old_conditions["raw"] == new_conditions["raw"]
        if case_kinds & {"semantic", "reshape"}:
            old_vision, new_vision = (settings["vision"] for settings in (old_conditions, new_conditions))
            vision_inputs = (old_vision.keys() | new_vision.keys()) - {"worker"}
            case_conditions &= all(old_vision.get(key) == new_vision.get(key) for key in vision_inputs)
        item["comparable_performance_conditions"] = case_conditions
        expected = old["metrics"].keys() | (new["metrics"].keys() if new else set())
        for key in sorted(expected):
            previous = old["metrics"].get(key)
            now = new["metrics"].get(key) if new else None
            a, b = (m["value"] if m else None for m in (previous, now))
            status, delta, tolerance = "unevaluated", None, None
            if not compatible:
                reason = "case missing or definition differs"
            elif (previous is None and now and ran_at_baseline
                  and now["category"] == "correctness" and now["status"] == "fail"):
                status, reason = "regressed", "new fixed correctness check failed"
            elif previous is None or now is None or a is None or b is None:
                reason = "metric missing or unevaluated"
            elif previous["category"] == "performance" and not case_conditions:
                reason = ("hardware or execution conditions differ" if matching_history
                          else "preceding workloads on the same photo differ or did not complete")
            elif (previous["category"], previous["direction"]) != (now["category"], now["direction"]):
                reason = "metric definition differs"
            else:
                delta = b - a
                rule = overrides.get("metrics", {}).get(key, {}) | overrides.get("cases", {}).get(name, {}).get(key, {})
                absolute = rule.get("absolute", previous["absolute_tolerance"])
                relative = rule.get("relative", previous["relative_tolerance"])
                if not all(isinstance(v, (int, float)) and math.isfinite(v) and v >= 0 for v in (absolute, relative)):
                    raise ValueError(f"Invalid tolerance for {name}/{key}")
                tolerance = max(absolute, abs(a) * relative)
                direction = previous["direction"]
                if previous["status"] == "fail" and now["status"] == "pass":
                    status = "improved"
                elif previous["status"] != "fail" and now["status"] == "fail":
                    status = "regressed"
                elif abs(delta) <= tolerance:
                    status = "within_tolerance"
                elif direction == "observe":
                    status = "changed"
                else:
                    status = "improved" if ((delta > 0) == (direction == "higher")) else "regressed"
                reason = None
            item["checks"][key] = {"status": status, "reason": reason, "baseline": a,
                                  "current": b, "delta": delta, "tolerance": tolerance,
                                  "baseline_check": previous["status"] if previous else "unevaluated",
                                  "current_check": now["status"] if now else "unevaluated"}
    result["new_cases"] = sorted(set(current["cases"]) - set(baseline["cases"]))
    for name, record in baseline["corpus"].items():
        now = current["corpus"].get(name, {})
        result["corpus"][name] = {"baseline": record["status"],
                                  "current": now.get("status", "unevaluated"),
                                  "same_source": record["sha256"] == now.get("sha256")}
    return result
