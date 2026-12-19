# Development and releases

## Local validation

With stable Rust, Python 3.12 and jq installed, run from the repository root:

```sh
python3 -m venv target/test-env
. target/test-env/bin/activate
python3 -m pip install -r spikes/benchmark/requirements.txt
bash spikes/validate.sh
python3 spikes/check-doc-links.py
```

## Releases

Choose the revision to ship in [Release archives](../.github/workflows/release-build.yml).
Before publishing, review the Homebrew support files for private photos and projects.
Use `git status --short -- examples/ spikes/` and `git diff HEAD -- examples/ spikes/` to include local changes in that review.

For a native build, run [spikes/build-release.sh](../spikes/build-release.sh) with a fresh output directory. On macOS, install Xcode Command Line Tools for signing.

## Photographic qualification

Activate the validation environment and install ImageMagick. Run `bash spikes/qualify.sh core` for the photographic fixtures. These [qualification runs](../spikes/qualify.sh) download fixtures or models.

### Apple Silicon vision

Run `bash spikes/qualify.sh vision` on an Apple Silicon Mac.

### RAW cameras

Set `OPENRETOUCH_RAWTHERAPEE` to the absolute path to RawTherapee 5.13's CLI, then run `bash spikes/qualify.sh raw`.
