"""Regression tests for the benchmark's comparable and missing measurements."""

from copy import deepcopy
from pathlib import Path
import tempfile
import unittest

from benchlib import CASES, CORPUS, compare, metric, save, verify_fixture


def report():
    return {
        "protocol": 1,
        "environment": {"timing_conditions": {"host": "Mac", "vision": {"worker": "build A"}}},
        "corpus": {},
        "cases": {"example": {"source": "portrait.jpg", "status": "evaluated", "fingerprint": "fixed",
                             "evidence": {"native": {"path": "native.png"}}, "timing_predecessors": [],
                             "metrics": {"leakage": metric(.1, direction="lower", abs_tol=.01),
                                         "seconds": metric(2, "performance", "lower", rel_tol=.25),
                                         "protected_pixels": metric(0, "correctness", "lower", bounds={"max": 0})}}},
    }


class ComparisonTests(unittest.TestCase):
    def test_distinguishes_regression_and_improvement_on_same_conditions(self):
        baseline = report()
        current = deepcopy(baseline)
        current["environment"]["timing_conditions"]["vision"]["worker"] = "build B"
        current["cases"]["example"]["metrics"]["seconds"]["value"] = 1
        current["cases"]["example"]["metrics"]["leakage"]["value"] = .15
        row = compare(baseline, current, {})["cases"]["example"]
        self.assertEqual(row["checks"]["seconds"]["status"], "improved")
        self.assertEqual(row["checks"]["leakage"]["status"], "regressed")
        self.assertEqual(row["current_evidence"]["native"]["path"], "native.png")

    def test_case_tolerance_cannot_hide_a_failed_correctness_check(self):
        baseline = report()
        current = deepcopy(baseline)
        checks = current["cases"]["example"]["metrics"]
        checks["leakage"]["value"] = .15
        checks["protected_pixels"] = metric(1, "correctness", "lower", bounds={"max": 0})
        tolerances = {"metrics": {"leakage": {"absolute": .02}},
                      "cases": {"example": {"leakage": {"absolute": .06}, "protected_pixels": {"absolute": 100}}}}
        checks = compare(baseline, current, tolerances)["cases"]["example"]["checks"]
        self.assertEqual(checks["leakage"]["status"], "within_tolerance")
        self.assertEqual(checks["protected_pixels"]["status"], "regressed")

    def test_missing_or_changed_cases_and_unsupported_dependencies_remain_visible(self):
        baseline = report()
        current = deepcopy(baseline)
        current["cases"]["example"].update(status="unsupported", fingerprint="changed", metrics={})
        result = compare(baseline, current, {})["cases"]["example"]
        self.assertEqual(result["status"], "regressed")
        self.assertEqual(result["after_status"], "unsupported")
        self.assertEqual(result["checks"]["leakage"]["status"], "unevaluated")
        current["cases"].clear()
        self.assertEqual(compare(baseline, current, {})["cases"]["example"]["status"], "unevaluated")

    def test_loss_of_support_regresses_a_case_that_completed_with_quality_failures(self):
        baseline = report()
        case = baseline["cases"]["example"]
        case["status"] = "failed"
        case["metrics"]["leakage"] = metric(.3, direction="lower", bounds={"max": .2})
        current = deepcopy(baseline)
        current["cases"]["example"].update(status="unsupported", metrics={}, error="missing runtime")
        row = compare(baseline, current, {})["cases"]["example"]
        self.assertEqual(row["status"], "regressed")
        self.assertEqual(row["checks"]["leakage"]["status"], "unevaluated")

        case["error"] = "failed before evaluation"
        self.assertEqual(compare(baseline, current, {})["cases"]["example"]["status"], "unsupported")

    def test_new_required_protection_check_can_regress_a_case_with_existing_failures(self):
        baseline = report()
        case = baseline["cases"]["example"]
        case["status"] = "failed"
        case["metrics"]["leakage"] = metric(.3, direction="lower", bounds={"max": .2})
        current = deepcopy(baseline)
        checks = current["cases"]["example"]["metrics"]
        checks["protected_mask_1_sample_pixels"] = metric(0, "correctness", bounds={"min": 1})
        row = compare(baseline, current, {})["cases"]["example"]
        self.assertEqual(row["checks"]["leakage"]["status"], "within_tolerance")
        self.assertEqual(row["checks"]["protected_mask_1_sample_pixels"]["status"], "regressed")

    def test_timing_requires_matching_preceding_workloads_on_the_same_photo(self):
        baseline = report()
        example = baseline["cases"].pop("example")
        example.pop("timing_predecessors")
        photo = CASES["mask-lips"]["source"]
        baseline["cases"]["mask-lips"] = {**example, "source": photo, "receipts": ["016-show-photo.json"]}
        baseline["cases"]["export-45mp"] = {**example, "source": photo, "fingerprint": "export",
                                             "receipts": ["003-show-photo.json"]}
        current = deepcopy(baseline)
        current["cases"]["mask-lips"]["timing_predecessors"] = ["export-45mp"]
        row = compare(baseline, current, {})["cases"]["mask-lips"]
        self.assertEqual(row["checks"]["seconds"]["status"], "within_tolerance")

        current["cases"]["export-45mp"]["error"] = "export stopped midway"
        row = compare(baseline, current, {})["cases"]["mask-lips"]
        self.assertEqual(row["checks"]["seconds"]["status"], "unevaluated")

        del current["cases"]["export-45mp"]
        current["cases"]["mask-lips"]["timing_predecessors"] = []
        row = compare(baseline, current, {})["cases"]["mask-lips"]
        self.assertEqual(row["checks"]["seconds"]["status"], "unevaluated")
        self.assertIn("preceding workloads", row["checks"]["seconds"]["reason"])
        self.assertEqual(row["checks"]["leakage"]["status"], "within_tolerance")

    def test_semantic_workload_changes_invalidate_only_following_timings(self):
        baseline = report()
        before = baseline["cases"].pop("example")
        baseline["cases"]["mask-lips"] = before
        baseline["cases"]["mask-neck"] = {**deepcopy(before), "timing_predecessors": ["mask-lips"]}
        current = deepcopy(baseline)
        current["cases"]["mask-lips"]["references"] = {"semantic_adjustment_revision": "edit-a"}
        for previous, comparable in [
            ({}, False),
            ({"semantic_adjustment_revision": "edit-b"}, True),
            ({"semantic_adjustment_revision": "edit-b", "semantic_protection_revision": "protection"}, False),
            ({"semantic_adjustment_revision": "edit-b", "refinement": {"type": "boundary"}}, False),
        ]:
            with self.subTest(previous=previous):
                baseline["cases"]["mask-lips"]["references"] = previous
                cases = compare(baseline, current, {})["cases"]
                self.assertTrue(cases["mask-lips"]["comparable_performance_conditions"])
                row = cases["mask-neck"]
                self.assertEqual(row["comparable_performance_conditions"], comparable)
                self.assertEqual(row["checks"]["seconds"]["status"],
                                 "within_tolerance" if comparable else "unevaluated")
                self.assertEqual(row["checks"]["leakage"]["status"], "within_tolerance")

    def test_performance_is_unevaluated_when_reference_hardware_differs(self):
        baseline = report()
        current = deepcopy(baseline)
        current["environment"]["timing_conditions"]["host"] = "Other Mac"
        row = compare(baseline, current, {})["cases"]["example"]["checks"]
        self.assertEqual(row["seconds"]["status"], "unevaluated")
        self.assertEqual(row["leakage"]["status"], "within_tolerance")

    def test_vision_configuration_only_affects_cases_that_use_it(self):
        baseline = report()
        baseline["cases"]["mask-lips"] = deepcopy(baseline["cases"]["example"])
        baseline["cases"]["mask-lips"]["source"] = CASES["mask-lips"]["source"]
        current = deepcopy(baseline)
        current["environment"]["timing_conditions"]["vision"]["models"] = {"face.task": "new"}
        result = compare(baseline, current, {})["cases"]
        self.assertEqual(result["example"]["checks"]["seconds"]["status"], "within_tolerance")
        self.assertEqual(result["mask-lips"]["checks"]["seconds"]["status"], "unevaluated")

    def test_fixture_manifest_has_at_least_thirty_distinct_licensed_sources(self):
        self.assertGreaterEqual(len(CORPUS), 30)
        self.assertEqual(len(CORPUS), len({record["sha256"] for record in CORPUS.values()}))
        self.assertTrue(all(definition["source"] in CORPUS for definition in CASES.values()))
        for record in CORPUS.values():
            for key in ("source", "original", "author", "license", "license_url", "sha256", "coverage"):
                self.assertTrue(record[key], key)

    def test_existing_result_and_bad_fixture_are_never_replaced(self):
        with tempfile.TemporaryDirectory() as work:
            directory = Path(work)
            path = save(directory / "results.json", {"original": True})
            with self.assertRaises(FileExistsError):
                save(path, {})
            self.assertIn('"original": true', path.read_text())
            fixture = directory / next(iter(CORPUS))
            fixture.write_bytes(b"wrong bytes")
            with self.assertRaisesRegex(ValueError, "SHA-256 differs"):
                verify_fixture(directory, fixture.name, fetch=True)
            self.assertEqual(fixture.read_bytes(), b"wrong bytes")


if __name__ == "__main__":
    unittest.main()
