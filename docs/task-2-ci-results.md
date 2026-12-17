# Integrated CI and suite results

Baseline: [task 1 inventory](task-1-test-inventory.md), `f4ee0c8` on Apple
Silicon, not the older consolidation audits. Before means the former Core
sequence, after means `bash spikes/test.sh`. Counts are distinct Rust tests
and Python methods in that inventory, not assertions, runner executions,
example scripts, archive checks or benchmark trials.

| Metric | Before | After | Improvement |
|---|---:|---:|---|
| Default warm wall, seconds | 54.453 | 7.431 | 86% less, observed across runs |
| Default count | 186 | 101 | 85 fewer (46%) |
| Total inventory | 186 | 186 | No deletions |
| Integration (native/process/render boundaries) | 24 in default | 24 daily | 24 off PRs |
| E2E | 61 in default | 61 daily | 61 off PRs |
| Hosted regular CI duration | unavailable | unavailable | Not measured |
| Duplicate suite executions per regular run | 0 | 0 | None introduced |
| Line/branch coverage | unavailable | unavailable | No configured instrumentation |

The integration bucket includes internal render tests, not 24 third-party
services. The two optional analysis tests outside Core still give 188 total
with analysis included; daily now selects them without repeating upscale.
Historical 181 → 171 consolidation is not a saving in this comparison.

## Evidence and limits

- Offline Cargo, incremental disabled, shared target, two build/test/Rayon
  workers, single-thread numeric libraries, Python 3.12.12 with the three
  pinned wheels installed offline. The warm run passed 74 Rust + 27 Python.
  Task 1's final warm run was 6.102 s. These are single observations, not
  controlled benchmark distributions.
- Cold: task 1 measured empty-target **build/list**, not full execution,
  at 241.74 s before and 83.44 s during the split. Here the first empty-target
  default passed in 223.533 s including contention with E2E listing for the
  Cargo lock (96 s E2E build); no comparable full cold baseline. Do not
  extrapolate to hosted runners. A few minutes looks plausible with a warm
  dependency cache and one Linux job, but cold compilation, Clippy, dependency
  downloads and runner load remain risks. Cache keys separate compiler,
  platform, architecture and lockfiles; pip uses pinned requirements.
- No tests removed or merged in this split. Capability checks now dispatch
  in process, HDR rejection stays fast, and Python comparison avoids interpreter
  startups. Feature gating avoids compiling workflow-only schema dependencies.
  Receipts, rollback, geometry, mask invariants and error handling remain fast;
  native cancellation, cache recovery, concurrent publication, pixel output and
  historical replay retain separate scheduled checks. The inventory explains
  why their failure modes are not interchangeable.
- Compared passing Rust names with integration and E2E listings: 74 + 17 + 61
  disjoint, all six workflow targets present. Python listings: 27 + 7 disjoint.
  Task 1 records passing functional tiers on the unchanged suite; this stage
  verified discovery rather than repeating those pipelines. Counts do not
  establish coverage. Focused protocol, engine and Python examples, rustfmt,
  Clippy with warnings denied (workspace and model-free vision), Python
  compilation and link checks passed locally.
- `actionlint` checked all four workflows. Core retains docs exclusions,
  cancellation and one fast invocation. Daily selection defaults to all;
  integration exercises platform-specific process handling on both hosts,
  Linux owns full E2E, Mac repeats project/render for cache, publication and
  worker boundaries. Examples reuse successful package builds or build independently.
  Archive checks launch both binaries in fresh roots without uploading.
  Linux RAW qualification runs independently of the functional matrix.
  Release remains dispatch-only with unchanged signing and artifacts.
- Weekly replay builds pinned `f4ee0c8` and candidate separately, rotates
  trials with its own budgets, and gates checksum and output parity, not
  latency. Missing arguments, missing fixture failure records and output
  reuse rejection were checked without a real replay. ShellCheck and stubbed
  downloads checked runtime-only vs full vision selection (1 vs 6 fetches)
  and invalid options. No CI dispatch, Linux execution, real downloads,
  external examples, native analysis, signing/packaging or timing replay was
  performed here. Offline guard tests accepted the worker argument error and
  rejected loader errors, wrong statuses and invalid baseline selections. RAW (jq and RawTherapee 5.13), full photo/model qualification
  and historical reference-binary experiments are not claimed as CI passes.
