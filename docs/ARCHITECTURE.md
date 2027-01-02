# Architecture

The [CLI](../crates/cli/src/) parses requests, discovers capabilities, emits schemas and
serializes results. The [engine](../crates/engine/src/lib.rs) owns edit semantics and
persistence. Keep validation common to preview and apply. Scripts consume CLI receipts
and never edit internal tables directly.

## Project and revision lifecycle

1. [Project storage](../crates/engine/src/project_file.rs) transfers JSON records and
   embedded assets to and from a working SQLite database. Keep document locking,
   transactional updates and publication distinct. Competing writers must recheck
   the expected revision before committing. A spawned writer may still be loading.
2. [Operations](../crates/engine/src/model.rs), selections and retouching describe a
   revision. Preserve source identity, operation order and coordinate transforms
   through history. The top-level CLI `schema_version` identifies the response.
   Read `.result.data.schema_version` from `project info` for the project format.
3. Keep format selection in sync with [external assets](../crates/engine/src/external/mod.rs)
   and [persisted review rules](adrs/0001-persist-reviewed-corrections.md). Preserve
   regional sources and supplied points when changing the stroke matcher. Match counts
   describe the primary candidate. Compute final weights after protection, opacity,
   alpha and subsequent overrides.
4. [Rendering](../crates/engine/src/render.rs) evaluates the pinned operation graph.
   Keep cache keys sensitive to effective inputs. Cache eviction or corruption must
   allow a cold render. Reserve memory for simultaneous buffers, including the baseline
   during a second comparison render. Check cancellation at render checkpoints.
5. [Export](../crates/engine/src/export.rs) owns encoding and artifact verification.
   [Batch](../crates/engine/src/batch.rs) coordinates per-photo jobs and retries.
   [Delivery review](../crates/engine/src/export_review.rs) verifies the recorded file,
   maps the pinned revision onto the export grid and builds an offline viewer.
   Share display panels with native sheets. Preserve committed operation and revision
   IDs if evidence generation fails.

## Workers and progress

[Runtime isolation](adrs/0002-isolate-inference-runtimes.md) keeps optional analysis
out of the main workspace. The [vision library](../crates/vision/src/lib.rs) handles
prompts and mask selection. The analysis binary binds MediaPipe, LiteRT and ONNX.
The Fast worker loads ONNX dynamically. Quality uses Kandinsky. Cache verified
unblended Quality output by effective pixels, size, model, runtime, level and creativity.
Share a resize plan across comparison, export and review. Replaying a saved review
focus must preserve its grid without invoking inference.

- [Export progress](DESIGNS.md#follow-an-export) is temporary.
  Readers check the job, attempt, photo and writer lock. The OS releases the
  lock if the exporter exits. A missing snapshot alone cannot establish that
  a job failed. Test interruption by releasing the writer without normal cleanup.
- The [Fast worker](../crates/vision/src/upscale.rs) and Quality atomically
  replace `output.progress` in the worker's temporary directory. The
  [engine](../crates/engine/src/upscale.rs) passes Fast the path through
  `OPENRETOUCH_UPSCALE_PROGRESS`. Fast writes `[0, total]` after session
  initialization and advances the count after each successful tile.
  Quality can signal inference with `[null, null]` before counts are available.
  The engine polls during execution and reads once more after exit. Keep
  counts monotonic within an attempt and allow skipped updates. Older Fast
  workers signal inference by opening the output raster after model loading.
- When updating the runtime in [setup-kandinsky.sh](../examples/setup-kandinsky.sh),
  check the private tile iterator and pinned commit in
  [kandinsky.py](../crates/engine/src/kandinsky.py). Unknown builds fall back to
  stage reporting. Only report completed tiles.

## Validation

Follow [setup and fixture rules](../AGENTS.md) before running `bash spikes/test.sh`.
The runner defaults Cargo, test and Rayon concurrency to two and numeric libraries
to one. After caching dependencies, use `CARGO_NET_OFFLINE=true bash spikes/test.sh`.
The macOS build uses verified OpenCV 4.11.0 in `target/mini-v4/install` and the
embedded Mini V5 checkpoint. The native synthetic test uses CPU kernels only.
[Core validation](../.github/workflows/validation.yml) runs the static checks and
the same suite on Linux. Use `-- --list` and `NAME -- --exact --nocapture` on a
single Cargo target to diagnose a failure.

### Acceptance checks

Dispatch [Acceptance checks](../.github/workflows/regression.yml) by suite or run
the relevant command locally. Use fresh outputs and an isolated cache per run. The manual `all` option also runs
the routine suite on macOS for native kernels and kqueue coverage.

| Scope | Command and prerequisites |
| --- | --- |
| Full CLI workflows | `bash spikes/test.sh e2e`. Add `--list` to inspect targets or focus with `cargo test --locked -p openretouch --features e2e --test render_workflows`. |
| Portable examples | `cargo build --locked -p openretouch && python3 spikes/check-examples.py target/debug/openretouch` with jq. The macOS external example also needs ImageMagick 7. |
| Real photographs | `bash spikes/qualify.sh core target/core-review` with ImageMagick. Inspect `target/core-review/report/`. |
| RAW camera matrix | Set `OPENRETOUCH_RAWTHERAPEE` to the absolute RawTherapee 5.13 CLI path. With jq, run `bash spikes/qualify.sh raw` for nine checksummed cameras and offline replay. |
| GPU progress | Set `OPENRETOUCH_REQUIRE_GPU=1` on a multi-tile export with a cold cache. Check that completed tiles advance before publication. |

Photographic qualification downloads fixtures. Keep private pairs and output files
outside Git. For process tests, observe child exit without reaping (pidfd on Linux,
kqueue on macOS), terminate the owned group on error and collect status with
`wait4`. A completed child takes precedence over a simultaneous timeout.

### Apple Silicon vision

Use a separate Python 3.12 environment with the pinned requirements. Run
`bash spikes/qualify.sh vision` to install MediaPipe and ONNX Runtime, fetch models,
build the analysis worker and exercise real images. The manual CI `vision` option
builds the worker and checks its protocol with pinned LiteRT, without models.

### Private release comparison

Mini V5 creation needs macOS Vision and graphics service access. **Strict Python
parity remains unresolved.** In the recorded 28-case release check, all exports
matched native engine pixels but 25 differed from frozen Python output (1,049 of
44,040,192 pixels, maximum channel difference 4/255). S20 had 427 differing pixels.
S18, S25 and S26 alone matched exactly. Keep the zero-difference assertion.
The reference used asdSR `52687d8`, native OpenCV 4.11.0, Python OpenCV 4.14.0
and embedded checkpoint SHA-256
`5900f8f6560ed8fb2834f39f88651b2291e2bcb30e302805b63a2a30c84919bf`.
For profile masks, preserve vertical rounding before horizontal interpolation,
the strict threshold above 150 and the single-pass 2 × 2 half-size average.

Use one directory per case under an ignored local directory. For example, `target/private-pairs-v5/S18/` should contain the following files.

| File | Role |
| --- | --- |
| `original.jpg` | Camera original before enhancement |
| `imagegen.png` | Unrefined candidate at delivery resolution |
| `refined.png` | Frozen Python Mini V5 reference for this exact pair |

The [release test](../crates/cli/tests/refine_parity.rs) selects only directories containing `refined.png`. Check the expected case count before interpreting the result. A passing test can cover a subset. The original 28 cases are S01–S26 and G02–G03. Use the frozen `v5-05` outputs for these pairs. Keep V4 fixtures in a separate directory. Keep inputs, exports and review sheets out of Git.

```bash
(
  set -e
  export CARGO_BUILD_JOBS=2 RUST_TEST_THREADS=2 RAYON_NUM_THREADS=2
  export OPENBLAS_NUM_THREADS=1 OMP_NUM_THREADS=1 VECLIB_MAXIMUM_THREADS=1
  run=$(mktemp -d "$PWD/target/refine-check.XXXXXXXX")
  echo "$run"
  PORTRAIT_CASES="$PWD/target/private-pairs-v5" PORTRAIT_RESULTS="$run/results" \
    cargo test --release --locked -p openretouch --features e2e --test refine_parity -- --ignored --nocapture
)
```

Leave the results directory absent so the test can create it. Each case writes `review.json` and `native.png` under `$run/results/CASE_ID/`. The test checks the default export’s dimensions and ICC against the candidate, compares decoded RGB8 samples with the frozen reference and validates the project. S18 also checks that acceptance rejects a tampered correction.

The test requires `changed=0 max=0 mae=0` against the **frozen Python reference**. The review’s `refinement.changed_pixels` counts changes from the **unrefined candidate** and can be positive on an exact match. The final assertion sums differing pixels across all cases. Check the per-case lines above it to locate discrepancies.

### Performance replay

Dispatch [Performance replay](../.github/workflows/performance.yml) for a performance
change. The [reference selector](../spikes/replay-reference.sh) pins `f4ee0c8` or
accepts a full lowercase ancestor SHA. Review protocol compatibility before moving
the pin. Build each revision independently in release mode. Set `BASELINE` to the
reference executable and install curl. Run outside functional worker overrides.

```bash
bash spikes/test.sh performance --baseline "$BASELINE" --cli target/release/openretouch \
  --case people-24mp.jpg --fetch --fixtures target/photos --output target/new-replay \
  --warmups 1 --runs 3 --require-output-parity
```

Omit `--fetch` for verified local fixtures. Compare paired trials under the same
conditions, with the harness’s four Rayon workers and explicit cache and memory
budgets. Inspect `results.json` and the CI commit pair in `commits.txt`.
For the historical external-patch comparison only, install the separate SciPy pin
and use the archived R7 and 0.13.0 executables with ImageMagick.

```bash
python3 -m pip install -r spikes/benchmark/requirements-external.txt
python3 spikes/benchmark/validate_external.py --r7 "$R7" --previous "$PREVIOUS" \
  --cli target/release/openretouch --fixtures target/photos --fetch --output target/new-external
```

## Releases

Choose the revision to ship in [Release archives](../.github/workflows/release-build.yml).
Before publishing, review the Homebrew support files for private photos and projects.
Use `git status --short -- examples/ spikes/` and `git diff HEAD -- examples/ spikes/` to include local changes in that review.

For a native build, run [spikes/build-release.sh](../spikes/build-release.sh) with a fresh output directory. On macOS, install Xcode Command Line Tools for signing.
