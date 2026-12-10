//! Expressions: prefix verbs, assignment targets, returns, dictionary and
//! table entry names, and how deep brackets and expressions nest.

use q_parser::{MAX_NESTING, parse};

/// Each input of the error tables has one error, spanning its listed text.
#[test]
fn error_spans() {
    for table in [
        PREFIX_VERBS,
        COLON_OPERANDS,
        BUILTIN_ASSIGNS,
        UNASSIGNABLE,
        READ_ONLY,
        ENTRY_NAMES,
        RETURNS,
    ] {
        crate::one_error_each(table);
    }
    crate::clean(CLEAN);
}

/// Bracketed, projected, applied or infix verbs are fine, and so is
/// assigning the value a parenthesised builtin names (which fails only
/// when run).
#[rustfmt::skip]
const CLEAN: &[&str] = &[
    "(+/)x", "+/[x]", "x+/y", "x f/ y", "x f/ 1 2", "x y/ z", "f:+/", "x in y", "x each",
    "neg x", "x - -1", "'[f;g] x", "$[a;b;c]", "(count):1",
];

/// `(source, verb term the prefix-verb error spans)`.
#[rustfmt::skip]
pub(crate) const PREFIX_VERBS: &[(&str, &str)] = &[
    ("-x", "-"), ("+ 1", "+"), ("#x", "#"), ("::x", "::"), ("x - - y", "-"),
    ("x*-y", "-"), ("+/x", "+/"), ("+/1 2 3", "+/"), ("+\\'x", "+\\'"),
    ("f/:\\:x", "f/:\\:"), ("-':x", "-':"), ("f'x", "f'"), ("y/z", "y/"),
    ("set x", "set"), ("setenv 1", "setenv"), (">>x", ">>"), ("<>:x", "<>:"),
    ("0::1", "0::"), ("0:: x", "0::"), ("0::-1", "0::"), (".:x", ".:"), ("f/::x", "f/::"),
    ("'::x", "'::"), ("x'::y", "x'::"),
    ("raze select from each t", "each"), ("select +/price from trade", "+/"),
    ("1: \"hello\"", "1:"), ("{[a] +1}", "+"), ("+/ x", "+/"), ("+//x", "+//"),
    ("+/ -1 2 3", "+/"), ("{x}/ 1 2", "{x}/"),
    // `#!` is a shebang only first in the script; elsewhere `#` then `!`.
    ("3#!4", "!"), ("x#!y", "!"), ("a:1\n#!", "#"),
    // A symbol starts with `_` only touching a symbol: `` `__a `` is `` ` `` `_` `_a`.
    ("`__a", "_"),
];

/// A verb's right operand can't be a `:` return (q 4.1 signals `':`).
#[rustfmt::skip]
pub(crate) const COLON_OPERANDS: &[(&str, &str)] = &[
    ("x,\\ :y", ":"), ("x+ :y", ":"), ("x f/ :y", ":"), ("x in :y", ":"), ("a: :b", ":"),
];

/// Assignments q rejects with `'assign`: the target is a builtin (q 4.1).
#[rustfmt::skip]
pub(crate) const BUILTIN_ASSIGNS: &[(&str, &str)] = &[
    ("if:42", "if"), ("count:1", "count"), ("f:{sum:x}", "sum"), ("count::1", "count"),
    ("count+:1", "count"), ("\\d .ns\nsums:0+\\x", "sums"),
];

/// Assignments to a lambda or an expression, where q is sure to run them
/// (`'nyi`), with the part the error spans. One q may skip is in
/// `corpus.rs`'s `CLEAN`, with constant targets, which q matches.
#[rustfmt::skip]
pub(crate) const UNASSIGNABLE: &[(&str, &str)] = &[
    ("{x} :1", "{x}"), ("(a+1):3", "a+1"), ("({x} 1):2", "{x} 1"),
    ("(1 2 3)[0]:5", "(1 2 3)[0]"), ("(a[0])[1]:9", "(a[0])[1]"), ("x:0;{x}+:1", "{x}"),
    ("(a;(b;{x})):(1;(2;3))", "{x}"), ("d:`k`j!1 2;(`k`j!(a;{x})):d", "{x}"),
    ("d:`k`j!1 2;({x}!b):d", "{x}"), ("t:([]a:1 2);(select from t):1", "select from t"),
    ("a:1;(a'):1", "a'"), ("a:1 2;(a 0;'`x):1 2", "'`x"), ("a:1;(neg a):1", "neg a"),
    ("count[1]:2", "count[1]"), ("(a;b)+:1", "(a;b)"), ("1+:1", "1"), ("(count)+:1", "count"),
];

/// Assignments to a single-letter member of `.z`, which q computes, where q
/// is sure to run them (`'domain`), with the name the error spans. One in
/// a lambda, and the members q assigns, are in `corpus.rs`'s `CLEAN`.
#[rustfmt::skip]
pub(crate) const READ_ONLY: &[(&str, &str)] = &[
    (".z.p:1", ".z.p"), (".z.K::1", ".z.K"), (".z.p+:1", ".z.p"), (".z.p[0]:1", ".z.p"),
    ("(.z.w):1", ".z.w"), ("a:0;(a;.z.s):1 2", ".z.s"), (".z.g:1", ".z.g"),
];

/// Dictionary and table literal entries named by anything but a name or a
/// bare symbol (q 4.1 signals `'parse`), with the name the error spans.
#[rustfmt::skip]
pub(crate) const ENTRY_NAMES: &[(&str, &str)] = &[
    ("([(a;b):1])", "(a;b)"), ("([a[0]:1])", "a[0]"), ("([a::1])", "a"), ("([]a[0]:1)", "a[0]"),
    ("([k[0]:1]v:2)", "k[0]"), ("([k:1](a;b):2)", "(a;b)"), ("([(`a):1])", "`a"),
    ("([\"a\":1])", "\"a\""), ("([{x}:1])", "{x}"), ("([(a:`j):1])", "a:`j"),
    ("{[([(a;b):`j])] a}", "(a;b)"), ("([a:([b[0]:1])])", "b[0]"), // one error, nested
];

/// A return outside a lambda, where q is sure to run it (`'nyi`), with the
/// part the error spans. One q may skip (a branch, a view's body) is in
/// `corpus.rs`'s `CLEAN`, and gets a warning in the server.
#[rustfmt::skip]
pub(crate) const RETURNS: &[(&str, &str)] = &[
    (":1", ":1"), ("x:1;:1", ":1"), ("f[:1]", ":1"), ("{x}[:1]", ":1"), ("(:1;2)", ":1"),
    ("`a`b!(:1;2)", ":1"), ("@[{x};:1;{x}]", ":1"), (": : 1", ": : 1"),            // one error for both
    (";a::(:1)", ":1"), ("a ::(:1)", ":1"), (".a::(:1)", ":1"),
    ("x:1;a::(:1)", ":1"), ("(a)::(:1)", ":1"), ("b:a3::(:1)", ":1"), ("f[a4::(:1)]", ":1"), // no view
    ("x:1;\n a::(:1)", ":1"), ("x:1\n ;a::(:1)", ":1"),
    ("$[0b;:1]", ":1"),                                              // `$` with two casts
    ("if[:1b;2]", ":1b"), ("$[:1b;2;3]", ":1b"), ("while[:0b;2]", ":0b"), // a condition runs
    ("if'[0b;:3]", ":3"), ("do'[0;:3]", ":3"), ("while'[0b;:3]", ":3"), ("if/[0b;:3]", ":3"),
    ("$'[1b;2;:3]", ":3"), ("x:1\nif'[0b;\n :3]", ":3"),         // a derived verb runs every argument
    ("select a from t where :b", ":b"),                               // q signals `'type`
    ("x:1\n:1 2 3", ":1 2 3"), ("f[1;\n :2]", ":2"),
];

/// q nests brackets at most 100 deep, counting every kind and an empty
/// `[]`, and signals at the 101st opener; the parser skips that bracket
/// rather than recursing into it, so nesting can't overflow its stack.
#[test]
fn nesting_depth() {
    let nest = |n: usize, inner: &str| format!("{}{inner}{}", "(".repeat(n), ")".repeat(n));
    let mixed = |n: usize| {
        let open: String = (0..n).map(|i| ["(", "[", "{"][i % 3]).collect();
        let close: String = (0..n).rev().map(|i| [")", "]", "}"][i % 3]).collect();
        format!("{open}1{close}")
    };
    // `(source, offset of the opener q signals at)`.
    let cases = [
        (nest(100, "1"), None),
        (nest(101, "1"), Some(100)),
        (mixed(100), None),
        (mixed(101), Some(100)),
        (
            format!("{}1{}", "f[".repeat(101), "]".repeat(101)),
            Some(201),
        ),
        (nest(99, "f[]"), None),
        (nest(99, "([]a:1)"), Some(100)),
        (nest(99, "{[x]x}"), Some(100)),
        (nest(5_000, "1"), Some(100)),
        (nest(100, "f[{(1)}]"), Some(101)), // brackets of every kind inside the skipped one
        // A column-0 line cutting off the skipped bracket: still q's one
        // signal, and the closers on that line close nothing.
        (
            format!("{}[1\n]{}", "(".repeat(100), ")".repeat(100)),
            Some(100),
        ),
        (
            format!("{}((1\n)){}", "(".repeat(100), ")".repeat(100)),
            Some(100),
        ),
    ];
    for (src, want) in cases {
        let errors: Vec<_> = parse(&src)
            .errors
            .iter()
            .map(|e| (e.offset, e.len))
            .collect();
        let want: Vec<_> = want.map(|at| (at, 1)).into_iter().collect();
        assert_eq!(errors, want, "{}", &src[..src.len().min(40)]);
    }
}

/// q-ls nests an expression about `MAX_NESTING` deep, whichever way it
/// grows: by recursion (`a+a+…`) or by a chain wrapping a term
/// (`f[1][1]…`). Past it, the rest of the statement is skipped under one
/// error, so a deep chain neither overflows a 2 MB thread nor takes
/// quadratic time.
#[test]
fn expression_depth() {
    let want = format!("q-ls nests an expression at most {MAX_NESTING} deep");
    // The tree's depth, its q-ls errors, and whether every other error is
    // absent; the statement after it must be left alone.
    let check = |src: &str| {
        let src = format!("{src};b");
        let parsed = parse(&src);
        assert_eq!(parsed.syntax().text().to_string(), src);
        let last = parsed.syntax().last_child().unwrap();
        assert_eq!(last.text().to_string(), "b", "{}", &src[src.len() - 30..]);
        let mut stack = vec![(parsed.syntax(), 1)];
        let mut depth = 0;
        while let Some((node, d)) = stack.pop() {
            depth = depth.max(d);
            stack.extend(node.children().map(|c| (c, d + 1)));
        }
        let ours = parsed.errors.iter().filter(|e| e.message == want).count();
        let others: Vec<_> = parsed.errors.iter().filter(|e| e.message != want).collect();
        assert!(others.is_empty(), "{others:?}: {}", &src[src.len() - 30..]);
        (depth, ours)
    };
    let shapes = [
        ("", "a+", "a"),
        ("", "a:", "1"),
        ("{", ": ", "1}"), // in a lambda, where q returns
        ("", "f ", "1"),
        ("f", "[1]", ""),
        ("f", "'", ""),
        ("", "select from ", "t"),
        ("", "-1_", "x"),
        ("g", "[1]", "+a+a"),
    ];
    for (head, link, tail) in shapes {
        let (depth, ours) = check(&format!("{head}{}{tail}", link.repeat(300)));
        assert!(depth > 300 && ours == 0, "{head}{link}…");
        let (depth, ours) = check(&format!("{head}{}{tail}", link.repeat(20_000)));
        assert!(depth <= MAX_NESTING + 1 && ours == 1, "{head}{link}…");
    }
    // Where an atom that opens several levels meets the bound: at most
    // four levels past it, and one error for the statement.
    let tails = [
        "1",
        "1 2",
        "`a`b",
        "(1 2)",
        "f[1 2][1 2]",
        "([k:x]v:x)",
        "([k:1 2]v:1 2)",
        "([k:x])",
        "([]k:x)",
        "select[>a] b from t",
        "select k:x from t",
        "select k:x by g:y from t",
        "exec k:x from t",
        "update k:x from t",
        "delete k from t",
        "a:b:c",
        "{[x]x}",
        "{[x;y]x}",
        "(b+c)+d",
    ];
    for tail in tails {
        for n in MAX_NESTING - 8..=MAX_NESTING + 2 {
            let (depth, ours) = check(&format!("{}{tail}", "a+".repeat(n)));
            assert!(depth <= MAX_NESTING + 4 && ours <= 1, "{n}: {tail}");
        }
    }
    // A cut inside brackets ends at their closer, and in a query at the
    // clause's end.
    for src in [
        format!("g[{}a]", "a+".repeat(3_000)),
        format!("({}a)", "a+".repeat(3_000)),
        format!("select {}a,b from t", "a+".repeat(3_000)),
    ] {
        assert_eq!(check(&src).1, 1);
    }
    // A column-0 line cutting off a skipped bracket: the one error stands
    // for it, and the closers on that line close nothing.
    let src = format!("{}(1\n);b", "a+".repeat(3_000));
    let errors: Vec<_> = parse(&src)
        .errors
        .iter()
        .map(|e| e.message.clone())
        .collect();
    assert_eq!(errors, [want]);
}
