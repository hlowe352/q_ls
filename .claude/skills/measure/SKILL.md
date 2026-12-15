---
name: measure
description: Measure a q-ls change's test coverage, speed or fuzz results, and find what each CI job runs. Use before pushing a crates change, when the user reports an uncovered line, lost coverage or a PR's coverage comment, when a hot path changes or something got slower (benchmarks), or when fuzzing or reading a CI result.
---

# Coverage

Needs `cargo install cargo-llvm-cov`. CI has no q, so measure both ways. With
q, use the 2026.01.22 build (set `Q_BIN`, `QHOME` and `QLIC`): the latest
KDB-X fails some oracles (#406), and a failing test stops the report. Check
the exit status before reading the output, as no missing lines can also mean
no report.

```sh
rm -rf target/llvm-cov-target   # a stale build skews it
cargo llvm-cov --workspace --show-missing-lines
Q_BIN=/nonexistent cargo llvm-cov --workspace --show-missing-lines
```

Compare the missing lines with every line the diff adds or moves: the PR
comment counts a moved line as changed, so a gap that was on main shows up as
the PR's. Each one needs a test, or a known reason: code only the fuzzer or
benches call, or a q oracle's body, skipped without q. A line only q tests
reach is uncovered in CI: test it without q too, with a stand-in for q (as
`run_script`'s test uses `/bin/sh`). Remove a branch no input can reach rather
than test around it. `--summary-only` prints the totals.

# Benchmarks

Criterion, in each crate's `benches/`.

1. On main: `cargo bench -- --save-baseline main`.
2. On the branch: `cargo bench -- --baseline main`.
3. On main again, `--baseline main`, to measure drift (about ±3% on a laptop).

Trust only changes beyond the drift. Runs from different worktrees must share
one `CRITERION_HOME`, or main's baseline stays in its own `target/`. CI only
builds and smoke-runs benches: shared runners are too noisy to time.

# Fuzzing

Install from the repo root, with stable:
`cargo install cargo-fuzz --version 0.13.1 --locked`. Run from `fuzz/`, which
picks its pinned nightly:

```sh
cargo fuzz run <parse|document> corpus/<target> ../crates/parser/tests/data/real_q -- -max_len=4096 -max_total_time=60
```

Without `-max_total_time` it runs until stopped. The fixtures go second
because libFuzzer writes into the first directory.
`parse` checks the parser never panics and is lossless; `document` runs every
editor feature (`q_ls::exercise`).

# CI

The jobs are in `.github/workflows/` and `.github/actions/checks`. What they
don't say at a glance:

- macOS runs only on pushes to main, as its runners are scarce.
- A PR's coverage comment compares it with `main-coverage`, the artifact each
  push to main keeps.
- The fuzz smoke on main has no sanitizer, for speed; the nightly fuzz uses
  AddressSanitizer.
