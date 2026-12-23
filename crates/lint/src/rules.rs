//! The built-in rules. Each reads a [`Source`] and returns what it finds:
//! the text each finding covers and its message.

use std::collections::HashSet;

use q_analysis::binder::{Name, Role, Symbol, untaken_message};
use q_analysis::builtins::is_builtin;
use q_analysis::syntax::{code_range, first_token, in_row_context, word};
use q_parser::ast::{
    Application, Assign, Binary, Call, Command, Lambda, Literal, command_argument, is_literal,
    name_of, slots, symbols, unparen,
};
use q_parser::execution::{in_k_line, in_view_line};
use q_parser::{SyntaxKind, SyntaxNode, TextRange, TextSize, has_value};

use crate::patterns::{next_significant, parenthesised};
use crate::{Fix, FixKind, Hit, Level, Source};

/// A built-in rule: its id in config and output, and the level it reports
/// at unless the config says otherwise.
pub struct Rule {
    pub id: &'static str,
    pub level: Level,
    pub(crate) check: Check,
}

/// What a rule reads: each node of the tree by itself, the whole file, or
/// the comments that excuse the others' findings ([`allow`](crate::allow)).
#[derive(Clone, Copy)]
pub(crate) enum Check {
    Node(fn(&Source, &SyntaxNode) -> Option<Hit>),
    File(fn(&Source) -> Vec<Hit>),
    Allow,
}

/// The built-in rule `id`.
pub fn rule(id: &str) -> Option<&'static Rule> {
    RULES.iter().find(|r| r.id == id)
}

pub const RULES: &[Rule] = &[
    Rule {
        id: "unused-local",
        level: Level::Warning,
        check: Check::File(unused_locals),
    },
    Rule {
        id: "repeated-param",
        level: Level::Error,
        check: Check::File(repeated_params),
    },
    Rule {
        id: "unreachable",
        level: Level::Warning,
        check: Check::Node(unreachable),
    },
    Rule {
        id: "namespace-switch",
        level: Level::Off,
        check: Check::File(namespace_switches),
    },
    Rule {
        id: "enlisted-argument",
        level: Level::Hint,
        check: Check::Node(enlisted_argument),
    },
    Rule {
        id: "load-command",
        level: Level::Off,
        check: Check::Node(load_command),
    },
    Rule {
        id: "missing-semicolon",
        level: Level::Off,
        check: Check::Node(missing_semicolon),
    },
    Rule {
        id: "comparison-in-and",
        level: Level::Warning,
        check: Check::Node(comparison_in_and),
    },
    Rule {
        id: "count-of-comparison",
        level: Level::Warning,
        check: Check::Node(count_of_comparison),
    },
    Rule {
        id: "self-comparison",
        level: Level::Warning,
        check: Check::Node(self_comparison),
    },
    Rule {
        id: "assignment-as-condition",
        level: Level::Warning,
        check: Check::Node(assignment_as_condition),
    },
    Rule {
        id: "reserved-column",
        level: Level::Warning,
        check: Check::Node(reserved_column),
    },
    Rule {
        id: "query-only-parameter",
        level: Level::Warning,
        check: Check::File(query_only_parameters),
    },
    Rule {
        id: "allow-comment",
        level: Level::Warning,
        check: Check::Allow,
    },
];

/// Each switch into a namespace (`\d .ns`, `system "d .ns"`), after which
/// a bare name means `.ns.name`: code that names its globals in full
/// (`.ns.a`) reads the same wherever it runs. `\d .` and `system "d ."`,
/// back to the root, are fine. Off unless the config turns it on: many
/// codebases switch on purpose.
fn namespace_switches(source: &Source) -> Vec<Hit> {
    let switches = source.bindings.switches().iter();
    let away = switches.filter(|(_, ns)| !ns.is_empty());
    let message = |ns| format!("switches to `{ns}`: name its globals in full (`{ns}.a`)");
    away.map(|(range, ns)| Hit::new(*range, message(ns)))
        .collect()
}

/// Each `\l file`, which `system "l file"` does too. Off unless the config
/// turns it on: the two differ only in style. Not on a `k)` line, as k has
/// no `system`.
fn load_command(_: &Source, node: &SyntaxNode) -> Option<Hit> {
    let command = Command::cast(node.clone())?.text()?;
    let file = command_argument(&command, 'l')?;
    // q loads nothing where a line is joined to the command.
    if in_k_line(node) || file.contains('\n') {
        return None;
    }
    let range = code_range(node);
    // Not a comment after the file, nor a character a string escapes.
    let plain = !file.contains(|c: char| c.is_whitespace() || matches!(c, '"' | '\\'));
    let fix = plain.then(|| Fix {
        range,
        text: format!("system \"l {file}\""),
        kind: FixKind::Safe,
    });
    let message = "`\\l` loads a file: write `system \"l ...\"`".to_string();
    Some(Hit::new(range, message).fixed_by(fix))
}

/// Each top-level statement that no `;` ends: as a script loads, q prints
/// the value of one that is no assignment. Off unless the config turns it
/// on. Not a view, as q reads `v::x;` as a block whose value is null, nor a
/// `k)` line or a command (`\l a.q`). Only an assignment has a fix, as a `;`
/// stops q printing any other value.
fn missing_semicolon(source: &Source, node: &SyntaxNode) -> Option<Hit> {
    let top_level = node.kind() == SyntaxKind::ExprStmt
        && (node.parent()).is_some_and(|p| p.kind() == SyntaxKind::Root);
    if !top_level {
        return None;
    }
    let ended = next_significant(node).is_some_and(|e| e.kind() == SyntaxKind::Semi);
    if ended || in_view_line(node) {
        return None;
    }
    let assigns = (node.first_child())
        .and_then(|e| Assign::cast(unparen(&e)))
        .is_some_and(|a| a.value().is_some());
    // An unclosed bracket's statement runs on past its last code.
    let range = code_range(node);
    let code = source.text[range].trim_end();
    let range = TextRange::at(range.start(), TextSize::of(code));
    let fix = assigns.then(|| Fix {
        range: TextRange::empty(range.end()),
        text: ";".to_string(),
        kind: FixKind::Safe,
    });
    let message = "a top-level statement without a `;`".to_string();
    Some(Hit::new(range, message).fixed_by(fix))
}

/// The verbs that compare, each giving booleans.
const COMPARISONS: &[&str] = &["=", "<>", "<", ">", "<=", ">=", "~", "in", "within", "like"];

/// `node` as a dyadic use of one of `verbs`.
fn binary_of(node: &SyntaxNode, verbs: &[&str]) -> Option<Binary> {
    Binary::cast(node.clone()).filter(|b| b.verb_token().is_some_and(|v| verbs.contains(&v.text())))
}

/// The one argument `node` applies `function` to, without parentheses: `x`
/// of `count x` or `count[x]`, not of a trap (`@[count;x;0]`).
fn argument_of(node: &SyntaxNode, function: &str) -> Option<SyntaxNode> {
    let application =
        Application::cast(node.clone()).filter(|a| !a.trapped && word(&a.function, &[function]))?;
    match application.args.as_slice() {
        [Some(argument)] => argument.node().cloned(),
        _ => None,
    }
}

/// The first argument written in `x function y` or `function[x;y]`, or in
/// its projection `function[x]`.
fn first_of_two(node: &SyntaxNode, function: &str) -> Option<SyntaxNode> {
    let first = if let Some(infix) = binary_of(node, &[function]) {
        infix.left()?
    } else {
        let call = Call::cast(node.clone())?;
        let named = call.callee_name().is_some_and(|f| f.text() == function);
        call.args().into_iter().next().filter(|_| named)??
    };
    Some(unparen(&first))
}

/// The verbs that join booleans. On other values they are the lesser and
/// the greater of two.
const JOINS: &[&str] = &["and", "or", "&", "|"];

/// Is `node` written to give booleans: a comparison, a `not`, or an `and`
/// or `or` that ends in one? An iterated comparison (`~/:`) isn't read.
fn gives_booleans(node: &SyntaxNode) -> bool {
    let node = unparen(node);
    if let Some(join) = binary_of(&node, JOINS) {
        return join.right().is_some_and(|r| gives_booleans(&r));
    }
    binary_of(&node, COMPARISONS).is_some() || argument_of(&node, "not").is_some()
}

/// Each comparison that takes in the `and` or `or` after it, which joins it
/// to another: q reads right to left, so `a>1 and b<2` is `a>(1 and b<2)`,
/// and `a=x+1 and b<2` is `a=(x+(1 and b<2))`. One that has booleans to
/// compare may mean it: `r~(a=1) and b<2`, `1b~a and b<2`. A literal
/// after its verb is no such sign: `a=1b and b<2` is `a=(1b and b<2)`.
fn comparison_in_and(_: &Source, node: &SyntaxNode) -> Option<Hit> {
    let comparison = binary_of(node, COMPARISONS)?;
    // None of these is read through parentheses, which say it is meant.
    let mut right = comparison.right()?;
    while let Some(sum) = binary_of(&right, &["+", "-", "*", "%"]) {
        right = sum.right()?;
    }
    let join = binary_of(&right, JOINS)?;
    let (left, joined) = (comparison.left()?, join.left()?);
    if !join.right().is_some_and(|r| gives_booleans(&r))
        || gives_booleans(&left)
        || Literal::cast(unparen(&left)).is_some_and(|l| l.is_boolean())
        || gives_booleans(&joined)
    {
        return None;
    }
    let (verb, join) = (comparison.verb()?, join.verb()?);
    let message = format!(
        "`{verb}` compares with all that follows, `{join}` included: parenthesise the comparison before `{join}`"
    );
    Some(Hit::new(code_range(node), message))
}

/// Each `count` of booleans, which counts them true or not: `count x>0` is
/// `count x` where `x` is a list, as is `count x and 1<count y`.
fn count_of_comparison(_: &Source, node: &SyntaxNode) -> Option<Hit> {
    let message = "counts every item, true or not: `sum` counts the true, `count[x]` only `x`";
    argument_of(node, "count")
        .filter(gives_booleans)
        .map(|_| Hit::new(code_range(node), message.to_string()))
}

/// Each comparison of a name with itself. In a query both are the column,
/// where one was often meant as a local of its name:
/// `{[sym] select from t where sym=sym}` selects every row.
fn self_comparison(_: &Source, node: &SyntaxNode) -> Option<Hit> {
    let comparison = binary_of(node, COMPARISONS)?;
    let left = name_of(&unparen(&comparison.left()?))?;
    let right = name_of(&unparen(&comparison.right()?))?;
    if left.text() != right.text() {
        return None;
    }
    let why = if in_row_context(node) {
        ": in a query a column hides a local of its name"
    } else {
        ""
    };
    let message = format!("compares `{left}` with itself{why}");
    Some(Hit::new(code_range(node), message))
}

/// Each condition of an `if`, `while` or `$[…]` that assigns a constant,
/// so tests nothing: `if[x:1;…]` for `if[x=1;…]`. One that
/// assigns anything else tests what it assigns (`$[n:count x;n;0]`).
fn assignment_as_condition(_: &Source, node: &SyntaxNode) -> Option<Hit> {
    let assign = Assign::cast(node.clone()).filter(|a| a.op() != SyntaxKind::CompoundAssign)?;
    if !is_literal(&unparen(&assign.value()?)) {
        return None;
    }
    let (call, i) = Call::of_arg(node)?;
    let message = "assigns a constant, so tests nothing: `=` compares";
    (call.is_condition(i)).then(|| Hit::new(code_range(node), message.to_string()))
}

/// Each list naming a table's columns, for `flip` of a dictionary or
/// `xcol`, that holds one of q's words: the table is made, but a query reads
/// the word and not the column (`select div from t` is `'rank`). q itself
/// rejects one in a table written out (`([]div:1 2)`). A query does read
/// a column named `do`, `if` or `while`, which have no value.
fn reserved_column(_: &Source, node: &SyntaxNode) -> Option<Hit> {
    let names = if let Some(dictionary) = argument_of(node, "flip") {
        binary_of(&dictionary, &["!"])?.left()?
    } else {
        let names = first_of_two(node, "xcol")?;
        // A dictionary gives each old name its new one.
        match binary_of(&names, &["!"]) {
            Some(renamed) => renamed.right()?,
            None => names,
        }
    };
    let reserved: Vec<String> = (listed(&names).iter())
        .filter_map(symbols)
        .flatten()
        .filter_map(|name| name.symbol())
        .filter(|name| has_value(name) || matches!(name.as_str(), "by" | "from"))
        .map(|name| format!("`{name}`"))
        .collect();
    if reserved.is_empty() {
        return None;
    }
    let message = format!(
        "a query reads {} as q's own, not as a column of that name",
        reserved.join(", ")
    );
    Some(Hit::new(code_range(&names), message))
}

/// Each `y` or `z` meant as a parameter that only queries read, so that the
/// lambda takes fewer arguments ([`Bindings::untaken`]) and the query reads
/// a column or a global: `` {exec date from x where sym=y}[t;`a] `` is `'rank`.
/// Not where the file defines that global, or spells a column of that name
/// ([`Bindings::columns`]) or selects one ([`Bindings::selects`]).
///
/// [`Bindings::untaken`]: q_analysis::binder::Bindings::untaken
/// [`Bindings::columns`]: q_analysis::binder::Bindings::columns
/// [`Bindings::selects`]: q_analysis::binder::Bindings::selects
fn query_only_parameters(source: &Source) -> Vec<Hit> {
    let bindings = &source.bindings;
    let text = |name: &Name| &source.text[name.range];
    let known = |name: &Name| {
        let root = Symbol::Global(text(name).into());
        let defined = |s| !bindings.defs(s).is_empty();
        defined(&name.symbol)
            || defined(&root)
            || !bindings.columns(text(name)).is_empty()
            || bindings.selects(text(name))
    };
    (bindings.names().iter())
        .filter_map(|name| Some((name, bindings.untaken(name.range.start().into())?)))
        .filter(|(name, _)| !known(name))
        .map(|(name, rank)| Hit::new(name.range, untaken_message(text(name), rank)))
        .collect()
}

/// The items of the list `node` writes out, `(x;y)` or `enlist x`, else
/// `node` itself.
fn listed(node: &SyntaxNode) -> Vec<SyntaxNode> {
    let node = unparen(node);
    if node.kind() == SyntaxKind::ListExpr {
        return slots(&node).into_iter().flatten().collect();
    }
    vec![argument_of(&node, "enlist").unwrap_or(node)]
}

/// Each `.` or `.Q.trpd` given its function's one argument in a list made
/// for it, which `@` or `.Q.trp` takes as it is: `.[f;enlist x;e]` is
/// `@[f;x;e]`, `f . enlist x` is `f @ x`, and `.Q.trpd[f;enlist x;g]` is
/// `.Q.trp[f;x;g]`. The same goes for an index: `.[d;enlist i;:;v]` is
/// `@[d;i;:;v]`.
fn enlisted_argument(source: &Source, node: &SyntaxNode) -> Option<Hit> {
    let (word, list) = if let Some(binary) = Binary::cast(node.clone()) {
        (binary.verb_token()?, binary.right()?)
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
        SyntaxKind::ParenExpr | SyntaxKind::ListExpr | SyntaxKind::Lambda => true,
        SyntaxKind::IdentExpr => first_token(node).is_some_and(|t| !is_builtin(t.text())),
        _ => is_literal(node),
    }
}

/// The one thing `node` enlists, with its parentheses: `x` of `enlist x` or
/// `enlist[x]`.
fn enlisted(node: &SyntaxNode) -> Option<SyntaxNode> {
    argument_of(&unparen(node), "enlist").map(|x| parenthesised(&x))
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
/// parenthesised or not, which q never runs: `{:1; 2}`. Deleting them is an
/// unsafe fix: it drops code its author wrote, and q reads the whole lambda
/// for its locals and implicit parameters, so deleting the `a:2` of
/// `{:a; a:2}` makes the `a` it returns a global, and the `x+y` of
/// `{:1; x+y}` the two arguments it takes one.
fn unreachable(_: &Source, node: &SyntaxNode) -> Option<Hit> {
    let lambda = Lambda::cast(node.clone())?;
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
    use super::RULES;
    use crate::{Config, lint};

    /// The text each finding of rule `id` on `src` covers.
    fn found<'a>(src: &'a str, id: &str) -> Vec<&'a str> {
        let config =
            Config::parse("[rules]\nload-command = \"hint\"\nmissing-semicolon = \"hint\"\nnamespace-switch = \"hint\"").unwrap();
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
        ("a=1b and b>2", &["a=1b and b>2"]), ("select from t where a=01b or b=2", &["a=01b or b=2"]), // but not here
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
        ("@[count;x>0;0]", &[]), ("count not[x;y]", &[]), // a trap, a rank error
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
        ("$[x:1;2;y:3;4;z:5]", &["x:1", "y:3"]), ("$[a;2;x:0;4]", &["x:0"]),
        ("$[a;x:1;b;y:2;z:3]", &[]), ("if[a;x:1]", &[]), ("do[n:3;1]", &[]), // a branch, a count
        ("if[n:count x;n]", &[]), ("while[n-:1;n]", &[]), ("if[0<n:3;n]", &[]), ("x[n:1;2;3]", &[]),
    ];

    /// `(source, the text of each load)`.
    #[rustfmt::skip]
    const LOADS: &[(&str, &[&str])] = &[
        ("\\l a.q\n\\l  db ", &["\\l a.q", "\\l  db "]), ("\\l a.q / why", &["\\l a.q / why"]),
        ("system \"l a.q\"", &[]), ("\\ls", &[]), ("\\l", &[]), ("\\l  ", &[]), ("\\l a.q\n b", &[]), ("\\l \n a.q", &[]), ("\\t 100", &[]), ("\\d .", &[]), ("k)\\l a.q", &[]),
    ];

    /// `(source, each top-level statement with no `;`)`.
    #[rustfmt::skip]
    const UNENDED: &[(&str, &[&str])] = &[
        ("a:1;\nb:2\nshow b", &["b:2", "show b"]), ("a:1;b:2", &["b:2"]), ("a:1; / why\nb:2 / why", &["b:2"]),
        ("f:{\n  1\n  }\ng:{\n  1\n  };", &["f:{\n  1\n  }"]), ("a:1\n ;", &[]),
        ("if[1b;a:1]", &["if[1b;a:1]"]), ("system \"l a.q\"", &["system \"l a.q\""]),
        ("f:{a:1;a};", &[]),                                      // a lambda's last value is its result
        ("v::a+1", &[]), ("\\d .ns\nv::a+1", &[]),                // `v::a+1;` would always be null
        ("(v)::a+1", &["(v)::a+1"]), ("a:v::1", &["a:v::1"]),                 // ...but these are no views
        ("\\l a.q\n\\t 100", &[]), ("k)a:1", &[]), ("/ why\n\n", &[]),
    ];

    #[rustfmt::skip]
    const RESERVED_COLUMNS: &[(&str, &[&str])] = &[
        ("flip `a`div!(1 2;3 4)", &["`a`div"]),
        ("flip(`sum`div)!(1 2;3 4)", &["(`sum`div)"]),
        ("flip[(`a;`type)!(1 2;3 4)]", &["(`a;`type)"]),
        ("flip(enlist`count)!enlist 1 2", &["(enlist`count)"]),
        ("flip `a`div!(\"JJ\";\",\")0:(\"1,2\";\"3,4\")", &["`a`div"]),
        ("`a`sum xcol([]a:1 2;b:3 4)", &["`a`sum"]),
        ("xcol[`last;([]a:1 2)]", &["`last"]),
        ("(`a`b!`c`max)xcol([]a:1 2;b:3 4)", &["`c`max"]),
        ("xcol[`a`div]([]a:1 2;b:3 4)", &["`a`div"]), ("xcol[`a`div]each ts", &["`a`div"]),
        ("flip `from`to!(1 2;3 4)", &["`from`to"]),
        (".j.j select type from flip`a`type!(1 2;3 4)", &["`a`type"]),
        ("flip `a`b!(1 2;3 4)", &[]), ("flip `do`if`while!(1 2;3 4;5 6)", &[]),
        ("(`count`b!`c`d)xcol flip(`count`b)!(1 2;3 4)", &["(`count`b)"]),  // renamed since
        ("`a`div!1 2", &[]), ("flip(1 2;3 4)", &[]), ("`a`div xcols t", &[]),
        ("flip c!(1 2;3 4)", &[]), ("flip(`a;c)!(1 2;3 4)", &[]), ("xcol[;t]", &[]),
    ];

    /// `(source, each `y` or `z` that only queries read)`.
    #[rustfmt::skip]
    const QUERY_ONLY: &[(&str, &[&str])] = &[
        ("{exec date from x where sym=y}", &["y"]), ("{select from t where a=x,b in(y;z)}", &["y", "z"]),
        ("{select p*y by 2*z from x}", &["y", "z"]), ("{update p:y from x}", &["y"]), ("{delete from x where p=y}", &["y"]),
        ("{y;exec p from x where s=z}", &["z"]),                 // takes two arguments, not three
        ("{{y}[1;2]; exec p from x where s=y}", &["y"]),         // a nested lambda's is its own
        ("\\d .n\nf:{exec p from x where s=y}", &["y"]),
        ("{y;exec p from x where s=y}", &[]), ("{z;exec p from x where s=y}", &[]), // read outside too
        ("{select[y] from x where s=y}", &[]), ("{select from y where s=y}", &[]),  // no clause
        ("{y:1;exec p from x where s=y}", &[]), ("{[x]exec p from x where s=y}", &[]),
        ("{[x;y]exec p from x where s=y}", &[]), ("{exec p from t where s=x}", &[]), // `x` always is one
        ("{exec p from x where s={y}[1;2]}", &[]), ("exec p from t where s=y", &[]),
        ("y:1; {exec p from x where s=y}", &[]), ("\\d .n\ny:1; f:{exec p from x where s=y}", &[]), // a global
        ("\\d .n\nf:{exec p from x where s=y}\n\\d .\ny:1", &[]),
        ("t:([]x:1 2;y:3 4); {select from x where y>1}", &[]), ("{update y:2*y from x}", &[]), // a column
        ("{select x,y from t}", &[]), ("{exec (y) from x}", &[]), ("{select sum p by y from x}", &[]),
        ("{select[>y] from x}", &[]), ("{exec y from x}; {exec p from x where s=y}", &[]),
        ("{[x;y]select a,y from x}; {exec p from x where s=y}", &["y"]), // ...but this is a parameter
        ("{exec p from x where s in exec s from y}", &["y"]), ("{exec p from x where a=(select[y] b from t)}", &["y"]), // all in a clause
        ("{exec p from x where (y)=2}", &["y"]), ("{x;{exec p from x where s=y}}", &["y"]),
    ];

    /// `(source, each name an allowing comment has no use for)`: the rest is
    /// tested in `allow`.
    const ALLOWS: &[(&str, &[&str])] =
        &[("1; / q-lint: allow unreachable, x", &["unreachable", "x"])];

    #[test]
    fn rules() {
        let tables = [
            ("unused-local", UNUSED),
            ("repeated-param", REPEATED),
            ("unreachable", UNREACHABLE),
            ("namespace-switch", SWITCHES),
            ("enlisted-argument", ENLISTED),
            ("load-command", LOADS),
            ("missing-semicolon", UNENDED),
            ("comparison-in-and", JOINED),
            ("count-of-comparison", COUNTS),
            ("self-comparison", SELVES),
            ("assignment-as-condition", CONDITIONS),
            ("reserved-column", RESERVED_COLUMNS),
            ("query-only-parameter", QUERY_ONLY),
            ("allow-comment", ALLOWS),
        ];
        assert!(RULES.iter().map(|r| r.id).eq(tables.map(|(id, _)| id)));
        for (id, cases) in tables {
            for (src, want) in cases {
                assert_eq!(found(src, id), *want, "{id} on {src:?}");
            }
        }
    }

    /// The words the rule reports as columns are those q can't read as one.
    #[test]
    fn reserved_columns_match_q() {
        let Some(q) = q_test_support::q_bin() else {
            return;
        };
        let table = |word: &str| format!("flip `a`{word}!(1 2;3 4)");
        let words = [q_parser::RESERVED, &["by", "from"]].concat();
        let script: Vec<String> = (words.iter())
            .map(|word| {
                let table = table(word);
                format!("t:{table}; -1 string @[{{3 4~value x}};\"exec {word} from t\";0b];")
            })
            .collect();
        let read = q_test_support::run_q(&q, &script.join("\n")).unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(read.lines().count(), words.len());
        for (word, read) in words.iter().zip(read.lines()) {
            let reported = !found(&table(word), "reserved-column").is_empty();
            assert_eq!(reported, read == "0", "{word}");
        }
    }

    #[test]
    fn off_by_default() {
        assert_eq!(lint("\\l a.q\n\\d .ns\na:1", &Config::default()), []);
    }
}
