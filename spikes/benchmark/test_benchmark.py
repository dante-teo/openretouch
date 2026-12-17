"""Tests for case reporting when a CLI command fails mid-run."""

from argparse import Namespace
from contextlib import redirect_stderr
from io import StringIO
import json
from pathlib import Path
from subprocess import CompletedProcess
import tempfile
import unittest
from unittest.mock import Mock, patch

import numpy as np

from benchmark import CASES, Source, case_record, run_case, sample_protections
from validate_harmonization import check_correction


class HarmonizationValidationTests(unittest.TestCase):
    def test_pinned_neck_edit_must_move_toward_its_reference(self):
        measurements = {"delta_ab_mean": 0, "chroma_distance_before": .021,
                        "chroma_distance_after": .021}
        with self.assertRaisesRegex(RuntimeError, "too little chromatic change"):
            check_correction("neck-chroma", measurements)
        measurements["delta_ab_mean"] = .009
        with self.assertRaisesRegex(RuntimeError, "swatch distance"):
            check_correction("neck-chroma", measurements)
        measurements["chroma_distance_after"] = .013
        check_correction("neck-chroma", measurements)

    def test_balanced_and_mixed_light_cases_have_different_bounds(self):
        check_correction("balanced-freckles", {"delta_ab_mean": 0})
        check_correction("mixed-light", {"delta_ab_mean": .002})
        with self.assertRaisesRegex(RuntimeError, "already balanced skin"):
            check_correction("balanced-freckles", {"delta_ab_mean": .002})
        with self.assertRaisesRegex(RuntimeError, "original lighting colors"):
            check_correction("mixed-light", {"delta_ab_mean": .009})


class CaseReportingTests(unittest.TestCase):
    def test_failed_warm_analysis_keeps_the_failed_case_and_cli_receipts(self):
        replies = [{"current_revision": "original"}, {"id": "installation"}, {"id": "analysis"}]
        commands = [CompletedProcess([], 0, json.dumps({"schema_version": 1, "status": "ok", "result": {"kind": "test", "data": reply}}), "") for reply in replies]
        commands.append(CompletedProcess([], 1, '{"schema_version":1,"status":"error","error":{"code":"inference","message":"worker failed"}}', ""))

        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            vision = dict.fromkeys(("worker", "models", "litert", "onnx", "mediapipe"), temporary)
            source = Source(root, "portrait.jpg", Path("openretouch"), {}, vision)
            source.imported = {"id": "photo-id"}
            source.photo = "photo"
            source.before = "original"

            case = CASES["mask-lips"]
            result = case_record(case)
            with patch("benchlib.subprocess.run", side_effect=commands), redirect_stderr(StringIO()):
                run_case(source, "mask-lips", case, root, result,
                         Namespace(mask_refinement="guided", semantic_edits=False))

            self.assertEqual(result["status"], "failed")
            self.assertEqual(result["error"]["code"], "inference")
            self.assertIsNone(source.analysis)
            self.assertEqual([Path(p).name for p in result["receipts"]], [
                "001-show-photo.json", "002-vision-install.json", "003-semantic-cold.json", "004-semantic-warm.json",
            ])
            receipts = [json.loads((root / path).read_text()) for path in result["receipts"]]
            self.assertEqual(receipts, [json.loads(command.stdout) for command in commands])
            self.assertEqual(json.loads((root / "cases/mask-lips/case.json").read_text()), result)


class ProtectionTests(unittest.TestCase):
    def test_each_declared_mask_must_cover_pixels_even_if_the_union_is_nonempty(self):
        empty = np.array([[0, 32767]], dtype=np.uint16)
        covered = np.array([[0, 32768]], dtype=np.uint16)
        source = Mock()
        source.mask_pixels.side_effect = [empty, covered]
        metrics = {}
        result = sample_protections(source, ["empty-mask", "covered-mask"], [0, 0, 2, 1], Path("."), metrics)
        np.testing.assert_array_equal(result, [[False, True]])
        self.assertEqual(metrics["protected_mask_1_sample_pixels"]["status"], "fail")
        self.assertEqual(metrics["protected_mask_2_sample_pixels"]["status"], "pass")
