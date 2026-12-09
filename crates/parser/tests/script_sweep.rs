//! A generated sweep for the script oracle (see `common`): each of the
//! multi-line building blocks in `INSERTS`, put at every token boundary
//! and every point inside a string of each statement in `BASES`. The
//! tables check the multi-line cases someone wrote; this checks the ones
//! nobody did, such as a block comment inside a bracket.
//!
//! Needs a q binary (see `q_test_support::q_bin`) and is skipped without
//! one. Disagreements awaiting a fix, or kept on purpose, are in `KNOWN`.

mod common;

use common::Disagreement;

use q_parser::{SyntaxElement, SyntaxKind as K, parse};

/// Statements q runs after the oracle's prelude, together holding each
/// kind of bracket, a lambda with locals, each qSQL clause, an empty, a
/// one-char and a longer string, and a vector. Each is chosen so that the
/// pieces an insert splits it into raise no run-time error: the lambda is
/// never called, and no clause is left a projection or a name the prelude
/// doesn't define.
const BASES: &[&str] = &[
    "{x+y}[1;2]",
    "(1;\"\";\"a\";\"bc\")",
    "(1;2)!(x;y)",
    "g:{[p;q] r:p+q; r*2}",
    "([]c:1 2;d:3 4)",
    "$[x;1;2]",
    "select a,c:b from t where b",
    "update a:neg a from t where b",
    "exec a by b from t",
    "delete from t where b",
    "x:1 2 3",
];

/// The multi-line building blocks, each followed by the rest of the
/// statement at column 0 or indented: a bare line break, a bare `\r`
/// (within a line or leading one), a line comment (trailing, at column 0,
/// indented), a block comment, a `\` terminator line, exit lines (`\\`,
/// `\\ x` with a line joined, `k)\\`), and system command lines (`\l`,
/// `\d .`). Inside a string, a line break makes a string
/// holding a newline.
const INSERTS: &[&str] = &[
    "\n",
    "\n ",
    "\r",
    "\n\r",
    "\n\r ",
    "\r/c\n ",
    " /c\n",
    " /c\n ",
    "\n/c\n ",
    "\n /c\n ",
    "\n/\nc\n\\\n",
    "\n/\nc\n\\\n ",
    "\n\\\n ",
    "\n\\\\\n",
    "\n\\\\ x\n ",
    "\nk)\\\\\n",
    "\n\\l file.q\n",
    "\n\\l file.q\n ",
    "\n\\d .\n",
    "\n\\d .\n ",
];

/// Disagreements with q awaiting a fix or kept on purpose, by what they
/// match. Each must match one, so the list only shrinks.
const KNOWN: &[common::Known] = &[(
    "kept: q-ls checks no system command's arguments (`\\l file.q` with a line joined is 'nyi)",
    // q names where it signalled on its second line: `  [2]  t.q:5: \l file.q`,
    // or `k)\\` for a `k)` line.
    |_, disagreement| match disagreement {
        Disagreement::Signals(output) => output
            .lines()
            .nth(1)
            .and_then(|l| l.split_once(".q:")?.1.split_once(": "))
            .is_some_and(|(_, code)| code.starts_with('\\') || code.starts_with("k)\\")),
        _ => false,
    },
)];

/// The byte offsets of `src` an insert goes at: each token boundary but
/// the start (where an indented line would continue the prelude), and
/// each point inside a string.
fn offsets(src: &str) -> Vec<usize> {
    let mut offsets = vec![src.len()];
    for token in parse(src)
        .syntax()
        .descendants_with_tokens()
        .filter_map(SyntaxElement::into_token)
    {
        let range = token.text_range();
        let (start, end) = (usize::from(range.start()), usize::from(range.end()));
        offsets.push(start);
        if matches!(token.kind(), K::String | K::Char) {
            offsets.extend(start + 1..end);
        }
    }
    offsets.retain(|&i| i > 0);
    offsets.sort_unstable();
    offsets.dedup();
    offsets
}

/// Each insert at each offset of each base, followed by a statement that
/// shows whether the script ran on.
fn sources() -> Vec<String> {
    BASES
        .iter()
        .flat_map(|base| {
            offsets(base).into_iter().flat_map(move |i| {
                INSERTS
                    .iter()
                    .map(move |insert| format!("{}{insert}{}\nz:1\n", &base[..i], &base[i..]))
            })
        })
        .collect()
}

/// q's verdict on every generated script.
#[test]
fn script_sweep() {
    let sources = sources();
    common::script_oracle(sources.iter().map(String::as_str), KNOWN);
}
