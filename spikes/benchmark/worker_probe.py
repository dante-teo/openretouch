"""Private readiness and exit signals for process-group fixtures."""
from contextlib import contextmanager
import os
import select


@contextmanager
def worker_probe(path):
    os.mkfifo(path, 0o600)
    with os.fdopen(os.open(path, os.O_RDONLY | os.O_NONBLOCK), 'rb', buffering=0) as reader:
        with path.open('wb') as guard:
            def receive():
                if not select.select([reader], [], [], 30)[0]:
                    raise AssertionError('worker did not signal readiness or exit')
                data = reader.read(4096)
                guard.close()
                return data

            yield receive
