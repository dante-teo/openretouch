#!/usr/bin/env python3
"""Package a verified native OpenRetouch release build and its license files."""

import argparse
import json
import platform
import shutil
import subprocess
import tarfile
import tempfile
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
DISTRIBUTION_FILES = ("Cargo.lock", "LICENSE", "THIRD_PARTY_NOTICES.md")
HOMEBREW_DIRS = ("examples", "spikes")
SUPPORT_FILES = (
    "examples/compound-portrait.zh-CN.md",
    "examples/nmkd-upscale.md",
    "examples/upscale.md",
    "examples/upscale-editor.html",
    "examples/setup-seedvr2.sh",
    "spikes/vision/convert-nmkd.py",
)


def collect_licenses(packages, destination):
    for package in packages:
        if package["source"] is None:
            continue
        root = Path(package["manifest_path"]).parent
        target = destination / f'{package["name"]}-{package["version"]}'
        legal_files = {
            path for path in root.rglob("*")
            if path.is_file()
            and path.name.upper().startswith(("LICENSE", "LICENCE", "COPYING", "COPYRIGHT", "NOTICE", "UNLICENSE"))
        }
        if package["license_file"]:
            legal_files.add(root / package["license_file"])
        for path in sorted(legal_files):
            output = target / path.relative_to(root)
            output.parent.mkdir(parents=True, exist_ok=True)
            shutil.copy2(path, output)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--binary", type=Path, required=True)
    parser.add_argument("--upscale-worker", type=Path, required=True)
    parser.add_argument("--output", type=Path, required=True)
    args = parser.parse_args()
    system = {
        ("Darwin", "arm64"): "macos-arm64",
        ("Linux", "x86_64"): "linux-x86_64",
    }.get((platform.system(), platform.machine()))
    if system is None:
        parser.error("expected an Apple Silicon or Linux x86-64 host")
    metadata = json.loads(subprocess.check_output(
        ["cargo", "metadata", "--locked", "--format-version", "1"], cwd=ROOT
    ))
    worker_metadata = json.loads(subprocess.check_output(
        ["cargo", "metadata", "--locked", "--format-version", "1", "--no-default-features",
         "--manifest-path", "crates/vision/Cargo.toml"], cwd=ROOT
    ))
    cli, = [p for p in metadata["packages"] if p["name"] == "openretouch" and p["source"] is None]
    version = cli["version"]
    binary = args.binary.resolve(strict=True)
    installed_version = subprocess.check_output([binary, "--version"], text=True).strip()
    if installed_version != f"openretouch {version}":
        parser.error(f"expected openretouch {version}, got {installed_version!r}")

    args.output.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory() as temp:
        staging = Path(temp)
        shutil.copy2(binary, staging / "openretouch")
        shutil.copy2(args.upscale_worker.resolve(strict=True), staging / "openretouch-upscale")
        for name in SUPPORT_FILES:
            destination = staging / name
            destination.parent.mkdir(parents=True, exist_ok=True)
            shutil.copy2(ROOT / name, destination)
        for name in DISTRIBUTION_FILES:
            shutil.copy2(ROOT / name, staging / name)
        collect_licenses(metadata["packages"], staging / "licenses")
        collect_licenses(worker_metadata["packages"], staging / "licenses")
        for flavor in (system, f"{system}-homebrew") if system == "macos-arm64" else (system,):
            if flavor.endswith("-homebrew"):
                for name in HOMEBREW_DIRS:
                    shutil.copytree(ROOT / name, staging / name, dirs_exist_ok=True,
                                    ignore=shutil.ignore_patterns("__pycache__"))
            archive = args.output / f"openretouch-{version}-{flavor}.tar.gz"
            with tarfile.open(archive, "x:gz") as tar:
                for path in sorted(staging.iterdir()):
                    tar.add(path, arcname=path.name)
            print(archive)


if __name__ == "__main__":
    main()
