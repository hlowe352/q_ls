# q-ls

A language server for q/kdb+ 4.1: diagnostics (parse errors, code q rejects
such as `-x` or `1j 2`, unresolved names, dot notation on dictionaries, a
query reading a namespace's global by its bare name, a `y` read only in a
query, which is no parameter, unindented closing brackets), go to definition,
references, rename, hover, completion, semantic tokens, document and workspace
symbols, and call hierarchy, across every `.q` file in the workspace.

## Layout

- `crates/lexer`: tokenizer (logos)
- `crates/parser`: lossless syntax tree (rowan)
- `crates/server`: the `q-ls` server (tower-lsp-server)
- `crates/test-support`, `fuzz/`: test tooling

## Build and test

```sh
cargo build --release                   # target/release/q-ls
cargo install --path crates/server      # puts q-ls on your PATH
cargo test --workspace --all-targets
```

`rustup` installs the pinned toolchain (`rust-toolchain.toml`) on first build.
Optional tools:

- the latest q (`$Q_BIN`, else `~/.kx/bin/q`): the oracle tests compare the
  lexer's temporal readers, the parser's trees and the binder's global
  definitions against real q, and are skipped without it
- `cargo-fuzz`: the fuzz targets in `fuzz/`, built with the nightly pinned in `fuzz/rust-toolchain.toml`
- `cargo-llvm-cov`: coverage

`cargo qtree file.q` prints a file's syntax tree and its errors, and
`cargo qcheck file.q` compares the errors with what q does. `CLAUDE.md`
describes the conventions, what each test suite covers, and where a change's
tests go.

## Usage

The server speaks LSP over stdio. Neovim 0.11+:

```lua
vim.filetype.add({ extension = { q = 'q' } })
vim.lsp.config('q_ls', { cmd = { 'q-ls' }, filetypes = { 'q' }, root_markers = { '.git' } })
vim.lsp.enable('q_ls')
```

Claude Code's `LSP` tool starts q-ls once this repository's plugin is
installed, with `q-ls` on the `PATH` of the shell that runs `claude`:

```sh
claude plugin install q-ls --marketplace hlowe352/q_ls
```

or, in a session, `/plugin marketplace add hlowe352/q_ls` then
`/plugin install q-ls@q-ls`.

`q-ls check [path]` prints the diagnostics of every `.q` file under
`path` (default `.`) as `file:line:column: severity: message`, indexing its
nearest git root as the server does, and exits 1 if there are any (2 if
`path` holds no indexed `.q` file): for CI, a pre-commit hook, or a tool
with no diagnostics request.

q-ls reports only code q errors on. `q-lint [path]` (`cargo install --path
crates/lint`) reports opinions about code q runs, by rules each file's
nearest `.q-lint.toml` can turn off, raise, or add as q patterns:

```toml
[rules]
unused-local = "off"           # on by default: unused-local, repeated-param, unreachable, enlisted-argument,
                               # comparison-in-and, count-of-comparison, self-comparison, assignment-as-condition,
                               # reserved-column, query-only-parameter, allow-comment
namespace-switch = "warning"   # off by default: `\d .ns`
load-command = "warning"       # off by default: `\l a.q` for `system "l a.q"`
missing-semicolon = "warning"  # off by default: `a:1` for `a:1;` at the top level (a view has none)

[[rule]]
id = "global-set-in-function"
message = "`$N` is set from inside a function"
pattern = "$N"
inside = "lambda"
where.N = { kind = "global", role = "assigned", not_name = '^\.z\.' }

[layout]
indent = 4                     # a bracket's items and comments, past the line it opens on
closer_indent = 2              # a multi-line bracket's closer...
closer_own_line = true         # ...on its own line
blank_lines = 1                # around a multi-line top-level definition
assign_space = true            # `a: 1`, not `a:1`
```

`q-lint --fix` applies each fix that leaves the code doing what it did
(layout, `\l`, an assignment's `;`, an unused local's `a:`,
`.[f;enlist x]` to `@[f;x]`, a pattern's `fix`), checking each parses as
before; `--fix-unsafe` also deletes unreachable code; `--diff` previews.
A comment excuses a finding that starts or ends on its line or, on a line of
its own, the next:
`/ q-lint: allow unused-local (why)`; one that excuses nothing is reported.
The pattern language is documented in `crates/lint/src/patterns.rs`, the
layout rule in `layout.rs`.

A client keeps the server it started: after reinstalling, restart it
(`/reload-plugins` in Claude Code). `q-ls --version` names the commit
installed, and the server logs the one running; `q-ls --help` lists
the commands.

Each workspace folder is indexed from the git root containing it, as is an
opened file outside them all; names resolve across every root, so code split
over several repos works together. `.gitignore` / `.ignore` apply, and hidden
directories are skipped. An optional `.q-ls.json` (reloaded when it changes)
lists globals defined only at run time, fully qualified (a bare `proctype`
under `\d .proc` is `.proc.proctype`), so they don't warn as unresolved; each
file takes the nearest one in its directory or above it, so each git
submodule can keep its own:

```json
{ "suppress_unresolved": [".proc.proctype"] }
```

It can also name the directories of code the project loads from elsewhere,
relative to its own, for both the server and `q-ls check`. Each is indexed as
a workspace folder is, with its own `.q-ls.json`, so names resolve there; one
inside the project needs naming only if the project ignores it (save the
config again once a missing one exists outside it, or ignored). A rename
that would edit a library is refused, unless it starts in that library or a
workspace folder holds it too:

```json
{ "libraries": ["../TorQ"] }
```
