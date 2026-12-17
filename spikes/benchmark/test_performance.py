"""Regression tests for mandatory phases and verified replay artifacts."""

from concurrent.futures import Future
import ctypes
import json
import os
import signal
import socket
import subprocess
from time import monotonic, sleep
from threading import Event
from pathlib import Path
import sys
import tempfile
import unittest
from unittest.mock import patch

from PIL import Image, ImageCms

from validate_performance import (Replay, cancel_and_recover, contact_panel_digest, output_mismatches,
                                  run_portrait, running_job, verify_revision, wait_for_exit)


def exited_without_reaping(pid):
    """Check waitid's exit notification without consuming wait4's status."""
    flags = os.WEXITED | os.WNOWAIT | os.WNOHANG
    if hasattr(os, "waitid"):
        return os.waitid(os.P_PID, pid, flags) is not None
    # CPython on macOS does not expose waitid, although libc provides it.
    # siginfo_t starts with si_signo on Darwin; zero denotes no notification.
    info = ctypes.create_string_buffer(256)
    waitid = ctypes.CDLL(None, use_errno=True).waitid
    waitid.argtypes = [ctypes.c_int, ctypes.c_uint, ctypes.c_void_p, ctypes.c_int]
    waitid.restype = ctypes.c_int
    if waitid(os.P_PID, pid, info, flags) != 0:
        error = ctypes.get_errno()
        raise OSError(error, os.strerror(error))
    return ctypes.cast(info, ctypes.POINTER(ctypes.c_int)).contents.value == signal.SIGCHLD


def await_exited(pid, observe=exited_without_reaping, pause=sleep, clock=monotonic):
    # NOTE_EXIT can precede waitid visibility on Darwin. The fixture needs
    # the waitable state itself, without consuming the status owned by Replay.
    deadline = clock() + 30
    while not observe(pid):
        remaining = deadline - clock()
        if remaining <= 0:
            raise AssertionError(f"child {pid} never became waitable")
        pause(min(0.01, remaining))


PHOTO = {"id": "11111111-1111-4111-8111-111111111111", "short_id": "photo",
         "initial_revision": "22222222-2222-4222-8222-222222222222",
         "current_revision": "22222222-2222-4222-8222-222222222222"}
REVISION = "33333333-3333-4333-8333-333333333333"
OP = "44444444-4444-4444-8444-444444444444"


def revision(revision_id, parent, ids, strength):
    return {"id": revision_id, "photo_id": PHOTO["id"], "parent_id": parent, "graph": {
        "operations": [{"id": operation, "enabled": True, "strength": strength} for operation in ids],
    }}


class ReplayFixture(unittest.TestCase):
    def setUp(self):
        temporary = tempfile.TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        self.directory = Path(temporary.name)
        self.source = self.directory / "source.jpg"


class ProcessReplayTests(ReplayFixture):
    integration = True

    def executable(self, body):
        executable = self.directory / "cli"
        executable.write_text(f"#!{sys.executable}\n" + body)
        executable.chmod(0o700)
        return executable

    def run_failure(self, body, expected, exception=RuntimeError, timeout=30):
        replay = Replay(self.executable(body), self.directory / "run", timeout)
        with self.assertRaisesRegex(exception, expected):
            replay.call("first", "doctor")
        return json.loads((replay.directory / "measurements.json").read_text())["first"]

    def test_malformed_json_does_not_pass_a_successful_exit(self):
        event = self.run_failure("print('not a receipt')\n", "malformed JSON", ValueError)
        self.assertEqual(event["exit_status"], 0)
        self.assertEqual(event["status"], "failed")

    def test_expiration_and_wait_error_reap_blocked_worker(self):
        for mode in ("expired", "observer-error", "exited-leader"):
            fail = mode != "expired"
            exited = mode == "exited-leader"
            with self.subTest(mode=mode), socket.socket() as listener:
                listener.bind(("127.0.0.1", 0))
                listener.listen()
                listener.settimeout(30)
                # Killing only the leader would leave the descendant socket open.
                body = ("import os, socket, sys\n"
                        f"if os.fork():\n    {'pass' if exited else 'os.wait()'}\n    sys.exit()\n"
                        f"s = socket.create_connection({listener.getsockname()!r})\n"
                        "s.sendall(b'R')\ns.recv(1)\n")
                pids, connections = [], []

                def deadline(pid, timeout):
                    pids.append(pid)
                    conn, _ = listener.accept()
                    connections.append(conn)
                    self.addCleanup(conn.close)
                    conn.settimeout(30)
                    self.assertEqual(conn.recv(1), b'R', "worker did not announce readiness")
                    if exited:
                        await_exited(pid)
                    if fail:
                        raise RuntimeError("wait failed")
                    return False

                replay = Replay(self.executable(body), self.directory / mode)
                with patch("validate_performance.wait_for_exit", side_effect=deadline), self.assertRaisesRegex(
                        RuntimeError if fail else TimeoutError, "wait failed" if fail else "exceeded"):
                    replay.call("blocked", "doctor")
                event = json.loads((replay.directory / "measurements.json").read_text())["blocked"]
                self.assertEqual(event["status"], "failed")
                self.assertEqual(event["exit_status"], 0 if exited else -signal.SIGKILL)
                self.assertEqual(connections[0].recv(1), b"", "group descendant still alive")
                with self.assertRaises(ChildProcessError):
                    os.waitpid(pids[0], os.WNOHANG)

    def test_completed_child_wins_race_with_expiration(self):
        receipt = {"schema_version": 1, "status": "ok", "result": {"kind": "info", "data": "done"}}
        replay = Replay(self.executable(f"print({json.dumps(receipt)!r})"), self.directory / "run")

        def deadline(pid, timeout):
            await_exited(pid)
            return False  # Deadline indication arrives after the child has exited.

        with patch("validate_performance.wait_for_exit", side_effect=deadline):
            self.assertEqual(replay.call("completed", "doctor"), "done")
        self.assertEqual(replay.events["completed"]["exit_status"], 0)
        self.assertEqual(replay.events["completed"]["status"], "evaluated")

    def test_registration_after_exit(self):
        replay = receipt = {"schema_version": 1, "status": "ok", "result": {"kind": "info", "data": "done"}}
        replay = Replay(self.executable(f"print({json.dumps(receipt)!r})"), self.directory / "run")

        def register_late(pid, timeout):
            await_exited(pid)
            return wait_for_exit(pid, timeout)

        with patch("validate_performance.wait_for_exit", side_effect=register_late):
            self.assertEqual(replay.call("late", "doctor"), "done")
        self.assertEqual(replay.events["late"]["exit_status"], 0)

    def test_signal_interruption_is_not_expiration(self):
        event = self.run_failure("import os, signal\nos.kill(os.getpid(), signal.SIGTERM)\n",
                                 "interrupted by signal")
        self.assertEqual(event["status"], "failed")
        self.assertEqual(event["exit_status"], -signal.SIGTERM)


class ReplayTests(ReplayFixture):
    def test_await_exited_handles_delayed_wait_status(self):
        observations = iter((False, False, True))
        pauses = []
        await_exited(123, lambda pid: next(observations), pauses.append, clock=lambda: sum(pauses))
        self.assertEqual(len(pauses), 2)
        self.assertEqual(list(observations), [])

    def test_cache_is_owned_by_each_replay(self):
        sentinel = self.directory / "inherited" / "cache-v1" / "entry"
        sentinel.parent.mkdir(parents=True)
        sentinel.write_bytes(b"keep")
        with patch.dict(os.environ, OPENRETOUCH_CACHE_DIR=str(sentinel.parent.parent)):
            a, b = (Replay("unused", self.directory / name) for name in ("a", "b"))
        for replay, data in ((a, b"abc"), (b, b"1234")):
            entry = Path(replay.env["OPENRETOUCH_CACHE_DIR"]) / "cache-v1" / "entry"
            entry.parent.mkdir(parents=True)
            entry.write_bytes(data)
            self.assertEqual(replay.cache_bytes()["cache-v1"], len(data))
        legacy = a.project / "cache-v1" / "legacy"
        legacy.parent.mkdir(parents=True)
        legacy.write_bytes(b"old")
        self.assertEqual(a.cache_bytes()["cache-v1"], 6)
        a.cold()
        self.assertFalse(legacy.exists())
        self.assertEqual(sum(a.cache_bytes().values()), 0)
        self.assertEqual(sum(b.cache_bytes().values()), 4)
        self.assertEqual(sentinel.read_bytes(), b"keep")

    def test_job_lookup_failure_and_premature_completion(self):
        replay = Replay("unused", self.directory / "run")
        future = Future()
        error = {"schema_version": 1, "status": "error", "error": {"code": "io", "message": "lookup"}}
        with patch("validate_performance.subprocess.run", return_value=subprocess.CompletedProcess(
                [], 1, json.dumps(error))) as lookup:
            with self.assertRaisesRegex(RuntimeError, "could not find.*lookup"):
                running_job(replay, self.source, future)
            future.set_result(None)
            with self.assertRaisesRegex(RuntimeError, "finished before cancellation"):
                running_job(replay, self.source, future)
            lookup.assert_called_once()

    def test_late_lookup_exhausts_budget(self):
        replay = Replay("unused", self.directory / "run")
        empty = {"schema_version": 1, "status": "ok", "result": {"kind": "jobs", "data": {"items": []}}}
        replies = [subprocess.CompletedProcess([], 0, json.dumps(empty)), subprocess.TimeoutExpired([], 1)]
        with (patch("validate_performance.perf_counter", side_effect=[0, 0, 9]),
              patch("validate_performance.wait"),
              patch("validate_performance.subprocess.run", side_effect=replies) as lookup,
              self.assertRaisesRegex(TimeoutError, "source.jpg after 2 job lookups")):
            running_job(replay, self.source, Future())
        self.assertEqual(lookup.call_args.kwargs["timeout"], 1)

    def test_cancel_matching_visible_job_and_retry(self):
        replay = Replay("unused", self.directory / "run")
        path = replay.directory / "interrupted.png"
        canceled = Event()
        job = {"id": "ours", "attempt": 1, "plan": {"path": str(path)}, "status": "running"}
        other = job | {"id": "other", "plan": {"path": "elsewhere"}}
        replies = [subprocess.CompletedProcess([], 0, json.dumps({"schema_version": 1, "status": "ok",
                   "result": {"kind": "jobs", "data": {"items": items}}}))
                   for items in ([other, job | {"status": "queued"}], [other, job])]

        def call(owner, phase, *args, **kwargs):
            owner.events[phase] = {"status": "evaluated"}
            if phase == "cancel-render":
                self.assertTrue(canceled.wait(30), "no cancellation received")
                owner.events[phase]["receipt"] = "render.json"
                return {"job_id": "ours"}
            if phase == "cancel-request":
                self.assertEqual(args, ("jobs", "cancel", "ours"))
                canceled.set()
                return job | {"status": "canceled"}
            self.assertEqual(args, ("jobs", "retry", "ours"))
            self.assertFalse(path.exists())
            profile = ImageCms.ImageCmsProfile(ImageCms.createProfile("sRGB"))
            Image.new("RGB", (2, 2)).save(path, icc_profile=profile.tobytes())
            return job | {"attempt": 2, "status": "succeeded", "artifact": {
                "path": str(path), "width": 2, "height": 2, "icc_blake3": "a" * 64}}

        with patch.object(Replay, "call", call), patch("validate_performance.subprocess.run", side_effect=replies):
            cancel_and_recover(replay, PHOTO, REVISION)
        self.assertEqual(replay.events["cancel-render"]["job_lookup_commands"], 2)
        self.assertGreater(replay.events["cancel-retry"]["artifact_bytes"], 0)

    def test_invalid_artifact_fails_despite_success_receipt(self):
        for defect, icc, contents, message in (
            ("missing image", False, None, "No such file"),
            ("malformed image", False, b"invalid image", "cannot identify image"),
            ("missing profile", True, None, "missing its embedded profile"),
            ("malformed profile", True, b"invalid ICC", "invalid embedded profile"),
        ):
            with self.subTest(defect=defect):
                replay = Replay("unused", self.directory / defect)
                path = replay.directory / ("icc.tif" if icc else "image.png")
                artifact = {"path": str(path), "width": 2, "height": 2}
                if icc:
                    Image.new("RGB", (2, 2)).save(path, icc_profile=contents)
                    artifact["icc_blake3"] = "a" * 64
                elif contents is not None:
                    path.write_bytes(contents)
                target = {"photo_id": PHOTO["id"], "revision_id": REVISION}
                job = {"status": "succeeded", "artifact": artifact, "plan": {"kind": {"target": target}}}
                replay.events["export"] = {"status": "evaluated"}
                with patch.object(replay, "call", return_value=job), self.assertRaisesRegex(RuntimeError, message):
                    replay.output("export", ("export",), PHOTO, REVISION, path, icc=icc)
                self.assertEqual(replay.events["export"]["status"], "failed")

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
