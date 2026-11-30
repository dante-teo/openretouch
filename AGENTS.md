# Repository Guidelines

## Project Structure

- `docs/PRODUCT.md` is for the product goals, user workflows, and feature scope.
- `docs/ARCHITECTURE.md` is for technical decisions, module boundaries, and how the pieces fit together.
- `LICENSE` contains the project's MIT license.

OpenRetouch is at the documentation stage. The two project documents are placeholders. When you add the first source files, tests, or assets, document where they live and how contributors should work with them.

## Development and Testing

Run `git status --short` to see which files changed and `git diff --check` to catch whitespace errors in tracked edits. For documentation changes, preview the Markdown and verify any links, file paths, and command examples.

Build, launch, and test commands will depend on the initial project setup. Document the exact commands in the same pull request that introduces them. When adding a test framework, describe where tests belong, how to name them, and how to run them. Include tests for behavior changes once the project has a test runner.

## Style and Tooling

Use descriptive Markdown headings, short paragraphs, and backticks for paths and commands. Follow the formatting and naming conventions of the code as they are established. For JavaScript or TypeScript tooling, use `pnpm`. For macOS work, prefer XcodeGen for Xcode projects, Swift Package Manager for dependencies, and SwiftUI for new UI where it fits.

## Commits and Pull Requests

Keep commit subjects short and specific. Follow the existing `doc:` prefix for documentation commits, for example `doc: describe the import workflow`. In pull requests, summarize the change, include the checks you ran, and link a related issue when one exists. Include screenshots for visible UI changes.
