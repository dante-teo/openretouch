# OpenRetouch

OpenRetouch is a headless, non-destructive photo editor. It imports camera RAW and display images, keeps editable revisions in color-managed projects, and exports tagged PNG, JPEG and TIFF. Its CLI provides a versioned JSON protocol for agent workflows.

Build with stable Rust and Cargo. On macOS install the Apple Command Line Tools.

```sh
cargo build --workspace --locked
cargo run --locked -- --help
```

- [Install and use OpenRetouch](docs/PRODUCT.md)
- [Architecture and qualification procedures](docs/ARCHITECTURE.md)
- [Photo Retoucher agent skill](skills/photo-retoucher/SKILL.md)
- [Contributor checks](AGENTS.md)
- [Refactoring and measurement report](docs/ENGINEERING_REPORT.md)

Core format, lint, build and test checks run on Linux and macOS. Core photographic, Linux RAW, and Apple Silicon vision qualifications run separately with checksum-pinned fixtures.
