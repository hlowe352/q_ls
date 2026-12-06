#!/bin/sh
# PreToolUse hook on Bash: before a `git commit`, run the fmt and clippy
# checks CLAUDE.md requires, in the directory the command runs in (so a
# worktree checks itself). Exit 2 blocks the commit and shows Claude why.
input=$(cat)
printf '%s' "$input" | jq -r '.tool_input.command' | grep -Eq '(^|[;&|[:space:]])git([[:space:]]+-C[[:space:]]+[^[:space:]]+)?[[:space:]]+commit' || exit 0
cd "$(printf '%s' "$input" | jq -r '.cwd')" || exit 0

if ! out=$(cargo fmt --check 2>&1 && cargo fmt --check --manifest-path fuzz/Cargo.toml 2>&1); then
  printf 'cargo fmt --check failed; run cargo fmt before committing:\n%s\n' "$out" | tail -40 >&2
  exit 2
fi
if ! out=$(cargo clippy --workspace --all-targets -- -D warnings -W clippy::pedantic 2>&1); then
  printf 'cargo clippy failed; fix these before committing:\n%s\n' "$out" | tail -60 >&2
  exit 2
fi
