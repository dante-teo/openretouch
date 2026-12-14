# Development and releases

## Unit and integration tests

[Core validation](../.github/workflows/validation.yml) runs one Linux job on
pull requests and pushes to `main`. Changes confined to Markdown or `docs/`
skip automatic validation. A newer run cancels an older one for the same
pull request or branch. To test a branch before opening a pull request,
run **Core validation** manually in GitHub Actions.

For Mac coverage, run the same tests from the repository root with stable
Rust and Python 3.12. The second Cargo command tests the upscaler in its
separate workspace without downloading the optional vision models.

```bash
cargo test --workspace --locked --tests
CARGO_TARGET_DIR="$PWD/target" cargo test --manifest-path crates/vision/Cargo.toml \
  --no-default-features --bin openretouch-upscale --locked
python3 -m venv target/test-env
source target/test-env/bin/activate
python3 -m pip install -r spikes/benchmark/requirements.txt
python3 -m unittest discover -s spikes/benchmark -p 'test_*.py'
```

## Release archives

1. Check that **Core validation** passed for the revision you intend to ship.
   Packaging runs independently and does not repeat the tests.
2. In GitHub Actions, select [Release archives](../.github/workflows/release-build.yml)
   → **Run workflow** and choose the release branch or tag. Pushing a tag
   alone does not start a build.
3. Download the artifacts and inspect them before publishing. The workflow
   builds the two platforms in parallel and does not publish a GitHub release.

| Artifact | Contents |
| --- | --- |
| `linux-x86_64` | Linux standalone archive |
| `macos-arm64` | Apple Silicon standalone and Homebrew archives |

### Build locally

Run `bash spikes/build-release.sh` in a Git checkout on the target platform.
On macOS, install Xcode command line tools for ad hoc signing. The script
writes to `target/dist` and refuses to overwrite an existing archive.
To rebuild the same version, pass a fresh directory as the first argument.

### Check the contents before publishing

The standalone archives include only the [listed support files](../spikes/package-release.py)
from `examples/` and `spikes/`. The Homebrew archive includes **every Git-tracked
file** in those directories, including newly staged files and unstaged
edits to tracked files. Untracked and ignored files are excluded. Packaging rejects
symlinks in the selected support paths.

Keep private photos and projects outside those directories. For a local build,
review both staged and unstaged changes and list the actual archive contents.

```bash
git status --short -- examples/ spikes/
git diff HEAD --stat -- examples/ spikes/
for archive in target/dist/*.tar.gz; do
  echo "$archive"
  tar -tzf "$archive"
done
```

Extract each archive into its own empty directory on the target platform.
From there, run `./openretouch --version` and `./openretouch --json doctor`.
Confirm the expected version and check that `openretouch-upscale` is executable.

## Diagnose a slow run

Check the job steps before comparing total run times. If no runner was assigned
and no steps started, the job spent its time waiting for a runner. For a release
that started, **Build and package native binaries** reports the elapsed time
for each Cargo build and the whole packaging script.

Tests and releases use separate Rust caches for each platform and compiler
version. When a lockfile changes, Cargo can still reuse unchanged dependencies
from a previous cache. Check the cache step and the crates listed as
`Compiling` before attributing a slow test command to test execution.

## Optional local checks

For changes to examples or documentation, use the Python environment from
the test instructions above.

```bash
python3 spikes/check-doc-links.py
cargo build --workspace --locked
python3 spikes/check-examples.py target/debug/openretouch
```

The following checks download public fixtures or models. Use fresh output directories for repeat runs.
For photo and vision checks, activate the Python environment above and install
ImageMagick. Build the CLI with `cargo build --workspace --release --locked`.

### Photographic checks

```bash
python3 spikes/benchmark/benchmark.py run --required-suite core \
  --cli target/release/openretouch \
  --fixtures target/photographic-fixtures --fetch \
  --output target/photographic-qualification
```

### Apple Silicon vision

```bash
python3 -m pip install 'mediapipe==0.10.35' 'onnxruntime==1.24.4'
bash spikes/vision/fetch-models.sh target/vision-models
export LITERT_NO_DOWNLOAD=1 LITERT_LIB_DIR="$PWD/target/vision-models/litert"
cargo build --manifest-path crates/vision/Cargo.toml --release --locked
cargo test --manifest-path crates/vision/Cargo.toml --locked
python3 - <<'PY'
import json
from pathlib import Path
import site

root = Path.cwd()
site_packages = Path(site.getsitepackages()[0])
models = root / 'target/vision-models'
settings = {
    'worker': root / 'crates/vision/target/release/openretouch-vision',
    'models': models / 'models',
    'litert': models / 'litert/libLiteRt.dylib',
    'onnx': site_packages / 'onnxruntime/capi/libonnxruntime.1.24.4.dylib',
    'mediapipe': site_packages / 'mediapipe/tasks/c/libmediapipe.dylib',
    'provider': 'cpu',
}
(root / 'target/vision-config.json').write_text(json.dumps(settings, default=str))
PY
python3 spikes/benchmark/benchmark.py run --required-suite vision \
  --cli target/release/openretouch \
  --vision-config target/vision-config.json \
  --fixtures target/photographic-fixtures --fetch \
  --output target/vision-qualification
```

### RAW cameras

Install jq and RawTherapee 5.13. Set `OPENRETOUCH_RAWTHERAPEE` to the
absolute path of its rawtherapee-cli executable.

```bash
cargo build --workspace --release --locked
PATH="$PWD/target/release:$PATH" bash spikes/qualify-raw-matrix.sh target/raw-qualification target/raw-fixtures --fetch
```
