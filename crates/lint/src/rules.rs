//! The built-in rules. Each reads a [`Source`] and returns what it finds:
//! the text each finding covers and its message.

use std::collections::HashSet;

use q_analysis::binder::{Role, Symbol, namespace_change};
use q_analysis::builtins::is_builtin;
use q_analysis::syntax::{code_range, first_token, in_row_context, word};
use q_parser::ast::{Application, Assign, Binary, Call, Lambda, Literal, unparen};
use q_parser::{COMMAND_BLANKS, SyntaxKind, SyntaxNode, TextRange};

use crate::layout::in_k;
use crate::patterns::parenthesised;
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
        level: Level::Error,
        check: repeated_params,
    },
    Rule {
        id: "unreachable",
        level: Level::Warning,
        check: unreachable,
    },
    Rule {
        id: "namespace-switch",
        level: Level::Off,
        check: namespace_switches,
    },
    Rule {
        id: "enlisted-argument",
        level: Level::Hint,
        check: enlisted_arguments,
    },
    Rule {
        id: "load-command",
        level: Level::Off,
        check: load_commands,
    },
    Rule {
        id: "comparison-in-and",
        level: Level::Warning,
        check: comparisons_in_and,
    },
    Rule {
        id: "count-of-comparison",
        level: Level::Warning,
        check: counts_of_comparisons,
    },
    Rule {
        id: "self-comparison",
        level: Level::Warning,
        check: self_comparisons,
    },
    Rule {
        id: "assignment-as-condition",
        level: Level::Warning,
        check: assignments_as_conditions,
    },
];

/// Each switch into a namespace (`\d .ns`, `system "d .ns"`), after which
/// a bare name means `.ns.name`: code that names its globals in full
/// (`.ns.a`) reads the same wherever it runs. `\d .` and `system "d ."`,
/// back to the root, are fine. Off unless the config turns it on: many
/// codebases switch on purpose.
fn namespace_switches(source: &Source) -> Vec<Hit> {
    (source.root.descendants())
        .filter_map(|node| {
            let (switch, ns) = namespace_change(&node).filter(|(_, ns)| !ns.is_empty())?;
            let message = format!("switches to `{ns}`: name its globals in full (`{ns}.a`)");
            Some(Hit::new(code_range(&switch), message))
        })
        .collect()
}

/// Each `\l file`, which `system "l file"` does too. Off unless the config
/// turns it on: the two differ only in style. Not on a `k)` line, as k has
/// no `system`.
fn load_commands(source: &Source) -> Vec<Hit> {
    (source.root.descendants())
        .filter(|node| node.kind() == SyntaxKind::SystemCmdStmt && !in_k(node))
        .filter_map(|node| {
            let range = code_range(&node);
            let file = source.text[range].strip_prefix("\\l")?;
            let file = (file.strip_prefix(COMMAND_BLANKS)?).trim_matches(COMMAND_BLANKS);
            // Not a comment after the file, nor a character a string escapes.
            let plain = !file.contains(|c: char| c.is_whitespace() || matches!(c, '"' | '\\'));
            let fix = plain.then(|| Fix {
                range,
                text: format!("system \"l {file}\""),
                kind: FixKind::Safe,
            });
            let message = "`\\l` loads a file: write `system \"l ...\"`".to_string();
            Some(Hit::new(range, message).fixed_by(fix))
        })
        .collect()
}

/// The verbs that compare, each giving booleans.
const COMPARISONS: &[&str] = &["=", "<>", "<", ">", "<=", ">=", "~", "in", "within", "like"];

/// `node` as a dyadic use of one of `verbs`, parentheses around it aside.
fn binary_of(node: &SyntaxNode, verbs: &[&str]) -> Option<Binary> {
    Binary::cast(unparen(node))
        .filter(|b| (b.verb()).is_some_and(|v| verbs.contains(&v.to_string().as_str())))
}

/// The verbs that join booleans. On other values they are the lesser and
/// the greater of two.
const JOINS: &[&str] = &["and", "or", "&", "|"];

/// Is `node` written to give booleans: a comparison, a `not`, or an `and`
/// or `or` that ends in one? An iterated comparison (`~/:`) isn't read.
fn gives_booleans(node: &SyntaxNode) -> bool {
    if let Some(join) = binary_of(node, JOINS) {
        return join.right().is_some_and(|r| gives_booleans(&r));
    }
    binary_of(node, COMPARISONS).is_some()
        || Application::cast(unparen(node)).is_some_and(|a| word(&a.function, &["not"]))
}

/// Is `node` a boolean literal: `1b`, `01b`?
fn is_boolean_literal(node: &SyntaxNode) -> bool {
    let token = Literal::cast(unparen(node)).and_then(|l| l.token());
    token.is_some_and(|t| {
        let digits = t.text().strip_suffix('b');
        digits.is_some_and(|d| !d.is_empty() && d.chars().all(|c| matches!(c, '0' | '1')))
    })
}

/// Each comparison that takes in the `and` or `or` after it, which joins it
/// to another: q reads right to left, so `a>1 and b<2` is `a>(1 and b<2)`,
/// and `a=x+1 and b<2` is `a=(x+(1 and b<2))`. One that has booleans to
/// compare may mean it: `r~(a=1) and b<2`, `1b~a and b<2`.
fn comparisons_in_and(source: &Source) -> Vec<Hit> {
    // `node` as a use of `verbs` without parentheses, which would say the
    // reading is meant.
    let bare = |node: &SyntaxNode, verbs: &[&str]| {
        binary_of(node, verbs).filter(|_| node.kind() == SyntaxKind::BinExpr)
    };
    (source.root.descendants())
        .filter_map(|node| {
            let comparison = bare(&node, COMPARISONS)?;
            let mut right = comparison.right()?;
            while let Some(sum) = bare(&right, &["+", "-", "*", "%"]) {
                right = sum.right()?;
            }
            let join = bare(&right, JOINS)?;
            let (left, joined) = (comparison.left()?, join.left()?);
            let meant = [left, joined]
                .iter()
                .any(|n| gives_booleans(n) || is_boolean_literal(n));
            if meant || !gives_booleans(&right) {
                return None;
            }
            let (verb, join) = (comparison.verb()?, join.verb()?);
            let message = format!(
                "`{verb}` compares with all that follows, `{join}` included: parenthesise the comparison before `{join}`"
            );
            Some(Hit::new(code_range(&node), message))
        })
        .collect()
}

/// Each `count` of booleans, which counts them true or not: `count x>0` is
/// `count x` where `x` is a list, as is `count x and 1<count y`.
fn counts_of_comparisons(source: &Source) -> Vec<Hit> {
    let message = "counts every item, true or not: `sum` counts the true, `count[x]` only `x`";
    (source.root.descendants())
        .filter_map(Application::cast)
        .filter(|a| word(&a.function, &["count"]))
        .filter(|a| match a.args.as_slice() {
            [Some(argument)] => argument.node().is_some_and(gives_booleans),
            _ => false,
        })
        .map(|a| Hit::new(code_range(&a.syntax), message.to_string()))
        .collect()
}

/// Each comparison of a name with itself. In a query both are the column,
/// where one was often meant as a local of its name:
/// `{[sym] select from t where sym=sym}` selects every row.
fn self_comparisons(source: &Source) -> Vec<Hit> {
    let name = |node: SyntaxNode| {
        let node = unparen(&node);
        (node.kind() == SyntaxKind::IdentExpr).then(|| first_token(&node))?
    };
    (source.root.descendants())
        .filter(|node| node.kind() == SyntaxKind::BinExpr)
        .filter_map(|node| {
            let comparison = binary_of(&node, COMPARISONS)?;
            let (left, right) = (name(comparison.left()?)?, name(comparison.right()?)?);
            let why = if in_row_context(&node) {
                ": in a query a column hides a local of its name"
            } else {
                ""
            };
            let message = format!("compares `{left}` with itself{why}");
            (left.text() == right.text()).then(|| Hit::new(code_range(&node), message))
        })
        .collect()
}

/// Each condition of an `if`, `while` or `$[…]` that assigns a constant,
/// so tests nothing: `if[x:1;…]` for `if[x=1;…]`. One that
/// assigns anything else tests what it assigns (`$[n:count x;n;0]`).
fn assignments_as_conditions(source: &Source) -> Vec<Hit> {
    (source.root.descendants())
        .filter_map(Call::cast)
        .flat_map(|call| {
            let args = call.args();
            let conditions = match call.control_word() {
                Some(w) if w.text() == "$" => args.len() - 1,
                Some(w) if matches!(w.text(), "if" | "while") => 1,
                _ => 0,
            };
            (args.into_iter().take(conditions).step_by(2).flatten()).collect::<Vec<_>>()
        })
        .filter_map(|condition| {
            let assign = Assign::cast(unparen(&condition))
                .filter(|a| a.op() != SyntaxKind::CompoundAssign)?;
            let constant = matches!(
                unparen(&assign.value()?).kind(),
                SyntaxKind::LiteralExpr | SyntaxKind::VectorExpr
            );
            let message = "assigns a constant, so tests nothing: `=` compares";
            constant.then(|| Hit::new(code_range(assign.syntax()), message.to_string()))
        })
        .collect()
}

/// Each `.` or `.Q.trpd` given its function's one argument in a list made
/// for it, which `@` or `.Q.trp` takes as it is: `.[f;enlist x;e]` is
/// `@[f;x;e]`, `f . enlist x` is `f @ x`, and `.Q.trpd[f;enlist x;g]` is
/// `.Q.trp[f;x;g]`. The same goes for an index: `.[d;enlist i;:;v]` is
/// `@[d;i;:;v]`.
fn enlisted_arguments(source: &Source) -> Vec<Hit> {
    (source.root.descendants())
        .filter_map(|node| enlisted_argument(source, &node))
        .collect()
}

fn enlisted_argument(source: &Source, node: &SyntaxNode) -> Option<Hit> {
    let (word, list) = if let Some(binary) = Binary::cast(node.clone()) {
        (binary.verb()?.into_token()?, binary.right()?)
    } else {
        let call = Call::cast(node.clone())?;
        // Not a verb made from it: `.'[f;enlist x]` takes each of a list.
        let callee = (call.callee())
            .filter(|c| matches!(c.kind(), SyntaxKind::VerbExpr | SyntaxKind::IdentExpr))?;
        let word = first_token(&callee)?;
        (word, call.args().into_iter().nth(1)??)
    };
    let plain = match word.text() {
        "." => "@",
        ".Q.trpd" => ".Q.trp",
        _ => return None,
    };
    let argument = enlisted(&list)?;
    // A bracket's slot holds any expression, and `@` takes an operand:
    // `f @ +/` is a projection, where `f @ (+/)` applies `f`.
    let slot = (argument.parent()).is_some_and(|p| p.kind() == SyntaxKind::ExprStmt);
    let bare = node.kind() == SyntaxKind::BinExpr && slot && !is_operand(&argument);
    let range = code_range(node);
    let text = |from, to| &source.text[TextRange::new(from, to)];
    let (word, list) = (word.text_range(), code_range(&list));
    let argument = &source.text[code_range(&argument)];
    let argument = match bare {
        // `([1;2])` is a dictionary, so a block has no such form.
        true if argument.starts_with('[') => None,
        true => Some(format!("({argument})")),
        false => Some(argument.to_string()),
    };
    let fix = argument.map(|argument| Fix {
        range,
        text: [
            text(range.start(), word.start()),
            plain,
            text(word.end(), list.start()),
            &argument,
            text(list.end(), range.end()),
        ]
        .concat(),
        kind: FixKind::Safe,
    });
    let word = &source.text[word];
    let message = format!("`{word}` with one argument enlisted: `{plain}` takes it as it is");
    Some(Hit::new(range, message).fixed_by(fix))
}

/// Does `node` stay one noun wherever it is written: in parentheses or
/// braces, a literal, or a name that is none of q's words (`in` is infix)?
/// One a script adds to them (`.q.f:{x+y}`) counts as a name, as it does to
/// the parser.
fn is_operand(node: &SyntaxNode) -> bool {
    match node.kind() {
        SyntaxKind::ParenExpr
        | SyntaxKind::ListExpr
        | SyntaxKind::LiteralExpr
        | SyntaxKind::VectorExpr
        | SyntaxKind::Lambda => true,
        SyntaxKind::IdentExpr => first_token(node).is_some_and(|t| !is_builtin(t.text())),
        _ => false,
    }
}

/// The one thing `node` enlists, with its parentheses: `x` of `enlist x` or
/// `enlist[x]`.
fn enlisted(node: &SyntaxNode) -> Option<SyntaxNode> {
    let enlist = Application::cast(unparen(node))
        .filter(|a| !a.trapped && word(&a.function, &["enlist"]))?;
    let [argument] = enlist.args.as_slice() else {
        return None;
    };
    argument.as_ref()?.node().map(parenthesised)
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
        let config =
            Config::parse("[rules]\nload-command = \"hint\"\nnamespace-switch = \"hint\"").unwrap();
        let findings = lint(src, &config);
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

    /// `(source, what each `.` or `.Q.trpd` given a list of one covers)`.
    #[rustfmt::skip]
    const ENLISTED: &[(&str, &[&str])] = &[
        (".[f;enlist x;e]", &[".[f;enlist x;e]"]), ("1+.[f;(enlist[x])]", &[".[f;(enlist[x])]"]),
        (".Q.trpd[f;enlist x;g]", &[".Q.trpd[f;enlist x;g]"]), ("f . enlist x", &["f . enlist x"]),
        (".[d;enlist`k;:;1]", &[".[d;enlist`k;:;1]"]),        // an index too
        (".[f;(x;y);e]", &[]), (".[f;enlist[x;y];e]", &[]), (".[f;x;e]", &[]),
        (".[f;enlist;e]", &[]), (".[f;enlist[];e]", &[]), (".[f;@[enlist;x;0];e]", &[]),
        (".[f;@[enlist;]x]", &[".[f;@[enlist;]x]"]), (".[f;enlist[x;]y]", &[]), // in steps
        ("@[f;enlist x;e]", &[]), (".Q.trp[f;enlist x;g]", &[]), ("f enlist x", &[]), // a list is the argument
        (".'[f;enlist x]", &[]), ("f ./:enlist x", &[]),       // derived verbs take lists of lists
        ("f . enlist ::", &[]), (".[f;enlist +;e]", &[]),      // a projection of the verb
        (".[enlist f;x]", &[]), ("g[f;enlist x]", &[]),
    ];

    #[test]
    fn enlisted_arguments() {
        for (src, want) in ENLISTED {
            assert_eq!(found(src, "enlisted-argument"), *want, "source {src:?}");
        }
    }

    #[test]
    fn namespace_switches() {
        for (src, want) in SWITCHES {
            assert_eq!(found(src, "namespace-switch"), *want, "source {src:?}");
        }
    }

    /// `(source, the text of each comparison that takes in an `and`)`.
    #[rustfmt::skip]
    const JOINED: &[(&str, &[&str])] = &[
        ("a>1 and b<2", &["a>1 and b<2"]), ("if[a=1 or b~2;c]", &["a=1 or b~2"]),
        ("a in 1 2|(b=1)", &["a in 1 2|(b=1)"]), ("a=1 and b and c=2", &["a=1 and b and c=2"]),
        ("a=1 and b=2 and c=3", &["a=1 and b=2 and c=3", "b=2 and c=3"]),
        ("select from t where a=1, b>2 and c<3", &["b>2 and c<3"]),
        ("(a>1) and b<2", &[]), ("a and b<2", &[]), ("a>(1 and b<2)", &[]),
        ("a>b|c", &[]), ("a>b and c", &[]), ("a+1 and b<2", &[]), ("a>1+b<2", &[]),
        ("a=1 and not b", &["a=1 and not b"]), ("a=x+1 and b=2", &["a=x+1 and b=2"]), ("a=(x+1 and b=2)", &[]),
        // Booleans to compare: it may be meant.
        ("r~(a=2) and b=3", &[]), ("(a=2)=(b=3) and c=4", &[]), ("1b~a and b=2", &[]), ("01b~a or b=2", &[]),
        ("s=`b and q>0", &["s=`b and q>0"]), ("h=0xab and q>0", &["h=0xab and q>0"]), // no booleans
        ("n=sum a and b=2", &[]), ("a=1 and b~/:c", &[]), // an iterated one isn't read
    ];

    /// `(source, the text of each count of a comparison)`.
    #[rustfmt::skip]
    const COUNTS: &[(&str, &[&str])] = &[
        ("count x>0", &["count x>0"]), ("if[count[x=0];1]", &["count[x=0]"]), ("count (x in y)", &["count (x in y)"]),
        ("count[x]>0", &[]), ("(count x)>0", &[]), ("count where x>0", &[]), ("count each x>0", &[]),
        ("sum x>0", &[]), ("count x+1", &[]), ("count", &[]), ("count[]", &[]), ("count x|y", &[]),
        ("0<count x and 1<count y", &["count x and 1<count y"]), ("count not x>0", &["count not x>0"]),
    ];

    /// `(source, the text of each comparison of a name with itself)`.
    #[rustfmt::skip]
    const SELVES: &[(&str, &[&str])] = &[
        ("{[sym] select from t where sym=sym}", &["sym=sym"]), ("select from t where a, b in (b)", &["b in (b)"]),
        ("x~x", &["x~x"]), ("x=y", &[]), ("x=x+1", &[]), ("x[0]=x 0", &[]), ("x+x", &[]), ("x='x", &[]), ("1=1", &[]),
    ];

    /// `(source, the text of each condition that assigns a constant)`.
    #[rustfmt::skip]
    const CONDITIONS: &[(&str, &[&str])] = &[
        ("if[x:1;2]", &["x:1"]), ("while[(x:0b);2]", &["x:0b"]), ("if[d[0]::1 2;2]", &["d[0]::1 2"]),
        ("$[x:1;2;y:3;4;z:5]", &["x:1", "y:3"]),
        ("$[a;x:1;b;y:2;z:3]", &[]), ("if[a;x:1]", &[]), ("do[n:3;1]", &[]), // a branch, a count
        ("if[n:count x;n]", &[]), ("while[n-:1;n]", &[]), ("if[0<n:3;n]", &[]), ("x[n:1;2;3]", &[]),
    ];

    #[test]
    fn slips() {
        for (id, cases) in [
            ("comparison-in-and", JOINED),
            ("count-of-comparison", COUNTS),
            ("self-comparison", SELVES),
            ("assignment-as-condition", CONDITIONS),
        ] {
            for (src, want) in cases {
                assert_eq!(found(src, id), *want, "{id} on {src:?}");
            }
        }
    }

    /// `(source, the text of each load)`.
    #[rustfmt::skip]
    const LOADS: &[(&str, &[&str])] = &[
        ("\\l a.q\n\\l  db ", &["\\l a.q", "\\l  db "]), ("\\l a.q / why", &["\\l a.q / why"]),
        ("system \"l a.q\"", &[]), ("\\ls", &[]), ("\\l", &[]), ("\\t 100", &[]), ("\\d .", &[]), ("k)\\l a.q", &[]),
    ];

    #[test]
    fn load_commands() {
        for (src, want) in LOADS {
            assert_eq!(found(src, "load-command"), *want, "source {src:?}");
        }
        assert_eq!(lint("\\l a.q", &Config::default()), []);
    }

    #[test]
    fn unreachable() {
        for (src, want) in UNREACHABLE {
            assert_eq!(found(src, "unreachable"), *want, "source {src:?}");
        }
    }
}
