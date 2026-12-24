---
name: q-check
description: Sweep a q rule's class through real q, on the branch and on main, before committing a lexer, parser, binder or diagnostics change, and write q probe scripts without the pitfalls that have bitten (escapes, hangs, a parse quirk). Use when settling a q rule at scale or when a probe gives a surprising answer.
---

# Checking q at scale

Hand cases miss regressions: sweeps found one rule broke 1,394 inputs that
hand cases and fuzzing missed, and two fixes in a row each broke over a
hundred words their own tests passed. Real q decides, never q-ls's output.

q is at `$Q_BIN`, else `~/.kx/bin/q`. The reference is the latest KDB-X,
5.0.20261216 (`.z.k` gives the date): builds before 5.0.20261023 read
temporal literals differently. q 5 stamps errors with the time
(`'2026.12.06T18:19:04.349 length`).

## Sweeping a rule

- **Inputs:** the rule's whole class, generated: each base form × every
  ending, separator or neighbour the rule could touch (for a word, every
  one- and two-char ending; for word boundaries, every pair of word chars:
  digits, letters, `. : - + ' / \ < > =`, through `-4!`).
- **Verdicts:** one q over a file of statements, one per line:
  `{parse "1 2"; $[first @[{(1b;parse x)};x;{(0b;x)}];".";"E"]} each read0 `:stmts.txt`,
  run from the directory holding `stmts.txt`. A symbol path stops at a
  character a symbol can't hold, such as `-`: for any other path use
  ``hsym `$"/path/to/stmts.txt"``. Compare with q-ls's errors from
  `cargo qtree` or a scratch test.
- **Against main:** run the same sweep on main (`git fetch`, then
  `git worktree add --detach <tmp> origin/main`, with its own
  `CARGO_TARGET_DIR`, removed with `git worktree remove` after) and on the
  branch. Count disagreements with q and regressions (q and main agree, the
  branch differs); every regression needs an explanation.
- **Keep it:** a sweep that found a class becomes a test, as an oracle
  (`word_oracle`, `token_oracle`) or table rows that run without q.

## Probe pitfalls

- Write a script with a quoted heredoc (`cat > probe.q <<'EOF'`) or Python,
  never `printf`: `printf '\\\\'` emits `\\` (exit), not `\`.
- Put it in a scratch directory, never the working tree; run it as
  `timeout 10 "${Q_BIN:-$HOME/.kx/bin/q}" probe.q -q` and end it with
  `exit 0`: an unclosed block comment leaves q waiting for input.
- Trap each case so an error prints instead of stopping the script:
  `show @[{(1b;value x)};"1 2+1 2 3";{(0b;x)}];`
- A one-char string is a char atom: write `(),"x"`.
- `type parse x` of `0h` means juxtaposition (application), not a vector.
- After a failed clock-vector `parse`, the next char-vector `parse`
  (`…1c`) can fail spuriously in the same process. Recheck any `…c`
  disagreement with one q per statement.
- `cargo qcheck` runs the source in q: only check code you would run.
