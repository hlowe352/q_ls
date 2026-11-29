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

Some tests compare against a real q 4.1 (`$Q_BIN`, else `~/.kx/bin/q`) and are
skipped without one. Contributor notes are in `CLAUDE.md`.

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
