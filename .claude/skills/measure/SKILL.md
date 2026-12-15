---
name: measure
description: Measure a q-ls change's test coverage, speed or fuzz results, and what each CI job runs. Use before pushing a crates change (coverage), when a hot path changes (benchmarks), or when fuzzing or reading a CI result.
---

# Coverage

Needs `cargo install cargo-llvm-cov`. CI has no q, so measure both ways:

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

Criterion, over `real_q`: `parse` in q-parser; `features` in q-ls, with
`exercise` (every request at every token), and workspace `diagnostics` and
`references`.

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
cargo fuzz run <parse|document> corpus/<target> ../crates/parser/tests/data/real_q -- -max_len=4096
```

The fixtures go second because libFuzzer writes into the first directory.
`parse` checks the parser never panics and is lossless; `document` runs every
editor feature (`q_ls::exercise`).

# CI

- `ci.yml`: fmt, clippy pedantic, build, nextest (with a test results check)
  and rustdoc (`.github/actions/checks`), on Linux, and on macOS only on pushes
  to main, as its runners are scarce. On PRs, a sticky coverage and test
  comment against `main-coverage`, the artifact each push to main keeps. On
  pushes to main, a 60 s fuzz of each target (no sanitizer, for speed).
- `fuzz.yml`: 10 minutes nightly under AddressSanitizer.
- `docs.yml`: publishes rustdoc.
