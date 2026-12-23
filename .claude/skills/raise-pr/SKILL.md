---
name: raise-pr
description: Write, open or update a q-ls pull request, stack of pull requests, or issue, with this repo's rules for titles, bodies, labels and stacks. Use before opening or editing any PR or issue here; the gh-stack skill covers the stack commands.
---

# Text

- It stands alone: cite PRs, issues and commits by number, never a
  conversation.
- A PR's title and body become its squash commit on `main`: write the body as
  plain commit text (no bold or long bullets), with `Fixes #N` for its issue,
  ending with the Claude Code line only.
- q symbols start with a backtick, and a title (PR, issue or commit subject)
  renders only single-backtick spans: name a symbol there in words ("the
  symbol `.`", "`set` on a symbol"). In a body, wrap code that holds a
  backtick in double backticks with inner spaces (`` `a set 1 ``) or a code
  block.
- Label an issue with its kind (`bug`, `enhancement` or `documentation`) and
  each area it touches (`lexer`, `parser`, `server`, `lint`, `ci`), and one
  priority: `P1` (next: wrong or harmful in day-to-day use, or guards against
  it), `P2` (soon: real, but uncommon) or `P3` (later: rare inputs, or clock
  words). A bug has q evidence and a repro.

# Stacks

- One atomic layer per PR. Open them with `gh stack submit --auto`:
  `gh pr create` leaves them unlinked.
- PRs that edit the same fixtures (`q_oracle.q`, the `parser/tests/snapshots/`
  tables) must be stacked, or they conflict once one merges.
- A stack built with `gh stack link` needs `gh stack checkout <pr>` before the
  local commands.
- After pushing to a lower PR, restack the ones above
  (`gh stack rebase --upstack`, `gh stack push`). The checks must pass at every
  branch tip.
- A stack is ready when every PR's `mergeStateStatus` is `CLEAN`.
