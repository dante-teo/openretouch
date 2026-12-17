# Task 3: benchmark test consolidation

The duplication was mostly in building reports and successful job receipts, not in the behaviors checked. Discovery went from **28 to 23 methods (5 fewer, 17.9%)**. This is a reduction in test entry points, not five removed scenarios. Reaching 14 would require grouping checks that use different algorithms, fixtures or failure contracts.

| Module | Before → after | Retained scenarios |
|---|---:|---|
| `test_benchlib` | 11 → 8 | Metric matrix: faster timing despite a worker rebuild, leakage regression vs case-specific tolerance, fixed correctness failure and evidence path. Availability matrix: missing case, changed unsupported definition, lost runtime after completed quality failure vs prior execution error. Separate new required protection check. Environment matrix: host vs vision model changes across generic and semantic cases. History checks: completed, interrupted or missing predecessor; adjustment presence, changed revision, protection and refinement affect only following timings. Corpus licensing, source identity and non-overwrite checks remain separate from comparison. |
| `test_performance` | 7 → 5 | Command matrix: malformed JSON on zero exit, bounded timeout, signal interruption and persisted failed measurements. Artifact matrix: absent or unreadable image, absent or unreadable embedded ICC despite a successful receipt. Contact-panel pixel parity, intended edit revision and stopping dependents after edit/ICC failure remain independent. |
| `test_benchmark` | 4 → 4 | Pinned neck reference direction, lighting-specific bounds, warm-analysis failure receipts and per-mask coverage test different benchmark obligations. |
| `test_measure` | 2 → 2 | Brush sampling fringe and new boundary-step measurement exercise different pixel algorithms. |
| `test_qualification` | 4 → 4 | Historical baseline digest, recipe geometry/bounds and changed fingerprints, diagnostic vs required CLI exit, and core fixture/case/phase/metric gates (including optional case status). |

Comparison matrix rows construct fresh candidate reports; replay rows own separate run directories, measurements and receipts. Failures are labelled by input. No benchmark code, thresholds, manifests or historical results changed.

Verification: `python3 -m unittest discover -s spikes/benchmark -p 'test_*.py'` passed before (28) and after (23), using Python 3.12 and the pinned `requirements.txt` dependencies.
