//! Binding oracle: each case runs in a real q (see `q_test_support::q_bin`;
//! skipped without one) in several contexts — top level, a lambda, `\d .ns`,
//! a lambda defined in `.ns` (called there and from the root), and
//! `system "d .ns"`. The globals q creates or changes must be exactly the
//! names the binder records a global definition for inside the case.
//! And every lambda in the fixtures has the rank q gives it.

use std::path::Path;

use crate::binder::Symbol;
use crate::document::Document;

/// `(prelude, code, names to watch)`. The prelude runs first at the root;
/// a name not starting with `.` is also watched as `.ns.name`.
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
    ("", "`.x.y set 1", &[".x.y"]),
    ("", "`..r set 1", &["r"]),
    ("", "a:0;`a set 1", &["a"]),
    ("", "`p`q set 3 4", &["p", "q"]),
    ("", "system \"d\";g:1", &["g"]),
    ("", "select {g::x} each a from ([]a:1 2)", &["g"]),
    ("b:5;.ns.b:5", "select a:b:c from ([]c:1 2)", &["a", "b"]),
    ("", "select[k:1] from ([]c:1 2)", &["k"]),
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
    ("a:0;`a set 1", Ctx::NsLambdaFromRoot, "symbol namespace is decided at run time"),
    ("(set)[`u;1]", Ctx::NsLambdaFromRoot, "symbol namespace is decided at run time"),
    ("set[(`aa);1]", Ctx::NsLambdaFromRoot, "symbol namespace is decided at run time"),
    ("(`bb) set 1", Ctx::NsLambdaFromRoot, "symbol namespace is decided at run time"),
    ("@[`a;0;:;5]", Ctx::NsLambdaFromRoot, "symbol namespace is decided at run time"),
    ("@[`a;0;neg]", Ctx::NsLambdaFromRoot, "symbol namespace is decided at run time"),
    (".[`a;();neg]", Ctx::NsLambdaFromRoot, "symbol namespace is decided at run time"),
    (".[`g;();:;{x}]", Ctx::NsLambdaFromRoot, "symbol namespace is decided at run time"),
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

/// Candidates our symbol table defines globally inside `code`.
fn ours(src: &str, code: std::ops::Range<usize>, cands: &[String]) -> Vec<String> {
    let doc = Document::new(src.to_string(), 0);
    cands
        .iter()
        .filter(|c| {
            doc.bindings()
                .defs(&Symbol::Global(c.as_str().into()))
                .iter()
                .any(|&o| code.contains(&(o as usize)))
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
    let results: Vec<_> = std::thread::scope(|s| {
        let jobs: Vec<_> = CASES
            .iter()
            .flat_map(|case| CONTEXTS.iter().map(move |&ctx| (case, ctx)))
            .filter_map(|(&(prelude, code, names), ctx)| {
                let (src, at) = wrap(ctx, prelude, code);
                // A `k)` line must start a line, as no lambda context does.
                let k_inside = code.starts_with("k)") && !src[..at].ends_with('\n');
                (!k_inside).then_some((src, at, code, names, ctx))
            })
            .map(|(src, at, code, names, ctx)| {
                let q = &q;
                s.spawn(move || {
                    let cands = candidates(names);
                    let ours = ours(&src, at..at + code.len(), &cands);
                    (code, ctx, theirs(q, &src, &cands), ours)
                })
            })
            .collect();
        jobs.into_iter().map(|j| j.join().unwrap()).collect()
    });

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
