# Core validation qualification

The original suite (`a46be9b`) used racing process launches as a proxy for
concurrent project edits, wall time to trigger native-worker cancellation,
and timer-thread termination across child reaping in performance replay.
Unisolated CLI settings/caches, resource limits inherited by engine units and
nested host-sized worker pools changed what the same test exercised. The
[CLI](cli-workflow-test-audit.md), [engine/vision](task-3-engine-vision-test-audit.md),
[replay](../spikes/benchmark/replay-reliability.md) and
[core validation](task-5-core-validation.md) audits detail the individual fixes.
Numeric/pixel checks, error receipts, overwrite protections and actual
concurrent writers remain functional contracts. Gates now hold both writers
at the document lock; additional fixtures force both serial orders. Native
worker deadlines advance only after descendant readiness, and EOF proves group
cleanup. Synthetic replay scripts exercise delayed job visibility, early exit
and lookup failures. None of these checks needs a real model or corpus.

Combined discovery exposed two additional fixture assumptions: macOS may spell
the same temporary root `/var` or `/private/var`, and a process exit notification
is not proof that `waitid(WNOHANG | WNOWAIT)` already sees the status. Compare
existing directories by resolved path and poll the non-reaping status itself
with a bounded diagnostic deadline. A scripted regression supplies two pending
observations before exit without waiting in real time. Production replay and
its status, reaping and group-termination assertions are unchanged.

## Verification record

The following measurements describe the reliability branch before integration
with the separate test consolidation; they are not counts for the combined tree.

macOS 27.2.1 arm64; rustc 1.100.1, CPython 3.12.12, NumPy 2.3.5,
Pillow 13.0.0, SciPy 1.17.0. Initial discovery with the unconfigured system
Python failed on missing dependencies; this is not a supported validation
environment. With the pinned environment, both fixture failures above were
investigated before the success sequence. The focused command
`python3 -m unittest test_example_checker test_performance` (from
`spikes/benchmark`) then passed all 17 tests.

With the environment exports in [development](development.md#unit-and-integration-tests),
both qualification sequences used:

```sh
set -e
for n in 2 1 2; do
  export RUST_TEST_THREADS=$n RAYON_NUM_THREADS=$n
  time cargo test --workspace --locked --tests
  time CARGO_TARGET_DIR="$PWD/target" cargo test --manifest-path crates/vision/Cargo.toml \
    --no-default-features --bin openretouch-upscale --locked
  time python3 -m unittest discover -s spikes/benchmark -p 'test_*.py'
done
```

Wall seconds per command (includes harness startup), all passed:

| Revision/run | Threads | Workspace | Upscale | Python | Total |
|---|---:|---:|---:|---:|---:|
| Original, warm comparison | 2 | 50.46 | 0.13 | 1.00 | 51.58 |
| Before review 1 | 2 | 37.89 | 0.37 | 1.60 | 39.86 |
| Before review 2 | 1 | 81.26 | 0.11 | 2.31 | 83.68 |
| Before review 3 | 2 | 44.42 | 0.10 | 2.89 | 47.40 |

Baseline: plain source archive of `a46be9b`, same host, Python environment,
worker caps and locked commands. Both revisions started with separate empty
build targets and ran the two Rust commands with `--no-run` first. Preparation
wall times (workspace/upscale) were 116.06/10.47 s original and 94.12/82.36 s
final; build steps overlapped other Cargo work and are **not** speed comparisons.
The first baseline execution (47.41 s) also overlapped setup; the table uses
a separate warm measurement without concurrent builds. No timed warm run
compiled crates. Python costs increased with real subprocess-tree checks and
ten additional cases. Neither pre-review two-thread total exceeded the comparable
original; serial is intentionally slower. These samples do not predict CI time.

Counts per complete run: original 152 workspace + 1 upscale + 28 Python;
final 156 + 1 + 38. No ignored, skipped or retried cases. The old combined
native deadline/overflow and Python timeout/signal cases have separate
checks for each behavior, not deleted branches. After qualification,
`python3 spikes/check-doc-links.py`, `cargo build --workspace --locked` and
`python3 spikes/check-examples.py target/debug/openretouch` all passed.
The examples use synthetic local photographs and verify invalid receipts as
well as successful workflows. Linux CI, external photographic performance,
Apple Silicon model inference and the RAW camera matrix were not run here;
synthetic upscaler/worker tests are not a substitute for native qualification.

## Final review verification

The scripted delayed-status case now uses a clock advanced only by the fake
pauses. Actual child waits still use a real monotonic deadline. With the same
pinned environment, all 17 focused replay and example-checker cases passed.
After warming both Cargo targets with `--no-run`, the three consecutive
complete runs on the reviewed implementation passed without compilation,
retries or skips (156 workspace, 1 upscale and 38 Python tests each):

| Run | Threads | Workspace (s) | Upscale (s) | Python (s) | Total (s) |
|---|---:|---:|---:|---:|---:|
| 1 | 2 | 157.27 | 0.23 | 3.79 | 161.29 |
| 2 | 1 | 113.54 | 0.06 | 1.28 | 114.88 |
| 3 | 2 | 53.61 | 0.11 | 3.28 | 57.00 |

The variation between equal-budget runs was predominantly in the unchanged
Rust workspace, not the scripted Python case: for example, retouch workflows
took 56.76 s and 22.44 s in runs 1 and 3. These times are observations, not
regression thresholds. The locked workspace build, doc links and real-image
example checker passed. The documented exact-name selectors each ran a single
engine library or upscaler binary case. Cargo metadata confirmed the optional
vision binary target and shared target directory; model inference was not run.

## Integration with test consolidation

On the combined tree, the locked offline workspace test (151 cases), model-free
upscaler test (1 case), and pinned Python discovery (34 cases) passed with two
Rust and Rayon threads. The locked workspace build, documentation link checker,
and synthetic example workflows also passed. Consolidated protocol and replay
fixtures retain their shared assertions while using isolated, bounded commands
and readiness-driven cancellation. These integration checks were a single run;
the repeatability measurements above apply to the pre-integration branch.
