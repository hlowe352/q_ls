# Workflow

- `main` is branch-protected: every change is a squash-merged PR. Never merge on your own initiative: run `gh stack merge` or `gh pr merge` only when the user explicitly asks for that merge. Never force-push without asking.
- Branch with `git checkout -b`, or for parallel work a worktree under `.claude/worktrees/`, removed with `git worktree remove` once its PR is merged or closed. Never share a `CARGO_TARGET_DIR` between checkouts: cargo reuses one's builds in the other, with the first's paths baked in (fixture tests fail with `NotFound`; `cargo clean -p q-test-support` fixes it). Stage explicit paths, not `git add -A`.
- Read the `raise-pr` skill before opening or editing a PR, a stack or an issue.
- These must pass before each commit and push (chain them with `&&` or `if`, never `;`); CI runs them with `RUSTFLAGS=-D warnings`:

```sh
cargo fmt --check && cargo fmt --check --manifest-path fuzz/Cargo.toml &&
cargo clippy --workspace --all-targets -- -D warnings -W clippy::pedantic &&
cargo test --workspace --all-targets --no-fail-fast &&
RUSTDOCFLAGS="-D warnings" cargo doc --workspace --no-deps
```

- A pre-commit hook (`.githooks/install`) runs the fmt and clippy checks. Never skip it (`--no-verify`/`-n`, or by overriding `core.hooksPath`).
- Fix clippy warnings rather than suppressing them; an `#[allow]` needs a comment saying why.
- The toolchain is pinned in `rust-toolchain.toml`: bump it deliberately, fixing new lints in that PR, and with it the nightly in `fuzz/rust-toolchain.toml`, to one dated after that release.
- Keep the crates atomic: small single-purpose units (one q rule, one helper) that larger rules compose. Reuse or extract a unit rather than duplicate logic, and fix a rule where it lives, at every site, rather than special-casing its symptoms. Code is minimal and readable: no speculative generality, no clever compression, no work undone later (errors raised then filtered out). Prefer a change that cuts code. Rules follow q's syntax tree, not one codebase's habits (TorQ).
- On a bug or review finding, name the q rule it breaks and add a test covering the whole class. File unrelated bugs found along the way as issues rather than widening the PR.
- Settle the q rule in q, then write the change from it. Before committing a change to how q-ls reads q, sweep its class through q on the branch and on main, and explain every regression (`q-check` skill).
- Before pushing a change to the crates, in order:
  1. If it adds a mechanism (a node or token kind, a type, a tree walk), run `/simplify` once.
  2. If it changes behaviour, run the `reviewer` agent on the final commit, telling it what q showed. Fix a design finding by reworking the change from its rule in one pass, not by patching on top. A pure move or rename needs no reviewer: diff the moved code against the old instead.
  3. Check coverage with q and without it (`measure` skill): each line the change adds or moves that no test runs needs a test, or a known reason.
- Keep this file and the README short; detail goes in module docs, and a procedure in a skill.
- Probes and experiments go in a scratch directory outside the repo. Never `rm -rf` inside the repo (`target/llvm-cov-target` aside, for coverage): its ignored directories (`fuzz/corpus/`) hold untracked data.
- Inspect a parse tree with `cargo qtree file.q` (or `cargo qtree <<< 'f[1'`); it prints each error's `line:column` and the text it covers, as a Rust string to paste into an error table.

# Architecture

- `crates/lexer` (`q-lexer`, logos) → `crates/parser` (`q-parser`, lossless rowan CST) → `crates/analysis` (`q-analysis`: the binder, builtins and shared tree queries, no editor protocol) → `crates/server` (`q-ls`, tower-lsp-server; `lib.rs` holds the modules, `main.rs` serves them). q-ls reports only code q errors on; opinions belong in a linter. `crates/test-support` (`q-test-support`) runs a real q for the oracle tests; `fuzz/` is a separate workspace with the fuzz targets.
- `q_parser::ast` holds typed views (`Assign`, `Binary`, `Call`, `Apply`, `Lambda`, `Literal`, `Dict`, `Table`, `Select`): read structure through them, not by child position, and add an accessor there when a rule needs one. Parentheses around a name or a noun change nothing (`(a):1` is `a:1`), so views read down through them (`unparen`) and out (`outer`); they do change a verb (`(+) x` is k's monadic `+`, flip), an item of vector notation (`(1) 2`) and a view (`(a)::1`).
- Parser: `lex` lexes with line context (comments, the `\` terminator, `k)`/`p)` lines, number signs) for `Parser::new`; grammar rules emit `Event`s; `sink::build` builds the tree.
- Server: `WorkspaceIndex` stores every document (open editor text wins over disk); each workspace folder (or opened file outside them) adds its git root as a root, and indexing walks it with the `ignore` crate; each file takes the nearest `.q-ls.json` above it (`config::Configs`). `binder::Bindings` is the only place names get meaning (a role and a symbol per name token); features look up the cursor's name with `name_at`, what it reads with `WorkspaceIndex::target` (`t` of `t.c`), and never classify tokens themselves. Each LSP feature is one module (`goto_def`, `references`, `rename`, `hover`, `completion`, `semantic`, `symbols`, `workspace_symbols`, `call_hierarchy`, `diagnostics`).
- A new LSP feature needs: its module; its capability and handler in `backend.rs`; a call in `q_ls::exercise` (`lib.rs`, so it is fuzzed); a request in `tests/lsp.rs`'s `every_request_is_routed`.
- A new node kind goes in `syntax_kind.rs` and needs a case in `q_oracle.rs`'s `to_q`; without one, the oracle checks only that q accepts statements containing it, not their trees.
- Offsets: `TextSize`/`u32` in the CST and stored definition sites, `usize` bytes in `Document`, `ParseError` and features, LSP `Position` (UTF-16) only via `Document::offset_of`/`position_of`.

# q semantics

Check behaviour against a real q 4.1 before changing it: intuition about q edge cases is often wrong, and q-ls's own diagnostics never settle a question about q. `cargo qcheck file.q` (or the source on stdin) shows whether q runs it or where it signals, beside q-ls's errors; `parse` shows structure only (run a form with `value` to see what it does); `-4!"text"` shows where q's tokenizer splits words. Each rule is documented where it is implemented: line context in `lex.rs`, literals in `crates/lexer`, grammar in `grammar/` (what q rejects in a well-formed tree in `validate.rs`), names in `binder.rs` (its walk, the symbols that name globals, namespaces and values in `binder/`), signals in `diagnostics.rs`. The ones easiest to get wrong, each of which q has caught:

- Right to left with no precedence and no prefix verbs (`-x` is an error). Never add precedence.
- No closures. A name is local iff it is a parameter or the target of a plain `name:` in that lambda.
- Under `\d .ns` a bare `a` means `.ns.a`, with no fallback to root `a`.
- qSQL keywords are plain `Ident`s matched by text; a name is a column iff `syntax::in_row_context`. In `select[n]`, `n` is plain code; only `>c` reads columns.
- `/` starts a comment only at line start or after whitespace. Only a line that is exactly `/` at column 0 opens a block comment (`k)/` is a comment line); outside one, a line that is just `\` at column 0 ends the script.
- A bare `\r` is a blank, not a line end (` \ra:1` is an indented line). An indented line continues the q line, past comment lines.
- A literal's type is its last char (a type letter) or its shape; q reads the text before the letter with that type's cast, and a null is an error (`1D12:30:45h.` is a timespan: the `h` isn't last). A vector reads the items before its deciding item with that type's cast; text after it joins only a char or symbol vector.
- `name::` is a view only at the start of a statement line, `k)` lines too; any other `::` assigns a global at once. `$[a;b]` is cast, not cond. An empty signature slot is a parameter (`{[;]1}` takes 2).
- A dotted name reads by path: `t.c` is entry `c` of `t`. So a namespace amend's key holding any `.` names no global, and `b` and `b.c` are not separate names. Only a symbol q applies (a callee, `@`/`.`, bare `value`/`get`/`eval`) names a global.

# Parser gotchas

- Rowan attaches whitespace and comments to the *next* token, so `node.first_token()` may be trivia: use `q_parser::first_token`.
- Change `qsql_stop` / `qsql_comma_stop` only through `with_qsql_flags`, which restores them; bracketed sub-parsers clear both.
- A column-0 line is a fence: past it the parser sees the end of the text, and only `grammar::root` moves on (`Parser::next_statement`). Grammar rules never test for newlines; open brackets with `Parser::enclose`, which reports one a fence cuts off.

# Tests

`cargo test -p <package> <name>` runs a subset (e.g. `cargo test -p q-ls goto_def`). Tests are tables of exact results. Where each kind of change is tested:

- **Lexer**: `CASES` in `lexer/src/token.rs` (input → token kinds).
- **Parser**: `parser/tests/snapshots/`, one module per area, each table beside the test that reads it: `trees.rs` (`SNAPSHOTS`, exact trees; `SHAPES`, node kinds present or absent); error tables, with the span each error must cover, and `CLEAN` inputs in `literals.rs`, `expressions.rs`, `qsql.rs`, `lambdas.rs`, `statements.rs` (column-0 lines, comments, commands) and `recovery.rs`. An input q rejects goes in an error table. `parser/tests/corpus.rs` parses every fixture: `tests/data/real_q` (real q code), `tests/data/corpus` (tree-sitter-q examples, from `scripts/extract_corpus.sh`) and the root `test_data/`.
- **Server**: tables in each feature module (`CASES` in `goto_def`, `references`, `hover`; `UNRESOLVED`, `DICT_DOT` in `diagnostics`). Scoping changes are tested in `goto_def`'s `CASES`. Positions are marked `«` (cursor) and `»` (expected site) via `workspace_index::tests::markers`; `{uri, doc, index}` there build documents and multi-file workspaces. `tests/lsp.rs` drives the binary over stdio.
- **Lint** (`crates/lint`, q-lint): each built-in rule's table in `rules.rs`, config in `config.rs`, fixes (`FIXES` in `lib.rs`; `tests/fix_oracle.rs` against q), and `tests/cli.rs` (the binary over a directory of files and configs).
- **Paren invariance**: `server/src/paren_invariance.rs` wraps each expression of the fixtures (and its `CASES`) in parentheses and requires the same binder and symbol output.
- **Snapshots**: `server/src/snapshots.rs` records what the binder and document symbols make of every fixture file. `UPDATE_SNAPSHOTS=1 cargo test -p q-ls snapshots` accepts a change; review the `git diff`.
- **q oracles** (need q 4.1 at `$Q_BIN` or `~/.kx/bin/q`; skipped otherwise). Add a case for any grammar or scoping change. Known differences go in the oracle's `KNOWN` (`q_oracle_known.txt` for `q_oracle.rs`):
  - `parser/tests/q_oracle.rs`: trees, against q's `parse`, for every fixture statement and each line of `tests/data/q_oracle.q`.
  - `script_oracle` (`parser/tests/common`) and the generated `script_sweep.rs`: multi-line sources, run as q scripts.
  - `parser/tests/token_oracle.rs`: words, against q's tokenizer (`-4!`).
  - `lexer/tests/clock_oracle.rs`: the clock readers, against q's literals.
  - `server/src/binding_oracle.rs`: the globals the binder records, in six contexts (`CASES`).
- **Coverage, benchmarks, fuzzing and CI**: the `measure` skill.
