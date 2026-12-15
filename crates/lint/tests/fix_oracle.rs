//! The safe fixes against q. For an unused local, in every context a value
//! may sit in, q's `parse` of the fixed code must be that of the code before,
//! with the assignment's value in its place. For an enlisted argument, the
//! fixed code must give what the code before gives. A blank after an
//! assignment's `:` must leave the parse tree as it was, and `system "l f"`
//! must load what `\l f` does.
//!
//! Needs a q binary (see `q_test_support::q_bin`) and is skipped without
//! one.

use std::fmt::Write as _;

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

#[test]
fn unused_local_fixes_match_q() {
    let Some(q) = q_bin() else {
        eprintln!("skipped: no q binary");
        return;
    };
    let config = Config::default();
    // `v` puts the value of each `a:value` in its place. `(),x`, as q reads
    // a string of one character as that character, which `parse` rejects.
    let mut script = String::from(
        "v:{$[0h<>type x;x;(3=count x)and((first parse\"a:1\")~x 0)and`a~x 1;.z.s x 2;.z.s each x]}\n\
         p:{@[{(1b;v parse(),x)};x;{(0b;x)}]}\n\
         t:{b:p x;-1 $[not b 0;\"-\";b~p y;\"same\";\"differs\"];}\n",
    );
    let mut cases = Vec::new();
    for context in CONTEXTS {
        for target in TARGETS {
            for value in VALUES {
                let before = context.replace('@', &format!("{target}{value}"));
                // Only `a` is a local here: `b` is used.
                let fixed = fix(&format!("{{{before};b}}"), &config, false);
                let after = fixed[1..fixed.len() - 3].to_string();
                if after != before {
                    writeln!(script, "t[{};{}];", qstr(&before), qstr(&after)).unwrap();
                    cases.push((before, after));
                }
            }
        }
    }
    let out = run_q(&q, &script).unwrap_or_else(|e| panic!("q failed:\n{e}"));
    let results: Vec<&str> = out.lines().collect();
    assert_eq!(results.len(), cases.len());
    let differ: Vec<_> = (cases.iter().zip(&results))
        .filter(|(_, r)| **r == "differs")
        .map(|(c, _)| c)
        .collect();
    assert!(differ.is_empty(), "{} differ: {differ:#?}", differ.len());
    let same = results.iter().filter(|r| **r == "same").count();
    assert!(same > 2000, "q read only {same} of {} cases", cases.len());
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
    let mut script = String::from(
        "r:{f::{x*2};v::1 2 3;m::(1 2;3 4);d::`a`c!1 2;t::([]a:1 2;c:3 4);.ns.a::1;\
         w:@[{(1b;value x)};x;{(0b;x)}];(w;f;v;m;d;t;.ns.a)}\n\
         c:{b:r x;-1 $[not b~r y;\"differs\";first first b;\"same\";\"signals\"];}\n",
    );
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
                    writeln!(script, "c[{};{}];", qstr(&before), qstr(&after)).unwrap();
                    cases.push((before, after));
                }
            }
        }
    }
    let out = run_q(&q, &script).unwrap_or_else(|e| panic!("q failed:\n{e}"));
    let results: Vec<&str> = out.lines().collect();
    assert_eq!(results.len(), cases.len());
    let differ: Vec<_> = (cases.iter().zip(&results))
        .filter(|(_, r)| **r == "differs")
        .map(|(c, _)| c)
        .collect();
    assert!(differ.is_empty(), "{} differ: {differ:#?}", differ.len());
    let same = results.iter().filter(|r| **r == "same").count();
    assert!(same > 2500, "q ran only {same} of {} cases", cases.len());
}

#[test]
fn assign_space_fixes_match_q() {
    let Some(q) = q_bin() else {
        eprintln!("skipped: no q binary");
        return;
    };
    let config = Config::parse("[layout]\nassign_space = true").unwrap();
    let mut script = String::from(
        "p:{@[{(1b;parse(),x)};x;{(0b;x)}]}\n\
         c:{b:p x;-1 $[not b 0;\"-\";b~p y;\"same\";\"differs\"];}\n",
    );
    let mut cases = Vec::new();
    for context in CONTEXTS {
        for target in ["a:", "a::", "a+:", "a,:", "a[0]:", "(a;b):", "a:b:"] {
            for value in VALUES {
                let before = context.replace('@', &format!("{target}{value}"));
                let after = fix(&before, &config, false);
                // `a:[1;2]` applies `:`, so it is no assignment.
                if after != before {
                    writeln!(script, "c[{};{}];", qstr(&before), qstr(&after)).unwrap();
                    cases.push((before, after));
                }
            }
        }
    }
    let out = run_q(&q, &script).unwrap_or_else(|e| panic!("q failed:\n{e}"));
    let results: Vec<&str> = out.lines().collect();
    assert_eq!(results.len(), cases.len());
    let differ: Vec<_> = (cases.iter().zip(&results))
        .filter(|(_, r)| **r == "differs")
        .map(|(c, _)| c)
        .collect();
    assert!(differ.is_empty(), "{} differ: {differ:#?}", differ.len());
    let same = results.iter().filter(|r| **r == "same").count();
    assert!(same > 3000, "q read only {same} of {} cases", cases.len());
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
