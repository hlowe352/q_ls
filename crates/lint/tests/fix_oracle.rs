//! The safe fixes against q. For an unused local, in every context a value
//! may sit in, q's `parse` of the fixed code must be that of the code before,
//! with the assignment's value in its place. For an enlisted argument, the
//! fixed code must give what the code before gives. A blank after an
//! assignment's `:` must leave the parse tree as it was, `system "l f"`
//! must load what `\l f` does, and a script must print and set the same with
//! its assignments ended by `;`.
//!
//! Needs a q binary (see `q_test_support::q_bin`) and is skipped without
//! one.

use std::fmt::Write as _;
use std::path::Path;

use q_lint::{Config, fix};
use q_test_support::{q_bin, qstr, run_q};

/// Code around an assignment, `@`.
const CONTEXTS: &[&str] = &[
    "@",
    "@;2",
    "2;@",
    "x @",
    "g @",
    "1 @",
    "1 2 @",
    "x -@",
    "x - @",
    "x,@",
    "-@",
    "`s @",
    "\"c\" @",
    "0x01 @",
    "(@) x",
    "(@) 1 2",
    "x (@) y",
    "((@)) x",
    "(@)[x;y]",
    "(@) -1",
    "g[@]",
    "g[@;1]",
    "g[0]@",
    "(@;1)",
    "(@)",
    "$[x;@;2]",
    "if[x;@]",
    "g each @",
    "(@) each x",
    "x+(@)+1",
    ":@",
    "'@",
    "select from x where c=@",
    "b:@",
];

const TARGETS: &[&str] = &["a:", "(a):", "a :", "a: "];

const VALUES: &[&str] = &[
    "1",
    "-1",
    "1 2",
    ".5",
    "1f",
    "`s",
    "`",
    "\"c\"",
    "\"str\"",
    "0x02",
    "2020.01.01",
    "x",
    "x+1",
    "-x",
    "g x",
    "x 1",
    "+",
    "-",
    "#",
    "(+)",
    "+/",
    "g/",
    "count",
    "{x}",
    "(1;2)",
    "()",
    "g[1]",
    "g[;1]",
    "[1;2]",
    "(x)",
    "b:1",
    "`a`b",
    "exec c from x",
];

/// Each assignment to one of `targets`, in every context, that `fixed`
/// changes: before and after.
fn assignments(targets: &[&str], fixed: impl Fn(&str) -> String) -> Vec<(String, String)> {
    let mut cases = Vec::new();
    for context in CONTEXTS {
        for target in targets {
            for value in VALUES {
                let before = context.replace('@', &format!("{target}{value}"));
                let after = fixed(&before);
                if after != before {
                    cases.push((before, after));
                }
            }
        }
    }
    cases
}

/// The prelude for [`assert_same`] that compares parse trees, each put
/// through the q function `read` first. `(),x`, as q reads a string of one
/// character as that character, which `parse` rejects.
fn parses(read: &str) -> String {
    format!(
        "v:{read}\n\
         p:{{@[{{(1b;v parse(),x)}};x;{{(0b;x)}}]}}\n\
         c:{{b:p x;-1 $[not b 0;\"-\";b~p y;\"same\";\"differs\"];}}\n"
    )
}

/// Does q, after `prelude`, find each of `cases` (the code before a fix and
/// after) the same? Its `c` prints `same` or `differs`, or something else
/// for code q rejects, which more than `least` must not be.
fn assert_same(q: &Path, prelude: &str, cases: &[(String, String)], least: usize) {
    let mut script = prelude.to_string();
    for (before, after) in cases {
        writeln!(script, "c[{};{}];", qstr(before), qstr(after)).unwrap();
    }
    let out = run_q(q, &script).unwrap_or_else(|e| panic!("q failed:\n{e}"));
    let results: Vec<&str> = out.lines().collect();
    assert_eq!(results.len(), cases.len());
    let differ: Vec<_> = (cases.iter().zip(&results))
        .filter(|(_, r)| **r == "differs")
        .map(|(c, _)| c)
        .collect();
    assert!(differ.is_empty(), "{} differ: {differ:#?}", differ.len());
    let same = results.iter().filter(|r| **r == "same").count();
    assert!(same > least, "q read only {same} of {} cases", cases.len());
}

#[test]
fn unused_local_fixes_match_q() {
    let Some(q) = q_bin() else {
        eprintln!("skipped: no q binary");
        return;
    };
    let config = Config::default();
    // Puts the value of each `a:value` in its place.
    let read =
        "{$[0h<>type x;x;(3=count x)and((first parse\"a:1\")~x 0)and`a~x 1;.z.s x 2;.z.s each x]}";
    let cases = assignments(TARGETS, |code| {
        // Only `a` is a local here: `b` is used.
        let fixed = fix(&format!("{{{code};b}}"), &config, false);
        fixed[1..fixed.len() - 3].to_string()
    });
    assert_same(&q, &parses(read), &cases, 2000);
}

/// What `.` applies or indexes.
const APPLIED: &[&str] = &[
    "{x}", "{x+y}", "{[]7}", "{'`e}", "neg", "+", "f", "`f", "1 2 3", "`v", "m", "d", "t", "`t",
    "`.ns", "{x+y}[1]",
];

/// Its argument or index.
const ARGUMENTS: &[&str] = &[
    "1",
    "0 1",
    "-1",
    "1+1",
    "`a",
    "`a`c",
    "()",
    "(::)",
    "(0;1)",
    "(0 1;1)",
    "\"s\"",
    "{x}",
    "0N",
    "m",
    "b:1",
    "::",
    "+",
    "neg",
    "1+",
    "neg +",
    "+/",
    "f'",
    "f each",
    "{x}each",
    "in",
    "each",
    "set",
    "'[f;f]",
    "[1;2]",
    "[1;2]+1",
    "'`e",
    "b:+",
    "b:+/",
    "+[1;2]",
    "f",
    "b",
    "(+/)",
    "select from t",
    "$[1;2;3]",
];

/// Code around the two, `F` and `X`.
const FORMS: &[&str] = &[
    "F . enlist X",
    "F . enlist[X]",
    "F .(enlist[X])",
    "{F . enlist[:X]}[]",
    "F . @[enlist;X]",
    ".[F;enlist X]",
    ".[F;enlist[X]]",
    ".[F;enlist X;0]",
    ".[F;(enlist X);{x}]",
    ".[F;enlist X;neg]",
    ".[F;enlist X;:;9]",
    ".[F;enlist X;+;1 2]",
    ".[F;enlist X;]{x}",
    ".Q.trpd[F;enlist X;{[e;b]e}]",
];

#[test]
fn enlisted_argument_fixes_match_q() {
    let Some(q) = q_bin() else {
        eprintln!("skipped: no q binary");
        return;
    };
    let config = Config::default();
    // Each result with the globals it may amend, all set afresh.
    let prelude = "r:{f::{x*2};v::1 2 3;m::(1 2;3 4);d::`a`c!1 2;t::([]a:1 2;c:3 4);.ns.a::1;\
         w:@[{(1b;value x)};x;{(0b;x)}];(w;f;v;m;d;t;.ns.a)}\n\
         c:{b:r x;-1 $[not b~r y;\"differs\";first first b;\"same\";\"signals\"];}\n";
    let mut cases = Vec::new();
    for form in FORMS {
        for function in APPLIED {
            for argument in ARGUMENTS {
                let function = if form.contains("[F") {
                    (*function).to_string()
                } else {
                    format!("({function})")
                };
                let before = form.replace('X', argument).replace('F', &function);
                let after = fix(&before, &config, false);
                // `enlist +` is a projection of `+`, and a block has no
                // form as an operand: both stay.
                if after != before {
                    cases.push((before, after));
                }
            }
        }
    }
    assert_same(&q, prelude, &cases, 2500);
}

#[test]
fn assign_space_fixes_match_q() {
    let Some(q) = q_bin() else {
        eprintln!("skipped: no q binary");
        return;
    };
    let config = Config::parse("[layout]\nassign_space = true").unwrap();
    let targets = ["a:", "a::", "a+:", "a,:", "a[0]:", "(a;b):", "a:b:"];
    // `a:[1;2]` applies `:`, so it is no assignment, and stays.
    let cases = assignments(&targets, |code| fix(code, &config, false));
    assert_same(&q, &parses("{x}"), &cases, 3000);
}

#[test]
fn load_command_fixes_match_q() {
    let Some(q) = q_bin() else {
        eprintln!("skipped: no q binary");
        return;
    };
    let config = Config::parse("[rules]\nload-command = \"warning\"").unwrap();
    let file = concat!(env!("CARGO_TARGET_TMPDIR"), "/loaded.q");
    std::fs::write(file, "n+:1\n").unwrap();
    for form in ["\\l F", "\\l  F ", "\\l\tF", "k)\\l F", "\\l F / why"] {
        let before = form.replace('F', file);
        let after = fix(&before, &config, false);
        let script = format!(
            "n:0\nvalue {};\nvalue {};\n-1 string n;\n",
            qstr(&before),
            qstr(&after)
        );
        let out = run_q(&q, &script).unwrap_or_else(|e| panic!("q failed on {after:?}:\n{e}"));
        assert_eq!(out.trim(), "2", "{before:?} as {after:?}");
    }
}

#[test]
fn missing_semicolon_fixes_match_q() {
    let Some(q) = q_bin() else {
        eprintln!("skipped: no q binary");
        return;
    };
    let config = Config::parse("[rules]\nmissing-semicolon = \"warning\"").unwrap();
    // The last two print, so have no fix: a `;` would stop them.
    let before = "l:1 2 3\na:1\n(a):2\na+:1\na+::1\nl[0]:5\nl[1]+:5\n(b;c):1 2\nd:b:3 / why\n\
                  .n.x:4\n(w)::a+1\nf:{\n  / c\n  x}\ng:+\na\nl a:0\n";
    let after = fix(before, &config, false);
    assert_eq!(after.matches(';').count(), before.matches(';').count() + 13);
    let results = |script: &str| {
        let script = format!("{script}show (a;b;c;d;l;w;.n.x;f;g);\n");
        run_q(&q, &script).unwrap_or_else(|e| panic!("q failed on {script:?}:\n{e}"))
    };
    let printed = results(before);
    assert!(printed.starts_with("4\n5\n"), "{printed}");
    assert_eq!(results(&after), printed);
}
