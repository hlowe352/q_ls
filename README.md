# q-ls

A language server for q/kdb+ 4.1.

## Features

- **Diagnostics**: syntax errors, plus q's own static errors (prefix use of
  verbs such as `-x` or `+/x`, badly typed vector literals like `1j 2`, a
  select column and a `by` group sharing a name, dot notation on a dictionary),
  unresolved names, and closing brackets at column 0 that end a statement early.
- **Go to definition, references and rename**: q's scoping rules (no closures,
  locals fixed when a lambda compiles, `\d` namespaces), across every `.q` file
  in the workspace.
- **Hover**: built-in documentation, and the namespace-qualified name of
  globals (`cache` → `.cache.cache`).
- **Completion**: built-ins and names from the document and workspace.
- **Semantic tokens and document symbols**.

## Architecture

- **Lexer** (`crates/lexer`): tokenization via `logos`.
- **Parser** (`crates/parser`): a lossless CST via `rowan`, in the style of
  rust-analyzer. It reads expressions the way q does: right to left, no
  precedence, nouns and verbs.
- **Server** (`crates/server`): LSP via `tower-lsp-server`. One binder gives
  every name its meaning, and each feature reads it.

## Building and testing

```sh
cargo build --release          # the binary is target/release/q-ls
cargo test --workspace --all-targets
```

Two test suites compare the server with a real q 4.1 (`$Q_BIN`, else
`~/.kx/bin/q`). Without one, they are skipped. Fuzz targets live in `fuzz/`
(`cargo +nightly fuzz run parse` or `document`).

## Usage

The server talks LSP over stdio. Neovim 0.11+:

```lua
vim.filetype.add({ extension = { q = 'q' } })
vim.lsp.config('q_ls', { cmd = { 'q-ls' }, filetypes = { 'q' }, root_markers = { '.git' } })
vim.lsp.enable('q_ls')
```

The workspace is the git root above the editor's folder, or above the first
file opened. Without one, cross-file features are off. Files ignored by
`.gitignore` or `.ignore` are not indexed.

## Configuration

An optional `.q-ls.json` at the workspace root:

```json
{ "suppress_unresolved": [".proc.proctype", ".proc.procname"] }
```

`suppress_unresolved` lists names that are defined only at run time (from the
command line, a config file or a C library), so they don't warn as unresolved.
