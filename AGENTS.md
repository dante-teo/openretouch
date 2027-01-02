# OpenRetouch

## Documentation

Update the existing owner when behavior changes. Keep installation, quick start and usage in
[README](README.md), intent and capabilities in [Product](docs/PRODUCT.md), module boundaries
and validation procedures in [Architecture](docs/ARCHITECTURE.md), and interaction and file
specifications in [Designs](docs/DESIGNS.md). Record significant decisions, alternatives and
consequences in [ADRs](docs/adrs/). Keep this file concise. Preserve licenses, attribution,
notices and tool-required files. Avoid task reports, plans, placeholders and extra guides.
Check links and release support paths when moving content.

## Development

Use stable Rust with rustfmt and Clippy, both Cargo lockfiles and Python 3.12.
From the repository root on Linux x86-64 or Apple Silicon, set up once and activate the
environment in each shell. On macOS install Command Line Tools and CMake first.

```bash
bash spikes/build-refine.sh
python3.12 -m venv target/test-env
source target/test-env/bin/activate
python3 -m pip install -r spikes/benchmark/requirements.txt
bash spikes/test.sh
```

Keep dependency pins aligned with [core CI](.github/workflows/validation.yml).
Use `bash spikes/validate.sh` for CI checks including the suite.
Use descriptive names and Clap help attributes. Run `python3 spikes/check_comments.py`
on new source paths explicitly before staging. Focus on one case while editing, for example
`cargo test --locked -p openretouch --test protocol` or
`(cd spikes/benchmark && python3 -m unittest test_measure)`.

## Test ownership

- Run `bash spikes/test.sh` before handoff. It runs unit and integration tests once on
  every push, PR and release build. Keep them fast, deterministic, CPU-only and offline
  after dependency setup. Use synthetic fixtures and test doubles for services, external
  apps, model runtimes and hardware. Give each regression one lowest-cost owner.
  Keep normal Rust discovery and Python `test_*.py` discovery free of opt-in gates.
- Use `bash spikes/test.sh e2e` for full CLI workflows. Gate new targets with the
  `e2e` feature and include them in the runner. Run relevant [acceptance checks](docs/ARCHITECTURE.md#acceptance-checks)
  on demand for changed behavior. Keep real photos, downloads, native apps, GPU checks
  and packaging out of routine CI. Only schedule daily E2E with demonstrated recurring value.
- Run [performance replay](docs/ARCHITECTURE.md#performance-replay) separately for
  performance-sensitive changes. Keep benchmark budgets independent of functional tests.
- Use private writable fixtures. In CLI tests use `common::command` or `common::cli(root)`
  and `bounded_output()`. Apply worker, profile and budget overrides to individual commands.
  Use `common::competing` to coordinate writers. Cover both orders without assuming a winner.
  Engine tests use project-local assets, explicit budgets and render checkpoints.
- Wait for readiness, receipts or completion. Never sleep to order I/O, mutate test-process
  resource settings or assert machine speed. Inject clocks or observers for deadlines.
  Never retry a failure to count a pass. Isolate hangs, identify the missing transition
  and reap the owned process group before removing files.
