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

Activate the validation environment and install ImageMagick. Run `bash spikes/qualify.sh core` for the photographic fixtures. To collect the results at a known path, pass a new directory as the second argument, for example `bash spikes/qualify.sh core target/core-review`. The results go in `target/core-review/report/`. These [qualification runs](../spikes/qualify.sh) download fixtures or models.

### Apple Silicon vision

Run `bash spikes/qualify.sh vision` on an Apple Silicon Mac.

### RAW cameras

Set `OPENRETOUCH_RAWTHERAPEE` to the absolute path to RawTherapee 5.13's CLI, then run `bash spikes/qualify.sh raw`.

## Why the root instructions were removed

At revision `a46be9b`, nine independent agents wrote a script to hand off an editable photo project and a before/after preview. The recipient had no access to the original photo. Three agents used each condition. A had the full docs and installed skill, B had the root instruction and domain-only skill, and C had only the project title. All six agents offered a skill opened it. All nine opened `examples/workflow.sh`.

Every submission scored 10/10 across eight executable probes and two blind review criteria. Before the runs, the audit set a two-point median improvement as the threshold for keeping more text. The tie selected C, so the title-only root was removed. The task reached the scoring ceiling and covered only the portable handoff. [Per-run scores](evaluations/portable-review.tsv)
