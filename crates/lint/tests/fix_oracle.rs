//! The fix for an unused local against q: in every context a value may sit
//! in, q's `parse` of the fixed code must be that of the code before, with
//! the assignment's value in its place.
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
