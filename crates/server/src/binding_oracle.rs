//! Binding oracle: each case runs in a real q (see `q_test_support::q_bin`;
//! skipped without one) in several contexts — top level, a lambda, `\d .ns`,
//! a lambda defined in `.ns` (called there and from the root), and
//! `system "d .ns"`. The globals q creates or changes must be exactly the
//! names the binder records as defined or changed globally inside the case.
//! And every lambda in the fixtures has the rank q gives it, and a qSQL
//! clause reads a global exactly where q does.

use std::collections::HashSet;
use std::path::Path;

use crate::binder::Symbol;
use crate::document::Document;

/// A table `t` in the root and in `.ns`.
const TABLES: &str = "t:([]b:3 1 2;c:3 2 1);.ns.t:([]b:3 1 2;c:3 2 1)";

/// `(prelude, code, names to watch)`. The prelude runs first at the root;
/// a name not starting with `.` is also watched as `.ns.name`. One that
/// names a file runs in a directory of its own.
#[rustfmt::skip]
const CASES: &[(&str, &str, &[&str])] = &[
    ("", "a:1", &["a"]),
    ("", "a::1", &["a"]),
    ("", ".x.y:1", &[".x.y"]),
    ("", "a:b:1", &["a", "b"]),
    ("", "(a;b):1 2", &["a", "b"]),
    ("", "f:{x}", &["f"]),
    ("", "if[1b;a:1]", &["a"]),
    ("", "$[1b;a:1;b:2]", &["a", "b"]),
    ("", "do[1;a:1]", &["a"]),
    ("", "x:1", &["x"]),
    ("", "year:1", &["year"]),
    ("a:1;.ns.a:1", "a+:1", &["a"]),
    ("a:1 2;.ns.a:1 2", "a,:3", &["a"]),
    ("a:1;.ns.a:1", "a+::1", &["a"]),
    ("a:(1#`k)!1#1;.ns.a:(1#`k)!1#1", "a[`k]:2", &["a"]),
    ("a:1;.ns.a:1", "a:2;b:a", &["a", "b"]),
    ("a:0;.ns.a:0", "{a::2}[]", &["a"]),
    ("f:10;.ns.f:10", "f::+", &["f"]),
    ("", "a:1;a::2", &["a"]),
    // Only a line-start `name::` is a view, which is root whatever `\d` says.
    ("", "a.b::1", &["a.b"]),
    ("", "x:1;d::3", &["x", "d"]),
    ("", "(e)::3", &["e"]),
    ("", "(c;d)::(1;2)", &["c", "d"]),
    ("a:1 2;.ns.a:1 2", "a[1]::5", &["a"]),
    ("", "a::1;b::2", &["a", "b"]),                 // a view's line is all root
    ("", "a::b::1", &["a", "b"]),
    ("", "`a set 1", &["a"]),
    ("", "b,:1", &["b"]),
    ("a:0;.ns.a:0", "{[a] a::5}[1]", &["a"]),
    ("a:1 2;.ns.a:1 2", "a[0]:5", &["a"]),
    ("a:1 2;.ns.a:1 2", "a:3 4;a[0]:5", &["a"]),
    ("", "a.b:1", &["a.b"]),
    ("", ".ns.z:1", &[".ns.z"]),
    ("", ".z.pg:{x}", &[".z.pg"]),
    ("", "{a::1}[]", &["a"]),
    ("", "a:1;{a::2}[]", &["a"]),
    ("", "`t upsert ([]c:1 2)", &["t"]),
    ("", "`t insert ([]c:1 2)", &["t"]),
    ("", "set[`a;1]", &["a"]),
    ("", "(`.x.y set)1", &[".x.y"]),
    ("", ".[set;(`a;1)]", &["a"]),
    ("", ".[set;(`.x.y;1);{x}]", &[".x.y"]),
    ("", ".Q.trpd[set;(`.x.y;1);{0}]", &[".x.y"]),
    ("", ".[@;(`.x.y;();:;1)]", &[".x.y"]),
    ("", ".[upsert;enlist[`t;([]c:1 2)]]", &["t"]),
    ("", "`.x.y set 1", &[".x.y"]),
    ("", "set[;1]`.x.y", &[".x.y"]),
    ("", "set[`.x.y]1", &[".x.y"]),
    ("", "set[`.x.y]each 1 2", &[".x.y"]),
    ("", "$[1b;set[`.x.y;];0]1", &[".x.y"]),
    ("", ".Q.trp[set[`.x.y];1;{0}]", &[".x.y"]),
    ("", "@[`.x.y;;:;1]()", &[".x.y"]),
    // An iterator applies its function to each item.
    ("", "`t`u set'1 2", &["t", "u"]),
    ("", "`.x.y`.x.z set'(1;2)", &[".x.y", ".x.z"]),
    ("", "`.x.y`.x.z set'5", &[".x.y", ".x.z"]),
    ("", "(`.x.y;`.x.z)set'1 2", &[".x.y", ".x.z"]),
    ("", "set'[`.x.y`.x.z;1 2]", &[".x.y", ".x.z"]),
    ("", "`.x.y`.x.z set\\:1", &[".x.y", ".x.z"]),
    ("", "`.x.y`.x.z set\\:1 2", &[".x.y", ".x.z"]),
    ("", "`.x.y set/:1 2", &[".x.y"]),
    ("", "`.x.y`.x.z set/:1 2", &[".x.y", ".x.z"]),
    ("", "`.x.y`.x.z set/:\\:1 2", &[".x.y", ".x.z"]),
    ("", "`.x.y`.x.z upsert'1 2", &[".x.y", ".x.z"]),
    ("", "set[;1]each`.x.y`.x.z", &[".x.y", ".x.z"]),
    ("", "(set[;1]')`.x.y`.x.z", &[".x.y", ".x.z"]),
    ("", "each[set[;1];`.x.y`.x.z]", &[".x.y", ".x.z"]),
    ("", "peach[set[;1]]`.x.y`.x.z", &[".x.y", ".x.z"]),
    ("", "set'[;1 2]`.x.y`.x.z", &[".x.y", ".x.z"]),
    ("", ".[set';(`.x.y`.x.z;1 2)]", &[".x.y", ".x.z"]),
    ("", "@[set[;1]';`.x.y`.x.z;0]", &[".x.y", ".x.z"]),
    (".x.w:0", "@[`.x;;:;]'[`y`z;1 2]", &[".x.y", ".x.z"]),
    (".x.w:0", "@[`.x;;:;1]each`y`z", &[".x.y", ".x.z"]),
    ("", ".[set]each((`.x.y;1);(`.x.z;2);(`.x.w;3))", &[".x.y", ".x.z", ".x.w"]),
    ("", ".'[set;(`.x.y`a;`.x.z`b)]", &[".x.y", ".x.z", "a", "b"]),
    ("", "(set)./:((`.x.y;1);(`.x.z;2))", &[".x.y", ".x.z"]),
    (".x.w:0", "@'[`.x;`y`z;:;1 2]", &[".x.y", ".x.z"]),
    ("", ".[;();:;]'[`.x.y`.x.z;1 2]", &[".x.y", ".x.z"]),
    // `f':` is parallel each or, where `f` takes two arguments, each prior.
    ("", "set[;1]':[`.x.y`.x.z]", &[".x.y", ".x.z"]),
    ("", "set':[`.x.y`.x.z]", &[".x.y", ".x.z"]),
    ("", "set':[`.x.y]", &[".x.y"]),
    ("", "`.x.w set':`.x.y`.x.z", &[".x.y", ".x.z", ".x.w"]),
    ("", "`.x.w set':`.x.y", &[".x.y", ".x.w"]),
    ("", "set':[(`.x.y;`.x.z)]", &[".x.y", ".x.z"]),
    ("", "(`.x.y`.x.z set':)0", &[".x.y", ".x.z"]),
    // An accumulator's first call is given what is on its left.
    ("", "`.x.y upsert/1 2", &[".x.y"]),
    ("", "upsert/[`.x.y;1 2]", &[".x.y"]),
    ("", "set/[(`.x.y;1)]", &[".x.y"]),
    ("", "over[set;(`.x.y;1)]", &[".x.y"]),
    ("", "(set)prior`.x.y`.x.z", &[".x.y", ".x.z"]),
    (".x.w:0", "@[`.x;;:;]':[`y`z]", &[".x.y", ".x.z"]),
    // `value` applies the first item of a list to the rest.
    ("", "value(set;`.x.y;1)", &[".x.y"]),
    ("", "get enlist[set;`.x.y;1]", &[".x.y"]),
    ("", "@[value;(set;`.x.y;1);0]", &[".x.y"]),
    ("", "value(value;(set;`.x.y;1))", &[".x.y"]),
    ("", "value(@;`.x.y;();:;1)", &[".x.y"]),
    // A list written out names what a vector does.
    (".x.w:0", "@[`.x;(`y;`z);:;1 2]", &[".x.y", ".x.z"]),
    (".x.w:0", "@[`.x;enlist`y;:;enlist 1]", &[".x.y"]),
    (".x.w:0", "@[`.x;enlist[`y;`z];:;1 2]", &[".x.y", ".x.z"]),
    ("", "@[`.;(`a;`b);:;1 2]", &["a", "b"]),
    ("", "`:d/f`:d/g set'1 2;load enlist[`:d/f;`:d/g]", &["f", "g"]),
    // A vector is a list of arguments.
    ("", ".[set;`.x.y`b]", &[".x.y", "b"]),
    ("", ".Q.trpd[set;`.x.y`b;{[e;b]0}]", &[".x.y", "b"]),
    ("", "`..r set 1", &["r"]),
    // A function that changes the table it takes by name.
    (TABLES, "`b xasc`t", &["t"]),
    (TABLES, "xdesc[`b;`t]", &["t"]),
    (TABLES, "`b xkey`t", &["t"]),
    (TABLES, "1!`t", &["t"]),
    (TABLES, "![`t;();0b;enlist`b]", &["t"]),
    (TABLES, "xasc[`b]each`t`t", &["t"]),
    // ...or a query, unless it only reads it, or changes a copy.
    (TABLES, "update d:5 from `t", &["t"]),
    (TABLES, "delete from `t", &["t"]),
    (TABLES, "delete b from (`t)", &["t"]),
    (TABLES, "delete from update d:5 from `t", &["t"]),
    (TABLES, "delete from `.ns.t", &[".ns.t"]),
    // The table is what the expression after `from` gives.
    (TABLES, "delete from[`.ns.t]", &[".ns.t"]),
    (TABLES, "delete from[1;(`.ns.t)]", &[".ns.t"]),
    (TABLES, "delete from x:`.ns.t", &[".ns.t", "x"]),
    (TABLES, "update d:5 from[1;x:`.ns.t]", &[".ns.t", "x"]),
    (TABLES, "select from `t;exec b from `t;delete from t;update d:5 from select from `t", &["t"]),
    (TABLES, "cols`t;?[`t;();0b;()]", &["t"]),
    // An enumeration's list is in the root, whatever `\d` says.
    ("", "`e?`a`b", &["e"]),
    ("", "?[`e;`a]", &["e"]),
    ("", "(`e)?`a", &["e"]),
    ("", "`.x.y?`a", &[".x.y"]),
    ("", "`e?/:`a`b", &["e"]),
    ("", "`e`f?'`a`b", &["e", "f"]),
    ("", "(`e?)`a", &["e"]),
    ("", "(`e?)each`a`b", &["e"]),
    ("", "(`e?')`a`b", &["e"]),
    ("", "f:?[`e];f`a", &["e", "f"]),
    ("", "(`.x.y`.x.z set')1 2", &[".x.y", ".x.z"]),
    ("", ".[?;(`e;`a)]", &["e"]),
    ("", "`a`b?`a", &["a", "b"]),
    ("a:1 2;.ns.a:1 2", "a?1", &["a"]),
    ("", ".Q.ens[`:d;([]c:`a`b);`e]", &["e", "sym"]),
    ("", ".Q.en[`:d;([]c:`a`b)]", &["sym"]),
    ("", ".Q.en[`:d]([]c:`a`b)", &["sym"]),
    ("", "`:d/e?`a`b", &["e"]),
    ("", "?[`:d/e;`a]", &["e"]),
    ("", ".[?;(`:d/e;`a)]", &["e"]),
    ("", "`:d/e?/:`a`b", &["e"]),
    ("", "`:d/f`:d/g set'1 2;load(`:d/f;`:d/g)", &["f", "g"]),
    ("", "`:d/f set 1;load`:d/f", &["f"]),
    ("", "`:d/f set 1;@[load;`:d/f;0]", &["f"]),
    ("", "`:d/f`:d/g set'1 2;load`:d/f`:d/g", &["f", "g"]),
    ("", "`:d/f set 1;get`:d/f", &["f"]),
    ("", "a:0;`a set 1", &["a"]),
    ("", "`p`q set 3 4", &["p", "q"]),
    ("", "system \"d\";g:1", &["g"]),
    ("", "select {g::x} each a from ([]a:1 2)", &["g"]),
    ("b:5;.ns.b:5", "select a:b:c from ([]c:1 2)", &["a", "b"]),
    ("", "select[k:1] from ([]c:1 2)", &["k"]),
    // A `y` only a clause reads is no parameter; one read elsewhere is.
    ("", "f:{select from ([]a:1 2) where a<y}", &["f"]),
    ("", "f:{r:select from ([]a:1 2) where a<y; y}", &["f"]),
    ("", "(set)[`u;1]", &["u"]),
    ("", "f:{[(a;b);c] a+b+c}; f[(1;2);3]", &["f", "a", "b", "c"]),
    ("", "f:{[a:`j] a}; f 1", &["f", "a"]),
    ("", "f:{[(.x.p;c)] c}; f(1;2)", &["f", ".x.p", "c"]),     // a slot is `slot:argument`
    ("", "f:{[.x.q:`j] 1}; f 1", &["f", ".x.q"]),
    ("", "f:{[.x.r] .x.r}; f 1", &["f", ".x.r"]),               // ...unless it is the name alone
    ("a:1 2 3;b:0;.ns.a:1 2 3;.ns.b:0", "f:{[a b] 1}; f 99", &["f", "a", "b"]),
    ("", "f:{[([k:a]v:b)] g::a}; f ([k:1 2]v:3 4)", &["f", "g", "a", "b"]),
    ("", "set[;`v]", &["v"]),
    ("", "d:([(a:1);b:2])", &["d", "a"]),
    ("", "t:([] (c:1 2))", &["t", "c"]),
    ("", "t:([(k:1 2)] c:3 4)", &["t", "k"]),
    ("", "((a);b):1 2", &["a", "b"]),
    ("", "((a;b);c):(1 2;3)", &["a", "b", "c"]),
    ("", "([a;b]):`a`b!1 2", &["a", "b"]),
    ("", "([]a;b):([]a:1 2;b:3 4)", &["a", "b"]),
    ("", "([k:a]v:b):([k:1 2]v:3 4)", &["a", "b", "k", "v"]),
    ("", "([a:b;c]):`a`c!1 2", &["a", "b", "c"]),
    ("", "(a;([b;c])):(1;`b`c!2 3)", &["a", "b", "c"]),
    ("", "(a):1 2", &["a"]),
    ("p:1 2;.ns.p:1 2", "(p[0];q):(10;3)", &["p", "q"]),
    ("w:1 2;.ns.w:1 2", "(w[0]):5", &["w"]),
    ("", "set[(`aa);1]", &["aa"]),
    ("", "(`bb) set 1", &["bb"]),
    ("", "d:([(a):1;b:2])", &["d", "a"]),
    ("d:`k`j!1 2;.ns.d:`k`j!1 2", "(`k`j!(p;r)):d", &["p", "r"]),
    ("d:`k`j!1 2;.ns.d:`k`j!1 2", "(p!r):d", &["p", "r"]),
    // Functional amend of a named global, and of a namespace's entry.
    ("a:1 2;.ns.a:1 2", "@[`a;0;:;5]", &["a"]),
    ("a:1 2;.ns.a:1 2", "@[`a;0;neg]", &["a"]),
    ("a:1 2;.ns.a:1 2", ".[`a;();neg]", &["a"]),
    ("", ".[`g;();:;{x}]", &["g"]),
    ("", "@[`.;`k;:;7]", &["k"]),
    ("", "@[`.;`k`l;:;7 8]", &["k", "l"]),
    (".ns.z:0", "@[`.ns;`n;:;1]", &[".ns.n"]),
    (".x.z:0", "@[`.x;`n`m;:;1]", &[".x.n", ".x.m"]),
    (".ns.z:0", "@[`.ns;`.p;:;1]", &[".p", ".ns.p"]),
    ("", "@[`.;`..q`.r;:;1 2]", &["q", ".r"]),
    ("", "@[`.;`c.d;:;3]", &["c.d"]),
    (".ns.z:0", "@[`.ns;`a.b;:;1]", &["a.b", ".ns.a.b"]),
    ("a:1 2;.ns.a:1 2", "@[`a;1]", &["a"]),           // indexes
    ("a:1 2;.ns.a:1 2", "p:@[`a;;neg]", &["a"]),      // projects
    ("", "@[`.; `k; :; 7]", &["k"]),
    ("a:{x};.ns.a:{x}", "@[a;1;{0}]", &["a"]),        // traps
    // A `k)` line assigns as q does (in contexts where it starts a line).
    ("", "k)a:1;b::2", &["a", "b"]),
    ("", "k)f:{c::1};f[]", &["f", "c"]),
    ("", "k)(d;e):1 2", &["d", "e"]),
    ("", "k).x.g:1", &[".x.g"]),
    ("", "k)c::3", &["c"]),                           // a view, in the root
    ("", "k)a:1;c::3", &["a", "c"]),
    // Most of q's words are plain names there.
    ("", "k)count:1;til::2", &["count", "til"]),
    ("", "k)(aj;d):1 2", &["aj", "d"]),
    ("", "k)f:{count:1;til::2};f[]", &["f", "count", "til"]),
];

/// Cases where our symbol table deliberately differs from q, with why.
#[rustfmt::skip]
const KNOWN: &[(&str, Ctx, &str)] = &[
    // Static analysis: either branch may run.
    ("$[1b;a:1;b:2]", Ctx::Top, "only the taken branch runs"),
    ("$[1b;a:1;b:2]", Ctx::Ns, "only the taken branch runs"),
    ("$[1b;a:1;b:2]", Ctx::SystemD, "only the taken branch runs"),
    // q's `parse` says composition; only the top-level evaluator assigns.
    ("f::+", Ctx::Top, "top-level evaluator quirk"),
    ("f::+", Ctx::Ns, "top-level evaluator quirk"),
    ("f::+", Ctx::SystemD, "top-level evaluator quirk"),
    // A symbol's namespace is the caller's, decided when the call runs: a
    // lambda written in `.ns` but called from the root sets the root name.
    ("`a set 1", Ctx::NsLambdaFromRoot, "symbol namespace is decided at run time"),
    ("`t upsert ([]c:1 2)", Ctx::NsLambdaFromRoot, "symbol namespace is decided at run time"),
    ("`t insert ([]c:1 2)", Ctx::NsLambdaFromRoot, "symbol namespace is decided at run time"),
    ("set[`a;1]", Ctx::NsLambdaFromRoot, "symbol namespace is decided at run time"),
    (".[set;(`a;1)]", Ctx::NsLambdaFromRoot, "symbol namespace is decided at run time"),
    (".[upsert;enlist[`t;([]c:1 2)]]", Ctx::NsLambdaFromRoot, "symbol namespace is decided at run time"),
    ("a:0;`a set 1", Ctx::NsLambdaFromRoot, "symbol namespace is decided at run time"),
    ("(set)[`u;1]", Ctx::NsLambdaFromRoot, "symbol namespace is decided at run time"),
    ("`t`u set'1 2", Ctx::NsLambdaFromRoot, "symbol namespace is decided at run time"),
    ("set[(`aa);1]", Ctx::NsLambdaFromRoot, "symbol namespace is decided at run time"),
    ("(`bb) set 1", Ctx::NsLambdaFromRoot, "symbol namespace is decided at run time"),
    ("@[`a;0;:;5]", Ctx::NsLambdaFromRoot, "symbol namespace is decided at run time"),
    ("@[`a;0;neg]", Ctx::NsLambdaFromRoot, "symbol namespace is decided at run time"),
    (".[`a;();neg]", Ctx::NsLambdaFromRoot, "symbol namespace is decided at run time"),
    (".[`g;();:;{x}]", Ctx::NsLambdaFromRoot, "symbol namespace is decided at run time"),
    ("`b xasc`t", Ctx::NsLambdaFromRoot, "symbol namespace is decided at run time"),
    ("xdesc[`b;`t]", Ctx::NsLambdaFromRoot, "symbol namespace is decided at run time"),
    ("`b xkey`t", Ctx::NsLambdaFromRoot, "symbol namespace is decided at run time"),
    ("1!`t", Ctx::NsLambdaFromRoot, "symbol namespace is decided at run time"),
    ("![`t;();0b;enlist`b]", Ctx::NsLambdaFromRoot, "symbol namespace is decided at run time"),
    ("update d:5 from `t", Ctx::NsLambdaFromRoot, "symbol namespace is decided at run time"),
    ("delete from `t", Ctx::NsLambdaFromRoot, "symbol namespace is decided at run time"),
    ("delete b from (`t)", Ctx::NsLambdaFromRoot, "symbol namespace is decided at run time"),
    ("delete from update d:5 from `t", Ctx::NsLambdaFromRoot, "symbol namespace is decided at run time"),
    ("xasc[`b]each`t`t", Ctx::NsLambdaFromRoot, "symbol namespace is decided at run time"),
    ("`:d/f set 1;load`:d/f", Ctx::NsLambdaFromRoot, "symbol namespace is decided at run time"),
    ("`:d/f set 1;@[load;`:d/f;0]", Ctx::NsLambdaFromRoot, "symbol namespace is decided at run time"),
    ("`:d/f`:d/g set'1 2;load(`:d/f;`:d/g)", Ctx::NsLambdaFromRoot, "symbol namespace is decided at run time"),
    ("`:d/f`:d/g set'1 2;load enlist[`:d/f;`:d/g]", Ctx::NsLambdaFromRoot, "symbol namespace is decided at run time"),
    ("`:d/f`:d/g set'1 2;load`:d/f`:d/g", Ctx::NsLambdaFromRoot, "symbol namespace is decided at run time"),
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Ctx {
    Top,
    Lambda,
    Ns,
    NsLambda,
    NsLambdaFromRoot,
    SystemD,
}

const CONTEXTS: [Ctx; 6] = [
    Ctx::Top,
    Ctx::Lambda,
    Ctx::Ns,
    Ctx::NsLambda,
    Ctx::NsLambdaFromRoot,
    Ctx::SystemD,
];

/// Source running `code` in `ctx` after `prelude`, and where `code` starts.
fn wrap(ctx: Ctx, prelude: &str, code: &str) -> (String, usize) {
    let (before, after) = match ctx {
        Ctx::Top => ("", ""),
        Ctx::Lambda => ("run:{", "}\nrun[]"),
        Ctx::Ns => ("\\d .ns\n", "\n\\d ."),
        Ctx::NsLambda => ("\\d .ns\nrun:{", "}\nrun[]\n\\d ."),
        Ctx::NsLambdaFromRoot => ("\\d .ns\nrun:{", "}\n\\d .\n.ns.run[]"),
        Ctx::SystemD => ("system \"d .ns\"\n", "\nsystem \"d .\""),
    };
    let head = format!("{prelude}\n{before}");
    (format!("{head}{code}{after}\n"), head.len())
}

/// Every global a watched name could mean.
fn candidates(names: &[&str]) -> Vec<String> {
    names
        .iter()
        .flat_map(|n| {
            let ns = (!n.starts_with('.')).then(|| format!(".ns.{n}"));
            std::iter::once((*n).to_string()).chain(ns)
        })
        .collect()
}

/// Candidates our symbol table defines or changes globally inside `code`.
fn ours(src: &str, code: std::ops::Range<usize>, cands: &[String]) -> Vec<String> {
    let doc = Document::new(src.to_string(), 0);
    cands
        .iter()
        .filter(|c| {
            let symbol = Symbol::Global(c.as_str().into());
            let (defs, changes) = (
                doc.bindings().defs(&symbol),
                doc.bindings().changes(&symbol),
            );
            (defs.iter().chain(changes)).any(|&o| code.contains(&(o as usize)))
        })
        .cloned()
        .collect()
}

/// Candidates q creates or changes running `src`.
fn theirs(q: &Path, src: &str, cands: &[String]) -> Result<Vec<String>, String> {
    let syms = format!("`{}", cands.join("`"));
    // The prelude is `src`'s first line; snapshot right after it.
    let (prelude, rest) = src.split_once('\n').unwrap();
    let script = format!(
        "{prelude}\n.oracle.get:{{@[get;x;{{`oracle_missing}}]}};\n\
         .oracle.c:(),{syms};\n.oracle.b:.oracle.get each .oracle.c;\n{rest}\\d .\n\
         -1 \"CHANGED \",/:string .oracle.c where not .oracle.b~'.oracle.get each .oracle.c;"
    );
    let stdout = q_test_support::run_q(q, &script)?;
    Ok(stdout
        .lines()
        .filter_map(|l| l.strip_prefix("CHANGED "))
        .map(String::from)
        .collect())
}

#[test]
fn bindings_match_q() {
    let Some(q) = q_test_support::q_bin() else {
        eprintln!("skipping: no q binary (set Q_BIN)");
        return;
    };
    let dir = std::env::temp_dir().join(format!("q_ls_binding_{}", std::process::id()));
    let results: Vec<_> = std::thread::scope(|s| {
        let jobs: Vec<_> = CASES
            .iter()
            .flat_map(|case| CONTEXTS.iter().map(move |&ctx| (case, ctx)))
            .enumerate()
            .filter_map(|(i, (&(prelude, code, names), ctx))| {
                let (src, at) = if code.contains("`:") {
                    let own = dir.join(i.to_string());
                    std::fs::create_dir_all(&own).unwrap();
                    let prelude = format!("system\"cd {}\";{prelude}", own.display());
                    wrap(ctx, &prelude, code)
                } else {
                    wrap(ctx, prelude, code)
                };
                // A `k)` line must start a line, as no lambda context does.
                let k_inside = code.starts_with("k)") && !src[..at].ends_with('\n');
                (!k_inside).then_some((src, at..at + code.len(), code, names, ctx))
            })
            .map(|(src, at, code, names, ctx)| {
                let q = &q;
                s.spawn(move || {
                    let cands = candidates(names);
                    let ours = ours(&src, at, &cands);
                    (code, ctx, theirs(q, &src, &cands), ours)
                })
            })
            .collect();
        jobs.into_iter().map(|j| j.join().unwrap()).collect()
    });
    let _ = std::fs::remove_dir_all(&dir);

    let mut failures = Vec::new();
    let mut matched_known = Vec::new();
    for (code, ctx, theirs, ours) in results {
        let known = KNOWN.iter().any(|&(c, x, _)| c == code && x == ctx);
        match theirs {
            Err(e) => failures.push(format!("{code:?} in {ctx:?}: q failed:\n{e}")),
            Ok(theirs) if theirs != ours && !known => failures.push(format!(
                "{code:?} in {ctx:?}: q defines {theirs:?}, we define {ours:?}"
            )),
            Ok(theirs) if theirs == ours && known => {
                matched_known.push(format!("{code:?} in {ctx:?}"));
            }
            Ok(_) => {}
        }
    }
    assert!(
        failures.is_empty() && matched_known.is_empty(),
        "{}\n\nnow matching q, remove from KNOWN:\n{}",
        failures.join("\n"),
        matched_known.join("\n")
    );
}

/// A `k)` line assigns each word q reserves, or `from` or `by`, exactly
/// where the binder says: all but the few k reserves.
#[test]
fn k_line_words_match_q() {
    let Some(q) = q_test_support::q_bin() else {
        eprintln!("skipping: no q binary (set Q_BIN)");
        return;
    };
    let words = [q_parser::RESERVED, &["by", "from"]].concat();
    let assigns = |word: &str| format!("k){word}:42");
    let script: Vec<String> = (words.iter())
        .map(|w| {
            let code = q_test_support::qstr(&assigns(w));
            format!("-1 string @[{{value x;42~get`$y}}[;\"{w}\"];{code};0b];")
        })
        .collect();
    let out = q_test_support::run_q(&q, &script.join("\n")).unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(out.lines().count(), words.len());
    for (word, got) in words.iter().zip(out.lines()) {
        let code = assigns(word);
        let ours = ours(&code, 0..code.len(), &candidates(&[word]));
        assert_eq!(!ours.is_empty(), got == "1", "{code}");
    }
}

/// Applications of `system` to a `d` command, and some that don't apply it.
const SWITCHES: &[&str] = &[
    "system \"d .ns\"",
    "system[\"d .ns\"]",
    "(system)[(\"d .ns\")]",
    "(system)@\"d .ns\"",
    "@[system;\"d .ns\"]",
    "(@)[system;\"d .ns\"]",
    "@[system;\"d .ns\";{x}]",
    "@[system;\"d .ns\";h:{x}]",
    "@[system;\"d .ns\";{h::x} 1]",
    "system . enlist\"d .ns\"",
    ".[system;enlist\"d .ns\"]",
    ".[system;enlist[\"d .ns\"];{x}]",
    ".Q.trp[system;\"d .ns\";{0}]",
    ".[@;(system;\"d .ns\";0)]",
    ".[system;(\"d .ns\";1);{x}]",
    "@[system;;0]\"d .ns\"",
    "@[;\"d .ns\"]system",
    "{[a;b]system\"d .ns\"}[1]2",
    "{[a;b]system\"d .ns\"}[;1]2",
    "{[a;b]system\"d .ns\"}[;1]",
    "system each enlist\"d .ns\"",
    "@[system;;0]each enlist\"d .ns\"",
    "@[system each;\"d .ns\";0]",
    "{system\"d .ns\"}each 1 2",
    "{system\"d .ns\"}each()",
    "{system\"d .ns\"}'[1 2]",
    "{system\"d .ns\"}':[1 2]",
    "{[a;b]system\"d .ns\"}':[1 2]",
    "{[a;b]system\"d .ns\"}':[1]",
    "{[a;b]system\"d .ns\"}':[()]",
    "1{[a;b]system\"d .ns\"}':2 3",
    "1{[a;b]system\"d .ns\"}':()",
    "{[a;b;c]system\"d .ns\"}':[1 2]",
    "{[a;b;c]system\"d .ns\"}[;;0]':[1 2]",
    "{[a;b]system\"d .ns\"}prior 1 2",
    "system prior enlist\"d .ns\"",
    "{system\"d .ns\"}each\"\"",
    "{system\"d .ns\"}each 0x",
    "@[{[a;b]system\"d .ns\"}';(1 2;1 2 3);0]",
    "(system each enlist\"d .ns\";1)",
    "{[a;b]system\"d .ns\"}'[1 2]",
    "{[a;b]system\"d .ns\"}'[1 2;3]",
    "{[a;b]system\"d .ns\"}[;1]each 1 2",
    "{[a;b]system\"d .ns\"}each 1 2",
    "1{[a;b]system\"d .ns\"}/:3 4",
    "(){[a;b]system\"d .ns\"}\\:3 4",
    ".Q.trp[{system\"d .ns\"};0;{0}]",
    "(0;1;system . enlist\"d .ns\")",
    "$[0;1;system . enlist\"d .ns\"]",
    ".Q.trpd[{[a;b]system\"d .ns\"};(0;1);{0}]",
    ".[@;({system\"d .ns\"};0)]",
    ".[.;({[a;b]system\"d .ns\"};(0;1);0)]",
    "(.Q.trp).({system\"d .ns\"};0;{0})",
    ".Q.trp[{[a;b]system\"d .ns\"};0;{0}]",
    ".Q.trp[{x};0;{system\"d .ns\"}]",
    "system[\"d .ns\";]",
    "@[system;\"d .ns\";]",
    "system[\"d .\"]",
    "@[system;\"d\"]",
    "@[system;\"d foo\";{x}]",
    // q runs the parts of an expression right to left, statements in order
    "(system \"d .ns\";h:1)",
    "(h:1;system \"d .ns\")",
    "(h:1;(k:2;system \"d .ns\");r:3)",
    "r:system \"d .ns\"",
    "r:@[system;\"d .ns\"]",
    "(h:1),(system \"d .ns\"),k:2",
    "{y}[h:1;system \"d .ns\"]",
    "h::system \"d .ns\"",
    "(`h set 1;system \"d .ns\")",
    "if[1b;system \"d .ns\";h:1]",
    "$[[system \"d .ns\";1b];h:1;0]",
    "[h:1;system \"d .ns\";k:2]",
    "h:1;system \"d .ns\";k:2",
    // ...but compiles the lambdas of a line before it runs it, and runs a
    // lambda's body only when it is called
    "({h::x} 1;system \"d .ns\")",
    "system \"d .ns\";{h::x} 1",
    "system \"d .ns\";\n {h::x} 1",
    "{system \"d .ns\";h::1}[]",
    "{system \"d .ns\";`h set 1}[]",
    "h:{system \"d .ns\"}",
    "({system \"d .ns\"};h:1)",
    "(h:1;{system \"d .ns\"}[])",
    "@[{system \"d .ns\"};1;0];h:1",
    ".[{system \"d .ns\";x};enlist 1];h:1",
    "{[x;y]system \"d .ns\"}[1];h:1",
    "{[x;y]system \"d .ns\"}[;1];h:1",
    "{[x;y]system \"d .ns\"}[1;2];h:1",
    "{[x;y]system \"d .ns\"} . 1 2;h:1",
    "@[{[x;y]system \"d .ns\"};1];h:1",
    // A query runs its count, `from`, `where`, order, `by`, then its columns
    "r:select from {system \"d .ns\";x}[([]a:1 2)] where a<(count `h set 1 2 3)",
    "r:select[(count `h set 1 2 3);>a] a from {system \"d .ns\";x}[([]a:1 2)]",
    "r:select from ([]a:1 2) where a>{system \"d .ns\";x}[0],a<(count `h set 1 2 3)",
    "r:select a+{system \"d .ns\";x}[0],b:(count `h set 1 2 3) from ([]a:1 2)",
    "r:select a by b:{system \"d .ns\";x}[a] from ([]a:1 2) where a<(count `h set 1 2 3)",
    "r:select a+(count `h set 1 2 3) by b:a+{system \"d .ns\";x}[0] from ([]a:1 2)",
    "r:select[1;>a+(count `h set 1 2 3)] a+{system \"d .ns\";x}[0] from ([]a:1 2)",
    "r:select[1;>a+{system \"d .ns\";x}[0]] a from ([]a:1 2) where a<(count `h set 1 2 3)",
    "r:select (a+{system \"d .ns\";x}[0])+(count `h set 1 2 3) from ([]a:1 2)",
];

/// In and after each of [`SWITCHES`], a bare name is in the namespace q puts
/// it in.
#[test]
fn namespace_switches_match_q() {
    let Some(q) = q_test_support::q_bin() else {
        eprintln!("skipping: no q binary (set Q_BIN)");
        return;
    };
    let cands = candidates(&["a", "h", "k", "r"]);
    for switch in SWITCHES {
        let src = format!("\n{switch}\na:1\n");
        let ours = ours(&src, 0..src.len(), &cands);
        assert_eq!(theirs(&q, &src, &cands), Ok(ours), "{switch}");
    }
}

/// Every lambda in the `real_q` and `corpus` fixtures that parses cleanly
/// has the rank ([`crate::binder::Bindings::rank`]) q gives it: the count
/// of its parameters, `count (value f) 1`.
#[test]
fn ranks_match_q() {
    use std::fmt::Write as _;
    let Some(q) = q_test_support::q_bin() else {
        eprintln!("skipping: no q binary (set Q_BIN)");
        return;
    };
    let mut lambdas = std::collections::BTreeMap::new();
    for dir in ["real_q", "corpus"] {
        for (_, text) in q_test_support::fixtures(dir) {
            let doc = Document::new(text, 0);
            let errors: Vec<usize> = doc.parse().errors.iter().map(|e| e.offset).collect();
            for node in doc.parse().syntax().descendants() {
                let Some(first) = q_parser::first_token(&node)
                    .filter(|_| node.kind() == q_parser::SyntaxKind::Lambda)
                else {
                    continue;
                };
                let start: usize = first.text_range().start().into();
                let end: usize = node.text_range().end().into();
                if errors.iter().any(|&e| (start..end).contains(&e)) {
                    continue;
                }
                let rank = doc.bindings().rank(node.text_range().start().into());
                lambdas.insert(doc.text()[start..end].to_string(), rank);
            }
        }
    }
    let lambdas: Vec<_> = lambdas.into_iter().collect();
    let mut script = String::new();
    for (i, (text, rank)) in lambdas.iter().enumerate() {
        let rank = rank.map_or(-1, |r| i64::try_from(r).unwrap());
        writeln!(
            script,
            "if[not {rank}~@[{{count (value value x) 1}};{};-2]; -1 \"{i}\"];",
            q_test_support::qstr(text)
        )
        .unwrap();
    }
    let stdout = q_test_support::run_q(&q, &script).unwrap_or_else(|e| panic!("q failed:\n{e}"));
    let wrong: Vec<_> = stdout
        .lines()
        .filter_map(|l| lambdas.get(l.parse::<usize>().ok()?))
        .map(|(text, rank)| format!("{text} (rank {rank:?})"))
        .collect();
    assert!(
        wrong.is_empty(),
        "{} of {} lambdas have a rank q disagrees with:\n{}",
        wrong.len(),
        lambdas.len(),
        wrong.join("\n")
    );
}

/// `` `name$x `` casts where `name` is a type's, or a part of a time's, for
/// some `x`, and otherwise reads the list `name`: q signals it is undefined
/// for each `x`.
#[test]
fn casts_match_q() {
    let Some(q) = q_test_support::q_bin() else {
        eprintln!("skipping: no q binary (set Q_BIN)");
        return;
    };
    let names = "boolean guid byte short int long real float char symbol timestamp month date \
                 datetime timespan minute second time year mm dd hh uu ss week \
                 bool bytes string sym ts day days hour min sec ms ns ddd yy mon enum table dict \
                 list text null any i j h f e g b c x s p m d z n u v t";
    let script = format!(
        "{{if[all (string x)~/:{{@[x$;y;{{x}}]}}[x] each \
         (1;1.5;0b;2020.01.01;12:30;.z.p;\"a\";`a);-1 string x]}}each `$\" \"vs{};",
        q_test_support::qstr(names)
    );
    let theirs = q_test_support::run_q(&q, &script).unwrap_or_else(|e| panic!("q failed:\n{e}"));
    let lists = names
        .split(' ')
        .filter(|n| global_read(&format!("`{n}$x"), 1));
    assert_eq!(
        theirs.lines().collect::<Vec<_>>(),
        lists.collect::<Vec<_>>()
    );
}

/// Lambdas whose qSQL clause reads name `N`, never a column of `t`: each
/// query shape × signature × local assignment (before or after the query)
/// × a read outside the query (before or after, of `N` or another
/// implicit parameter).
fn clause_cases() -> Vec<(String, usize)> {
    const SHAPES: [&str; 11] = [
        "exec N from t",
        "exec first v from select v:c+N from t",
        "count select from t where c<N",
        "exec first v from update v:c+N from t",
        "count delete from t where c<N",
        "exec first d from 0!select count c by d:c+N from t",
        "exec first c from select[>c mod N] from t",
        "exec N from select from t",
        "exec first {N} each c from t",
        "count select from t where c<=-1+exec count i from N#t", // a nested query's `from`
        "count select from t where c<=-1+exec count i from select[N] from 101#t", // ...and count
    ];
    let sets = [("", ""), ("N:7;", ""), ("if[1b;N:7];", ""), ("", "N:7;")];
    let reads = [("", ""), ("N;", ""), ("", "N;"), ("z;", ""), ("", "y;")];
    let mut out = vec![];
    for name in ["n", "x", "y", "z", ".a.n"] {
        for sig in ["", "[n]", "[m]", "[n;m]", "[x]", "[m;y]"] {
            for ((set_pre, set_post), (read_pre, read_post)) in
                sets.iter().flat_map(|s| reads.iter().map(move |r| (s, r)))
            {
                let pre = format!("{set_pre}{read_pre}").replace('N', name);
                let post = format!("{set_post}{read_post}").replace('N', name);
                // A read before the local is assigned signals before the query.
                if !read_pre.is_empty() && !set_post.is_empty() {
                    continue;
                }
                if name.starts_with('.') && !(sig.is_empty() && pre.is_empty() && post.is_empty()) {
                    continue;
                }
                for shape in SHAPES {
                    let at =
                        "f:{".len() + sig.len() + pre.len() + "r:".len() + shape.find('N').unwrap();
                    let query = shape.replace('N', name);
                    out.push((format!("f:{{{sig}{pre}r:{query};{post}r}}"), at));
                }
            }
        }
    }
    out
}

/// The q script for [`clause_cases`]: each lambda runs with every global
/// its name could read at 100, then at 101, and its parameters at 7, and
/// prints its index iff its result changes, so iff its clause reads a
/// global. (In the root only: under `\d .ns` the namespace a lambda's
/// clause reads is the caller's, see the binder's docs.)
fn clause_script(cases: &[(String, usize)]) -> String {
    use std::fmt::Write as _;
    let mut script = String::from(
        ".oracle.set:{`n`m`x`y`z`.a.n set\\:x; `t set ([]c:1 50 100)};\n\
         .oracle.run:{[s;g] .oracle.set g; @[{value x; f . (count (value f) 1)#7};s;`err]};\n",
    );
    for (i, (text, _)) in cases.iter().enumerate() {
        let s = q_test_support::qstr(text);
        writeln!(
            script,
            "if[not .oracle.run[{s};100]~.oracle.run[{s};101]; -1 \"{i}\"];"
        )
        .unwrap();
    }
    script
}

/// The cases whose clause q-ls reads as a global where [`clause_script`]'s
/// output `stdout` says q doesn't, or the other way round.
fn clause_mismatches(cases: &[(String, usize)], stdout: &str) -> Vec<String> {
    let theirs: HashSet<usize> = stdout.lines().filter_map(|l| l.parse().ok()).collect();
    cases
        .iter()
        .enumerate()
        .filter(|&(i, (text, at))| global_read(text, *at) != theirs.contains(&i))
        .map(|(i, (text, _))| format!("{text}: q reads a global: {}", theirs.contains(&i)))
        .collect()
}

/// Does q-ls read the name at `at` in `text` as a global?
fn global_read(text: &str, at: usize) -> bool {
    let doc = Document::new(text.to_owned(), 0);
    let name = doc.bindings().name_at(at).map(|n| &n.symbol);
    matches!(name, Some(Symbol::Global(_)))
}

#[test]
fn clause_reads_match_q() {
    let Some(q) = q_test_support::q_bin() else {
        eprintln!("skipping: no q binary (set Q_BIN)");
        return;
    };
    let cases = clause_cases();
    let stdout = q_test_support::run_q(&q, &clause_script(&cases))
        .unwrap_or_else(|e| panic!("q failed:\n{e}"));
    let wrong = clause_mismatches(&cases, &stdout);
    assert!(
        wrong.is_empty(),
        "{} of {} clause reads differ from q:\n{}",
        wrong.len(),
        cases.len(),
        wrong.join("\n")
    );
}

/// Without q: each case marks a name q-ls records, the script runs each
/// once, and a q that agreed with q-ls (the indices q-ls reads as globals)
/// leaves no mismatch, while one that read no global flags exactly those.
#[test]
fn clause_oracle_reads_its_cases() {
    let cases = clause_cases();
    for (text, at) in &cases {
        let doc = Document::new(text.clone(), 0);
        assert!(doc.bindings().name_at(*at).is_some(), "{text} at {at}");
    }
    assert_eq!(
        clause_script(&cases).matches(".oracle.run[").count(),
        2 * cases.len()
    );
    let globals: Vec<usize> = (0..cases.len())
        .filter(|&i| global_read(&cases[i].0, cases[i].1))
        .collect();
    let agreeing = globals.iter().map(ToString::to_string).collect::<Vec<_>>();
    assert_eq!(
        clause_mismatches(&cases, &agreeing.join("\n")),
        Vec::<String>::new()
    );
    assert_eq!(clause_mismatches(&cases, "").len(), globals.len());
}
