#!/usr/bin/env python3
"""Run portable workflow examples against the built CLI and check their artifacts."""

import argparse
import json
import os
from pathlib import Path
import subprocess
import tempfile

from PIL import Image


ROOT = Path(__file__).resolve().parents[1]


def run(args, directory, env):
    return subprocess.check_output(args, cwd=directory, env=env)


def selection(directory, photo, binary, env):
    output = directory / "local selection"
    run([ROOT / "examples/selection-workflow.sh", photo, output], directory, env)
    project = output / "selection.json"
    imported = json.loads((output / "photo.json").read_text())["result"]["data"][0]

    def render(revision, filename):
        path = output / filename
        run([binary, "--project", project, "export", imported["short_id"],
             "--revision", revision, "-o", path], directory, env)
        with Image.open(path) as image:
            return image.convert("RGB")

    original = render("original", "original-check.png")
    current = render("current", "current-check.png")
    assert original.size == current.size == (72, 48)
    assert original.getpixel((36, 24)) == current.getpixel((36, 24)), "hard protection changed"
    assert original.getpixel((0, 0)) == current.getpixel((0, 0)), "outside support changed"
    assert all(
        after > before
        for before, after in zip(original.getpixel((21, 24)), current.getpixel((21, 24)), strict=True)
    ), "selected pixels did not brighten"
    for name in ("effective.png", "compare.png"):
        with Image.open(output / name) as evidence:
            evidence.verify()



# Change a successful receipt while leaving the real edit ID usable. This makes
# an example that accepts the wrong operation render evidence and fail the test.
RECEIPT_PROXY = """#!/usr/bin/env python3
import json
import os
from pathlib import Path
import subprocess
import sys

args = sys.argv[1:]
result = subprocess.run([os.environ["OPENRETOUCH_TEST_BINARY"], *args],
                        stdout=subprocess.PIPE, check=False)
stdout = result.stdout
if "op" in args and args[args.index("op")+1] == "apply" and result.returncode == 0:
    document = json.loads(stdout)
    data = document["result"]["data"]
    photo = data["photos"][0]
    mode = os.environ["OPENRETOUCH_TEST_RECEIPT"]
    if mode == "photo":
        photo["short_id"] = "unexpected"
    elif mode == "revision":
        photo["previous_revision"] = "00000000-0000-0000-0000-000000000000"
    elif mode == "step":
        photo["steps"][2]["name"] = "unexpected"
    elif mode == "failed":
        data["failed_steps"] = 1
    stdout = json.dumps(document).encode()
if "effective" in args or ("inspect" in args and "operation" in args):
    Path(os.environ["OPENRETOUCH_TEST_EVIDENCE_STARTED"]).touch()
sys.stdout.buffer.write(stdout)
sys.exit(result.returncode)
"""


def reject_wrong_receipts(directory, photo, binary, env):
    shims = directory / "shims"
    shims.mkdir()
    cli = shims / "openretouch"
    cli.write_text(RECEIPT_PROXY)
    cli.chmod(0o755)
    evidence_started = directory / "evidence-started"
    env = {**env, "PATH": f"{shims}{os.pathsep}{env['PATH']}",
           "OPENRETOUCH_TEST_BINARY": str(binary),
           "OPENRETOUCH_TEST_EVIDENCE_STARTED": str(evidence_started)}
    for field in ("photo", "revision", "step", "failed"):
        output = directory / f"invalid {field} receipt"
        result = subprocess.run(
            [ROOT / "examples/selection-workflow.sh", photo, output],
            cwd=directory, env={**env, "OPENRETOUCH_TEST_RECEIPT": field},
            stdout=subprocess.PIPE, stderr=subprocess.PIPE, check=False,
        )
        assert result.returncode != 0, f"example accepted an invalid {field} receipt"
        assert b"The receipt does not confirm" in result.stderr, result.stderr.decode()
        assert not evidence_started.exists(), f"inspection started after an invalid {field} receipt"
        assert (output / "edit.json").is_file(), "receipt was not retained for inspection"


def delivery(directory, photo, binary, env):
    output = directory / "batch delivery"
    second = directory / "second photo.png"
    with Image.open(photo) as first:
        first.transpose(Image.Transpose.FLIP_LEFT_RIGHT).save(second)
    restored = run([ROOT / "examples/batch-delivery.sh", output, photo, second], directory, env)
    assert json.loads(restored)["status"] == "ok"
    outputs = list((output / "outputs").iterdir())
    assert len(outputs) == 10
    for path in outputs:
        with Image.open(path) as image:
            image.verify()
    validated = run([binary, "--project", output / "reopened.json", "--json",
                     "project", "validate"], directory, env)
    assert json.loads(validated)["status"] == "ok"


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary", type=Path)
    args = parser.parse_args()
    binary = args.binary.resolve(strict=True)
    env = {**os.environ, "PATH": f"{binary.parent}{os.pathsep}{os.environ['PATH']}",
           "OPENRETOUCH_CACHE_MIB": "0", "RAYON_NUM_THREADS": "2"}
    with tempfile.TemporaryDirectory(prefix="openretouch-examples-") as temporary:
        directory = Path(temporary)
        env["OPENRETOUCH_CACHE_DIR"] = str(directory / "cache")
        photo = directory / "original photo.png"
        image = Image.new("RGB", (72, 48))
        image.putdata([(70 + x, 65 + y, 60 + (x + y) // 2)
                       for y in range(image.height) for x in range(image.width)])
        image.save(photo)
        source_bytes = photo.read_bytes()
        run([ROOT / "examples/workflow.sh", photo, directory / "basic workflow"], directory, env)
        selection(directory, photo, binary, env)
        reject_wrong_receipts(directory, photo, binary, env)
        delivery(directory, photo, binary, env)
        assert photo.read_bytes() == source_bytes, "the original photo was modified"


if __name__ == "__main__":
    main()
