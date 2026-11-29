# q-ls

A language server for q/kdb+ 4.1. It provides diagnostics (syntax errors, q's
static errors, unresolved names), go to definition, references, rename, hover,
completion, semantic tokens and document symbols, across every `.q` file in the
workspace.

## Layout

- `crates/lexer`: tokenizer (logos)
- `crates/parser`: lossless syntax tree (rowan)
- `crates/server`: the `q-ls` server (tower-lsp-server)
- `crates/test-support`, `fuzz/`: test tooling

## Build and test

```sh
cargo build --release                   # target/release/q-ls
cargo test --workspace --all-targets
```

`rustup` installs the pinned toolchain (`rust-toolchain.toml`) on first build.
Optional tools:

- a q 4.1 binary (`$Q_BIN`, else `~/.kx/bin/q`): two test suites compare the
  parser and the name resolution against real q, and are skipped without it
- a nightly toolchain and `cargo-fuzz`: the fuzz targets in `fuzz/`
- `cargo-llvm-cov`: coverage

`cargo run -p q-parser --example print_tree -- file.q` prints a file's syntax
tree. `CLAUDE.md` describes the conventions, what each test suite covers, and
where a change's tests go.

## Usage

The server speaks LSP over stdio. Neovim 0.11+:

```lua
vim.filetype.add({ extension = { q = 'q' } })
vim.lsp.config('q_ls', { cmd = { 'q-ls' }, filetypes = { 'q' }, root_markers = { '.git' } })
vim.lsp.enable('q_ls')
```

The workspace is the nearest git root, and `.gitignore` / `.ignore` apply. An
optional `.q-ls.json` there lists names defined only at run time, so they don't
warn as unresolved:

```json
{ "suppress_unresolved": [".proc.proctype"] }
```
