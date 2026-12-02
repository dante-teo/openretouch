# Repository Guidelines

## Project Structure

- `docs/PRODUCT.md` covers the product, supported workflows and CLI protocol.
- `docs/ARCHITECTURE.md` covers the on-disk format, rendering and implementation decisions.
- `crates/engine/src` holds the Rust domain, SQLite store, coordinate and rendering code.
- `crates/cli/src` holds the command definitions and JSON envelopes. Add CLI integration tests in `crates/cli/tests` using descriptive test names. Engine unit tests belong with their modules.
- `examples/` contains executable workflows. `spikes/` contains isolated validation harnesses. Keep optional runtime and model downloads in `target/`.
- `skills/photo-retoucher/SKILL.md` is the agent guide. Update it and the CLI guide when changing public behavior.
- `LICENSE` contains the first-party MIT license.

## Codebase Cleanliness

- Make the best qualified photographic implementation the default in constructors, schemas, commands, presets, recipes and the agent guide.
- Replace superseded algorithms once their replacements are validated. Keep alternative algorithms only when they offer a distinct photographic capability, quality advantage or useful performance trade-off. Name them for that purpose.
- Remove dead code, unused dependencies, obsolete execution paths and redundant abstractions when editing related code. Code removal and simplification are engineering improvements.
- Keep the codebase focused and Rust-first. Add features and compatibility code only for concrete requirements. Preserve necessary project, asset, protocol, release, model, benchmark and cache versioning.
- Compare historical rendering against pinned releases or Git revisions. Keep the immutable R7 baseline and preserve hard cases, thresholds and reproducibility checks.
- Preserve original photographs and user-owned project assets. Report rendering changes and require explicit acceptance before converting historical operation definitions.
- Keep the CLI, schemas, capability discovery, examples and Agent Skill concise, accurate and usable by agents.

## Development and Testing

Use stable Rust and Cargo. Install the Apple Command Line Tools on macOS. Run these checks before submitting a change.

```sh
cargo fmt --all --check
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo build --workspace --locked
cargo test --workspace --locked
git status --short
git diff --check
```

Use `cargo run --locked -- --help` to exercise the CLI during development. Add tests for behavior changes. For documentation changes, preview Markdown, verify links and run the relevant command examples.

## Generated File Cleanup

- Put benchmark replays, verification exports, and release staging in task-specific scratch directories. Set `OPENRETOUCH_CACHE_MIB=0` for routine checks that can run without cache writes. For measurements that require a warm cache, keep it in the scratch project.
- Before finishing, remove task-created disposable render and review caches, duplicate build trees, unpacked bundles, and temporary projects whose outputs are no longer needed. Apply this cleanup after failed runs too. Check scratch disk usage and report any large artifacts still needed.
- Keep requested deliverables, compact verification evidence, shared fixtures and models, original photos, and user-owned projects. Reclaim render caches while their projects are idle.

## Commits and Pull Requests

Keep commit subjects short and specific. Use `doc:` for documentation-only commits. In a pull request, summarize the change, give the checks run and link the related issue when one exists.
