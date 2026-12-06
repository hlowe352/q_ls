//! A generated sweep for the script oracle (see `common`): each of the
//! multi-line building blocks in `INSERTS`, put at every token boundary
//! and every point inside a string of each statement in `BASES`. The
//! tables check the multi-line cases someone wrote; this checks the ones
//! nobody did, such as a block comment inside a bracket.
//!
//! Needs a q binary (see `q_test_support::q_bin`) and is skipped without
//! one. Disagreements awaiting a fix, or kept on purpose, are in `KNOWN`.

mod common;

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
/// statement at column 0 or indented: a bare line break, a line comment
/// (trailing, at column 0, indented), a block comment, a `\` terminator
/// line, and system command lines (`\l`, `\d .`). Inside a string, a line
/// break makes a string holding a newline.
const INSERTS: &[&str] = &[
    "\n",
    "\n ",
    " /c\n",
    " /c\n ",
    "\n/c\n ",
    "\n /c\n ",
    "\n/\nc\n\\\n",
    "\n/\nc\n\\\n ",
    "\n\\\n ",
    "\n\\l file.q\n",
    "\n\\l file.q\n ",
    "\n\\d .\n",
    "\n\\d .\n ",
];

/// Disagreements with q awaiting a fix or kept on purpose, by what they
/// match. Each must match one, so the list only shrinks.
const KNOWN: &[common::Known] = &[
    (
        "#243: an indented line continues the system command before it",
        // q signals on the joined command, or runs it with the line as an
        // argument (`\d .` then ` !(x;y)`), where q-ls sees a statement.
        |src, why| {
            let lines: Vec<&str> = src.lines().collect();
            lines
                .windows(2)
                .any(|w| w[0].len() > 1 && w[0].starts_with('\\') && w[1].starts_with(' '))
                && (why.starts_with("q-ls finds no error") && why.contains("nyi")
                    || why.starts_with("q-ls finds an error, q runs"))
        },
    ),
    (
        "#244: a return outside a lambda signals 'nyi",
        |src, why| {
            src.lines().any(|l| l.starts_with(':'))
                && why.starts_with("q-ls finds no error")
                && why.contains("nyi")
        },
    ),
    (
        "#245: a one-char string cut by a column-0 line",
        |src, why| {
            src.lines().any(|l| l.starts_with('"')) && why.starts_with("q-ls finds no error")
        },
    ),
];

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
        if token.kind() == K::String {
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
