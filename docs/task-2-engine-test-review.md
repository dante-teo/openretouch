# Engine regression test review (task 2)

**82 → 81 engine test declarations** (1 fewer, 1.2%). The suite repeats some setup, but not half its behavioral coverage. Removing 41 declarations would mostly mean hiding independent failures inside large tests. Counts below refer to `#[test]` in `crates/engine/src`, not to the number of input cases or to measured line coverage.

## Consolidated coverage

| Paths | Before → after | What is shared; what still distinguishes a failure |
|---|---:|---|
| `render.rs` | 9 → 8 | One project and one +17°/−11° revision chain instead of two. Warm with the first rotation cached must equal cold, yet differ from a second bilinear warp of the first raster. Reuse that cold result as the exact-pixel oracle for neutral exposure and disabled active exposure, each before and after cache removal. |

## Retained coverage

- `adjustment.rs` + `adjustment/detail.rs` (8 → 8): the dedicated 8×1 unmasked step/spike test now lives beside `detail::apply`. It checks spike suppression and four-epsilon plateau bounds independently of the masked sharpening test (protected pixel, stronger edge, bounded extrema) and the 32×16 luma/chroma test (squared error below 40% of baseline, luminance drift below 1e−6 for chroma-only processing).
- `preview.rs` (2 → 2): integer-ratio opaque stripes check linear-light averaging; fractional cells check premultiplied color and alpha. Each retains its own exact two-pixel oracle and test result.

The other 63 declarations map one-to-one to their original tests. In particular:

- Repair's six cases share raster/stroke builders, not oracles: screened healing on a gradient, structure ranking and reuse, directional line inpainting, fractional clone and excluded donor taps, reconstruction against a rotated distractor, and strand-aligned texture. Harmonic ramp recovery is a different solver.
- Texture band reconstruction/neutral identity, tiled zero-coverage barriers, capped micro-correction/noise gating and pinned RGB-ratio recovery constrain different operations. Selection shape/feather, guided and chromatic boundaries, soft operators and stored footprint locking are not substitutes for checking a protected output pixel. External patch validation, persisted compatibility, restoration, alpha, gradient and feather checks remain independent.
- Warp/refinement and contour cases cover distinct deformation, sampling, anatomical mapping and validity constraints. Tone, harmonization, color, profile and export tests use different numerical or metadata oracles; shared RGB inputs alone are not redundant.
- Within render, staging retry/link recovery, cancellation receipt replay, cross-connection cancellation, retained-raster budget, corrupt cache rebuild, regional detail across bands and invalid-crop rollback remain separate. Stripe authentication, cache eviction, process termination, reference mutation, partial asset publication and project relocation exercise other failure boundaries.
- Sampling/statistics, projective geometry, lens and RAW identity, compound asset verification, review detection, vision region/association and upscale feather checks remain unchanged.

## Separate vision workspace

3 → 3 declarations. The model-free upscaler already covers five source/target pairs in one test. The two optional analysis tests (disconnected human components → uncovered prompts; semantic evidence → recovery of a low-agreement SAM candidate) cover different selection stages and were retained, not run.

## Local checks

- `cargo test -p openretouch-engine --locked`: 82 passed before, 81 passed after; no failures or ignored tests.
- `CARGO_TARGET_DIR="$PWD/target" cargo test --manifest-path crates/vision/Cargo.toml --no-default-features --bin openretouch-upscale --locked`: 1 passed.
