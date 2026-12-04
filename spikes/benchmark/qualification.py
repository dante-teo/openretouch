"""Required evidence for current photographic benchmark runs."""

from collections import Counter
import math

from benchlib import CURRENT_CASES as CASES, CORPUS, VERSION, identity


SUITES = ("core", "raw", "vision", "full")
OPTIONAL_KINDS = {"raw": "raw", "reshape": "vision", "semantic": "vision"}


def required_cases(suite):
    return [name for name, case in CASES.items()
            if suite in (None, "full") or OPTIONAL_KINDS.get(case["kind"], "core") == suite]


def required_fixtures(suite, cases):
    if suite in (None, "full"):
        return CORPUS
    return dict.fromkeys(CASES[name]["source"] for name in cases)


def requirements(case):
    kind = case["kind"]
    phases = Counter(["show-photo"])
    bounds = dict(case.get("bounds", {}))
    if kind in {"reshape", "semantic"}:
        phases.update(["semantic-cold", "semantic-warm"])
    if kind == "semantic":
        bounds["analysis_cache_miss"] = {"max": 0}
        if case.get("expected_error"):
            phases.update(["resolve-rejected", "rejected-native"])
            bounds["expected_rejection_missing"] = {"max": 0}
        else:
            phases.update(["resolve-semantic", "semantic-native", "export-mask", "export-mask",
                           "export-mask", "export-mask", "full-mask-overlay", "full-mask-overlay"])
        return phases, bounds
    if case.get("expected_error"):
        phases.update(["reshape", "check-revision", "rejected-native"])
        bounds["rejected_revision_changed"] = {"max": 0}
        return phases, bounds

    phases.update(["native-before", "native-after", "full-pair"])
    bounds["target_changed_pixels"] = {"min": 1}
    if kind in {"external", "retouch", "reshape"}:
        bounds["outside_support_changed_pixels"] = {"max": 0}
        if case.get("protections"):
            bounds["protected_changed_pixels"] = {"max": 0}
            for index in range(1, len(case["protections"]) + 1):
                bounds[f"protected_mask_{index}_sample_pixels"] = {"min": 1}
    phases.update({
        "retouch": ["add-retouch", "retouch-report"],
        "external": ["external-prepare", "external-import", "external-apply", "external-evidence"],
        "reshape": ["reshape", "retouch-report"],
        "raw": ["raw-develop"],
        "global": [],
        "render": ["cold-native", "warm-native", "cold-export", "warm-export", "warm-native-64mib"],
    }[kind])
    phases.update(["add-photographic"] * len(case.get("adjustments", ())))
    if kind == "render":
        for check in ("native_repeat_mismatches", "warm_roi_mismatches", "export_hash_mismatches",
                      "cache_unpopulated", "warm_cache_layout_changed", "warm_roi_replaced_cache_entries"):
            bounds[check] = {"max": 0}
    return phases, bounds


def qualify(report, suite):
    """Check evidence independently of the historical comparison and its tolerances."""
    missing = []
    cases = report.get("cases", {})
    fixtures = report.get("corpus", {})
    names = required_cases(suite)
    required_photos = required_fixtures(suite, names)
    for name in required_photos:
        record = fixtures.get(name, {})
        if (record.get("status") != "evaluated" or record.get("checksum") != "verified"
                or record.get("sha256") != CORPUS[name]["sha256"]):
            missing.append({"fixture": name, "status": record.get("status", "unevaluated")})

    for name in names:
        case = CASES[name]
        record = cases.get(name, {})
        digest = CORPUS[case["source"]]["sha256"]
        if (record.get("status") != "evaluated" or record.get("source") != case["source"]
                or record.get("source_sha256") != digest
                or record.get("fingerprint") != identity([VERSION, case, digest])):
            missing.append({"case": name, "status": record.get("status", "unevaluated")})
        phases, bounds = requirements(case)
        completed = Counter(event["name"] for event in record.get("phases", [])
                            if event.get("status") == "evaluated")
        if case["kind"] == "semantic" and not case.get("expected_error"):
            if not completed["guided"] and not completed["boundary-refinement"]:
                missing.append({"case": name, "phase": "mask refinement"})
        for phase, count in (phases - completed).items():
            missing.append({"case": name, "phase": phase, "count_missing": count})
        for check, limits in bounds.items():
            metric = record.get("metrics", {}).get(check, {})
            value = metric.get("value")
            valid = (type(value) in (int, float) and math.isfinite(value)
                     and ("min" not in limits or value >= limits["min"])
                     and ("max" not in limits or value <= limits["max"]))
            if not valid or metric.get("status") != "pass":
                missing.append({"case": name, "check": check,
                                "status": metric.get("status", "unevaluated")})
    return {"suite": suite, "status": "failed" if missing else "evaluated", "issues": missing,
            "optional_cases": {name: cases.get(name, {}).get("status", "unevaluated")
                               for name in CASES if name not in names},
            "optional_fixtures": {name: fixtures.get(name, {}).get("status", "unevaluated")
                                  for name in CORPUS if name not in required_photos}}
