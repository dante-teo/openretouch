# Isolate inference runtimes from core editing

**Accepted** for analysis and export upscaling.

Linking every inference library into the CLI would make ordinary edits depend on
platform-specific installations. Keep the analysis and Fast binaries in a separate
Cargo workspace. Gate LiteRT behind the analysis feature. Keep prompt generation
and mask ranking in the model-independent library. Quality uses a separate Python
environment. The engine owns sizing, resource limits, progress and verification.

This introduces a worker protocol, temporary files and failure handling. Validate
outputs before use and exercise the protocol with controlled workers. Keep the
Fast library and ONNX API check ahead of `ort::init_from`. With ort 2.0.0-rc.12 an
invalid library can reenter the loader while the initialization lock is held.
Retain the invalid-library regression when upgrading.

The macOS Mini correction is a distinct case. Its small embedded checkpoint and
statically linked OpenCV kernels allow local correction without a worker install.
Creating a new correction still requires Apple Vision. Saved corrections replay
without it under the [project asset decision](0001-persist-reviewed-corrections.md).
