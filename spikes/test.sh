#!/usr/bin/env bash
set -euo pipefail
suite=${1:-fast}
if (($#)); then shift; fi
if [[ $suite == performance ]]; then
    exec python3 spikes/benchmark/validate_performance.py "$@"
fi

export CARGO_TARGET_DIR=${CARGO_TARGET_DIR:-"$PWD/target"}
export CARGO_BUILD_JOBS=${CARGO_BUILD_JOBS:-2}
export RUST_TEST_THREADS=${RUST_TEST_THREADS:-2} RAYON_NUM_THREADS=${RAYON_NUM_THREADS:-2}
export OPENBLAS_NUM_THREADS=1 OMP_NUM_THREADS=1 VECLIB_MAXIMUM_THREADS=1

case "$suite" in
    fast)
        if (($#)); then echo 'Usage: bash spikes/test.sh [fast]' >&2; exit 2; fi
        if [[ $(uname -s) == Darwin ]]; then bash spikes/test-mini.sh; fi
        cargo test --workspace --locked --tests
        cargo test --manifest-path crates/vision/Cargo.toml --locked --no-default-features --bin openretouch-upscale
        python3 spikes/benchmark/suite.py fast
        ;;
    integration|e2e)
        if (($#)) && [[ $# != 1 || $1 != --list ]]; then
            echo "Usage: bash spikes/test.sh $suite [--list]" >&2; exit 2
        fi
        if [[ $suite == integration ]]; then
            cargo test --workspace --locked --tests -- --ignored "$@"
            python3 spikes/benchmark/suite.py integration "$@"
        else
            cargo test --locked -p openretouch --features e2e \
                --test compound_preflight --test portrait_session --test project_workflows \
                --test render_workflows --test retouch_workflows --test review_workflows -- "$@"
        fi
        ;;
    *) echo 'Expected fast, integration, e2e or performance' >&2; exit 2 ;;
esac
