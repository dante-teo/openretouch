# Development and releases

## Unit and integration tests

Use stable Rust (including rustfmt and Clippy) and Python 3.12 on Linux
x86-64 or Apple Silicon. On macOS install CMake and the Apple Command Line Tools. The first command builds static OpenCV 4.11.0 libraries in `target/mini-v4/install` using verified source. It is a no-op on Linux. Rerun it after removing that directory. Cargo compiles the Objective-C++20 kernel and embeds the checkpoint. No developer tools or external weights are needed at runtime.

```bash
bash spikes/build-refine.sh
python3.12 -m venv target/test-env
source target/test-env/bin/activate
python3 -m pip install -r spikes/benchmark/requirements.txt
bash spikes/test.sh
```

The default runs locked workspace tests, model-free upscale in the separate
vision workspace and fast Python cases once. After dependencies are cached,
use `CARGO_NET_OFFLINE=true bash spikes/test.sh`. No service, model, media tool
or release build is needed. The script defaults Cargo/test/Rayon workers to
two and numeric libraries to one for functional tests. Set `CARGO_INCREMENTAL=0`
for CI comparisons.

[Core validation](../.github/workflows/validation.yml) also runs these checks
separately from `bash spikes/test.sh`.

```bash
python3 spikes/check_comments.py
cargo fmt --all --check
cargo fmt --manifest-path crates/vision/Cargo.toml --check
cargo clippy --locked --workspace --tests -- -D warnings
cargo clippy --manifest-path crates/vision/Cargo.toml --locked --no-default-features --bin openretouch-upscale --tests -- -D warnings
python3 -m compileall -q spikes
python3 spikes/check-doc-links.py
bash spikes/test-ci-guards.sh
```

The Fast worker checks the configured library and ONNX API version with
`libloading` before calling `ort::init_from`. In ort 2.0.0-rc.12, building an
error for an invalid library can reenter the loader while its initialization
lock is held. Keep the invalid-library regression test when upgrading ort.
Use [doctor --fast](../examples/nmkd-upscale.md#check-fast-before-a-batch)
for optional local inference.

The comment checker scans tracked files by default. Pass new source paths
explicitly to check them before staging. It also rejects Rust doc comments.
Use Clap attributes such as `#[arg(help = "...")]` for CLI help.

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
TARGET NAME -- --exact` respectively. Linux runs all six. The macOS job runs project and render workflows,
[Mini V5 checks](#verify-mini-v5) and the two `refine_` CLI workflows.
Both platforms run integration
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
only guards against hangs. Keep stderr empty in `--json` tests unless the test
explicitly checks progress or profiling. With `--progress json` and profiling
enabled together, parse each stderr line as JSON and verify the final stdout
response separately. For competing project writes,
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

### Portrait matching and project compatibility

[Portrait review](portrait-restoration.md) saves the candidate and sheet before acceptance. The point workflows use the regional stroke matcher. Preserve regional sources and manual point coordinates when changing it. Saved raster corrections remain editable after migration. The original candidate is always the initial revision.

- A retained candidate original or a saved portrait review requires at least
  project format 2. Version 1 writers can silently discard those assets on save.
  Keep [the version check](../crates/engine/src/project_file.rs) in sync with
  [the external asset list](../crates/engine/src/external/mod.rs). Check
  `.result.data.schema_version` from `project info`. The top-level
  `.schema_version` describes the CLI response protocol.
- A raster review without a Mini status uses format 4. Saving a Mini V4 or V5
  review requires format 5, even when no pixels changed. Earlier readers
  require two measurements that Mini does not produce. A project with
  both kinds of review uses format 5.
  Store a float raster only for the changed rectangle. Acceptance turns that
  raster into a native patch with transparent pixels outside the correction.
  If no pixels changed, acceptance keeps the initial revision. Both paths
  record the accepted revision for native RGB8 PNG export. Older stroke
  reviews keep their original representation and require no model for replay.
- Acceptance creates a separate photo. Its initial revision must still render
  after the external file is removed. Compare lossless exports of the initial
  and accepted revisions to check pixels outside the warp.
- [Regional sources](portrait-restoration.md#regional-source-rules) are part
  of the external patch definition. A saved revision containing sources
  requires at least project format 3, even when it is only in undo history. Keep the
  field absent on previous single-source patches so their persisted stage
  keys and receipts keep working. Preview and apply share validation.
  Landmark match counts describe the reviewed primary candidate. Compute
  actual selection weights after protection, opacity, alpha and later overrides.

### Verify Mini V5

The macOS engine embeds the Mini V5 checkpoint. The `target/mini-v4/install` path still holds the shared OpenCV build. Processing requires Apple Vision and access to the Mac graphics service. Other platforms can reopen saved corrections.

**The strict Python comparison currently fails.** All 28 release exports preserved the native RGB output. See the [V5 validation report](mini-v5-validation.md) for the checkpoint digest, profile mask checks and measured differences from Python. The [V4 report](mini-v4-validation.md) covers the previous model.

#### Local checks without private photos

The fast Mac suite includes the Rust input and checkpoint tests and `bash spikes/test-mini.sh`. The native test checks convolution outputs, concurrent predictions, alignment rejection and mask containment on synthetic images. It also checks that conflicting profiles skip segmentation, that matching profiles require a mask, and that focus and JPEG artifacts limit detail transfer. The [macOS regression job](../.github/workflows/regression.yml) also exercises the CLI with a missing face and incompatible framing. To run just the portrait checks after [build setup](#unit-and-integration-tests), use the following commands in Bash.

```bash
(
  set -e
  export CARGO_BUILD_JOBS=2 RUST_TEST_THREADS=2 RAYON_NUM_THREADS=2
  export OPENBLAS_NUM_THREADS=1 OMP_NUM_THREADS=1 VECLIB_MAXIMUM_THREADS=1
  bash spikes/test-mini.sh
  cargo test --locked -p openretouch-engine --lib -- external::portrait::refine mixed_portrait_reviews
  cargo test --locked -p openretouch --features e2e --test retouch_workflows -- \
    refine_ portrait_review_preserves_native_candidate_and_undo identical_large_portraits_keep_their_contours
)
```

#### Private release comparison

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

### Patch review and export progress

- [Delivery review](export-review.md) verifies a recorded single-image job,
  decodes the artifact and checks the pinned revision’s coordinate mapping.
  A review error must preserve the completed export. Reuse inspection points
  only across matching source, framing, deformation and output dimensions.
  The viewer and the optional native sheets use the same display panels.
  `delivered_review_tracks_the_real_file_and_reopens_a_replaced_patch`
  exercises the mapping, recheck and revision guard in `retouch_workflows`.
  To check Difference at 100%, compare two PNGs with a shared translucent
  edge and one changed color. The shared edge and fully transparent areas
  should be black. Only the changed color should be visible.
- [Quality comparisons](../examples/upscale.md#compare-strengths) share the
  worker result before blending. Keep effective input pixels, output size,
  model, runtime, level and Creativity in the key. A cache miss or checksum
  failure follows the normal worker path. The synthetic `render_workflows`
  case `quality_reuses_only_verified_unblended_inference` counts launches
  and compares actual pixels across full exports and cropped comparisons.
  Comparison, export and review share a resize plan. Replaying a saved
  focus point in review must preserve its grid without invoking the worker.
- [Patch review](../examples/visual-showcase.md#check-the-applied-patch-at-native-resolution)
  runs after the revision is committed. Keep the operation and revision IDs
  available on evidence failure. When comparing full revisions, reserve the
  patch buffers during both renders and the baseline during the second.
  The cold-render budget case in `retouch_workflows` disables the render cache
  so a warm decode cannot hide a missing reservation.
- [Export progress](../examples/upscale.md#follow-an-export) is temporary.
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
  review the private tile iterator and commit check in
  [kandinsky.py](../crates/engine/src/kandinsky.py) together. Unknown builds
  fall back to stage reporting. GPU tile counts must reflect completed work.
- The model-free Fast and Quality tests in
  [render_workflows](../crates/cli/tests/render_workflows.rs) pause a worker
  mid-export to check both live views and the JSON event stream. For an
  optional hardware check, run a multi-tile export with
  `OPENRETOUCH_REQUIRE_GPU=1` on that command and confirm that counts advance
  before publication. Use a cache miss for Quality.

### Engine and vision unit fixtures

Engine unit tests use project-local cache roots and default resource settings,
not the caller’s memory or storage limits. Exercise budget boundaries with
explicit byte counts; exercise environment configuration in a child process.
Use named cache keys and explicitly distinct modification times for eviction
checks, not directory iteration order or delays between writes. Check
cancellation at an explicit poll checkpoint after the other connection commits.
Keep model-independent vision tests on synthetic local arrays; the native
qualification commands below test runtime integration separately.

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

## Audit of the original root instruction

At revision `a46be9b`, nine independent agents wrote a script to hand off an editable photo project and a before/after preview. The recipient had no access to the original photo. Three agents used each condition. A had the full docs and installed skill, B had the root instruction and domain-only skill, and C had only the project title. All six agents offered a skill opened it. All nine opened `examples/workflow.sh`.

Every submission scored 10/10 across eight executable probes and two blind review criteria. Before the runs, the audit set a two-point median improvement as the threshold for keeping more text. The tie selected C, so the title-only root was removed. The task reached the scoring ceiling and covered only the portable handoff. The test-suite guidance added to this repository after the baseline was outside the trial. [Per-run scores](evaluations/portable-review.tsv)
