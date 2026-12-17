"""Resource ownership regressions for the portable example checker."""
import os
from pathlib import Path
import runpy
import shutil
import signal
import socket
import subprocess
import sys
import tempfile
import unittest
from unittest.mock import patch


CHECKER = Path(__file__).resolve().parents[1] / 'check-examples.py'


class ExampleCheckerTests(unittest.TestCase):
    integration = True

    def test_timeout_drains_diagnostic_tails(self):
        invoke = runpy.run_path(str(CHECKER))['invoke']
        communicate = subprocess.Popen.communicate

        def controlled(process, timeout=None):
            if timeout is None:
                return communicate(process)
            # Use the actual pipe-readiness signal rather than racing startup.
            import select
            self.assertTrue(select.select([process.stderr], [], [], 30)[0], 'worker not ready')
            raise subprocess.TimeoutExpired(process.args, timeout)

        script = ('import os, signal; os.write(1, b"old-output" + b"x"*2200 + b"OUT"); '
                  'os.write(2, b"ERR"); signal.pause()')
        with patch.object(subprocess.Popen, 'communicate', controlled):
            with self.assertRaises(RuntimeError) as failure:
                invoke([sys.executable, '-c', script], None, os.environ)
        message = str(failure.exception)
        self.assertIn('180 seconds', message)
        self.assertTrue(message.endswith('OUT\nstderr tail: ERR'))
        self.assertNotIn('old-output', message.split('stdout tail: ')[1])

    def test_term_releases_workflow_descendants_and_private_cache(self):
        # Stand in for the first workflow, including its own child process.
        child = ('import os,signal,socket,sys; s=socket.socket(); '
                 's.connect(("127.0.0.1",int(sys.argv[1]))); s.sendall(os.environ["OPENRETOUCH_CACHE_DIR"].encode()'
                 '+b"\\n"); s.recv(1)')
        with tempfile.TemporaryDirectory() as tmp, socket.socket() as listener:
            work = Path(tmp).resolve()
            listener.bind(('127.0.0.1', 0))
            address = str(listener.getsockname()[1])
            listener.listen()
            listener.settimeout(30)
            checker_path = work / 'spikes' / CHECKER.name
            checker_path.parent.mkdir()
            shutil.copyfile(CHECKER, checker_path)
            workflow = work / 'examples' / 'workflow.sh'
            workflow.parent.mkdir()
            workflow.write_text('#!/bin/sh\npython3 -c "$PROBE_CHILD" "$PROBE_PORT"\nwait\n')
            workflow.chmod(0o755)
            env = {**os.environ, 'TMPDIR': tmp, 'OPENRETOUCH_CACHE_DIR': '/dev/null',
                   'PROBE_CHILD': child, 'PROBE_PORT': address}
            with subprocess.Popen([sys.executable, checker_path, sys.executable], env=env,
                                  start_new_session=True) as checker:
                try:
                    connection, _ = listener.accept()
                    with connection, connection.makefile('rb') as stream:
                        connection.settimeout(30)
                        cache = Path(os.fsdecode(stream.readline().rstrip(b'\n')))
                        self.assertEqual(cache.parent.parent.resolve(strict=True), work)
                        self.assertTrue(cache.parent.is_dir())
                        os.killpg(checker.pid, signal.SIGTERM)
                        self.assertEqual(checker.wait(timeout=30), 128 + signal.SIGTERM)
                        self.assertEqual(stream.read(1), b'', 'workflow descendant still connected')
                        self.assertFalse(cache.parent.exists())
                finally:
                    if checker.poll() is None:
                        checker.terminate()
                        checker.wait(timeout=30)
