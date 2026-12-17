# Task 1 — development suite inventory

## Before editing

`f4ee0c8`, Apple Silicon macOS, stable 1.100.1, locked, offline cached
dependencies. CPython 3.12.12 in target/test-env (uv offline install of the
three pinned wheels, 133 ms install). Development guide settings: incremental
0, Cargo/test/Rayon 2, OpenBLAS/OMP/vecLib 1. One shared initially empty
Cargo target per configuration. `cargo test --workspace --locked --tests --
--list`, separate locked vision `--no-default-features --bin openretouch-upscale`
listing and verbose unittest discovery in spikes/benchmark (test_*.py).

Current baseline: CLI unit 1 + compound_preflight 3, portrait_session 3,
project_workflows 17, protocol 5, render_workflows 15, retouch_workflows 18,
review_workflows 6; engine 83; upscale 1; Python benchlib 8, benchmark 4,
example_checker 2, measure 2, performance 14, qualification 4. **186** total.
No ignores. Not the historical counts in development/task-6. The CLI and
engine reviews already account for previous merges; the fixture audits explain
why competing writes, asymmetric mask tests and different cache failures
cannot replace each other. Core validation runs these once on Ubuntu per
eligible PR/main push or dispatch, not a duplicate OS matrix.

Cold Cargo build reports 215 + 21.94 s (listing wall 219.46 + 22.28 s).
First workspace execution summed libtest 58.31 s (retouch 22.09, render 9.11,
review 8.75, project 7.70, protocol 1.44); excluded build-lock wait and
vision compilation overlapped execution. Upscale 0.01 s; Python first wall
3.87 s, second 1.24 s. No hosted or coverage instrumentation.

## Ownership after the split

Mapping is by unchanged target/module and method name, with exceptions below.
Counts are individual tests, not assertions, subprocesses, matrix rows or hosts.

| Original target | Before | Fast | Integration | E2E |
|---|---:|---:|---:|---:|
| CLI receipts | 1 | 1 | 0 | 0 |
| protocol | 5 | 4 | 1 | 0 |
| compound_preflight | 3 | 0 | 0 | 3 |
| portrait_session | 3 | 0 | 0 | 3 |
| project_workflows | 17 | 0 | 0 | 17 |
| render_workflows | 15 | 1 | 0 | 14 |
| retouch_workflows | 18 | 0 | 0 | 18 |
| review_workflows | 6 | 0 | 0 | 6 |
| engine | 83 | 67 | 16 | 0 |
| upscale | 1 | 1 | 0 | 0 |
| test_benchlib | 8 | 8 | 0 | 0 |
| test_benchmark | 4 | 4 | 0 | 0 |
| test_example_checker | 2 | 0 | 2 | 0 |
| test_measure | 2 | 2 | 0 | 0 |
| test_performance | 14 | 9 | 5 | 0 |
| test_qualification | 4 | 4 | 0 | 0 |
| **Total** | **186** | **101** | **24** | **61** |

* Protocol keeps JSON help/version, literal `--`, parse errors, skill bytes,
  repeat install and custom-file preservation/force. Only Unix symlink refusal moves
  to integration. `capability_categories_advertise_working_commands_and_schemas`
  runs in the CLI binary's `discovery::tests`, parsing every advertised route
  and dispatching category and schema queries in-process. The protocol target
  gains `hdr_png_signaling_cannot_enter_the_sdr_pipeline` from render_workflows
  to check rejection and unchanged photo count without rendering.
  The receipt test distinguishes committed-but-unverified
  corrections from rejected writes.
* Engine integration: all `render` cases except the graph-only invalid
  crop rollback (seven moved, one retained), including the two cancellation
  cases that really retry output, corrupt-cache rebuild and precise pixel
  comparisons; `retouch::contour::...mapped_recipe...` (its repair report calls
  render_prefix_scaled); `color` tagged float TIFF; `export` TIFF read limits
  and exports-reopen; `cache` disk rotation and all four `native_process`
  shell/process-group tests. All others stay, including SQLite transactions,
  alias mutation and import rollback, historical blend receipts, masks,
  striped cache authentication, RAW byte identity, ICC math, ROI sampling,
  retouch algorithms, geometry and model-free association. Tiny in-process
  images for storage fixtures aren't application exports. Upscale grid
  coverage needs neither runtime inference nor an analysis build.
* The six feature-gated targets exercise actual projects through CLI commands:
  preflight immutability, portrait attribution, batch/preset/history, guarded
  concurrent publication, native delivery and worker isolation, historical
  mask/donor replay and review evidence. Keep private roots, synthetic
  inputs, bounded collection, explicit commit gates and existing session
  cleanup. Different completion orders and zero-coverage pixels are not
  duplicate happy paths. `jsonschema` validates real workflow responses;
  gating it avoids compiling its dependency tree for the fast protocol target.
* Python integration: checker descendant cleanup and diagnostic tails;
  `ReplayTests` → `ProcessReplayTests` for malformed JSON, blocked-worker
  expiry/wait failure, completed-child race, registration after exit and
  signal interruption. The simulated delayed observer stays fast, as do
  mocked job lookup/cancel, cache ownership, artifact and revision rejection,
  metric/mask bounds, timing comparability, provenance and qualification.
  Compare now invokes the same argparse entry point in-process twice in a
  temporary cwd, checking both exit codes and failed fixture evidence without
  starting two scientific Python interpreters.

No cases added, removed or merged; 85 moved out of fast. The historical reviews already
consolidated common setup. No remaining pair was shown to have identical
failure coverage. The default reduction (46%) is not test deletion.

## Commands and task 2 handoff

From the checkout root use stable Cargo and activate the Python 3.12 venv
with `spikes/benchmark/requirements.txt` installed. Cache locked dependencies
for both workspaces first. The script defaults to the bounded functional
settings above except incremental (set `CARGO_INCREMENTAL=0` for comparison).

```bash
bash spikes/test.sh                 # fast; same as explicit fast
bash spikes/test.sh integration     # Rust --ignored + Python integration classes
bash spikes/test.sh e2e             # six e2e feature targets only
bash spikes/test.sh performance --help
cargo test --locked -p openretouch --test protocol json_help_version_and_parse_errors_use_one_envelope -- --exact
cargo test --locked -p openretouch-engine --lib render::tests::invalid_crop_order_rolls_back_without_losing_revision -- --exact
(cd spikes/benchmark && python3 -m unittest test_measure)
(cd spikes/benchmark && python3 -m unittest test_qualification.RequiredSuiteTests.test_empty_report_is_diagnostic_only)
```

Append `--list` to integration or e2e. For focused Rust integration use
`-- --ignored --exact`; for workflows add `--features e2e --test TARGET`.
Use `python3 spikes/benchmark/suite.py fast --list` or `integration --list`;
plain unittest discovery still includes both. Reserve Rust ignores here for
integration; set `integration = True` on corresponding Python classes.

Apple/Linux disk and CLI cache gates, Unix symlink/blocked CLI, Linux/macOS
native processes and worker tests (strength also little endian) are unchanged.
Both supported release platforms discover these gates. Full vision separately
adds two analysis declarations via the default analysis feature; running the
whole vision workspace again would repeat upscale. Not counted or executed:
optional licensed photographic core/vision qualification, historical validators,
RAW matrix (jq/RawTherapee), model fetches, example scripts (including jq,
ImageMagick, macOS benchmark and optional SeedVR2 setup), check-examples
against a real binary, or manual release verification. Build-release stages
stripped binaries, signs on Apple Silicon and invokes package-release on
Linux x86-64/macOS arm64; keep the protected manual job separate.
Performance delegates to validate_performance with its own budgets, requires
`--baseline`, `--cli`, `--fixtures`, fresh `--output` and supports `--case`.
Help lists five portraits; missing arguments exit 2. No real replay measured.
Task 2 owns workflow wiring, integrated lint/build checks and user documentation.

## Local verification

After the boundary moves, the offline warm default passed 101 cases in
6.102 s (about 89% below the original baseline). The CLI unit target including
exhaustive discovery took 0.13 s. Integration and E2E listing confirmed 24
and 61 respectively; all listed cases passed in both tiers during the repair.

### Initial split measurements before the two boundary moves

* Warm wall (whole sequence, same worker caps, offline Cargo): **54.453 s →
  2.958 s** standalone, about 95% less. Two additional warm defaults while
  workflows were active: 4.012 and 3.521 s. All passed. No external service,
  worker installation, model or release build needed. Ordinary root `cargo
  test --locked` passed 71 plus zero doctests. Both focused Rust and Python
  examples above passed. Shell syntax, workspace rustfmt, doc links and diff
  whitespace checks passed.
* Empty-target build/list comparison: **241.74 → 83.44 s** combined wall;
  Cargo reported 76 + 4.78 s compilation after gating. This was measured
  before moving the contour case via an ignore attribute (same compiled
  targets). Recompiled and rechecked the final selection. Host load and OS
  caches were not controlled; even the unchanged vision build varied greatly.
  Do not infer a hosted speedup or add overlapping timings into a cold total.
* Synthetic integration passed 25 (12.90 s after listing), E2E passed 62
  (107.18 s including 76 s recompilation), under concurrent build load.
  Compared the multiset of Rust pass names from all three runs to the original
  listing: 152 unique, with the integration and E2E subsets matching their
  lists exactly. Python tier lists matched all 34 original verbose IDs after
  normalizing the replay class rename; 27 + 7 passed. This accounts for
  discovery and observed assertions, not line/branch coverage. Linux was
  not run here. Do not repeat the full discovery command alongside the tiers.
