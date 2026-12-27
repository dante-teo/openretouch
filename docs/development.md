# Development and releases

## Unit and integration tests

Use stable Rust (including rustfmt and Clippy) and Python 3.12 on Linux
x86-64 or Apple Silicon. On macOS, Cargo also builds the portrait kernel
with a C++17 compiler from Xcode or the Command Line Tools. Core tests run
without ImageMagick or FaceMesh. From the checkout root:

```bash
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

[Portrait review](portrait-restoration.md) saves evidence before acceptance.
The grid, match-count and crop-fade rules below apply to default and
supplied landmarks. [Two-pass refinement](#verify-two-pass-portrait-refinement)
has its own sampling rules. All paths share the project compatibility and
acceptance requirements.

- Resample the source and candidate to the same panel dimensions before
  comparing edges. Different filtering paths can create a false displacement
  on identical inputs. For identity refinement, map both inputs to a common
  grid with 160 samples between the outer eye corners. The deformation and
  residual use this grid. Take the final bicubic sample from the native
  candidate. Limiting adjacent displacement differences to 0.48 along each
  axis bounds the norm of the bilinear field derivative by 0.48 × √2, below
  one. Sparse stroke proposals continue to use the original crop and native
  candidate coordinates.
- Count distinct reference and candidate grid locations per region before
  accumulating motion. Duplicates remain in the attempted count. Require
  two matches covering at least one third of the attempts.
- Map native pixel centers through the reviewed transform into placement
  coordinates before applying the crop. Fade inward over 3% of the eye span.
  The stored patch rectangle can extend beyond the crop. Verify zero changes
  outside the crop on a tight selection with non-unit scaling.
- Mark a supported region `corrected` only if the accepted proposal changes
  a pixel in its support. Keep the other eye `aligned` when only one eye
  changes. If the proposal is discarded, no region should report a correction.
- A retained candidate original or a saved portrait review requires at least
  project format 2. Version 1 writers can silently discard those assets on save.
  Keep [the version check](../crates/engine/src/project_file.rs) in sync with
  [the external asset list](../crates/engine/src/external/mod.rs). Check
  `.result.data.schema_version` from `project info`. The top-level
  `.schema_version` describes the CLI response protocol.
- A refined review requires format 4. Include the reviewed float raster in
  the preparation's asset list. Accept it as a native external patch with
  transparent pixels outside the correction. Older stroke reviews keep their
  original representation and require no model for replay.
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

**Frame refinement (`refine`).** Keep [frame sampling](../crates/engine/src/external/portrait/refine.rs) independent of facial landmarks. Use the [correlation patch radius](../crates/engine/src/external/portrait/flow.rs) as the margin at both ends of each axis. The 640×360 and 32×32 cases check that all four corner patches fit. Require two distinct matches across the frame. Sparse texture elsewhere should not disqualify a local match.

The optional `face` crop controls the review sheet only. The CLI regression checks a cropped preview, rejection of an out-of-bounds rectangle and the accepted export. Both opposite corners must be corrected even when only one is visible in the preview. The flat center must stay unchanged.

For a focused check, run these synthetic cases without models or personal photos.

```bash
cargo test --locked -p openretouch-engine --lib external::portrait
cargo test --locked -p openretouch --features e2e --test retouch_workflows -- --exact \
  refine_aligns_opposite_corners_without_a_face \
  identical_large_portraits_keep_their_contours \
  portrait_review_preserves_native_candidate_and_undo \
  portrait_refinement_reopens_the_reviewed_asset_and_rejects_tampering \
  regional_sources_preserve_protections_and_report_actual_landmark_mix
```

### Verify two-pass portrait refinement

The macOS `face_mesh` path uses the full candidate grid. Preserve these boundaries
when changing [the engine](../crates/engine/src/external/portrait/custom.rs).

1. Reject any nonopaque guide or candidate pixel before the RGB worker runs.
   Verify the completed temporary files against the preparation’s source hash
   and the retained candidate’s hash. A same-length substitution can pass a
   size check. Keep the model-free transparency and substitution tests above.
2. [The worker](../crates/engine/src/external/portrait/refine/landmarks.py)
   orients and converts both inputs to 8-bit sRGB **before** resizing.
   FaceMesh measures each frame at 1×, 0.78× and 1.35×. OpenCV resizes the
   guide for patch matching. ImageMagick separately resizes it for fusion.
   The native input has 478 rows of 11 doubles. Each row contains normalized
   `x, y, sx, sy` for the guide and candidate, then `dx, dy` in candidate
   pixels and patch reliability.
3. [Geometry correction](../crates/engine/src/external/portrait/refine/restore.cpp)
   requires at least 40 stable anchors and rejects local area ratios outside
   0.5–1.7. Keep both bicubic passes and their separate rounding to 8 bits.
   [Feature alignment](../crates/engine/src/external/portrait/refine/feature.hpp)
   changes the second sample. [Expression recovery](../crates/engine/src/external/portrait/refine/expression.hpp)
   retains the lighting estimate from the first pass. The review crop and
   regional match counts do not attenuate the correction.

The synthetic `two_pass_refine_matches_reference_rgb` test checks the RGB
digest against the reference C++ executable. To check the complete workflow,
use a Mac with graphics access and the [worker environment](portrait-restoration.md#two-pass-refinement-on-macos).
The optional [CLI test](../crates/cli/tests/refine_parity.rs) runs separately
from the daily suites. It selects immediate child folders containing
`refined.png`. Each must also contain `quality.png` and `imagegen.png`.

From the checkout root, set `PORTRAIT_CASES` to the parent of those folders.
The test passes `FACE_PYTHON` to the portrait command as
`OPENRETOUCH_REFINE_PYTHON`. Use a fresh output path for every run.

```bash
export PORTRAIT_CASES=/path/to/cases
mkdir -p target
run=$(mktemp -d "$PWD/target/refine-check.XXXXXXXX")
FACE_PYTHON="$HOME/.venvs/openretouch-refine/bin/python" \
  PORTRAIT_RESULTS="$run/results" \
  cargo test --release --locked -p openretouch --features e2e --test refine_parity -- --ignored --nocapture
```

Check the case names and count in the log. Each case must report
`changed=0 max=0 mae=0` for the accepted 8-bit export against the reference.
These are differing pixels, maximum channel error and mean absolute channel
error. The test validates each project and keeps `native.png` and `review.json`
in its result folder. Inspect matching facial crops at 100% when diagnosing
differences. Keep personal images and review files out of Git.

The ten-pair macOS comparison covered 15,723,935 pixels with zero RGB
differences. The test accepts any nonempty set of complete case folders.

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
- When updating the runtime in [setup-kandinsky.sh](../examples/setup-kandinsky.sh),
  review the private tile iterator and commit check in
  [kandinsky.py](../crates/engine/src/kandinsky.py) together. Unknown builds
  fall back to stage reporting. GPU tile counts must reflect completed work.
  The model-free batch test checks polling and JSON output. For an optional
  hardware check, use a multi-tile Quality export with `OPENRETOUCH_REQUIRE_GPU=1`
  on that command and confirm that counts advance before publication.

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
