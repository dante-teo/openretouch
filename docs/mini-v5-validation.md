# asdRefine Mini V5 validation

**The strict release comparison failed.** All 28 exported PNGs reproduced the native engine’s RGB pixels exactly. When compared with the frozen Python V5 outputs, 25 exports differed by at least one pixel. The largest difference in any channel was 4 on a scale of 0–255.

For setup and commands, see [Verify Mini V5](development.md#verify-mini-v5). For help interpreting an individual portrait review, see [Read the refinement measurements](portrait-restoration.md#read-the-refinement-measurements).

## What was compared

| Comparison | Exact images | Differing pixels | Largest channel difference |
| --- | ---: | ---: | ---: |
| Release CLI export vs. native engine | 28 of 28 | 0 of 44,040,192 | 0 |
| Release CLI export vs. frozen Python V5 | 3 of 28 | 1,049 of 44,040,192 | 4 |
| Native engine vs. frozen Python V5 | 3 of 31 | 1,096 of 48,758,784 | 4 |

The sets overlap. The [release test](../crates/cli/tests/refine_parity.rs) used G02–G03 and S01–S26. A separate local check ran the native engine on the same pairs plus C09, C12 and C14, using the upstream Python input decoder and native Vision detection. All outputs were 1024 × 1536. A pixel counts once if any of its three RGB channels differs. These measurements assess implementation agreement. They do not measure likeness or visual quality.

The release test imported each pair, created and accepted a review, exported the accepted revision and validated the project. All 28 reviews reported `processed`. The output dimensions, RGB8 format and ICC profile checks passed. S18 also verified rejection of a tampered correction. The final assertion requires zero differing pixels across the entire set.

A separate SHA-256 comparison of the decoded RGB bytes matched every CLI export to its corresponding native result. This places the observed differences upstream of export for these cases. The native outputs also reproduced all 31 hashes from the previous post-fix run.

## Cases worth checking

| Case | Observation |
| --- | --- |
| S06 | Correcting silhouette resizing reduced the mismatch from 909 pixels to 9. Each remaining difference was one channel level. |
| S20 | The largest count of differing pixels, 427. The maximum channel difference was 2. |
| S14 | The largest channel difference, 4. The image had 40 differing pixels. |
| S18, S25, S26 | All three matched the frozen Python output exactly. A run restricted to these cases would miss the outstanding differences. |

### Profile masks and rounding

For matching full profiles, the [Vision bridge](../crates/engine/src/external/portrait/mini/native.mm) reads an 8-bit person mask from the candidate. The [silhouette resize](../crates/engine/src/external/portrait/mini/face.hpp) for these fixtures interpolates vertically, rounds to 8 bits and then interpolates horizontally. Only values **above 150** count as inside. A one-level change at that boundary can alter the correction area. Exact half-size reduction on both axes keeps the single-pass 2 × 2 average.

The resized masks for S01, S06, S16 and S26 matched the Python masks byte for byte. The [synthetic test](../spikes/test-mini.cpp) covers the rounding boundary and half-size case without private images. In a separate S06 diagnostic using the same recorded Vision observations, one pixel differed after warping, three after detail transfer and nine after the final contrast adjustment. The cause of the remaining differences is unresolved.

## Reference versions

- Apple Silicon, macOS 27.2.1, native OpenCV 4.11.0 and Python OpenCV 4.14.0.
- asdSR commit `52687d8`, frozen `v5-05` references and the [embedded checkpoint](../crates/engine/src/external/portrait/mini/asdrefine-mini-v5.asrf) in ASRF layout 6, 3,721 bytes.
- Checkpoint SHA-256 `5900f8f6560ed8fb2834f39f88651b2291e2bcb30e302805b63a2a30c84919bf`, checked by the [Rust adapter](../crates/engine/src/external/portrait/refine.rs).

The [Mini V4 report](mini-v4-validation.md) describes an earlier checkpoint and different reference outputs. Use the matching model and fixture versions when comparing runs.
