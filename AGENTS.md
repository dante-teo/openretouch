# Repository Guidelines

## Project Structure

- `docs/PRODUCT.md` covers the product, supported workflows and CLI protocol.
- `docs/ARCHITECTURE.md` covers the on-disk format, rendering and implementation decisions.
- `crates/engine/src` holds the Rust domain, SQLite store, coordinate and rendering code.
- `crates/cli/src` holds the command definitions and JSON envelopes. Add CLI integration tests in `crates/cli/tests` using descriptive test names. Engine unit tests belong with their modules.
- `examples/` contains executable workflows. `spikes/` contains isolated validation harnesses. Keep optional runtime and model downloads in `target/`.
- `skills/photo-retoucher/SKILL.md` is the agent guide. Update it and the CLI guide when changing public behavior.
- `LICENSE` contains the first-party MIT license.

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

## Commits and Pull Requests

Keep commit subjects short and specific. Use `doc:` for documentation-only commits. In a pull request, summarize the change, give the checks run and link the related issue when one exists.
