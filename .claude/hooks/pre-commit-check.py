"""PreToolUse hook on Bash: run CLAUDE.md's fmt and clippy checks before a
`git commit`, at the top of the tree being committed, and block the commit
(exit 2, which shows Claude the reason) if either fails.

The tree is the call's `cwd`, moved by any earlier `cd` and by `git -C`.
Quoted text and heredoc bodies are not commands, so `gh pr create --body
"git commit"` runs nothing. A command that can't be tokenized is checked
at `cwd` if it mentions `commit`.

Limits: it checks the working tree, not the index, so a partially staged
commit is checked as if all of it were staged; a tree outside a cargo
workspace is not checked; and if the checks outlast the hook's timeout,
the commit goes ahead unchecked.
"""

import json
import os
import re
import shlex
import subprocess
import sys

SEPARATORS = set(";&|\n()")
# Words that may come before a command without being it.
PREFIXES = {"if", "then", "else", "elif", "while", "until", "do", "!", "{", "time", "command", "env"}
HEREDOC = re.compile(r"<<-?\s*(['\"]?)(\w+)\1")
# git options that take the next word as their value.
GIT_VALUE_OPTIONS = {"-c", "--git-dir", "--work-tree", "--namespace", "--exec-path"}
CHECKS = [
    ["cargo", "fmt", "--check"],
    ["cargo", "fmt", "--check", "--manifest-path", "fuzz/Cargo.toml"],
    ["cargo", "clippy", "--workspace", "--all-targets", "--", "-D", "warnings", "-W", "clippy::pedantic"],
]
# Lines of a failing check's output to show.
SHOWN = 60


def strip_heredocs(command):
    """The command without heredoc bodies, whose text is input, not commands."""
    out, end = [], None
    for line in command.split("\n"):
        if end is not None:
            if line.strip() == end:
                end = None
            continue
        out.append(line)
        match = HEREDOC.search(line)
        if match:
            end = match.group(2)
    return "\n".join(out)


def segments(command):
    """The simple commands in `command`, each a list of words."""
    lexer = shlex.shlex(strip_heredocs(command), posix=True, punctuation_chars=";&|\n()")
    lexer.whitespace = " \t\r"
    lexer.whitespace_split = True
    segment = []
    for token in lexer:
        if set(token) <= SEPARATORS:
            yield segment
            segment = []
        else:
            segment.append(token)
    yield segment


def commit_dirs(command, cwd):
    """The directory each `git commit` in `command` runs in."""
    here = cwd
    for words in segments(command):
        while words and (words[0] in PREFIXES or re.match(r"^\w+=", words[0])):
            words = words[1:]
        if not words:
            continue
        if words[0] == "cd":
            target = words[1] if len(words) > 1 else "~"
            here = os.path.join(here, os.path.expanduser(target))
        elif os.path.basename(words[0]) == "git":
            directory, rest = here, iter(words[1:])
            for word in rest:
                if word == "-C":
                    directory = os.path.join(directory, os.path.expanduser(next(rest, "")))
                elif word in GIT_VALUE_OPTIONS:
                    next(rest, None)
                elif not word.startswith("-"):
                    if word == "commit":
                        yield os.path.normpath(directory)
                    break


def top_level(directory):
    """The top of the git tree holding `directory`, or None."""
    result = subprocess.run(
        ["git", "-C", directory, "rev-parse", "--show-toplevel"], capture_output=True, text=True
    )
    return result.stdout.strip() if result.returncode == 0 else None


def failure(top):
    """The first failing check's report at `top`, or None if all pass."""
    for check in CHECKS:
        manifest = check[check.index("--manifest-path") + 1] if "--manifest-path" in check else "Cargo.toml"
        if not os.path.isfile(os.path.join(top, manifest)):
            continue
        result = subprocess.run(check, cwd=top, capture_output=True, text=True)
        if result.returncode != 0:
            output = (result.stdout + result.stderr).rstrip().split("\n")
            return "\n".join(output[-SHOWN:]) + f"\n\n`{' '.join(check)}` failed in {top}; fix it before committing."
    return None


def main():
    hook = json.load(sys.stdin)
    command = hook.get("tool_input", {}).get("command", "")
    cwd = hook.get("cwd") or os.getcwd()
    try:
        dirs = list(commit_dirs(command, cwd))
    except ValueError:
        dirs = [cwd] if "commit" in command else []
    tops = dict.fromkeys(top for top in map(top_level, dirs) if top)
    for top in tops:
        report = failure(top)
        if report:
            print(report, file=sys.stderr)
            sys.exit(2)


if __name__ == "__main__":
    main()
