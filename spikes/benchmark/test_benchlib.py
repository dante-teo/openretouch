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
    def test_metric_changes_and_tolerance_overrides(self):
        for label, overrides, leakage_status in (
            ("default tolerances", {}, "regressed"),
            ("case overrides metric, not correctness", {
                "metrics": {"leakage": {"absolute": .02}},
                "cases": {"example": {"leakage": {"absolute": .06}, "protected_pixels": {"absolute": 100}}},
            }, "within_tolerance"),
        ):
            with self.subTest(policy=label):
                baseline = report()
                current = deepcopy(baseline)
                current["environment"]["timing_conditions"]["vision"]["worker"] = "build B"
                metrics = current["cases"]["example"]["metrics"]
                metrics["seconds"]["value"] = 1
                metrics["leakage"]["value"] = .15
                metrics["protected_pixels"] = metric(1, "correctness", "lower", bounds={"max": 0})
                row = compare(baseline, current, overrides)["cases"]["example"]
                self.assertEqual(row["checks"]["seconds"]["status"], "improved")
                self.assertEqual(row["checks"]["leakage"]["status"], leakage_status)
                self.assertEqual(row["checks"]["protected_pixels"]["status"], "regressed")
                self.assertEqual(row["current_evidence"]["native"]["path"], "native.png")

    def test_case_availability(self):
        for prior, change, expected in (
            ("evaluated", "missing", "unevaluated"),
            ("evaluated", "changed definition", "regressed"),
            ("quality failure", "lost runtime", "regressed"),
            ("execution error", "lost runtime", "unsupported"),
        ):
            with self.subTest(prior=prior, change=change):
                baseline = report()
                case = baseline["cases"]["example"]
                if prior != "evaluated":
                    case["status"] = "failed"
                    case["metrics"]["leakage"] = metric(.3, direction="lower", bounds={"max": .2})
                if prior == "execution error":
                    case["error"] = "failed before evaluation"
                current = deepcopy(baseline)
                if change == "missing":
                    current["cases"].clear()
                else:
                    candidate = current["cases"]["example"]
                    candidate.update(status="unsupported", metrics={}, error="missing runtime")
                    if change == "changed definition":
                        candidate["fingerprint"] = "changed"
                row = compare(baseline, current, {})["cases"]["example"]
                self.assertEqual(row["status"], expected)
                self.assertEqual(row["after_status"], "unevaluated" if change == "missing" else "unsupported")
                self.assertEqual(row["checks"]["leakage"]["status"], "unevaluated")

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
        for predecessor, expected in (("completed", "within_tolerance"), ("failed", "unevaluated"),
                                      ("missing", "unevaluated")):
            with self.subTest(predecessor=predecessor):
                baseline = report()
                example = baseline["cases"].pop("example")
                example.pop("timing_predecessors")
                photo = CASES["mask-lips"]["source"]
                baseline["cases"]["mask-lips"] = {**example, "source": photo, "receipts": ["016-show-photo.json"]}
                baseline["cases"]["export-45mp"] = {**example, "source": photo, "fingerprint": "export",
                                                     "receipts": ["003-show-photo.json"]}
                current = deepcopy(baseline)
                cases = current["cases"]
                cases["mask-lips"]["timing_predecessors"] = [] if predecessor == "missing" else ["export-45mp"]
                if predecessor == "failed":
                    cases["export-45mp"]["error"] = "export stopped midway"
                elif predecessor == "missing":
                    del cases["export-45mp"]
                checks = compare(baseline, current, {})["cases"]["mask-lips"]["checks"]
                self.assertEqual(checks["seconds"]["status"], expected)
                if predecessor != "completed":
                    self.assertIn("preceding workloads", checks["seconds"]["reason"])
                self.assertEqual(checks["leakage"]["status"], "within_tolerance")

    def test_semantic_workload_changes_invalidate_only_following_timings(self):
        for previous, comparable in [
            ({}, False),
            ({"semantic_adjustment_revision": "edit-b"}, True),
            ({"semantic_adjustment_revision": "edit-b", "semantic_protection_revision": "protection"}, False),
            ({"semantic_adjustment_revision": "edit-b", "refinement": {"type": "boundary"}}, False),
        ]:
            with self.subTest(previous=previous):
                baseline = report()
                before = baseline["cases"].pop("example")
                baseline["cases"]["mask-lips"] = before
                baseline["cases"]["mask-neck"] = {**deepcopy(before), "timing_predecessors": ["mask-lips"]}
                current = deepcopy(baseline)
                current["cases"]["mask-lips"]["references"] = {"semantic_adjustment_revision": "edit-a"}
                baseline["cases"]["mask-lips"]["references"] = previous
                cases = compare(baseline, current, {})["cases"]
                self.assertTrue(cases["mask-lips"]["comparable_performance_conditions"])
                row = cases["mask-neck"]
                self.assertEqual(row["comparable_performance_conditions"], comparable)
                self.assertEqual(row["checks"]["seconds"]["status"],
                                 "within_tolerance" if comparable else "unevaluated")
                self.assertEqual(row["checks"]["leakage"]["status"], "within_tolerance")

    def test_timing_environment_by_case_dependency(self):
        for change, generic, semantic in (
            ({"host": "Other Mac"}, "unevaluated", "unevaluated"),
            ({"vision": {"worker": "build A", "models": {"face.task": "new"}}}, "within_tolerance", "unevaluated"),
        ):
            with self.subTest(change=change):
                baseline = report()
                baseline["cases"]["mask-lips"] = deepcopy(baseline["cases"]["example"])
                baseline["cases"]["mask-lips"]["source"] = CASES["mask-lips"]["source"]
                current = deepcopy(baseline)
                current["environment"]["timing_conditions"].update(change)
                rows = compare(baseline, current, {})["cases"]
                for name, timing in (("example", generic), ("mask-lips", semantic)):
                    with self.subTest(case=name):
                        checks = rows[name]["checks"]
                        self.assertEqual(checks["seconds"]["status"], timing)
                        self.assertEqual(checks["leakage"]["status"], "within_tolerance")
                        self.assertEqual(checks["protected_pixels"]["status"], "within_tolerance")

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
