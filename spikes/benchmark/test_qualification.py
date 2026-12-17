"""Tests for diagnostic comparison and required-suite failure."""

from contextlib import chdir, redirect_stdout
from copy import deepcopy
import hashlib
from io import StringIO
import json
from pathlib import Path
import runpy
import sys
import tempfile
import unittest
from unittest.mock import patch

from benchlib import CASES as HISTORICAL_CASES, CURRENT_CASES as CASES, CORPUS, HERE, metric
from benchmark import case_record
from qualification import qualify, required_cases, required_fixtures, requirements


def completed_core():
    names = required_cases("core")
    report = {"cases": {}, "corpus": {}}
    for name in required_fixtures("core", names):
        report["corpus"][name] = {"status": "evaluated", "checksum": "verified",
                                  "sha256": CORPUS[name]["sha256"]}
    for name in names:
        definition = CASES[name]
        phases, bounds = requirements(definition)
        case = case_record(definition)
        case.update(status="evaluated",
                    phases=[{"name": phase, "status": "evaluated"} for phase in phases.elements()],
                    metrics={name: metric(limits.get("min", limits.get("max")), bounds=limits)
                             for name, limits in bounds.items()})
        report["cases"][name] = case
    return report


class RequiredSuiteTests(unittest.TestCase):
    def test_r7_baseline_bytes_are_immutable(self):
        self.assertEqual(
            hashlib.sha256((HERE / "baseline-v0.3.0.json").read_bytes()).hexdigest(),
            "277c1e2ca8f87d4d4301299600cc976040f59ae85e6a22d3bef5c76342986e96",
        )

    def test_current_recipes_preserve_historical_bounds_and_fingerprints(self):
        for name in ("skin-smooth", "makeup-protected-smoothing", "frequency", "boundary-flyaway"):
            with self.subTest(case=name):
                historical, current = HISTORICAL_CASES[name], CASES[name]
                self.assertEqual(current["source"], historical["source"])
                self.assertEqual(current["roi"], historical["roi"])
                self.assertEqual(current["bounds"], historical["bounds"])
                self.assertNotEqual(case_record(current)["fingerprint"], case_record(historical)["fingerprint"])

    def test_empty_report_is_diagnostic_only(self):
        candidate = json.loads((HERE / "baseline-v0.3.0.json").read_text())
        candidate.update(cases={}, corpus={})
        with tempfile.TemporaryDirectory() as temporary:
            directory = Path(temporary)
            path = directory / "candidate.json"
            path.write_text(json.dumps(candidate))

            def compare(output, *options):
                script = str(HERE / "benchmark.py")
                argv = [script, "compare", str(path), *options, "--output", str(output)]
                with (chdir(directory), patch.object(sys, "argv", argv), redirect_stdout(StringIO()),
                      self.assertRaises(SystemExit) as exit_status):
                    runpy.run_path(script, run_name="__main__")
                return exit_status.exception.code

            self.assertEqual(compare(directory / "diagnostic.json"), 0)
            required_path = directory / "required.json"
            self.assertEqual(compare(required_path, "--required-suite", "core"), 1)
            qualification = json.loads(required_path.read_text())["qualification"]
            self.assertEqual(qualification["status"], "failed")
            self.assertTrue(any("fixture" in issue for issue in qualification["issues"]))

    def test_core_requires_pinned_fixtures_cases_phases_and_correctness(self):
        report = completed_core()
        qualified = qualify(report, "core")
        self.assertEqual(qualified["status"], "evaluated")
        self.assertEqual(qualified["optional_cases"]["mask-lips"], "unevaluated")

        fixture = next(iter(report["corpus"]))
        partial = deepcopy(report)
        del partial["corpus"][fixture]
        del partial["cases"]["export-45mp"]
        export = partial["cases"]["export-24mp"]
        del export["metrics"]["warm_roi_mismatches"]
        export["metrics"]["export_hash_mismatches"]["value"] = 1
        for phase in export["phases"]:
            if phase["name"] == "warm-native":
                phase["status"] = "failed"

        qualification = qualify(partial, "core")
        self.assertEqual(qualification["status"], "failed")
        issues = qualification["issues"]
        self.assertIn({"fixture": fixture, "status": "unevaluated"}, issues)
        self.assertIn({"case": "export-45mp", "status": "unevaluated"}, issues)
        self.assertIn({"case": "export-24mp", "phase": "warm-native", "count_missing": 1}, issues)
        for check in ("warm_roi_mismatches", "export_hash_mismatches"):
            self.assertTrue(any(issue.get("check") == check for issue in issues))
