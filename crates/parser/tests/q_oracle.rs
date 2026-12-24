//! Differential test against q itself: every statement in the fixtures is
//! converted from our CST into the parse tree q's `parse` would build
//! (`x+y` → `(+;`x;`y)`), and a real q compares the two with `~`.
//!
//! Needs a q binary (see `q_test_support::q_bin`) and is skipped without
//! one. Mismatches q shares with us by design, or that await a fix, are
//! listed in `tests/data/q_oracle_known.txt`; a listed statement that now
//! matches fails the test too, so the list only shrinks.

use std::collections::BTreeSet;
use std::fmt::Write as _;
use std::path::Path;

use q_parser::{SyntaxElement, SyntaxKind as K, SyntaxNode, SyntaxToken};
use q_test_support::qstr;

/// q helpers. `G` turns a glyph or name into what `parse` puts in its tree
/// (verbs and keywords as values, other names as symbols); `N` renders a
/// tree with lists of same-type atoms collapsed, as q collapses ours.
const DRIVER: &str = r#"
G:{x:(),x;$[x~(),":";first parse"a:1";(first x)in"/\\'";first parse"f",x;parse x]};
N:{$[11h=t:type x;$[1=count x;",",.Q.s1 x;"(",(";"sv .Q.s1 each x),")"];0h<>t;.Q.s1 x;(1<count x)&(1=count distinct u)&all 0>u:type each x;N raze x;"(",(";"sv N each x),")"]};
P:{@[parse;(),x;{`QERR}]};
T:{[i;s;o] p:P s; $[`QERR~p; -1"QONLY\t",string i; not(N p)~N v:@[value;o;{`OERR}]; -1"DIFF\t",string[i],"\t",.Q.s1[p],"\t",.Q.s1 v; ::]};
E:{[i;s] if[not`QERR~P s; -1"OURSONLY\t",string i]};
A:{[i;s] if[`QERR~P s; -1"QONLY\t",string i]};
"#;

/// q code building the value `parse` gives for the glyph or name `s`.
fn g(s: &str) -> String {
    format!("(G{})", qstr(s))
}

/// Source text with each run of trivia collapsed to one space.
fn flat(node: &SyntaxNode) -> String {
    let mut out = String::new();
    for t in node
        .descendants_with_tokens()
        .filter_map(SyntaxElement::into_token)
    {
        if !t.kind().is_trivia() {
            out.push_str(t.text());
        } else if !out.is_empty() && !out.ends_with(' ') {
            out.push(' ');
        }
    }
    out.trim_end().to_string()
}

fn tokens(node: &SyntaxNode) -> Vec<SyntaxToken> {
    node.children_with_tokens()
        .filter_map(SyntaxElement::into_token)
        .filter(|t| !t.kind().is_trivia())
        .collect()
}

/// Entries of a `(…;…)` / `[…;…]` node; an empty entry is `::`.
fn entries(node: &SyntaxNode) -> Option<Vec<String>> {
    let mut out = Vec::new();
    let mut cur = None;
    for el in node.children_with_tokens() {
        match el {
            SyntaxElement::Node(n) => cur = Some(to_q(&n)?),
            SyntaxElement::Token(t) if matches!(t.kind(), K::Semi | K::RBracket | K::RParen) => {
                out.push(cur.take().unwrap_or_else(|| "::".into()));
            }
            SyntaxElement::Token(_) => {}
        }
    }
    // `f[]` / `[]`: one empty entry, not a list of one.
    if out == ["::"] && node.children().next().is_none() {
        out.clear();
    }
    Some(out)
}

/// q code that evaluates to the parse tree of `n`, or `None` for forms the
/// converter doesn't model (tables, qSQL).
fn to_q(n: &SyntaxNode) -> Option<String> {
    let kids: Vec<SyntaxNode> = n.children().collect();
    let toks = tokens(n);
    let first = || toks.first().map(SyntaxToken::text);
    Some(match n.kind() {
        K::ExprStmt => kids.first().map_or(Some("::".into()), to_q)?,
        K::ParenExpr => to_q(kids.first()?)?,
        K::ListExpr if kids.is_empty() && toks.len() == 2 => "()".into(),
        K::ListExpr => format!("({};{})", g("enlist"), entries(n)?.join(";")),
        // q enlists a symbol vector, as it does a symbol atom.
        K::VectorExpr if flat(n).starts_with('`') => format!("(enlist {})", flat(n)),
        K::VectorExpr | K::LiteralExpr if n.last_token()?.kind() == K::NumSymbol => names(n),
        K::VectorExpr => format!("({})", flat(n)),
        K::LiteralExpr | K::FileSymbolExpr => match toks[0].kind() {
            K::Symbol | K::FileSymbol => format!("(enlist {})", toks[0].text()),
            _ => format!("({})", toks[0].text()),
        },
        K::IdentExpr | K::Namespace | K::VerbExpr => g(first()?),
        // The verb is a direct token for a primitive, else the middle node.
        K::BinExpr | K::InfixProjection => {
            let primitive = kids.len() == if n.kind() == K::BinExpr { 2 } else { 1 };
            let (verb, rhs) = if primitive {
                (g(first()?), kids.get(1))
            } else {
                (to_q(&kids[1])?, kids.get(2))
            };
            let lhs = to_q(&kids[0])?;
            match rhs {
                Some(r) => format!("({verb};{lhs};{})", to_q(r)?),
                None => format!("({verb};{lhs})"),
            }
        }
        K::ApplyExpr => format!("({};{})", function(&kids[0])?, to_q(&kids[1])?),
        // `g f+` → `(';g;f+)`; `x+y+` → `(';(+;x);y+)`.
        K::Composition => {
            let left = match (kids.len(), first()) {
                (2, None) => function(&kids[0])?,
                (2, Some(verb)) => format!("({};{})", g(verb), to_q(&kids[0])?),
                _ => format!("({};{})", to_q(&kids[1])?, to_q(&kids[0])?),
            };
            format!("({};{left};{})", g("'"), to_q(kids.last()?)?)
        }
        K::AdverbExpr => format!("({};{})", g(first()?), to_q(&kids[0])?),
        K::IndexExpr => {
            let mut args = entries(&kids[1])?;
            if args.is_empty() {
                args.push("::".into());
            }
            format!("({};{})", to_q(&kids[0])?, args.join(";"))
        }
        K::SignalExpr => format!("(\"'\";{})", to_q(&kids[0])?),
        K::ReturnExpr => format!("(\":\";{})", to_q(&kids[0])?),
        K::PrognExpr => match entries(n)?.as_slice() {
            [] => "::".into(),
            [one] => one.clone(),
            many => format!("(\";\";{})", many.join(";")),
        },
        // Compared as text: `parse` keeps lambdas as values.
        K::Lambda => flat(n),
        _ => return None,
    })
}

/// A literal ending in a word with the type letter `s` (`1 2s`): q's tree
/// holds the symbols of the words' texts, the last without its `s`, bare.
fn names(literal: &SyntaxNode) -> String {
    let words: Vec<_> = literal
        .descendants_with_tokens()
        .filter_map(SyntaxElement::into_token)
        .filter(|t| !t.kind().is_trivia())
        .collect();
    let (last, rest) = words.split_last().unwrap();
    let texts: Vec<_> = rest
        .iter()
        .map(SyntaxToken::text)
        .chain([last.text().strip_suffix('s').unwrap()])
        .map(qstr)
        .collect();
    match texts.as_slice() {
        [one] => format!("(`${one})"),
        _ => format!("(`$((),{}))", texts.join(";(),")),
    }
}

/// `f` in function position: q writes a parenthesised primitive applied
/// to one argument in its monadic form (`(-) x` → `(-:;x)`).
fn function(f: &SyntaxNode) -> Option<String> {
    let verb = (f.kind() == K::ParenExpr)
        .then(|| f.first_child()?.first_child())
        .flatten()
        .filter(|v| v.kind() == K::VerbExpr);
    match verb.and_then(|v| tokens(&v).first().cloned()) {
        Some(t) if !t.text().ends_with(':') => Some(g(&format!("{}:", t.text()))),
        _ => to_q(f),
    }
}

/// What to check of a statement: q's tree equals ours (`form` builds
/// ours in q), q rejects it as we do, or (a form `to_q` doesn't model) q
/// accepts it as we do.
enum Check {
    Tree(String),
    Rejected,
    Accepted,
}

/// Statements to check: top-level ones and every lambda-body statement.
fn statements(src: &str, out: &mut Vec<(String, Check)>) {
    let parse = q_parser::parse(src);
    // `to_q` reads a statement as q, not k, so a k line's stay out.
    let mut walk = parse.syntax().preorder();
    while let Some(event) = walk.next() {
        let rowan::WalkEvent::Enter(stmt) = event else {
            continue;
        };
        if stmt.kind() == K::KLine {
            walk.skip_subtree();
            continue;
        }
        let parent = stmt.parent().map(|p| p.kind());
        if stmt.kind() != K::ExprStmt || !matches!(parent, Some(K::Root | K::Lambda)) {
            continue;
        }
        let text = flat(&stmt);
        let range = stmt.text_range();
        let has_error = stmt.descendants_with_tokens().any(|e| e.kind() == K::Error)
            || parse
                .errors
                .iter()
                .any(|e| range.contains(u32::try_from(e.offset).unwrap().into()));
        if text.is_empty() {
            continue;
        }
        let check = if has_error {
            Check::Rejected
        } else {
            to_q(&stmt).map_or(Check::Accepted, Check::Tree)
        };
        out.push((text, check));
    }
}

fn fixture_sources() -> Vec<String> {
    let data = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/data");
    // One expression per line; `/` lines are comments.
    let mut srcs: Vec<String> = std::fs::read_to_string(data.join("q_oracle.q"))
        .unwrap()
        .lines()
        .filter(|l| !l.trim().is_empty() && !l.starts_with('/'))
        .map(String::from)
        .collect();
    srcs.extend(
        ["corpus", "real_q"]
            .into_iter()
            .flat_map(q_test_support::fixtures)
            .map(|(_, text)| text),
    );
    srcs
}

#[test]
fn parse_trees_match_q() {
    let Some(q) = q_test_support::q_bin() else {
        eprintln!("skipping: no q binary (set Q_BIN)");
        return;
    };
    // Deep real-world CSTs need more than the default test stack.
    let cases = std::thread::Builder::new()
        .stack_size(8 * 1024 * 1024)
        .spawn(|| {
            let mut cases = Vec::new();
            for src in fixture_sources() {
                statements(&src, &mut cases);
            }
            cases
        })
        .unwrap()
        .join()
        .unwrap();

    let mut script = DRIVER.to_string();
    for (i, (text, form)) in cases.iter().enumerate() {
        match form {
            Check::Tree(form) => writeln!(script, "T[{i};{};{}];", qstr(text), qstr(form)),
            Check::Rejected => writeln!(script, "E[{i};{}];", qstr(text)),
            Check::Accepted => writeln!(script, "A[{i};{}];", qstr(text)),
        }
        .unwrap();
    }
    let stdout = q_test_support::run_q(&q, &script).unwrap_or_else(|e| panic!("q failed:\n{e}"));

    let known_path = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/data/q_oracle_known.txt");
    let known: BTreeSet<String> = std::fs::read_to_string(&known_path)
        .unwrap()
        .lines()
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
        .map(String::from)
        .collect();
    let mut seen = BTreeSet::new();
    let mut unexpected = Vec::new();
    for line in stdout.lines() {
        let mut parts = line.splitn(4, '\t');
        let (Some(what), Some(i)) = (parts.next(), parts.next()) else {
            continue;
        };
        let text = &cases[i.parse::<usize>().unwrap()].0;
        seen.insert(text.clone());
        if !known.contains(text) {
            let detail: Vec<_> = parts.collect();
            unexpected.push(format!("{what}: {text}\n    {}", detail.join("\n    ")));
        }
    }
    let stale: Vec<_> = known.difference(&seen).collect();
    assert!(
        unexpected.is_empty() && stale.is_empty(),
        "{} of {} statements differ from q (QONLY: q rejects, we accept; \
         OURSONLY: we reject, q accepts; DIFF: q tree, then ours):\n{}\n\n\
         now matching q, remove from q_oracle_known.txt:\n{}",
        unexpected.len(),
        cases.len(),
        unexpected.join("\n"),
        stale
            .iter()
            .map(|s| s.as_str())
            .collect::<Vec<_>>()
            .join("\n")
    );
}

/// Every boolean, byte and char literal in the fixtures has the token kind
/// of its q type: an atom kind (`1b`, `0x0`, `"\t"`) where q's `type` is
/// negative, a list kind (`01b`, `0x012`, `"é"`) where it is positive.
#[test]
fn literal_kinds_match_q() {
    let Some(q) = q_test_support::q_bin() else {
        eprintln!("skipping: no q binary (set Q_BIN)");
        return;
    };
    let mut literals = BTreeSet::new();
    for src in fixture_sources() {
        let tokens = q_parser::parse(&src)
            .syntax()
            .descendants_with_tokens()
            .filter_map(SyntaxElement::into_token);
        for t in tokens {
            let atom = match t.kind() {
                K::Boolean | K::Byte | K::Char | K::NumChar => true,
                K::BooleanList | K::ByteList | K::String => false,
                _ => continue,
            };
            literals.insert((t.text().to_string(), atom));
        }
    }
    let literals: Vec<_> = literals.into_iter().collect();
    let mut script = String::new();
    for (i, (text, atom)) in literals.iter().enumerate() {
        let want = if *atom { "1b" } else { "0b" };
        writeln!(
            script,
            "if[not {want}~@[{{0>type value x}};{};`QERR]; -1 \"{i}\"];",
            qstr(text)
        )
        .unwrap();
    }
    let stdout = q_test_support::run_q(&q, &script).unwrap_or_else(|e| panic!("q failed:\n{e}"));
    let wrong: Vec<_> = stdout
        .lines()
        .filter_map(|l| literals.get(l.parse::<usize>().ok()?))
        .map(|(text, atom)| format!("{text} (lexed as {})", if *atom { "atom" } else { "list" }))
        .collect();
    assert!(
        wrong.is_empty(),
        "{} of {} literals have the wrong kind for q's type:\n{}",
        wrong.len(),
        literals.len(),
        wrong.join("\n")
    );
}

/// On a `k)` line, each word q reserves is infix (`k)x in y`) exactly where
/// k's `parse` reads it so, and else a name that `x` is applied to. (The
/// words that start a query stay out.)
#[test]
fn k_infix_words_match_q() {
    let Some(q) = q_test_support::q_bin() else {
        eprintln!("skipping: no q binary (set Q_BIN)");
        return;
    };
    let words = (q_parser::RESERVED.iter())
        .filter(|w| !matches!(**w, "select" | "exec" | "update" | "delete"));
    let lines: Vec<String> = words.map(|w| format!("k)x {w} y")).collect();
    let script: Vec<String> = (lines.iter())
        .map(|line| format!("-1 string 3=count parse {};", qstr(line)))
        .collect();
    let out = q_test_support::run_q(&q, &script.join("\n")).unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(out.lines().count(), lines.len());
    for (line, got) in lines.iter().zip(out.lines()) {
        let tree = q_parser::parse(line).syntax();
        let infix = tree.descendants().any(|n| n.kind() == K::BinExpr);
        assert_eq!(infix, got == "1", "{line}");
    }
}
