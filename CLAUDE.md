# Workflow

- `main` is branch-protected: every change is a squash-merged PR.
- Branch with `git checkout -b`, or for parallel work a worktree under `.claude/worktrees/` (gitignored, and skipped by the indexer); once its PR is merged or closed, remove it with `git worktree remove`. Never share a `CARGO_TARGET_DIR` between checkouts: cargo reuses one's builds in the other, with the first's paths baked in (fixture tests fail with `NotFound`; `cargo clean -p q-test-support` fixes it). Stage explicit paths, not `git add -A`.
- Label each issue you raise with its kind (`bug`, `enhancement` or `documentation`) and each area it touches (`lexer`, `parser`, `server`, `ci`).
- The toolchain is pinned in `rust-toolchain.toml` (CI uses the same); bump it deliberately and fix new lints in that PR. Fuzzing uses the nightly pinned in `fuzz/rust-toolchain.toml`: bump it with the stable pin, to a nightly dated after that release.
- These must pass before each commit and push (chain them with `&&` or `if`, never `;`; in a stack, at every branch tip); CI runs them (tests via `cargo nextest`) with `RUSTFLAGS=-D warnings`:

```sh
cargo fmt --check && cargo fmt --check --manifest-path fuzz/Cargo.toml &&
cargo clippy --workspace --all-targets -- -D warnings -W clippy::pedantic &&
cargo test --workspace --all-targets --no-fail-fast &&
RUSTDOCFLAGS="-D warnings" cargo doc --workspace --no-deps
```

- A pre-commit hook runs the fmt and clippy checks above. Install it once per clone with `.githooks/install` (Claude sessions do this on start), and never skip it (`--no-verify`/`-n`, or by overriding `core.hooksPath`). Cherry-picks, rebase picks and merges don't run it; CI checks every PR.
- Fix clippy warnings rather than suppressing them; an `#[allow]` needs a comment saying why.
- Keep the crates atomic: small single-purpose units (one q rule, one helper) that larger rules compose. Reuse or extract a unit rather than duplicate logic, and fix a rule where it lives, at every site, rather than special-casing its symptoms. Code is minimal and readable: no speculative generality, no clever compression.
- On a bug or review finding, name the q rule it breaks and add a test covering the whole class. File unrelated bugs found along the way as issues, with q evidence and a repro, rather than widening the PR.
- Write each change from the q rule it implements, once q has settled that rule. Before committing a change to the crates, remove from it any special case for one input, any work undone later (errors raised then filtered out), and any rule written in more than one place; state its net non-test lines, and the code it makes deletable, in the PR body.
- Before pushing a change to the crates, run `/simplify` once if it adds a mechanism (a node or token kind, a type, a pass) or over 30 net non-test lines; then run the `reviewer` agent on the final commit, telling it what q showed. Fix a design finding by reworking the change from its rule in one pass, not by patching on top.
- Before pushing a change to the crates, check its coverage (**Coverage** below, with `--show-missing-lines`): each line it adds that no test runs needs a test, or a known reason (code only the fuzzer or benches call). A branch no input can reach is a design problem: remove it rather than test around it.
- Stack dependent PRs (`gh-stack` skill, installed on session start), one atomic layer per PR. PRs that edit the same fixtures (`q_oracle.q`, the `snapshots.rs` tables) must be stacked, or they conflict once one merges. A stack built with `gh stack link` needs `gh stack checkout <pr>` before the local commands. A stack is ready when every PR's `mergeStateStatus` is `CLEAN`: after pushing to a lower PR, restack the ones above (`gh stack rebase --upstack`, `gh stack push`).
- Never merge on your own initiative: run `gh stack merge` or `gh pr merge` only when the user explicitly asks for that merge (both prompt for approval).
- PR, commit and issue text stands alone: cite PRs, issues and commits by number, never a conversation.
- q symbols start with a backtick. A title (PR, issue or commit subject) renders only single-backtick spans, so name a symbol there in words ("the symbol `.`", "`set` on a symbol"). In a body, wrap code that holds a backtick in double backticks with inner spaces (`` `a set 1 ``) or a code block.
- Probes and experiments go in a scratch directory outside the repo. Never `rm -rf` inside the repo: its ignored directories (`fuzz/corpus/`) hold untracked data.
- Inspect a parse tree with `cargo qtree file.q` (or `cargo qtree <<< 'f[1'`), an alias for the `print_tree` example; it prints each error's `line:column` and the text it covers, as a Rust string to paste into an error table.

# Architecture

- `crates/lexer` (`q-lexer`, logos) → `crates/parser` (`q-parser`, lossless rowan CST) → `crates/server` (`q-ls`, tower-lsp-server; `lib.rs` holds the modules, `main.rs` serves them). `crates/test-support` (`q-test-support`) runs a real q for the oracle tests; `fuzz/` is a separate workspace with the fuzz targets.
- `q_parser::ast` holds typed views (`Assign`, `Binary`, `Call`, `Apply`, `Lambda`, `Literal`, `Dict`, `Table`, `Select`): read structure through them, not by child position, and add an accessor there when a rule needs one. Parentheses around a name or a noun change nothing (`(a):1` is `a:1`), so views read down through them (`unparen`) and out (`outer`); they do change a verb (`(+) x` is k's monadic `+`, flip), an item of vector notation (`(1) 2`) and a view (`(a)::1`).
- Parser: `Parser::new` lexes with line context (comments, the `\` terminator, `k)`/`p)` lines, number signs); grammar rules emit `Event`s; `sink::build` builds the tree.
- Server: `WorkspaceIndex` stores every document (open editor text wins over disk); each workspace folder (or opened file outside them) adds its git root as a root, and indexing walks it with the `ignore` crate; each file takes the nearest `.q-ls.json` above it (`config::Configs`). `binder::Bindings` is the only place names get meaning (a role and a symbol per name token); features look up the cursor's name with `name_at`, what it reads with `WorkspaceIndex::target` (`t` of `t.c`), and never classify tokens themselves. Each LSP feature is one module (`goto_def`, `references`, `rename`, `hover`, `completion`, `semantic`, `symbols`, `workspace_symbols`, `call_hierarchy`, `diagnostics`).
- A new LSP feature needs: its module; its capability and handler in `backend.rs`; a call in `q_ls::exercise` (`lib.rs`, so it is fuzzed); a request in `tests/lsp.rs`'s `every_request_is_routed`.
- A new node kind goes in `syntax_kind.rs` and needs a case in `q_oracle.rs`'s `to_q`; without one, the oracle checks only that q accepts statements containing it, not their trees.
- Offsets: `TextSize`/`u32` in the CST and stored definition sites, `usize` bytes in `Document`, `ParseError` and features, LSP `Position` (UTF-16) only via `Document::offset_of`/`position_of`.

# q semantics

Check behaviour against a real q 4.1 before changing it (`q-check` skill; `cargo qcheck file.q`, or the source on stdin, shows whether q runs it or where it signals, beside q-ls's errors): intuition about q edge cases is often wrong, q-ls's own diagnostics never settle a question about q, `parse` shows structure only (run a form with `value` to see what it does), and `-4!"text"` shows where q's tokenizer splits words. The rules are documented where they are implemented: comments, the terminator and number signs in `parser.rs` (`lex`); literal tokens in `lexer/src/token.rs`, and how q reads a clock (`12:30`, `123:45v`) in `lexer/src/clock.rs`; expressions and compositions in `grammar/expressions.rs`, which literals join a vector in `grammar/vectors.rs`, qSQL clauses in `grammar/qsql.rs`, and what q rejects in a well-formed tree in `grammar/validate.rs`; names, namespaces and what dot notation reads in `binder.rs`; where it signals in `diagnostics.rs`. The ones easiest to get wrong:

- Right to left with no precedence and no prefix verbs (`-x` is an error). Never add precedence.
- No closures. A name is local iff it is a parameter or the target of a plain `name:` in that lambda.
- Under `\d .ns` a bare `a` means `.ns.a`, with no fallback to root `a`.
- qSQL keywords are plain `Ident`s matched by text; a name is a column iff `syntax::in_row_context`.
- `/` starts a comment only at line start or after whitespace; outside a block comment, a line that is just `\` at column 0 ends the script.

# Parser gotchas

- Rowan attaches whitespace and comments to the *next* token, so `node.first_token()` may be trivia: use `q_parser::first_token`.
- Change `qsql_stop` / `qsql_comma_stop` only through `with_qsql_flags`, which restores them; bracketed sub-parsers clear both.
- A column-0 line is a fence: past it the parser sees the end of the text, and only `grammar::root` moves on (`Parser::next_statement`). Grammar rules never test for newlines; open brackets with `Parser::enclose`, which reports one a fence cuts off.

# Tests

`cargo test --workspace --all-targets` runs everything; `cargo test -p <package> <name>` runs a subset (e.g. `cargo test -p q-ls goto_def`). Tests are tables of exact results. Where each kind of change is tested:

- **Lexer**: `CASES` in `lexer/src/token.rs` (input → token kinds).
- **Parser**: `parser/tests/snapshots.rs`: `SNAPSHOTS` (exact trees), `SHAPES` (node kinds present or absent) and error tables (`PREFIX_VERBS`, `BAD_VECTORS`, `INVALID_LITERALS`, with the span each error must cover). `parser/tests/corpus.rs`: every `.q` file in `tests/data/real_q` (real q code) and `tests/data/corpus` (tree-sitter-q examples, from `scripts/extract_corpus.sh`), every `CLEAN` input and the root `test_data/` files parse as expected (`errors.q` with its errors). An input q rejects goes in an error table instead.
- **Server**: tables in each feature module (`CASES` in `goto_def`, `references`, `hover`; `UNRESOLVED`, `DICT_DOT` in `diagnostics`). Scoping changes are tested in `goto_def`'s `CASES`. Positions are marked `«` (cursor) and `»` (expected site) via `workspace_index::tests::markers`; `{uri, doc, index}` there build documents and multi-file workspaces. `tests/lsp.rs` drives the binary over stdio (sync, indexing, file watching, config, roots and folder changes, request routing).
- **Paren invariance**: `server/src/paren_invariance.rs` wraps each expression of every short fixture statement (and its `CASES`) in parentheses and requires the same binder and symbol output.
- **Snapshots**: `server/src/snapshots.rs` records what the binder and document symbols make of every `real_q` and `corpus` file in `server/tests/snapshots`; any behaviour change shows as a diff there. `UPDATE_SNAPSHOTS=1 cargo test -p q-ls snapshots` accepts it; review the `git diff`.
- **q oracles** (need q 4.1 at `$Q_BIN` or `~/.kx/bin/q`; skipped otherwise): `parser/tests/q_oracle.rs` compares the tree of every fixture statement and of each line of `tests/data/q_oracle.q` with q's `parse` (known gaps in `q_oracle_known.txt`; a stale entry fails). `script_oracle` (in `snapshots.rs` and `corpus.rs`, via `tests/common`) runs each multi-line table input and `test_data/` file as a q script, after a prelude defining the names and files they read: q must run it iff q-ls finds no error, and otherwise run the text before the statement holding q-ls's first error and signal by that statement's end. `parser/tests/script_sweep.rs` runs it over generated scripts: each multi-line building block (line break, comments, terminator, system command) at every token boundary of a set of statements (known differences in its `KNOWN`, by issue). `parser/tests/token_oracle.rs` checks q-ls's words against q's tokenizer (`-4!`) over the fixtures' lines and a sweep of every short string (known differences in its `KNOWN`, by issue). `lexer/tests/clock_oracle.rs` checks the clock readers against q's literals. `server/src/binding_oracle.rs` checks which globals the binder records against q in six contexts (`CASES`, with deliberate differences in `KNOWN`). Add an oracle case for any grammar or scoping change.
- **Fuzz** (`cargo install cargo-fuzz --version 0.13.1 --locked` from the repo root, with stable; run from `fuzz/`, which picks its pinned nightly): `cargo fuzz run <parse|document> corpus/<target> ../crates/parser/tests/data/real_q -- -max_len=4096`. `parse` checks the parser never panics and is lossless; `document` runs every editor feature (`q_ls::exercise`). The fixtures go second because libFuzzer writes into the first directory.
- **Benchmarks** (criterion, over `real_q`): the `parse` bench in q-parser; the `features` bench in q-ls, with `exercise` (every request at every token), and workspace `diagnostics` and `references`. To check a change's cost: `cargo bench -- --save-baseline main` on main, then `cargo bench -- --baseline main` on the branch, then main again with `--baseline main` to measure drift (about ±3% on a laptop); trust only changes beyond it. CI only builds and smoke-runs them (`--all-targets`); shared runners are too noisy to time.
- **Coverage** (`cargo install cargo-llvm-cov`): `rm -rf target/llvm-cov-target && cargo llvm-cov --workspace --summary-only` (a stale build skews it).
- **CI**: `ci.yml` runs fmt, clippy pedantic, build, nextest (with a test results check) and rustdoc on Linux and macOS (`.github/actions/checks`; macOS only on main and PRs into main, as its runners are scarce); on PRs, a sticky coverage and test comment against `main-coverage`, the artifact each push to main keeps; plus a 60 s fuzz of each target on pushes to main (no sanitizer, for speed); `fuzz.yml` fuzzes 10 min nightly under AddressSanitizer; `docs.yml` publishes rustdoc.
