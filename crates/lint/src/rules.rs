//! The built-in rules. Each reads a [`Source`] and returns what it finds:
//! the text each finding covers and its message.

use std::collections::HashSet;

use q_analysis::binder::{Role, Symbol, namespace_change};
use q_analysis::syntax::code_range;
use q_parser::ast::{Assign, Call, Lambda, unparen};
use q_parser::{SyntaxKind, TextRange};

use crate::{Fix, FixKind, Hit, Level, Source};

/// A built-in rule: its id in config and output, and the level it reports
/// at unless the config says otherwise.
pub struct Rule {
    pub id: &'static str,
    pub level: Level,
    pub(crate) check: fn(&Source) -> Vec<Hit>,
}

/// The built-in rule `id`.
pub fn rule(id: &str) -> Option<&'static Rule> {
    RULES.iter().find(|r| r.id == id)
}

pub const RULES: &[Rule] = &[
    Rule {
        id: "unused-local",
        level: Level::Warning,
        check: unused_locals,
    },
    Rule {
        id: "repeated-param",
        level: Level::Warning,
        check: repeated_params,
    },
    Rule {
        id: "unreachable",
        level: Level::Warning,
        check: unreachable,
    },
    Rule {
        id: "namespace-switch",
        level: Level::Warning,
        check: namespace_switches,
    },
];

/// Each switch into a namespace (`\d .ns`, `system "d .ns"`), after which
/// a bare name means `.ns.name`: code that names its globals in full
/// (`.ns.a`) reads the same wherever it runs. `\d .` and `system "d ."`,
/// back to the root, are fine.
fn namespace_switches(source: &Source) -> Vec<Hit> {
    (source.root.descendants())
        .filter_map(|node| {
            let (switch, ns) = namespace_change(&node).filter(|(_, ns)| !ns.is_empty())?;
            let message = format!("switches to `{ns}`: name its globals in full (`{ns}.a`)");
            Some(Hit::new(code_range(&switch), message))
        })
        .collect()
}

/// Each `a:` that assigns a local its lambda never uses. A functional
/// query ([`Call::is_functional_query`]) reads the locals of the lambda
/// applying it by any symbol in its parse trees, computed or passed in
/// (`` ?[t;enlist(=;`c;`$"a");0b;()] `` reads the local `a`), so such a
/// lambda's locals all count as used. One applied by another name
/// (`f:?; f[t;c;b;a]`) goes unseen, so where there may be one
/// ([`may_query`]) the fix is unsafe. Parameters, implicit ones included,
/// are left alone: a caller passes them.
fn unused_locals(source: &Source) -> Vec<Hit> {
    let names = source.bindings.names();
    let used: HashSet<&Symbol> = (names.iter())
        .filter(|n| n.role != Role::Declare && matches!(n.symbol, Symbol::Local { .. }))
        .map(|n| &n.symbol)
        .collect();
    // The lambdas, by start, making a call of their own that is `kind`.
    let calling = |kind: fn(&Call) -> bool| -> HashSet<u32> {
        (source.root.descendants())
            .filter_map(Call::cast)
            .filter(kind)
            .filter_map(|c| c.syntax().ancestors().find_map(Lambda::cast))
            .map(|l| l.syntax().text_range().start().into())
            .collect()
    };
    let querying = calling(Call::is_functional_query);
    let may_query = calling(may_query);
    names
        .iter()
        .filter_map(|name| {
            let Symbol::Local { lambda, name: text } = &name.symbol else {
                return None;
            };
            let unused = name.role == Role::Declare
                && !used.contains(&name.symbol)
                && source.bindings.implicit(&name.symbol).is_none();
            let hit = Hit::new(name.range, format!("local `{text}` is never used"));
            let kind = if may_query.contains(lambda) {
                FixKind::Unsafe
            } else {
                FixKind::Safe
            };
            (unused && !querying.contains(lambda))
                .then(|| hit.fixed_by(drop_target(source, name.range, kind)))
        })
        .collect()
}

/// May `call` be a functional query by another name: has it four arguments,
/// and a callee that isn't written out as a verb, a lambda or a control word?
fn may_query(call: &Call) -> bool {
    let known = |k| matches!(k, SyntaxKind::VerbExpr | SyntaxKind::Lambda);
    call.args().len() >= 4
        && call.control_word().is_none()
        && call.callee().is_some_and(|c| !known(c.kind()))
}

/// Each parameter its signature names again (`{[a;b;a]}`, `{[(a;b);a]}`):
/// q binds the name to one of the arguments and drops the other.
fn repeated_params(source: &Source) -> Vec<Hit> {
    let mut seen = HashSet::new();
    (source.bindings.names().iter())
        .filter(|n| n.role == Role::Param && !seen.insert(&n.symbol))
        .map(|n| {
            let text = &source.text[n.range];
            let message =
                format!("parameter `{text}` is named twice: q drops one of its arguments");
            Hit::new(n.range, message)
        })
        .collect()
}

/// A lambda's statements after one that returns (`:x`) or signals (`'e`),
/// parenthesised or not, which q never runs: `{:1; 2}`.
fn unreachable(source: &Source) -> Vec<Hit> {
    let lambdas = source.root.descendants().filter_map(Lambda::cast);
    lambdas.filter_map(|l| unreachable_in(&l)).collect()
}

/// The statements of `lambda` after the first that returns or signals.
/// Deleting them is an unsafe fix: it drops code its author wrote, and q
/// reads the whole lambda for its locals and implicit parameters, so
/// deleting the `a:2` of `{:a; a:2}` makes the `a` it returns a global, and
/// the `x+y` of `{:1; x+y}` the two arguments it takes one.
fn unreachable_in(lambda: &Lambda) -> Option<Hit> {
    let mut stmts = (lambda.syntax().children()).filter(|c| c.kind() == SyntaxKind::ExprStmt);
    let exits = |k: &SyntaxKind| matches!(k, SyntaxKind::ReturnExpr | SyntaxKind::SignalExpr);
    let exit = stmts.find(|s| {
        s.first_child()
            .map(|c| unparen(&c).kind())
            .is_some_and(|k| exits(&k))
    })?;
    let next = stmts.next()?;
    let start = code_range(&next).start();
    let end = stmts.last().unwrap_or(next).text_range().end();
    let returns = exit.first_child().map(|c| unparen(&c).kind()) == Some(SyntaxKind::ReturnExpr);
    let how = if returns { "returns" } else { "signals" };
    let message = format!("unreachable: the lambda {how} before this");
    let fix = Fix {
        range: TextRange::new(exit.text_range().end(), end),
        text: String::new(),
        kind: FixKind::Unsafe,
    };
    Some(Hit::new(TextRange::new(start, end), message).fixed_by(Some(fix)))
}

/// The fix for a local assigned and never used: its assignment's value
/// alone (`{a:g x; 2}` becomes `{g x; 2}`), which runs as before. Only for
/// a plain `a:value`, not a pattern (`(a;b):`) or a verb: `(a:+) x` applies
/// `+`, but `(+) x` is k's monadic `+`.
fn drop_target(source: &Source, name: TextRange, kind: FixKind) -> Option<Fix> {
    let token = source.root.token_at_offset(name.start()).right_biased()?;
    let assign = token.parent_ancestors().find_map(Assign::cast)?;
    if assign.target().is_none_or(|t| code_range(&t) != name) {
        return None;
    }
    let value = (assign.value()).filter(|v| unparen(v).kind() != SyntaxKind::VerbExpr)?;
    Some(Fix {
        range: code_range(assign.syntax()),
        text: source.text[code_range(&value)].to_string(),
        kind,
    })
}

#[cfg(test)]
mod tests {
    use crate::{Config, lint};

    /// The text each finding of rule `id` on `src` covers.
    fn found<'a>(src: &'a str, id: &str) -> Vec<&'a str> {
        let findings = lint(src, &Config::default());
        let of_rule = findings.into_iter().filter(|f| f.rule == id);
        of_rule.map(|f| &src[f.range]).collect()
    }

    /// `(source, the text of each local assignment never used)`, each read
    /// against q 4.1 where it turns on a functional query.
    #[rustfmt::skip]
    const UNUSED: &[(&str, &[&str])] = &[
        ("{a:1;2}", &["a"]), ("{a:1;a}", &[]), ("{a:1; a:2}", &["a", "a"]),
        ("{(a;b):1 2; a}", &["b"]),                              // each name of a pattern
        ("{a:1;a+:1}", &[]), ("{a:1;a[0]:2}", &[]),              // an amend uses it
        ("{b:1; select from t where c=b}", &[]),                 // a clause may read it
        ("{a:t; select from u where c in exec c from a}", &[]),
        ("{b:1; ?[t;enlist(=;`c;`b);0b;()]}", &[]),              // ...and a query by any symbol
        ("{e:5; w:enlist(=;`d;`e); ?[t;w;0b;()]}", &[]),
        ("{e:5; ?[t;enlist(=;`d;`$\"e\");0b;()]}", &[]),
        ("{e:5; ?[t;enlist parse\"d=e\";0b;()]}", &[]),
        ("{[w] e:5; ![t;w;0b;`symbol$()]}", &[]),
        ("{e:5; g`e}", &["e"]), ("{e:5; eval(+;`e;1)}", &["e"]), // ...that it applies itself
        ("{e:5; {?[t;x;0b;()]}w}", &["e"]), ("{e:5; ?[t;x;y]}", &["e"]),
        ("{a:1; {a}}", &["a"]),                                  // a nested lambda's is a global
        ("{x:1}", &[]), ("{[a] a:1}", &[]), ("{[a;b] a}", &[]), // parameters
        ("a:1", &[]), ("{a::1}", &[]), ("{.a.b:1}", &[]),         // globals
    ];

    #[test]
    fn unused_locals() {
        for (src, want) in UNUSED {
            assert_eq!(found(src, "unused-local"), *want, "source {src:?}");
        }
    }

    /// `(source, the text of each repeated parameter)`: q keeps one of the
    /// arguments.
    #[rustfmt::skip]
    const REPEATED: &[(&str, &[&str])] = &[
        ("{[a;a] a}", &["a"]), ("{[a;b;a;a] a}", &["a", "a"]),
        ("{[(a;b);a] a}", &["a"]), ("{[a;(a;b)] a}", &["a"]), ("{[(a;a)] a}", &["a"]),
        ("{[x;x] x}", &["x"]), ("{[a;b] {[a] a}}", &[]),      // each lambda its own
        ("{[a;.b.c;.b.c] a}", &[".b.c"]),                  // a dotted name alone is one too
        ("{x+x}", &[]), ("{[a] a:1; a}", &[]),
    ];

    #[test]
    fn repeated_params() {
        for (src, want) in REPEATED {
            assert_eq!(found(src, "repeated-param"), *want, "source {src:?}");
        }
    }

    /// `(source, the text each unreachable finding covers)`.
    #[rustfmt::skip]
    const UNREACHABLE: &[(&str, &[&str])] = &[
        ("{:1; 2}", &["2"]), ("{:1; 2; 3}", &["2; 3"]), ("{'`e; 2}", &["2"]),
        ("{a:1; :a; b:2;\n c}", &["b:2;\n c"]),
        ("{(:1); 2}", &["2"]), ("{(('`e)); 2}", &["2"]),      // parentheses change nothing
        ("{:1;}", &[]), ("{:1}", &[]), ("{1; 2}", &[]),
        ("{if[x; :1]; 2}", &[]), ("{$[x; :1; 2]; 3}", &[]),     // a path q may skip
        ("{a:(:1); 2}", &[]),                                   // q returns, but only a statement's own is read
        ("{f:{:1; 2}; 3}", &["2"]),
    ];

    /// `(source, the text of each namespace switch)`.
    #[rustfmt::skip]
    const SWITCHES: &[(&str, &[&str])] = &[
        ("\\d .ns\na:1\n\\d .", &["\\d .ns"]),
        ("system \"d .ns\"; system \"d .\"", &["system \"d .ns\""]),
        ("f:{system \"d .ns\"}", &["system \"d .ns\""]),
        ("system[\"d .ns\"]", &["system[\"d .ns\"]"]),
        (".[system;enlist\"d .ns\";{x}]", &[".[system;enlist\"d .ns\";{x}]"]),
        ("r:@[system;\"d .ns\"]", &["@[system;\"d .ns\"]"]),
        ("\\d .", &[]), ("\\d", &[]), ("system \"d\"", &[]),         // the root, or show it
        (".ns.a:1", &[]),
    ];

    #[test]
    fn namespace_switches() {
        for (src, want) in SWITCHES {
            assert_eq!(found(src, "namespace-switch"), *want, "source {src:?}");
        }
    }

    #[test]
    fn unreachable() {
        for (src, want) in UNREACHABLE {
            assert_eq!(found(src, "unreachable"), *want, "source {src:?}");
        }
    }
}
