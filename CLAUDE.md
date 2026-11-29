# Workflow

- `main` is branch-protected: every change is a squash-merged PR. Stack dependent PRs with `gh stack link <pr>…` (bottom first).
- Branch with `git checkout -b`, never `git worktree add`. Stage explicit paths, not `git add -A`.
- The toolchain is pinned in `rust-toolchain.toml` (CI uses the same); bump it deliberately and fix new lints in that PR.
- These must pass before committing; CI runs them with `RUSTFLAGS=-D warnings`:

```sh
cargo fmt --check
cargo clippy --workspace --all-targets -- -D warnings -W clippy::pedantic
cargo test --workspace --all-targets
cargo run -p q-parser --example print_tree -- file.q   # inspect a parse tree
```

- Fix clippy warnings rather than suppressing them; an `#[allow]` needs a comment saying why.

# Architecture

- `crates/lexer` (logos) → `crates/parser` (lossless rowan CST) → `crates/server` (`q-ls`, tower-lsp-server; `lib.rs` holds the modules, `main.rs` serves them). `crates/test-support` runs a real q for the oracle tests; `fuzz/` holds the fuzz targets.
- Parser: `Parser::new` lexes with line context (comments, the `\` terminator, `k)`/`p)` lines, number signs); grammar rules emit `Event`s; `sink::build` builds the tree.
- Server: `WorkspaceIndex` stores every document (open editor text wins over disk); indexing walks the git root with the `ignore` crate. `binder::Bindings` is the only place names get meaning (a role and a symbol per name token); features look up the cursor's name with `name_at` and never classify tokens themselves. Each LSP feature is one module (`goto_def`, `references`, `rename`, `hover`, `completion`, `semantic`, `symbols`, `diagnostics`), wired up in `backend.rs`.
- Offsets: `TextSize`/`u32` in the CST and stored definition sites, `usize` bytes in `Document`, `ParseError` and features, LSP `Position` (UTF-16) only via `Document::offset_of`/`position_of`.

# q semantics

Check behaviour against a real q 4.1 (`q script.q -q`) before changing it: intuition about q edge cases is often wrong, and `parse` shows structure only (run a form with `value` to see what it does). The rules are documented where they are implemented: expressions in `grammar/expressions.rs`, names and namespaces in `binder.rs`. The ones easiest to get wrong:

- Right to left with no precedence and no prefix verbs (`-x` is an error). Never add precedence.
- No closures. A name is local iff it is a parameter or the target of a plain `name:` in that lambda.
- Under `\d .ns` a bare `a` means `.ns.a`, with no fallback to root `a`.
- qSQL keywords are plain `Ident`s matched by text; a name is a column iff `syntax::in_row_context`.
- `/` starts a comment only at line start or after whitespace; a column-0 `\` line ends the script.

# Parser gotchas

- Rowan attaches whitespace and comments to the *next* token, so `node.first_token()` may be trivia: use `syntax::first_token`.
- Change `qsql_stop` / `qsql_comma_stop` only through `with_qsql_flags`, which restores them; bracketed sub-parsers clear both.

# Tests

`cargo test --workspace --all-targets` runs everything; `cargo test -p <crate> <name>` runs a subset. Tests are tables of exact results. Where each kind of change is tested:

- **Lexer**: `CASES` in `lexer/src/token.rs` (input → token kinds).
- **Parser**: `parser/tests/snapshots.rs`: `SNAPSHOTS` (exact trees), `SHAPES` (node kinds present or absent) and error tables (`PREFIX_VERBS`, `BAD_VECTORS`, `INVALID_LITERALS`, with the span each error must cover). `parser/tests/corpus.rs`: every file in `tests/data/real_q` (real q code) and `tests/data/corpus` (tree-sitter-q examples), and every `CLEAN` input, parses without errors. An input q rejects goes in an error table instead.
- **Server**: tables in each feature module (`CASES` in `goto_def`, `references`, `hover`; `UNRESOLVED`, `DICT_DOT`, `UNINDENTED_CLOSE` in `diagnostics`). Positions are marked `«` (cursor) and `»` (expected site) via `workspace_index::tests::markers`. `tests/lsp.rs` drives the binary over stdio (sync, indexing, file watching, config, root detection); cross-file behaviour is tested there.
- **q oracles** (need q 4.1 at `$Q_BIN` or `~/.kx/bin/q`; skipped otherwise): `parser/tests/q_oracle.rs` compares the tree of every fixture statement and of each line of `tests/data/q_oracle.q` with q's `parse` (known gaps in `q_oracle_known.txt`; a stale entry fails). `server/src/binding_oracle.rs` checks the binder against q in six contexts (`CASES`, with deliberate differences in `KNOWN`). Add an oracle case for any grammar or scoping change.
- **Fuzz** (nightly and `cargo install cargo-fuzz`): `cargo +nightly fuzz run <parse|document> fuzz/corpus/<target> crates/parser/tests/data/real_q -- -max_len=4096`. `parse` checks the parser never panics and is lossless; `document` runs every editor feature (`q_ls::exercise`). The fixtures go second because libFuzzer writes into the first directory.
- **Coverage** (`cargo install cargo-llvm-cov`): `rm -rf target/llvm-cov-target && cargo llvm-cov --workspace --summary-only` (a stale build skews it).
- **CI**: `ci.yml` runs fmt, clippy pedantic, build, test and rustdoc on Linux and macOS, plus a 60 s fuzz of each target on pushes to main; `fuzz.yml` fuzzes 10 min nightly; `docs.yml` publishes rustdoc.
