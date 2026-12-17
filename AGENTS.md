# OpenRetouch

Preserve original photographs and user-owned project assets.

In CLI workflows, construct commands with the shared fixture helpers and use bounded output collection. Set worker, profile and budget overrides on the individual command, never on the test runner. Coordinate competing writes explicitly; do not use sleeps or assume which writer wins.

Keep engine unit fixtures independent of process-global resource settings. Use
project-local temporary assets and explicit budgets or render checkpoints for
boundary cases; do not change the test process environment or sleep to order IO.

Use the bounded functional-test environment in `docs/development.md`. Isolate
writable fixtures per run and wait for receipts or observable completion,
not elapsed time. Keep benchmark worker settings separate.

Keep locked Rust dependencies and pinned Python requirements in sync with core
validation. Never retry a failed test to count a pass. On a hang, isolate the
case, identify the missing state transition, and reap the owned process group
before removing its files. Test deadlines with a controlled clock or observer,
not a machine-speed assertion. Keep real-photo and model benchmarks optional.
