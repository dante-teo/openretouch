"""Regression tests for mandatory phases and verified replay artifacts."""

import json
from pathlib import Path
import sys
import tempfile
import unittest
from unittest.mock import patch

from PIL import Image

from validate_performance import Replay, contact_panel_digest, output_mismatches, run_portrait, verify_revision


PHOTO = {"id": "11111111-1111-4111-8111-111111111111", "short_id": "photo",
         "initial_revision": "22222222-2222-4222-8222-222222222222",
         "current_revision": "22222222-2222-4222-8222-222222222222"}
REVISION = "33333333-3333-4333-8333-333333333333"
OP = "44444444-4444-4444-8444-444444444444"


def revision(revision_id, parent, ids, strength):
    return {"id": revision_id, "photo_id": PHOTO["id"], "parent_id": parent, "graph": {
        "operations": [{"id": operation, "enabled": True, "strength": strength} for operation in ids],
    }}


class ReplayTests(unittest.TestCase):
    def setUp(self):
        temporary = tempfile.TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        self.directory = Path(temporary.name)
        self.source = self.directory / "source.jpg"

    def executable(self, body):
        executable = self.directory / "cli"
        executable.write_text(f"#!{sys.executable}\n" + body)
        executable.chmod(0o700)
        return executable

    def run_failure(self, body, expected, exception=RuntimeError, timeout=5):
        replay = Replay(self.executable(body), self.directory / "run", timeout)
        with self.assertRaisesRegex(exception, expected):
            replay.call("first", "doctor")
        return json.loads((replay.directory / "measurements.json").read_text())["first"]

    def test_malformed_json_does_not_pass_a_successful_exit(self):
        event = self.run_failure("print('not a receipt')\n", "malformed JSON", ValueError)
        self.assertEqual(event["exit_status"], 0)
        self.assertEqual(event["status"], "failed")

    def test_timeout_and_signal_interruption_are_failed_phases(self):
        timed = self.run_failure("import time\ntime.sleep(100)\n", "exceeded", TimeoutError, .1)
        self.assertLess(timed["wall_seconds"], 5)
        self.assertEqual(timed["status"], "failed")
        with tempfile.TemporaryDirectory() as directory:
            self.directory = Path(directory)
            event = self.run_failure("import os, signal\nos.kill(os.getpid(), signal.SIGTERM)\n",
                                     "interrupted by signal")
        self.assertEqual(event["status"], "failed")
        self.assertLess(event["exit_status"], 0)

    def test_invalid_output_fails_despite_success_receipt(self):
        for contents in (None, b"invalid image"):
            with self.subTest(contents=contents):
                replay = Replay("unused", self.directory / str(contents))
                path = replay.directory / "image.png"
                if contents:
                    path.write_bytes(contents)
                job = {"status": "succeeded", "artifact": {"path": str(path), "width": 2, "height": 2},
                       "plan": {"kind": {"target": {"photo_id": PHOTO["id"], "revision_id": REVISION}}}}
                replay.events["image"] = {"status": "evaluated"}
                with patch.object(replay, "call", return_value=job), self.assertRaises(RuntimeError):
                    replay.output("image", ("export",), PHOTO, REVISION, path)
                self.assertEqual(replay.events["image"]["status"], "failed")

    def test_icc_output_requires_valid_embedded_profile(self):
        for embedded in (None, b"invalid ICC"):
            with self.subTest(embedded=embedded):
                replay = Replay("unused", self.directory / str(embedded))
                path = replay.directory / "icc.tif"
                Image.new("RGB", (2, 2)).save(path, icc_profile=embedded)
                job = {"status": "succeeded",
                       "artifact": {
                           "path": str(path), "width": 2, "height": 2, "icc_blake3": "a" * 64,
                       },
                       "plan": {"kind": {"target": {"photo_id": PHOTO["id"], "revision_id": REVISION}}}}
                replay.events["full-icc"] = {"status": "evaluated"}
                with patch.object(replay, "call", return_value=job), self.assertRaisesRegex(RuntimeError, "profile"):
                    replay.output("full-icc", ("export",), PHOTO, REVISION, path, icc=True)
                self.assertEqual(replay.events["full-icc"]["status"], "failed")

    def test_contact_parity_uses_mapped_pixels_rather_than_per_project_caption(self):
        artifact = {"mappings": [{"artifact": {"x": 1, "y": 0, "width": 2, "height": 2}}]}
        first = self.directory / "first.png"
        second = self.directory / "second.png"
        image = Image.new("RGB", (4, 3))
        image.save(first)
        image.putpixel((1, 2), (255, 255, 255))
        image.save(second)
        a, b = (contact_panel_digest(path, artifact) for path in (first, second))
        before = [{"index": 1, "events": {"contact": {"sha256": "first", "panel_sha256": a}}}]
        after = [{"index": 1, "events": {"contact": {"sha256": "second", "panel_sha256": b}}}]
        self.assertEqual(output_mismatches(before, after), [])
        image.putpixel((1, 1), (255, 255, 255))
        image.save(second)
        after[0]["events"]["contact"]["panel_sha256"] = contact_panel_digest(second, artifact)
        self.assertEqual(output_mismatches(before, after)[0]["phase"], "contact")

    def test_bad_strength_receipt_cannot_validate_previous_revision(self):
        replay = Replay("unused", self.directory / "edit")
        replay.events["edit-1"] = {"status": "evaluated"}
        previous = revision(REVISION, PHOTO["initial_revision"], [OP], 1.0)
        with self.assertRaisesRegex(RuntimeError, "intended edit"):
            verify_revision(replay, "edit-1", PHOTO, REVISION, previous, [OP], .8)
        self.assertEqual(replay.events["edit-1"]["status"], "failed")

    def test_failed_edit_or_icc_command_stops_dependent_phases(self):
        for failed in ("edit-1", "full-icc"):
            with self.subTest(failed=failed):
                replay = Replay("unused", self.directory / failed)
                seen = []
                operations, current = [], PHOTO["initial_revision"]

                def call(phase, *args, **kwargs):
                    seen.append(phase)
                    if phase == failed:
                        raise RuntimeError("command failed")
                    if phase == "import":
                        return [PHOTO]

                def add(phase, *args, **kwargs):
                    nonlocal current
                    previous = current
                    operations.append(f"44444444-4444-4444-8444-44444444444{len(operations)}")
                    current = f"33333333-3333-4333-8333-33333333333{len(operations)}"
                    return revision(current, previous, operations, 1.0)

                def output(phase, *args, **kwargs):
                    call(phase)
                    replay.events[phase] = {"sha256": "artifact"}

                with (patch.object(replay, "call", side_effect=call),
                      patch.object(replay, "request", side_effect=add),
                      patch.object(replay, "export", side_effect=output),
                      patch.object(replay, "roi", side_effect=output),
                      self.assertRaisesRegex(RuntimeError, "command failed")):
                    run_portrait(replay, self.source, (0, 0, 2, 2))
                self.assertEqual(seen[-1], failed)
                self.assertNotIn("edit-1-roi", seen)
