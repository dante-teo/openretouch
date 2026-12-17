# Development and releases

## Unit and integration tests

[Core validation](../.github/workflows/validation.yml) runs one Linux job on
pull requests and pushes to `main`. Changes confined to Markdown or `docs/`
skip automatic validation. A newer run cancels an older one for the same
pull request or branch. To test a branch before opening a pull request,
run **Core validation** manually in GitHub Actions.

Use stable Rust (including rustfmt and Clippy) and Python 3.12 on Linux
x86-64 or Apple Silicon. From the checkout root:

```bash
python3.12 -m venv target/test-env
source target/test-env/bin/activate
python3 -m pip install -r spikes/benchmark/requirements.txt
bash spikes/test.sh
```

The default runs locked workspace tests, model-free upscale in the separate
vision workspace and fast Python cases once. After dependencies are cached,
use `CARGO_NET_OFFLINE=true bash spikes/test.sh`. No service, model, media tool
or release build is needed. Core also checks both workspaces with rustfmt and
Clippy (type checking included), compiles Python, checks documentation links and tests CI guards with
`bash spikes/test-ci-guards.sh` (offline substitutes).
The script defaults Cargo/test/Rayon workers to two and numeric libraries to
one for functional tests. Set `CARGO_INCREMENTAL=0` for CI comparisons.

```bash
# Focus first; use -- --list to find exact Rust names.
cargo test --locked -p openretouch --test protocol json_help_version_and_parse_errors_use_one_envelope -- --exact
(cd spikes/benchmark && python3 -m unittest test_measure)
(cd spikes/benchmark && python3 -m unittest test_qualification.RequiredSuiteTests.test_empty_report_is_diagnostic_only)
# Inspect daily selections without executing them (Cargo still builds tests).
bash spikes/test.sh integration --list
bash spikes/test.sh e2e --list
```

[Functional regressions](../.github/workflows/regression.yml) runs daily at
03:23 UTC or by suite on demand. Drop `--list` for real runs. Integration
owns ignored Rust tests (render, filesystem and native processes) and Python
classes marked `integration = True`; E2E owns the six `--features e2e` CLI
workflow targets. Focus with `-- --ignored --exact` or `--features e2e --test
TARGET NAME -- --exact` respectively. Linux runs all six; macOS repeats only project and render
workflows for native workers, cache and publication. Both run integration
(including pidfd vs kqueue process handling) and smoke-test private archives without
publishing. Linux runs the portable example checker (jq); macOS adds jq and
ImageMagick 7 workflows and tests only the analysis binary with a pinned
LiteRT runtime (`fetch-models.sh NEW_DIRECTORY --runtime-only`), not models.
A separate Linux `raw` job builds and caches RawTherapee 5.13, installs jq
and runs the [nine-camera matrix](#raw-cameras) with fresh, checksummed fixtures.
Select `raw` alone or `all` manually. Suite failures fail the run but don't
block unrelated checks. Both extracted executables must start; the upscaler
must reject missing arguments before loading a runtime or model.

[Performance replay](../.github/workflows/performance.yml) runs Sunday 07:41 UTC
or manually. Two release builds and repeated full-resolution exports warrant
weekly rather than daily cost. It compares the pinned pre-optimization commit
`f4ee0c8` (same CLI protocol and replay harness) with the candidate
on one runner, verifies the corpus checksum and output parity, and retains
`results.json` and `commits.txt` for timing review, not a machine-speed assertion.
Successful scheduled pairs are skipped while in Actions history. Manual dispatch
always replays; optionally supply `baseline` as a full lowercase ancestor SHA.
Update the pin in `spikes/replay-reference.sh` after reviewing compatibility. To reproduce,
provide a compatible, independently built baseline executable (not a JSON
report), curl and the release CLI; start outside functional worker overrides:

```bash
bash spikes/test.sh performance --baseline "$BASELINE" --cli target/release/openretouch \
  --case people-24mp.jpg --fetch --fixtures target/photos --output target/new-replay \
  --warmups 1 --runs 3 --require-output-parity
```

The replay sets its own four Rayon workers and memory/cache budgets. Omit
`--fetch` for preverified local inputs. Historical experiments such as
`validate_external.py` require archived R7 and 0.13.0 binaries not supplied here;
never substitute the candidate. Full photographic and downloaded-model qualification remain
opt-in. RAW is daily in CI but optional locally. Run expensive tiers locally only for a
relevant change, explicit request or failure investigation.

Give new regressions one owner. Prefer a small deterministic boundary test
with controlled substitutes; keep real codecs, processes and full workflows
in their respective tiers. Share fixture construction, not writable state.
Check the [inventory](task-1-test-inventory.md) for equivalent cases before
adding permutations; retain distinct error, concurrency and integrity checks.
See the [integrated report](task-2-ci-results.md) for current measurements.

### Historical test consolidation assessment

**The suite had localized duplication, not 50% redundant coverage.** Comparing
`a46be9b` with the consolidation revision alone, Core validation discovered **181 → 171**
entry points on Linux x86-64 and macOS arm64: 10 fewer, or **5.52%** of the
original inventory. A 50%
reduction would require removing at least 91. The evidence supports sharing a
few workflows and fixtures, not removing another 81 independent results.

| Core command above | Baseline | Combined | Change |
| --- | ---: | ---: | ---: |
| Locked workspace tests: CLI + engine | 70 + 82 = 152 | 66 + 81 = 147 | −5 |
| Model-free upscaler binary | 1 | 1 | 0 |
| Benchmark unittest discovery | 28 | 23 | −5 |
| **Total** | **181** | **171** | **−10** |

These are historical consolidation counts, before the reliability additions.
The baseline uses the suite inventories in the three reviews below. All three
commands passed on the combined checkout on macOS, with Python 3.12 and the
pinned dependencies; no failures, ignores, skips or filtered tests. Counts are
Rust test functions and Python test methods, not subprocess invocations, matrix
rows or platform runs. Core runs each suite once on Linux; running it again on
Mac does not double the inventory. The Unix symlink test counts on both.
Other targets can discover different totals under the unchanged platform gates:
some CLI tests require an Apple or Linux target, and the upscaler-strength
CLI test requires little-endian Linux or macOS. The
optional full vision run repeats the upscaler and adds two distinct analysis
tests (unchanged): counting all test declarations would give 183 → 173, not the
Core denominator. Downloaded-model, photographic and RAW qualification runs
are separate from discovery and were not run for this comparison.

- [CLI mapping](cli-test-consolidation.md): skill show/install shared a byte
  oracle (2 → 1); capability, help and schema checks repeated read-only queries
  (3 → 1); contact-sheet order and pinning shared project setup (2 → 1).
  Import direction and pinned replay still run. A successful render cannot
  stand in for rollback, historical export pixels or protected mask geometry.
- [Engine mapping](task-2-engine-test-review.md): two fusion tests now use one
  rotation chain (2 → 1), retaining both the double-resampling counterexample
  and exact cold/warm results after no-op edits. The moved detail test is not a
  deletion. Pixel tolerances, cache recovery and cross-connection cancellation
  constrain different failures even when they start with similar images.
- [Benchmark mapping](../spikes/benchmark/task-3-test-review.md): metric and
  tolerance, case availability, and timing environment each combine two methods
  into one; command failure and artifact failure likewise each combine two
  into one. Isolated, labelled rows still exercise different statuses, signals,
  missing files and corrupt profiles. This saves duplicated fixture code, not
  five failure scenarios. Licensing, timing history and qualification gates
  still need their own oracles.

Review against the baseline found no new exclusions, relaxed expectations or
changes to CI discovery, features or dependency pins. The mappings track the
retained behavioral assertions; the project has no configured line or branch
coverage measurement. Neither coverage percentages nor runtime savings can be
inferred from the reduction in names.

These are functional-test worker budgets, not benchmark settings. Change the
exported values locally to exercise other schedules. Use private temporary
projects, wait for operation completion, and apply timeouts only as hang
guards; compare performance only under comparable benchmark conditions.

For a repeatability check, activate the pinned environment once and run the
default command above, stopping on any failure. Repeat with
`RUST_TEST_THREADS` and `RAYON_NUM_THREADS` both set to 1, then both set to 2;
keep build and numeric-library budgets unchanged. This varies harness and
engine scheduling, not the explicit budgets of child-process fixtures.
To measure execution rather than compilation, first run each Cargo test
command with `--no-run`; compare warm commands at the **same** worker counts.
Never turn these measurements into functional latency assertions.

If a hang guard fires, retain the command, phase, status and captured output.
Run the named case alone. For Cargo, keep the original package or manifest and
feature options. Select `--lib` for library unit tests, `--bin <binary>` for
binary unit tests, or `--test <target>` for integration tests. Follow that
selector with `<full-test-name> -- --exact --nocapture`; `--exact` requires
the full name including any module path (use `-- --list` to find it).
For Python, run `python3 -m unittest module.Class.case` from `spikes/benchmark`.
Check fixture ownership, readiness and cleanup before varying concurrency;
look for blocked pipes, missing receipts and surviving descendants. A deadline
is not a completion signal. Do not increase it or retry until a case passes.
See the [cross-suite qualification](task-6-qualification.md) for results.

### CLI workflow fixtures

Give each test an owned temporary root. Use `common::command` for project
commands and `common::cli(root)` for protocol-only commands. The helpers share
a cache within the fixture, discard inherited OpenRetouch settings and disable
implicit RAW/upscale worker discovery. Set overrides after constructing the
command. Use `bounded_output()` for both success and error cases; the deadline
is a hang guard, not a latency assertion. Keep JSON stderr empty except where a
test explicitly enables and checks profiling. For competing project writes,
`common::competing` holds the document lock until each private workspace contains the expected loaded original or prepared mask.
Spawning both processes is not a readiness signal.
Test both completion orders without replacing the concurrent case.

Check isolation with `cargo test --locked -p openretouch --features e2e -- --test-threads=1`
and with concurrent test threads under hostile inherited settings, e.g.:

```sh
OPENRETOUCH_CACHE_DIR=/dev/null OPENRETOUCH_RENDER_PROFILE=1 \
OPENRETOUCH_MEMORY_MIB=0 OPENRETOUCH_UPSCALE_WORKER=/dev/null \
cargo test --locked -p openretouch --features e2e -- --test-threads=4
```

### Engine and vision unit fixtures

Engine unit tests use project-local cache roots and default resource settings,
not the caller’s memory or storage limits. Exercise budget boundaries with
explicit byte counts; exercise environment configuration in a child process.
Use named cache keys and explicitly distinct modification times for eviction
checks, not directory iteration order or delays between writes. Check
cancellation at an explicit poll checkpoint after the other connection commits.
Keep model-independent vision tests on synthetic local arrays; the native
qualification commands below test runtime integration separately.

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

For portable examples install jq. Use the Python environment from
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
export CARGO_TARGET_DIR="$PWD/target"
cargo build --manifest-path crates/vision/Cargo.toml --release --locked
cargo test --manifest-path crates/vision/Cargo.toml --locked
python3 - <<'PY'
import json
import os
from pathlib import Path
import site

root = Path.cwd()
site_packages = Path(site.getsitepackages()[0])
models = root / 'target/vision-models'
settings = {
    'worker': Path(os.environ['CARGO_TARGET_DIR']) / 'release/openretouch-vision',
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
