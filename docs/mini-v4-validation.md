# asdRefine Mini V4 validation

This historical report covers Mini V4. See the [Mini V5 results](mini-v5-validation.md) and [current validation instructions](development.md#verify-mini-v5).

The macOS Refine operation uses Apple Vision, native C++ image processing and Apple Accelerate. All 28 release CLI exports matched the frozen V4 RGB samples exactly on an Apple M1 Max running macOS 27.2.1. This result covers the tested photographs and Vision version. It does not establish that every output will preserve identity.

## Integration

The [Rust adapter](../crates/engine/src/external/portrait/refine.rs) verifies source hashes, the stage 0 full frame, orientation, opaque inputs, dimensions and profiles. The embedded ASRF v5 checkpoint has 1,626 parameters and 2,759 bytes. Its SHA-256 is `c62dc49042c3f10ad7893d96af2cdc3affa459795990bb3470e9cf9ffee04cb0`. Both the embedded digest and whole file are checked before loading. Six networks share immutable decoded weights. Each invocation owns its working images.

The [native pipeline](../crates/engine/src/external/portrait/mini/inference.hpp) locates landmarks on the original, checks alignment, estimates local motion and confidence, resamples the candidate, corrects contours and eyelids and verifies mask containment. When pixels change, the review stores an editable patch. The accepted revision supports native RGB8 PNG export with the candidate's ICC data. Refine uses a new receipt key. The former flow, restoration, expression and custom portrait backend and its Python helper were removed. Automatic, manual and saved Vision points remain available for stroke matching and regional edits.

[Build setup](../spikes/build-refine.sh) pins static OpenCV 4.11.0 and verifies its archive. [Distribution notices](../THIRD_PARTY_NOTICES.md) cover the linked libraries. The executable links system Vision and Accelerate. Refine requires no interpreter, model downloads or external asdSR installation. The build can require network access. No release was packaged.

## Pixel and visual checks

The [release workflow test](development.md#verify-mini-v5) imported each original and retained ImageGen file, reviewed, accepted, exported and validated each project. Python inference with recorded Vision observations separately reproduced all 28 frozen results. The sets comprised S01–S26 and G02–G03. Every candidate and export was 1024 × 1536 with no embedded ICC profile. Synthetic tests covered tagged sRGB, rejected Display P3 candidates, alpha, grayscale and orientation.

| RGB measurement against frozen output | Mean absolute error | Maximum error |
| --- | ---: | ---: |
| Entire image | 0 | 0 |
| Allowed face region | 0 | 0 |
| Eyes | 0 | 0 |
| Mouth | 0 | 0 |

The comparison reconstructed the Python face masks with padding 0.195, intersected positive support with the reference crop and counted changed pixels against ImageGen. All 3,045,536 changed pixels fell inside that support. Eye and mouth statistics used respective mask weights above 0.05. The private sheets show original, ImageGen, prior release, Python V4, native V4 and absolute error amplified 32 times at matched scales.

S18 shows the narrower smiling eye. S15 avoids copying the degraded source color cast. S21 matched the reference around the glasses, where occlusion still limits visual judgment. S25 reproduced the softer lip edge. G02 and G03 matched the frozen eye and mouth details on unfamiliar faces. These observations compare implementations. They are not a blind human identity evaluation.

## Apple Silicon measurements

The measurements below used instrumented builds before the timing probes were removed from production. Each optimized kernel ran once per pair in order from S01 through S26, then G02 and G03. Cold is the first call including Vision startup and model initialization. Warm is the mean of the other 27 different cases. Inputs were decoded before timing. Calls include Vision, flow, rendering and mask checks. The network column overlaps registration and rendering. Peak RSS includes the validation process and libraries. CPU usage is aggregate user plus system time divided by wall time for that process. GPU utilization counters were unavailable.

| Backend | Cold ms | Warm ms | Vision ms | Registration ms | Warp and composite ms | Networks ms | Pairs/s | Peak MiB | CPU |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| Native CPU | 1051 | 911 | 20.7 | 621.6 | 268.1 | 55.3 | 1.09 | 788 | 123% |
| Accelerate | 1040 | 894 | 18.0 | 608.1 | 268.1 | 36.6 | 1.11 | 783 | 124% |
| Custom Metal hybrid | 1079 | 873 | 18.7 | 587.1 | 267.2 | 17.6 | 1.14 | 827 | 125% |
| ccv NNC Metal hybrid | 1350 | 917 | 19.1 | 620.6 | 277.5 | 61.4 | 1.07 | 790 | 118% |

The [Draw Things manifest](https://github.com/drawthingsai/draw-things-community/blob/main/Package.swift) and [Swift NNC manifest](https://github.com/liuliu/s4nnc/blob/main/Package.swift) identified ccv revision `e83d9bda46f5f27833a5ab1d164ba6aa4bb4c861`. The prototype called [ccv NNC's Metal backend](https://github.com/liuliu/ccv/blob/e83d9bda46f5f27833a5ab1d164ba6aa4bb4c861/lib/nnc/cmd/blas/mps/ccv_nnc_gemm_mps.m) directly through C, with cached GPU weights, GEMM, Swish, GEMM and synchronized return to CPU. Swift wrapper overhead was excluded. Both hybrids offloaded the three dense networks. Convolution, registration and image processing remained native CPU work apart from Vision's internal scheduling.

Only CPU and Accelerate were exact. Metal differed by one RGB code value at one pixel on S03 and ccv did likewise on S05. The custom kernel saved about 21 ms warm over Accelerate, with higher peak memory. The ccv path incurred transfers, tensor allocation and first-use compilation. Neither experimental backend ships. Accelerate uses tiled single-precision matrix multiplication with bounded scratch storage. Registration dominates. The implementation keeps OpenCV filtering, interpolation and border behavior to preserve parity. No separate vImage replacement was benchmarked.

## End to end

| Measurement | Previous CLI 2.12 | Mini V4 release build |
| --- | ---: | ---: |
| Mean portrait review | 1.046 s | 1.562 s |
| Mean create through validated export | 4.703 s | 3.688 s |
| Total for 28 workflows | 131.67 s | 103.28 s |

The previous CLI used Quality inputs for S01–S26 and bicubic originals for G02 and G03, where Quality was unavailable. Mini V4 used camera originals throughout. The review step took longer with Mini V4. Differences in input size and project I/O also affected the full workflow. These single-machine results are observations, not performance thresholds.

The timed Mini V4 CLI test peaked at 658 MiB RSS. Python pair inference took 1.792 s cold and 1.590 s warm, excluding detection and decoding, with 1,219 MiB peak harness RSS. The stripped arm64 CLI grew from 21,173,232 to 24,677,368 bytes compared with the installed release.

## Post-fix verification

The [local test tiers](development.md#unit-and-integration-tests) ran on Apple Silicon with stable Rust and Python 3.12. All selected tests passed. The integration tier ran the Rust tests marked ignored in the fast tier.

| Check | Result |
| --- | --- |
| Fast | 92 Rust and 37 Python tests, plus native numerical, concurrency and mask checks |
| Integration | 17 Rust and 7 Python tests |
| End-to-end CLI | 71 tests across all six workflow targets |
| [Private release comparison](development.md#private-release-comparison) | 28 of 28 matched the frozen RGB samples. All 28 PNG files were byte-identical to the earlier native exports. |
| Static checks | Rust formatting, Clippy, Python compilation and dependencies, shell syntax, workflow linting, CI guards, comments and documentation links passed |

The final release comparison took 108.27 seconds with default PNG settings, project validation and an additional tampering check on S18. The benchmark table above describes a separate timed run.

**Input handling.** Synthetic fixtures covered 16-bit grayscale orientation, PNG cICP signals, an ICC profile labeled “Linear sRGB” and a single JPEG with an MPF signature inside a comment. The importer still rejects multi-picture JPEG markers. A sparse patch test verified that pixels between two changed points remained intact.

**Project compatibility.** The new CLI validated a format-4 project created by OpenRetouch 2.12 and reopened its own format-5 review. OpenRetouch 2.12 rejected the newer file with an unsupported-version error. The separate automatic landmark workflow returned the same crop and all 87 points as 2.12 on S21.

**Scope.** These checks ran locally. Hosted CI, other platforms, release packaging and independent GUI applications remain unverified. This checkout contains no GUI target.
