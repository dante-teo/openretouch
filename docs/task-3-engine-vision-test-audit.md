# Task 3: engine and vision unit-test audit

**Finding.** Engine unit-test projects already put their caches beside their
own temporary project files. But `pipeline.rs` used the caller's cache budget
to decide whether to store a checkpoint, and `cache.rs` used the caller's
category limits on reads and reservations. A zero cache limit therefore turned
a warm-cache test into a cold render. An invalid memory limit could fail a
render before it even reached the cancellation or delivery logic under test.

`resource.rs` now treats resource environment settings as absent in the unit
test build. This applies on worker threads as well as the test thread. The
normal build still reads and validates each variable; there is no environment
mutation or global lock. A focused test covers memory, stage, render, review
and inspection defaults. Explicit per-render budgets are unchanged.

**Reviewed without changes:**

- Cache rotation identifies the victim by setting its mtime to the epoch.
  Project directory imports sort entries. Render tests address checkpoints by
  stage key; the corruption test substitutes a valid checkpoint for the wrong
  stage, checks rejection and verifies rebuilt pixels. Pipeline coverage also
  distinguishes intersecting from non-intersecting cache stripes.
- The second connection commits cancellation before the writer's next poll is
  made due. The assertions cover zero bytes written, no staged or published
  output and a successful legitimate job retry. The 6,800-byte delivery case
  checks release of the shared raster and compares hashes to independent delivery.
- Project, selection, RAW, export, external patch and retouch project fixtures
  own their temporary directories/files. TIFF metadata coverage measures bytes
  read from a sparse file, not storage speed. Render, pipeline and contour
  cases retain the image sizes needed to exercise filter bands, stripes and
  landmarks. No additional test serialization is needed.
- Adjustment, preview, color, geometry, lens, sampling, compound, detection,
  warp, repair and other retouch cases use synthetic inputs. Repair covers
  gradients, texture, donor ranking, subpixel accuracy and protected pixels;
  stroke IDs identify records, not random samples. No scheduling waits or
  timing assertions were needed. Pixel equality and numeric bounds remain intact.
- Upscale exercises every output tap on the capped axes, including normalization,
  weight and sample-index bounds. The optional analysis tests in `main.rs` and
  `sam.rs` use local semantic grids and logits; neither needs inference to form
  its expected result. Analysis was reviewed statically; no native model or
  runtime qualification was run. `native_process.rs` was outside the edit scope.

**Verification (macOS arm64).** From the checkout root:

```sh
(
  export OPENRETOUCH_MEMORY_MIB=invalid OPENRETOUCH_CACHE_MIB=0
  export OPENRETOUCH_REVIEW_CACHE_MIB=0 OPENRETOUCH_INSPECTION_MIB=0 OPENRETOUCH_STAGE_MIB=0
  for n in 1 4 2; do
    cargo test --locked -p openretouch-engine -- --test-threads=$n || exit 1
    cargo test --locked --manifest-path crates/vision/Cargo.toml --no-default-features \
      --bin openretouch-upscale -- --test-threads=$n || exit 1
  done
)
```

Two concurrently launched copies of the exact
`render::tests::changed_operation_preserves_prefix_cache_and_rebuilds_corrupt_entries`
case also passed with cache disabled and invalid memory inherited. Each copy
could corrupt and rebuild its own fixture. Both workspace formatting checks
and `python3 spikes/check-doc-links.py` passed.

All three consecutive runs passed without retries (83 engine tests and one
upscaler test per run). Engine harness times were 6.92, 4.87 and 6.93 seconds;
the upscaler reported 0.01 seconds each time. These are observations, not
performance thresholds. The only added test reads five settings and does no IO.
