# Core validation: worker budgets and local checks

The four Python regression modules exercise synthetic arrays, private reports and
mock CLI responses, not host throughput. No sleep or execution-order dependency
was found in those cases. Comparison was the exception to bounded execution: it
launched a second Python without a hang guard and inherited the repository cwd.
It now runs inside the test directory with a 60-second guard; an unexpected
exit includes argv, stdout and stderr. The warm-analysis regression now reads
back all four receipts, including the worker's error, rather than checking only
their names. The immutable baseline and comparison tolerances did not change.

The example workflows run shell pipelines, not just one CLI. Their guard covers
the process group so children cannot continue writing the project after a hang.
The examples have private scratch space, do not inherit application tuning,
and still check the input photo byte-for-byte. Markdown is read as UTF-8
regardless of locale. Neither local check requires a photo corpus.

CI previously let each layer choose parallelism from the host CPU count.
The job now bounds Cargo compilation, libtest and nested Rayon at two each
and BLAS/OpenMP/Accelerate at one. The three test commands, two lockfiles,
15-minute job guard and benchmark-specific worker settings are unchanged.

## Reproduction

Local host: macOS 27.2.1 arm64, rustc 1.100.1, CPython 3.12.12, NumPy 2.3.5,
Pillow 13.0.0 and SciPy 1.17.0. From the checkout root, with Cargo, uv, bash
and jq on PATH (use a fresh venv path):

```bash
set -eu
mkdir -p target
uv venv --python 3.12 target/task5-env
uv pip install --python target/task5-env/bin/python -r spikes/benchmark/requirements.txt
export PATH="$PWD/target/task5-env/bin:$PATH"
export CARGO_BUILD_JOBS=2 RUST_TEST_THREADS=2 CARGO_TARGET_DIR="$PWD/target"
export TMPDIR=$(mktemp -d "$PWD/target/task5-tmp.XXXXXX")
trap 'rmdir "$TMPDIR"' EXIT
(
  cd spikes/benchmark
  export OPENBLAS_NUM_THREADS=1 OMP_NUM_THREADS=1 VECLIB_MAXIMUM_THREADS=1 RAYON_NUM_THREADS=1
  for m in test_benchlib test_benchmark test_measure test_qualification; do python -m unittest "$m"; done
  python -m unittest discover -p 'test_*.py'
  export OPENBLAS_NUM_THREADS=2 OMP_NUM_THREADS=2 VECLIB_MAXIMUM_THREADS=2 RAYON_NUM_THREADS=2
  python -m unittest test_qualification test_measure test_benchmark test_benchlib
  python -m unittest discover -p 'test_*.py'
  python -m unittest discover -p 'test_*.py'
)
export OPENBLAS_NUM_THREADS=1 OMP_NUM_THREADS=1 VECLIB_MAXIMUM_THREADS=1 RAYON_NUM_THREADS=2
cargo build --workspace --locked
python spikes/check-doc-links.py
python spikes/check-examples.py target/debug/openretouch
export CARGO_INCREMENTAL=0
cargo test --workspace --locked --tests
cargo test --manifest-path crates/vision/Cargo.toml --no-default-features --bin openretouch-upscale --locked
```

All 21 focused tests passed individually and in reverse module order. Full
Python discovery passed three times (28 tests, 1.6–2.4 seconds each). This
includes exit 0 for diagnostic comparison, exit 1 with missing fixtures for
required core comparison, retained failed-analysis receipts, and unevaluated
performance but comparable quality under different hardware conditions.
A failing synthetic example subprocess (exit 7) surfaced the command and its
stderr marker and the temporary directory was removed.

The locked workspace tests and separate upscaler test passed with libtest/Rayon
worker counts 2, 1, then 2 (set `RUST_TEST_THREADS` and `RAYON_NUM_THREADS`
together before the two Cargo commands above). The locked CLI build, UTF-8
link check and synthetic example workflows all passed, including all four
invalid-receipt cases and the original-photo byte check. These local runs do
not measure cold Linux CI build time.

## Outside core validation

Real-photo, RAW, model and performance qualification were inspected, not run.
Use fresh output directories; do not run concurrent RAW `--fetch` invocations
against the same fixture directory (shared `.partial` path). Model/vision
fetch scripts require new directories and network access. Real-image validators
also depend on external binaries such as ImageMagick. The optional performance
replay polls a live render before requesting cancellation; it depends on
catching work in progress and is not a portable functional timing oracle.
No external images or models are needed or downloaded by the core test job.

### Example-checker review follow-up

Disabling cached data did not disable job locks. The example checker now puts
its CLI cache under the owned temporary project. SIGTERM unwinds the checker
and kills the active workflow group before removing that project; watchdog
failures report the command and the last 2,000 bytes from each output stream.
`test_example_checker` exercises group cancellation after a descendant connects
and injects a timeout only after diagnostic output is readable.

With the environment above, the locked offline workspace build, C-locale link
check and synthetic workflows passed (including with `XDG_CACHE_HOME` and
inherited `OPENRETOUCH_CACHE_DIR` set to `/dev/null`). Discovery including the
two new tests passed three times with worker settings 1, 2 and 2 (30 tests).
