# OpenRetouch refactoring report

The starting checkout was OpenRetouch v0.20.0 at `6ca841a5b19c9f78fe9759f9eceef890468124a3`. The changes preserve native operator output and stage identities for valid inputs. New scaled inspection jobs use linear-light area filtering. The refactor also makes required qualification fail on incomplete evidence, reduces repeated raster work, bounds more of the rendering workspace and shortens selected SQLite write transactions.

## Implementation

| Area | Change |
| --- | --- |
| External patch authoring | The accepted range for `luminance_match` is finite 0 through 1. New edits and the generated schemas agree. A saved finite value outside this range retains its authored pixels and stage identity. Existing matching request receipts still replay. |
| Qualification | The photographic runner separates diagnostic comparison from named core, RAW, vision and full qualification. Required fixtures, completed phases and bounded checks are validated independently of historical comparison. The performance replay verifies edit and artifact receipts, stops dependent work on a failed phase and saves partial results. |
| CLI and tests | Typed command families own their arguments and execution. The root parses and dispatches. The protocol and receipt modules own JSON, diagnostics and exit behavior. Tests are grouped into protocol, project, render, retouch and review suites. All 55 original integration tests remain, with four additional tests. |
| Render execution | A running job snapshots its memory budget for pipeline checks. Job cancellation is checked during hashing, rendering, resize and staged output. Comparison, contact and style canvases contribute to the resident estimate. The existing transaction and atomic publication path handles the final cancellation race. |
| Delivery | A batch can reuse the verified raster of one revision for resized, sharpened and watermarked derivatives. The delivery checks coexistence with the base against its memory budget. When the derivative requires an owned render, the batch releases its base and renders separately. |
| Sampling | Exact quantiles select the required ranks in total float order and use the original interpolation. Channel buffers remove the interleaved copy and scratch array. Patch coverage is sampled only for its required rectangle, and secondary masks update the maximum accumulator directly. |
| Inspection previews | New jobs record area downsampling and accumulate premultiplied linear pixels. Older saved render plans keep bilinear inspection output on retry. Native previews and exports retain their previous samples. |
| Render checkpoints | New checksummed row stripes reduce verified full-checkpoint I/O for native ROIs. Legacy checkpoints still verify their whole digest. The entry budget includes headers. |
| Compound edits | The engine stages a bounded set of independent leading geometric selections before opening the write transaction. The commit validates the receipt, revision, source and stage identity and the stored mask asset. |
| Render diagnostics | Opt-in stderr traces measure stage time, logical cache reads and screened-solve residuals. A running job can reuse its most recent verified mask snapshot up to 128 MiB. |
| Review | Diagnostic version `review-v6` checks every changed pixel in the rendered operation footprint for hard protection. Broader diagnostic scans still use their reported stride. |
| Native execution | RAW processing and probes share bounded capture, deadlines and process-group cleanup on Linux and macOS. The optional vision installation probe uses the same mechanism. |
| Automation | Core checks run on Linux and macOS. Core photographic, Linux RAW and Apple Silicon vision qualifications have separate workflows. Python dependencies are pinned and the documentation checker verifies local links. |

## Repository map

| Boundary | Code |
| --- | --- |
| Commands, schemas, discovery and receipts | [Command families](../crates/cli/src/commands/mod.rs), [protocol](../crates/cli/src/protocol.rs), [capability discovery](../crates/cli/src/discovery.rs), [receipts](../crates/cli/src/receipts.rs) |
| Graph validation, dependency preparation and rendering | [Graph and stage model](../crates/engine/src/model.rs), [pipeline](../crates/engine/src/pipeline.rs), [job lifecycle](../crates/engine/src/render.rs), [encoding and verification](../crates/engine/src/export.rs) |
| Selections and review | [Mask storage and sampling](../crates/engine/src/selection/storage.rs), [mask evaluation](../crates/engine/src/selection/evaluate.rs), [retouch](../crates/engine/src/retouch/mod.rs), [diagnostic scan](../crates/engine/src/review/detection.rs) |
| Transactions, packaging and recovery | [Project](../crates/engine/src/project.rs), [compound requests](../crates/engine/src/compound.rs), [batch](../crates/engine/src/batch.rs), [package](../crates/engine/src/package.rs), [cleanup](../crates/engine/src/storage.rs) |
| Native dependencies and validation | [RAW adapter](../crates/engine/src/raw.rs), [vision adapter](../crates/engine/src/vision/runtime.rs), [vision workspace](../crates/vision/Cargo.toml), [photographic benchmarks](../spikes/benchmark/benchmark.py), [release replay](../spikes/benchmark/validate_performance.py) |

The product guide lists public commands, schema discovery and error codes. The architecture guide covers source-coordinate mappings, storage and rendering contracts. Historical operation conversions still follow the existing acceptance flow. [Product guide](PRODUCT.md#agent-protocol) · [Architecture](ARCHITECTURE.md)

## Measurement and qualification

The release replay used Debian 13 and Linux 6.18.64 on x86_64 with an AMD EPYC 9V74, a four-CPU cgroup quota and a 16 GiB memory cap. Both binaries used stable Rust 1.100.1, the locked workspace dependencies and the optimized release profile. The Cargo.lock SHA-256 is `c7c8c887687a89a0a6a94772d95b40f64f557c84e39c62e60e78659ea219e471`. The host reported SQLite 3.51.1, Little CMS 2.20 and libheif 1.23.6. The replay used four Rayon workers, a 3,072 MiB raster budget and a 512 MiB application cache. The delivery phase disabled the application cache. Empty-cache trials retained ordinary OS filesystem caching.

Each binary ran one warmup and three measured trials on each photo with alternating order. Wall time is median ± median absolute deviation. CPU and RSS are medians. Filesystem blocks are the process counters from `wait4`, including cache and receipt writes. Reads can come from already cached OS pages. The retained JSON includes both block counters, encoded bytes, response bytes and every trial.

| Workload | Baseline wall s | Candidate wall s | CPU s | Peak RSS MiB | Output blocks |
| --- | ---: | ---: | ---: | ---: | ---: |
| 24 MP three deliveries | 6.540 ± 0.054 | 2.494 ± 0.001 | 18.68 → 7.44 | 566 → 644 | 86,320 → 86,304 |
| 24 MP exact statistics | 3.476 ± 0.492 | 3.087 ± 0.215 | 5.34 → 3.55 | 838 → 747 | 750,016 → 750,016 |
| 24 MP cold PNG | 3.443 ± 0.137 | 3.866 ± 0.127 | 7.84 → 8.51 | 448 → 449 | 962,992 → 963,000 |
| 24 MP repeat PNG | 1.554 ± 0.027 | 1.604 ± 0.040 | 2.58 → 2.58 | 383 → 383 | 212,984 → 212,960 |
| 24 MP cold 512² ROI | 0.352 ± 0.000 | 0.383 ± 0.002 | 0.40 → 0.43 | 151 → 151 | 44,200 → 44,184 |
| 24 MP repeat 512² ROI | 0.030 ± 0.002 | 0.028 ± 0.000 | 0.03 → 0.03 | 112 → 112 | 2,376 → 2,384 |
| 24 MP Display P3 TIFF | 4.002 ± 0.204 | 3.805 ± 0.059 | 11.13 → 10.85 | 448 → 449 | 375,216 → 375,216 |
| 24 MP inspection preview | 2.107 ± 0.182 | 1.921 ± 0.034 | 5.55 → 5.39 | 448 → 449 | 758,184 → 758,176 |
| 24 MP before and after | 2.726 ± 0.236 | 2.350 ± 0.055 | 6.28 → 5.88 | 448 → 449 | 1,516,120 → 1,516,104 |
| 24 MP contact sheet | 0.278 ± 0.004 | 0.276 ± 0.008 | 0.29 → 0.29 | 387 → 387 | 1,056 → 1,048 |
| 45 MP three deliveries | 14.562 ± 0.184 | 5.311 ± 0.058 | 48.26 → 17.92 | 969 → 1,044 | 86,400 → 86,408 |
| 45 MP exact statistics | 6.625 ± 0.066 | 6.434 ± 0.026 | 14.06 → 11.53 | 1,574 → 1,402 | 8 → 8 |
| 45 MP cold PNG | 6.769 ± 0.193 | 7.118 ± 0.027 | 19.51 → 19.50 | 837 → 837 | 448,616 → 448,616 |
| 45 MP repeat PNG | 7.261 ± 0.193 | 7.388 ± 0.149 | 19.80 → 20.20 | 837 → 837 | 448,648 → 448,640 |
| 45 MP cold 512² ROI | 0.581 ± 0.162 | 0.458 ± 0.003 | 0.65 → 0.54 | 195 → 195 | 44,664 → 44,656 |
| 45 MP repeat 512² ROI | 0.036 ± 0.002 | 0.033 ± 0.002 | 0.04 → 0.04 | 195 → 195 | 2,888 → 2,888 |
| 45 MP Display P3 TIFF | 7.683 ± 0.312 | 8.004 ± 0.424 | 24.98 → 25.02 | 837 → 837 | 710,224 → 710,216 |
| 45 MP inspection preview | 4.691 ± 0.018 | 4.647 ± 0.044 | 15.45 → 15.38 | 837 → 838 | 8,584 → 8,576 |
| 45 MP before and after | 6.969 ± 0.109 | 7.190 ± 0.033 | 22.80 → 22.69 | 869 → 869 | 17,040 → 17,032 |
| 45 MP contact sheet | 4.450 ± 0.122 | 4.315 ± 0.057 | 15.27 → 14.93 | 844 → 844 | 1,096 → 1,088 |

Batch reuse delivered a substantial reduction in wall and CPU time at the cost of a larger peak while the immutable base was resident. Exact statistics reduced peak RSS while preserving the result digest, and median CPU time fell on both photos. Full export, ICC and ROI timings varied by image and cache condition. The 24 MP cold PNG and ROI medians increased in this sample. A provisional same-host budget for the next run is the baseline median plus the largest of two baseline median absolute deviations, 5% of the baseline median or 10 ms. On this fixture that gives about 3.72 s for the cold PNG and 0.370 s for the cold ROI. Both candidate medians exceed those provisional limits, making the 24 MP cold path a priority for stage profiling. Overall render latency remains unqualified.

PNG, JPEG, TIFF, native ROI, previews, comparisons, batch artifacts and statistics matched across both releases in all four trial pairs. The first strict replay exited 1 because contact captions include independently generated short photo IDs. The corrected check verified the archived raw artifacts and compared their mapped image panels from the same trials. Those panels matched exactly.

The measured baseline binary SHA-256 is `4fcf7d0a3d7b23c7b75d97f13d90beba7ede4c75a8c52cbdc78a654bcf53cdb6`. The measured candidate SHA-256 is `bf70b59874928e034b4de204ce621355ca80c0351724a62e6e3d13967ef65350`. The candidate timing build predates the compatibility adjustment for historically authored out-of-range blends and the final placement of capability discovery. The replay exercised valid values and registered the build identity in its evidence.

| Source | Encoded dimensions | SHA-256 |
| --- | --- | --- |
| people-24mp.jpg | 6000 × 4000 | `fa353e8de9f50b3c73e7192230a06fd75537e66a86ca7a813d3226248178c6cc` |
| daphne-huber-45mp.jpg | 8256 × 5504 | `8d70d21183e939197ec8c656bf0fcf98fba94b7e088ad6d4e2a2d06a38cb9052` |

The immutable R7 report retains SHA-256 `277c1e2ca8f87d4d4301299600cc976040f59ae85e6a22d3bef5c76342986e96`.

### Local and photographic verification

| Check | Outcome |
| --- | --- |
| `cargo fmt --all --check` | Passed |
| `cargo clippy --workspace --all-targets --locked -- -D warnings` | Passed |
| `cargo build --workspace --locked` and locked release build | Passed |
| `cargo test --workspace --locked` | Passed 59 CLI integration, 1 CLI unit and 82 engine tests |
| `python3 -m unittest discover -s spikes/benchmark -p 'test_*.py'` | Passed 27 tests |
| Documentation links, `git diff --check`, batch-example shell syntax | Passed |
| `cargo fmt --manifest-path crates/vision/Cargo.toml --all --check` | Passed |
| Apple Silicon worker lint, build, tests and runtime checks | Open on the supported host |
| RawTherapee 5.13 real-camera qualification | Nine pinned camera sources and 18 revisions validated using the official Linux x86_64 executable. |

The baseline Rust format, lint and build checks passed. An initial test run with the application cache disabled produced six cache- and memory-dependent failures. The same baseline CLI test binary passed all 55 tests with the normal cache setting. The final gate used the normal cache setting.

The initial refactor release build SHA-256 is `a07ae7b921a814a2c3332b1188b2928d78259a54f04114461c419090419c507a`.

The full photographic core suite verified all six source files on both builds. The original runs reported five failures. Two were a measurement defect that counted the legitimate addition of a regional checkpoint as a change to the warm full-render layout. The corrected export checks passed on both builds at 24 MP and 45 MP. They verify cold/repeat output identity, ROI/full pixel identity, the warm full-render cache layout and preservation of existing entries when a regional checkpoint is added.

With the corrected export results, 15 of 18 core cases evaluated successfully. All available before/after, native and full-pair evidence digests matched between the baseline and final build. The original authored recipes produced these three failures on the baseline and on the initial refactor.

| Case | Check | Baseline and candidate | Existing bound |
| --- | --- | ---: | ---: |
| `skin-smooth` | Texture retention | 1.06821 | 0.65 to 0.995 |
| `makeup-protected-smoothing` | Texture retention | 1.06298 | 0.70 to 0.995 |
| `boundary-flyaway` | Strand contrast gain | −0.000571 | At least 0 |

The final build also passed the current replay's receipt, artifact and digest checks on a third pinned photograph, `marina-7891.jpg`. In three additional alternating trials on that photograph, median time from a successful cancel receipt to the export process completing fell from 2.536 ± 0.033 s to 0.296 ± 0.101 s. The verifier confirmed that cancellation published no artifact, then checked that a new attempt produced the same output digest on both builds. These trials cover running export and retry. Native-worker and publication-boundary latency require separate runs.

The original photographic diagnostic comparison also flagged six timings from single executions with concurrent host work. The alternating release replay supplies the timing comparisons above.


### Cache locality, mask reuse and write contention

These paired measurements used the same 24 MP fixture and release settings, with one warmup and three measured trials per build, alternating order. The first ROI was requested after the full stage had been rendered into a 512 MiB application cache. The masked ROI applied three localized exposures using the same source-grid mask with the render cache disabled. The compound workload resolved three overlapping ellipses at source resolution. An independent connection attempted `BEGIN IMMEDIATE` every 4 ms to observe the interval in which SQLite reported its writer lock busy.

| Workload | Baseline median ± MAD | Candidate median ± MAD | Other observations |
| --- | ---: | ---: | --- |
| 512² ROI from a full cache entry | 128.4 ± 12.0 ms | 41.7 ± 0.7 ms | CPU 136.1 → 49.3 ms. RSS 201 → 202 MiB |
| Cache read and verification in that ROI | 90.0 ± 2.4 ms | 9.4 ± 0.6 ms | 384,000,032 → 33,804,008 logical bytes |
| Repeat of that ROI | 25.6 ± 1.6 ms | 28.8 ± 0.8 ms | The small regional checkpoint already exists |
| 512² ROI with three edits using the same mask | 551.9 ± 8.8 ms | 404.1 ± 0.5 ms | CPU 628.6 → 443.1 ms. RSS 201 → 202 MiB |
| Three-mask compound command | 323.8 ± 0.7 ms | 330.6 ± 12.1 ms | Identical mask asset digests and replayed receipts |
| Observed SQLite writer-busy interval | 310.2 ± 3.0 ms | 8.2 ± 0.01 ms | Endpoints are approximate at 4 ms polling resolution |

The first cropped checkpoint reads roughly 32 MiB of cache data, plus the full source's digest verification and normal artifact I/O. The logical-byte count includes cache headers and digest-checked stripes even when operating-system pages are warm. The first ROI wrote a regional checkpoint in both releases and used similar output-block counts. All locality artifacts matched the corresponding rectangle of the full export. The repeated mask decoded once in the candidate, and the final native digest was identical across binaries.

The first transaction implementation verified masks by decoding them again while holding the lock. Its 459 ms median command time was slower than the 334 ms baseline in that experiment. The retained implementation hashes the exact compressed stream emitted when a fresh mask is staged. It recomputes that digest over the published file under the lock. If the compressed proof is unavailable or differs, it verifies the full logical asset before committing. The new transaction effort is concentrated in source and asset verification and database changes. The corpus measured one contention workload. Compound requests with pre-existing compressed assets or dependency-driven masks retain their ordinary full verification path.

The separate 24 MP command replay captured verification, decode, color conversion, plan, graph, cache, resize, encode and publication stages. Its native PNG, JPEG, TIFF, ROI and statistics digests matched across all four pairs. The intended preview, comparison and contact changes produced different digests. This run overlapped build activity. The cold PNG medians of 3.168 ± 0.086 s and 3.980 ± 0.952 s illustrate the run's timing variability. The candidate spent a median 1.44 s in PNG encoding, 1.50 s in graph execution, 0.41 s in input color and 0.14 s in decode. Scaled preview resize took about 46 ms at 1,000 pixels on the long edge. The focused locality measurements above provide the lower-noise comparisons.

A narrower replay repeated these cases on the same 24 MP fixture after builds and other qualification workloads completed. Each build had one warmup and three measured trials with alternating order. Cold means empty application cache with ordinary OS file caching. Every native digest matched across cold and warm output and across the two builds.

| Workload | Baseline wall s | Candidate wall s | CPU s | Peak RSS MiB | Output blocks |
| --- | ---: | ---: | ---: | ---: | ---: |
| Cold full PNG | 4.194 ± 0.026 | 3.420 ± 0.116 | 8.996 → 8.714 | 448 → 448 | 962,928 → 962,944 |
| Warm full PNG | 2.296 ± 0.097 | 2.038 ± 0.100 | 3.481 → 3.339 | 383 → 382 | 212,920 → 212,920 |
| Warm 1,000-pixel preview | 0.373 ± 0.039 | 0.336 ± 0.035 | 0.404 → 0.464 | 389 → 389 | 8,144 → 7,928 |
| Cold 512² ROI | 0.343 ± 0.005 | 0.401 ± 0.029 | 0.397 → 0.447 | 150 → 150 | 44,144 → 44,144 |
| Warm 512² ROI | 0.028 ± 0.001 | 0.027 ± 0.001 | 0.035 → 0.036 | 109 → 109 | 2,360 → 2,360 |

The narrow replay recorded lower cold and warm full-render medians. Cold ROI varied more, and the candidate's cold ROI was slower in this sample. The near-identical warm ROI remains a low-cost path. The revised preview filter retains a CPU cost even when the source stage is already cached.

The release binary SHA-256 for these focused results is `1ac5c579fb81a7e4e33b0f234107b9f6a5645551fce7d6a055cfcaf9efe4de64`. The baseline is the initial renderer with timing probes enabled, SHA-256 `869b17b94ee226922ac5e0005ceb956491b89f315a979cc4283769f8bce5afbe`.

### Current recipe qualification

The current required core suite passed all 18 cases across six checksum-pinned photos. It passed 103 bounded checks. The same current recipes passed on the starting renderer. The immutable R7 report, historical case definitions, native operators, source coordinates and quality thresholds retain their historical values.

| Case | Historical recipe metric | Current recipe metric | Bound |
| --- | ---: | ---: | --- |
| Skin texture refinement | 1.06821 | 0.992678 | 0.65–0.995 |
| Makeup-protected texture refinement | 1.06298 | 0.989226 | 0.70–0.995 |
| Boundary flyaway contrast gain | −0.000571 | 0.000821 | At least 0 |

The two smoothing cases use the existing adaptive operator and existing dedicated qualification recipes. The boundary flyaway uses the same brush path and a reviewed donor 10 pixels farther right and 5 pixels higher. The case uses strand mode and an explicit support rectangle. Outside-support and hard-protected changed-pixel counts were zero in these cases. The current native inspection, repair, mask and comparison PNGs matched across the two builds. The generated external candidate had identical decoded pixels with different ImageMagick timestamps. The 18 full-pair images changed with the scaled preview filter. The required comparison also evaluated its current core gate successfully. The historical comparison returned status 1 on manual-heal spot contrast gain. The v0.20.0 starting build and this release both measured 0.032560, while pinned R7 measured 0.035833. Both passed their absolute bounds.

### Preview evidence

Error is the mean absolute difference in premultiplied linear sRGB plus alpha against an independent exact-area reference constructed from the exported native pixels. The preview output is 8-bit sRGB, which contributes residual quantization error. Native source exports were byte-identical on all five inputs.

| Input | Bilinear error | Area error |
| --- | ---: | ---: |
| Checkerboard, stripe, slanted and transparent edges | 0.125980 | 0.001446 |
| marina-7891.jpg | 0.005626 | 0.000900 |
| bengali-bride.jpg | 0.008676 | 0.000847 |
| bonanni.jpg | 0.011036 | 0.001210 |
| people-24mp.jpg | 0.005670 | 0.000590 |

Area filtering averages the source samples represented by each destination pixel. It reduces false high-frequency detail at thumbnail scale and softens some one-pixel features. The saved render filter applies only to scaled evidence. Native review crops and delivery encoding remain available for evaluating sharpness and the source grid.

An independent synthetic geometry probe sampled transparent checkerboard and stripe patterns under projective and radial minification. A 4×4 subpixel footprint reduced mean error against a 24×24 reference from 0.05995 to 0.00209 for perspective and from 0.06081 to 0.00233 for radial distortion. The prototype used 16 inverse mappings per output pixel. Production perspective and lens sampling still use their previous algorithms. The synthetic experiment leaves real-photo quality, fusion and engine cost open.

### Screened-heal diagnostics

The screened solver reports its stopping criterion separately from its equation residual. The existing early-exit criterion is a maximum RGB update below 0.00015, with a cap at 72 iterations. The optional trace records whether that criterion was met, the last update and maximum equation residual over active samples. The native renderer retains the current final iterate. The diagnostic condition does not change which pixels are published.

| Support | Active pixels | Iterations | Maximum equation residual |
| --- | ---: | ---: | ---: |
| Manual portrait repair | 216 | 13 | 0.000477 |
| Automatic portrait repair | 216 | 9 | 0.000441 |
| Large synthetic support | 28,020 | 33 | 0.000579 |
| Irregular synthetic support | 33,621 | 68 | 0.000588 |
| Narrow synthetic support | 2,072 | 12 | 0.000514 |
| Two disconnected synthetic repairs | 3,512 each | 8 and 9 | 0.000471 and 0.000456 |

All cases in the table met the existing update tolerance and preserved pixels outside their tested support. Increasing the lighting variation on the irregular input reached all 72 iterations with an update of 0.000188 and a residual of 0.000740. The trace correctly recorded that the update tolerance was missed. Pixels outside the stroke bounds remained exact. The experiment leaves the relationship between a missed tolerance and visible defects open, so the solver continues to use its qualified iteration schedule.

### RAW matrix

The official RawTherapee 5.13 x86_64 AppImage SHA-256 was `746a3509a234804c3a5f66649006ac29ac67f193a8559d2297357949a890b097`. The camera matrix verified all nine originals, expected dimensions, 32-bit float TIFF development, the embedded RTv4_sRGB profile, guarded replay and rendering without the installed backend after development. Final project validation checked nine sources and 18 revisions. The separate required RAW suite passed both Canon EOS R and Sony DSC-R1 cases, including four bounded checks.

## Compatibility

The on-disk project schema remains at 13 and JSON envelopes remain at version 1. The new optional `preview_filter` in stored render plans distinguishes current area previews from historical bilinear previews. Rust callers that construct a `RenderPlan` directly can provide `None` for the historical behavior. New striped checkpoints retain the existing stage identity and are disposable. If an older executable is used with a striped checkpoint, it can recompute the stage. Existing external patches with historically authored finite strengths outside the new authoring range retain their pixel behavior and existing matching receipts.

### Reproduction

Run the [core photographic qualification](../.github/workflows/photographic-qualification.yml), the [Linux RAW camera workflow](../.github/workflows/raw-qualification.yml), or the [Apple Silicon vision workflow](../.github/workflows/vision-qualification.yml) for the applicable host. Use the [performance replay](../spikes/benchmark/validate_performance.py) with the pinned comparison executable and `--runs 3 --warmups 1 --profile-stages`. The retained verification reports contain expected revisions, artifact and fixture hashes, toolchain and binary identities, and measured phase outcomes.

## Remaining qualification

The Apple Silicon vision worker has its own format, lint, build, test, and runtime qualification workflow. Formatting passed locally. This Linux x86_64 environment could not run the supported vision worker, model stack, or Apple native cancellation tests. Load and inference-stage performance also remain unmeasured on that host.

The engine still falls back to a full dependency prefix for geometry, lens and donor-dependent operations where the native footprint has no proven bound. The default 512 MiB render-cache budget excludes a complete 45 MP float checkpoint. Filter kernels and codecs still have individual uninterruptible calls. Source identity checks remain on later deliveries. On the measured 24 MP source, digest verification accounted for about 7 ms per cold full export. Retaining the check has a small cost compared with graph execution and encoding. Raster budgets estimate selected live engine buffers. Observed process RSS can exceed those estimates.
