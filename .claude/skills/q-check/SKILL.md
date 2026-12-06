---
name: q-check
description: Check how real q reads or runs q source before asserting or changing q-ls behaviour. Use for any question about q syntax or semantics (tokens, literals, comments, parsing, scoping, where q signals), when a test or review disagrees about q, and before any lexer, parser, binder or diagnostics change.
---

# Checking q behaviour against real q

Intuition about q edge cases is often wrong (`+\x` is an error; `` `a `b `` is
application, not a symbol vector). Real q decides; q-ls's own output never
does, since a wrong rule would confirm itself.

q is at `$Q_BIN`, else `~/.kx/bin/q`. A local q may report 5.0
(`.z.K`); treat it as 4.1 for syntax, since 5.0 changed no tokenizer,
literal, comment or parse rules. q 5 stamps errors with the time
(`'2026.12.06T18:19:04.349 length`).

## Pick the tool

| Question | Tool |
|---|---|
| Does q run it, or where does it signal, and what does q-ls say? | `cargo qcheck file.q`, or `cargo qcheck <<'EOF'` … `EOF` |
| What tree and errors does q-ls build? | `cargo qtree file.q`, or `cargo qtree <<< 'f[1'` |
| What structure does q give it? | `parse "text"` (structure only) |
| What does a form do? | `value "text"` (run it) |
| Where does q's tokenizer split words? | `-4!"text"` |

`cargo qcheck` runs the source in q: only check code you would run.

## Probe scripts

For `parse`, `value` or `-4!` over several cases, write a script file and run
q on it as its own command:

```sh
timeout 10 "${Q_BIN:-$HOME/.kx/bin/q}" probe.q -q
```

- Write the script with a quoted heredoc (`cat > probe.q <<'EOF'`) or Python,
  never `printf`: `printf '\\\\'` emits `\\` (exit), not `\`.
- Put it in a scratch directory, never the working tree.
- End it with `exit 0`, and keep `timeout 10`: an unclosed block comment
  leaves q waiting for input.
- Trap each case so an error prints instead of stopping the script:

```q
show @[{(1b;parse x)};"f[1;2]";{(0b;x)}];
show @[{(1b;value x)};"1 2+1 2 3";{(0b;x)}];
show -4!"a.b:1";
exit 0
```

- A one-char string is a char atom: write `(),"x"`.
- `type parse x` of `0h` means juxtaposition (application), not a vector.

## Checking a rule at scale

Hand cases miss regressions; a sweep found one rule broke 1,394 inputs that
hand cases and fuzzing missed.

- **Verdicts:** one q over a file of statements, one per line:
  `{parse "1 2"; $[first @[{(1b;parse x)};x;{(0b;x)}];".";"E"]} each read0 `:stmts.txt`,
  run from the directory holding `stmts.txt`. A symbol path stops at a
  character a symbol can't hold, such as `-`: for any other path use
  ``hsym `$"/path/to/stmts.txt"``.
- **Word boundaries:** sweep base inputs × every pair of word characters
  (digits, letters, `. : - + ' / \ < > =`) through `-4!`.
- **Quirk:** after a failed clock-vector `parse`, the next char-vector
  `parse` (`…1c`) can fail spuriously in the same process. Recheck any `…c`
  disagreement with one q per statement.
- **Against main:** run the same check on main (`git fetch`, then
  `git worktree add --detach <tmp> origin/main`, built in its own
  `target/`, not with `CARGO_TARGET_DIR` shared (CLAUDE.md, Workflow), and
  removed with `git worktree remove` after) and on the branch. Count
  disagreements with q and regressions (q and main agree, the branch differs);
  every regression needs an explanation.

## Recording what q does

A checked behaviour belongs in a test, not just a reply: the error tables or
`SNAPSHOTS` in `crates/parser/tests/snapshots.rs`, a line in
`crates/parser/tests/data/q_oracle.q`, or a `binding_oracle` case (see
CLAUDE.md, Tests). Quote the q output that settled it.
