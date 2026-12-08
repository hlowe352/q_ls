//! Checks that need the built tree, in one walk: what q rejects in a
//! well-formed tree. Each check pushes an error covering the part q
//! rejects ([`ParseError::covering`]).

use std::collections::HashSet;

use super::keywords;
use crate::ast::{
    Apply, Assign, Binary, Call, Dict, Lambda, Projection, Return, Runs, Select, Table,
    entry_value, parts, runs_as_names, slots, unparen,
};
use crate::first_token;
use crate::parser::ParseError;
use crate::syntax_kind::{SyntaxElement, SyntaxKind as K, SyntaxNode, SyntaxToken};

/// Every check, over every node: qSQL columns and groups, dictionary and
/// table entry names, assignments to reserved names, and lambda parameter
/// slots; and over the tokens, column-0 lines in a bracket or string.
///
/// A node holding an `Error` is left to that error: the checks are for a
/// well-formed tree.
pub fn validate(root: &SyntaxNode, errors: &mut Vec<ParseError>, warnings: &mut Vec<ParseError>) {
    unclosed_by_column0(root, errors);
    let mut broken = HashSet::new();
    for error in root.descendants().filter(|n| n.kind() == K::Error) {
        // Stop at an ancestor another error marked, so marking is linear.
        for node in error.ancestors() {
            if !broken.insert(node) {
                break;
            }
        }
    }
    let mut walk = root.preorder();
    while let Some(event) = walk.next() {
        let rowan::WalkEvent::Enter(node) = event else {
            continue;
        };
        if broken.contains(&node) {
            continue;
        }
        match node.kind() {
            // q-ls checks no k code.
            K::KLine => walk.skip_subtree(),
            // q rejects a bad column name before it compares names.
            K::SelectExpr => {
                if column_targets(&node, errors) {
                    name_clash(&node, errors);
                }
            }
            K::ExecExpr | K::UpdateExpr => {
                column_targets(&node, errors);
            }
            K::DeleteExpr => deleted_columns(&node, errors),
            K::BinExpr => {
                reserved_assignment(&node, errors);
                unassignable(&node, errors, warnings);
                read_only_assignment(&node, errors, warnings);
            }
            K::Lambda => param_slots(&node, errors),
            K::ReturnExpr => return_outside_lambda(&node, errors, warnings),
            K::LiteralExpr | K::VectorExpr => names_not_symbols(&node, warnings),
            K::DictExpr | K::TableExpr => entry_names(&node, errors),
            _ => {}
        }
    }
}

/// A column-0 line in a string (a `String`, or a `Char` holding just the
/// newline) starts a new statement, so the string never closes: q signals
/// at the innermost bracket around it (`f["a` then `b"]` is `'[`), or at
/// its quote outside any (`s:"a` then `b"`). The parser
/// reports a bracket a column-0 line cuts off between tokens
/// ([`Parser::enclose`](crate::parser::Parser::enclose)); a string is one
/// token, so this checks the tree. Each bracket is reported once, and only
/// if the parser closed it.
fn unclosed_by_column0(root: &SyntaxNode, errors: &mut Vec<ParseError>) {
    let message = |what: &str| {
        format!("a column-0 line starts a new statement, so this `{what}` never closes")
    };
    let mut reported = Vec::new();
    let strings = root
        .descendants_with_tokens()
        .filter_map(SyntaxElement::into_token)
        .filter(|t| {
            matches!(t.kind(), K::String | K::Char)
                && t.text()
                    .split_inclusive('\n')
                    .skip(1)
                    .map(|l| (l.strip_suffix("\r\n").or(l.strip_suffix('\n'))).unwrap_or(l))
                    .any(|l| !l.is_empty() && !l.starts_with([' ', '\t']))
                && !t.parent_ancestors().any(|n| n.kind() == K::KLine)
        });
    for t in strings {
        match innermost_bracket(&t) {
            None => errors.push(ParseError::at(&t, message("\""))),
            Some((node, opener)) if closed(&node, &opener) && !reported.contains(&node) => {
                errors.push(ParseError::at(&opener, message(opener.text())));
                reported.push(node);
            }
            Some(_) => {}
        }
    }
}

/// Does the bracket `node` opened by `opener` end in its closer? If not,
/// the parser reported it.
fn closed(node: &SyntaxNode, opener: &SyntaxToken) -> bool {
    let close = match opener.kind() {
        K::LParen => K::RParen,
        K::LBracket => K::RBracket,
        _ => K::RBrace,
    };
    node.last_child_or_token()
        .is_some_and(|c| c.kind() == close)
}

/// The innermost bracket around `t`, with its opener: the nearest node whose
/// own first child is an opener.
fn innermost_bracket(t: &SyntaxToken) -> Option<(SyntaxNode, SyntaxToken)> {
    t.parent_ancestors().find_map(|n| {
        let opener = n
            .children_with_tokens()
            .find(|e| !e.kind().is_trivia())?
            .into_token()
            .filter(|o| matches!(o.kind(), K::LParen | K::LBracket | K::LBrace))?;
        Some((n, opener))
    })
}

/// Each entry of a dictionary or table literal, its keys and columns, must
/// be [named by a name](misnamed_entry).
fn entry_names(node: &SyntaxNode, errors: &mut Vec<ParseError>) {
    let entries = match Table::cast(node.clone()) {
        Some(table) => table.keys().into_iter().chain(table.columns()).collect(),
        None => Dict::cast(node.clone()).map_or_default(|d| d.entries()),
    };
    for entry in entries.into_iter().flatten() {
        errors.extend(misnamed_entry(&entry, "an entry"));
    }
}

/// q names a qSQL column, or a dictionary or table literal's entry, with
/// `name:value`, the name written as a name (`a`, `.a`, `(a)`). It rejects
/// anything else (`'parse`): a pattern (`(a;b):b`), an item (`a[0]:b`), a
/// check (`` (a:`j):b ``), a literal (`` (`a):b ``; `` `a:b `` is one
/// symbol, no name), or `::`. `kind` ("a column") names the entry in the
/// error, which covers its name. A compound `a+:b` isn't checked, and
/// `a b:c` is `a` applied to `b:c`.
fn misnamed_entry(entry: &SyntaxNode, kind: &str) -> Option<ParseError> {
    let assign = Assign::cast(entry.clone()).filter(|a| a.op() != K::CompoundAssign)?;
    let name = assign.target()?;
    let message = if assign.op() == K::ColonColon {
        format!("{kind} is named with `:`, not `::`")
    } else if matches!(name.kind(), K::IdentExpr | K::Namespace) {
        return None;
    } else {
        format!("{kind}'s name must be a name")
    };
    Some(ParseError::covering(&name, message))
}

/// q refuses to assign a reserved name (`count:1`, `{sum:x}`, `count,:1`
/// signal `'assign`), though it can be a parameter: such an assignment
/// gets an error covering its target. An item of one (`count[1]:2`) is a
/// call q can't assign ([`unassignable`]).
fn reserved_assignment(bin: &SyntaxNode, errors: &mut Vec<ParseError>) {
    // The written target, not through parentheses: `(count):1` assigns the
    // value `count` names, which q parses.
    if Assign::cast(bin.clone()).is_none() {
        return;
    }
    let target = Binary::cast(bin.clone()).and_then(|b| b.left());
    let Some(target) = target.filter(|t| t.kind() == K::IdentExpr) else {
        return;
    };
    let name = first_token(&target).filter(|n| keywords::is_reserved(n.text()));
    if let Some(name) = name {
        let message = format!("`{}` is reserved in q: it cannot be assigned", name.text());
        errors.push(ParseError::covering(&target, message));
    }
}

/// q can't assign a lambda or an expression ([`Assign::unassignable`]),
/// and signals `'nyi` when it runs one (`{x} :1`).
fn unassignable(bin: &SyntaxNode, errors: &mut Vec<ParseError>, warnings: &mut Vec<ParseError>) {
    if let Some(target) = Assign::cast(bin.clone()).and_then(|a| a.unassignable()) {
        let at = ParseError::covering(&target, "q can't assign this: it signals 'nyi");
        signals(at, bin, errors, warnings);
    }
}

/// q computes each single-letter member of `.z` (its clock, host and
/// connection values, `.z.s`), and signals `'domain` when it runs an
/// assignment to one, whole or an item (`.z.p:1`, `.z.p[0]:1`, `.z.p+:1`).
/// Its handlers (`.z.pg`) and `.z.zd` can be assigned, and so can `.z.m`
/// (q 5).
fn read_only_assignment(
    bin: &SyntaxNode,
    errors: &mut Vec<ParseError>,
    warnings: &mut Vec<ParseError>,
) {
    let Some(assign) = Assign::cast(bin.clone()).filter(|a| !a.is_entry()) else {
        return;
    };
    for target in assign.targets() {
        let name = target.name.text();
        if name
            .strip_prefix(".z.")
            .is_some_and(|m| m.len() == 1 && m != "m")
        {
            let message = format!("`{name}` is read-only in q: it signals 'domain");
            signals(ParseError::at(&target.name, message), bin, errors, warnings);
        }
    }
}

/// Report `error`, which q signals at when it runs `node`: as an error
/// where it always does, and as a warning where it may not
/// ([`runs`](crate::ast::runs): in a lambda, a branch or a view's body).
fn signals(
    mut error: ParseError,
    node: &SyntaxNode,
    errors: &mut Vec<ParseError>,
    warnings: &mut Vec<ParseError>,
) {
    match crate::ast::runs(node) {
        Runs::Always => errors.push(error),
        Runs::Maybe => {
            error.message.push_str(" if it runs it");
            warnings.push(error);
        }
    }
}

/// A return outside a lambda signals when q runs it: an error where it
/// always does (`x:1;:1`, `f[:1]`), a warning where it may skip it
/// (`if[0b;:1]`, `a::(:1)`; [`Return::outside_lambda`]).
fn return_outside_lambda(
    ret: &SyntaxNode,
    errors: &mut Vec<ParseError>,
    warnings: &mut Vec<ParseError>,
) {
    match Return::cast(ret.clone()).and_then(|r| r.outside_lambda()) {
        Some(Runs::Always) => {
            errors.push(ParseError::covering(ret, "q can't return outside a lambda"));
        }
        Some(Runs::Maybe) => warnings.push(ParseError::covering(
            ret,
            "a return outside a lambda: q signals 'nyi if it runs it",
        )),
        None => {}
    }
}

/// A literal ending in a word with the type letter `s` looks like a symbol
/// but runs as names ([`runs_as_names`]): a warning, as it runs only where
/// something is named so (a global from `` `1 set 5 ``, or a column).
fn names_not_symbols(literal: &SyntaxNode, warnings: &mut Vec<ParseError>) {
    if runs_as_names(literal) {
        warnings.push(ParseError::covering(
            literal,
            "q runs a word with the type letter `s` as a name, not a symbol: `1s` reads the name `1`, `1 2s` calls `1[2]`",
        ));
    }
}

/// q compiles a lambda only if each signature slot is a pattern it can
/// bind (`'nyi` otherwise): a name, a literal, a verb or lambda, `::`, a
/// list, dictionary or table of such patterns, one with a check
/// (`` a:`j ``, whatever the check), or an item of a name with no value of
/// its own (`a b`, `a[0]`, `do a`; not `count a`). Any other part gets an
/// error: an expression (`a+1`, `a,b`, `a b+`), a derived verb (`a/`), a
/// `::` assignment (`a::1`), an item of anything else (`(a;b) c`,
/// `a[0] b`), a signal, a conditional, or a query.
fn param_slots(lambda: &SyntaxNode, errors: &mut Vec<ParseError>) {
    let slots = Lambda::cast(lambda.clone()).and_then(|l| l.signature());
    for bad in slots
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|s| unbindable(&s))
    {
        errors.push(ParseError::covering(
            &bad,
            "q can't bind a parameter to this (`'nyi`)",
        ));
    }
}

/// The first part of slot pattern `slot` that q can't bind, if any (see
/// [`param_slots`]).
fn unbindable(slot: &SyntaxNode) -> Option<SyntaxNode> {
    let slot = unparen(slot);
    let first_bad =
        |parts: Vec<Option<SyntaxNode>>| parts.into_iter().flatten().find_map(|p| unbindable(&p));
    // A dictionary or table pattern binds its entries' values.
    let values = |entries: Vec<Option<SyntaxNode>>| {
        entries
            .into_iter()
            .map(|e| e.map(|e| entry_value(&e)))
            .collect()
    };
    // An item of a name with no value of its own: `a b`, `a[0]`, `do a`.
    let of_name = |callee: Option<SyntaxNode>| {
        callee
            .filter(|c| c.kind() == K::IdentExpr)
            .and_then(|c| first_token(&c))
            .is_some_and(|n| !keywords::has_value(n.text()))
    };
    match slot.kind() {
        K::ListExpr => first_bad(slots(&slot)),
        K::DictExpr => first_bad(values(Dict::cast(slot)?.entries())),
        K::TableExpr => {
            let table = Table::cast(slot)?;
            first_bad(values(
                table.keys().into_iter().chain(table.columns()).collect(),
            ))
        }
        // A check binds its target: `` a:`j ``, `a+:1`; and without a
        // check, `a:`.
        K::BinExpr => match Assign::cast(slot.clone()) {
            Some(assign) if assign.op() != K::ColonColon => unbindable(&assign.target()?),
            _ => Some(slot),
        },
        K::InfixProjection => {
            let projection = Projection::cast(slot.clone())?;
            let check = projection
                .verb()
                .is_some_and(|v| matches!(v.kind(), K::Colon | K::CompoundAssign));
            if check {
                unbindable(&projection.left()?)
            } else {
                Some(slot)
            }
        }
        K::ApplyExpr => (!of_name(Apply::cast(slot.clone())?.callee())).then_some(slot),
        K::IndexExpr => (!of_name(Call::cast(slot.clone())?.callee())).then_some(slot),
        K::IdentExpr
        | K::Namespace
        | K::LiteralExpr
        | K::VectorExpr
        | K::FileSymbolExpr
        | K::VerbExpr
        | K::Lambda
        | K::ReturnExpr => None,
        _ => Some(slot),
    }
}

/// The items of `parent`'s column lists: a query's columns, or a `by`
/// clause's groups.
fn list_items(parent: &SyntaxNode) -> impl Iterator<Item = SyntaxNode> + use<> {
    parent
        .children()
        .filter(|c| c.kind() == K::ColumnList)
        .flat_map(|l| l.children())
}

/// q rejects a column or group of `select`, `exec` or `update` that isn't
/// [named by a name](misnamed_entry), each with an error. Are they all
/// fine?
fn column_targets(stmt: &SyntaxNode, errors: &mut Vec<ParseError>) -> bool {
    let before = errors.len();
    let groups = stmt
        .children()
        .filter(|c| c.kind() == K::ByClause)
        .flat_map(|by| list_items(&by));
    for item in list_items(stmt).chain(groups) {
        errors.extend(misnamed_entry(&item, "a column"));
    }
    errors.len() == before
}

/// q's `delete` takes columns only as names (`delete a,b from t`); any
/// other item gets an error (q signals `'type`): `a+1`, `a b`, `a:1`,
/// `` `a ``, or `a where b` (before `from`, `where` is the function).
fn deleted_columns(stmt: &SyntaxNode, errors: &mut Vec<ParseError>) {
    for item in list_items(stmt) {
        if !matches!(unparen(&item).kind(), K::IdentExpr | K::Namespace) {
            errors.push(ParseError::covering(
                &item,
                "`delete` takes columns only as names",
            ));
        }
    }
}

/// q rejects a `select` whose column and group share a name ("dup names
/// for cols/groups"): such a group gets an error covering it.
fn name_clash(select: &SyntaxNode, errors: &mut Vec<ParseError>) {
    let Some(select) = Select::cast(select.clone()) else {
        return;
    };
    let Some(groups) = select.groups() else {
        return;
    };
    let columns: Vec<String> = select.columns().map_or_else(Vec::new, |l| names(&l));
    for (group, name) in groups.children().zip(names(&groups)) {
        if columns.contains(&name) {
            let message = format!("`{name}` names both a column and a group");
            errors.push(ParseError::covering(&group, message));
        }
    }
}

/// The names q gives the items of a column list: each item's
/// [`column_name`], with the `n`th repeat of a name suffixed `n` (`a, a, a`
/// is `a a1 a2`; q does not avoid other names: `a, a1, a` is `a a1 a1`).
fn names(list: &SyntaxNode) -> Vec<String> {
    let mut seen: Vec<String> = Vec::new();
    list.children()
        .map(|item| {
            let name = column_name(&item);
            let repeats = seen.iter().filter(|n| **n == name).count();
            seen.push(name.clone());
            if repeats == 0 {
                name
            } else {
                format!("{name}{repeats}")
            }
        })
        .collect()
}

/// The name q's `parse` gives a column or group expression, checked in q
/// 4.1. An explicit `a:x` is `a`; a column its name (`a.b` is `b`), but
/// the virtual `i` and a builtin (`count`) are `x`; a table or dictionary is named by its last
/// column's value. An application is named by the last element of q's parse
/// list for it, or the one before when the head is the dyadic `+ - * % & |`
/// (`and`, `or`): `avg price`, `f[a;price]`, `price+1` and `price f/` are
/// `price`, while `+[a]` (`(+;a)`) and `a+` are `x`. Anything else, an
/// empty argument included, is `x`.
fn column_name(node: &SyntaxNode) -> String {
    let by = |n: Option<SyntaxNode>| n.map_or_else(|| "x".to_string(), |n| column_name(&n));
    let node = &unparen(node);
    match node.kind() {
        K::IdentExpr | K::Namespace => {
            let text = first_token(node).map_or_else(String::new, |t| t.text().to_string());
            let name = text.rsplit('.').next().unwrap_or_default();
            // The virtual column, or a reserved name `parse` replaces by its value.
            let value = name == "i" || keywords::has_value(&text);
            if value { "x".into() } else { name.into() }
        }
        K::BinExpr if Assign::cast(node.clone()).is_some_and(|a| a.op() == K::Colon) => {
            let target = Assign::cast(node.clone()).and_then(|a| a.targets().into_iter().next());
            target.map_or_else(|| "x".into(), |t| t.name.text().into())
        }
        // The last column's or entry's value.
        K::TableExpr => by(Table::cast(node.clone())
            .and_then(|t| t.columns().pop().flatten())
            .map(|e| entry_value(&e))),
        K::DictExpr => by(Dict::cast(node.clone())
            .and_then(|d| d.entries().pop().flatten())
            .map(|e| entry_value(&e))),
        _ => application(node).map_or_else(
            || "x".into(),
            |(list, by_first)| {
                // The head is a verb, named `x` however it is written
                // (`and[a]` is `(&;a)`).
                let at = list.len() - if by_first { 2 } else { 1 };
                match list.get(at).filter(|_| at > 0) {
                    Some(Some(SyntaxElement::Node(n))) => column_name(n),
                    _ => "x".into(),
                }
            },
        ),
    }
}

/// q's parse list for an application `node`, head first (`None` for an
/// empty argument), and whether the head is a dyadic verb that names its
/// application by its first argument. A verb juxtaposed with an argument,
/// `(+) b`, is monadic in q.
fn application(node: &SyntaxNode) -> Option<(Vec<Option<SyntaxElement>>, bool)> {
    let elems: Vec<SyntaxElement> = parts(node).collect();
    let some = |e: &SyntaxElement| Some(e.clone());
    Some(match (node.kind(), elems.as_slice()) {
        (K::BinExpr, _) => {
            let bin = Binary::cast(node.clone())?;
            let op = bin.verb()?;
            let list = vec![
                Some(op.clone()),
                bin.left().map(SyntaxElement::Node),
                bin.right().map(SyntaxElement::Node),
            ];
            (list, names_by_first(&op))
        }
        (K::InfixProjection, [l, op]) => (vec![some(op), some(l)], names_by_first(op)),
        (K::ApplyExpr | K::Composition, [..]) => (elems.iter().map(some).collect(), false),
        (K::AdverbExpr, [f, adverb @ ..]) => (vec![adverb.first().and_then(some), some(f)], false),
        (K::SignalExpr | K::ReturnExpr, [op, rest @ ..]) => {
            (vec![some(op), rest.last().and_then(some)], false)
        }
        (K::ListExpr, _) => {
            let mut list = vec![None];
            list.extend(slots(node).into_iter().map(|s| s.map(SyntaxElement::Node)));
            (list, false)
        }
        (K::IndexExpr, _) => {
            let call = Call::cast(node.clone())?;
            let callee = SyntaxElement::Node(call.callee()?);
            let first = names_by_first(&callee);
            let mut list = vec![Some(callee)];
            list.extend(call.args().into_iter().map(|s| s.map(SyntaxElement::Node)));
            (list, first)
        }
        _ => return None,
    })
}

/// Is `head` one of the dyadic verbs q names by their first argument: a
/// `+ - * % & |` token or verb, or `and`/`or`?
fn names_by_first(head: &SyntaxElement) -> bool {
    let token = match head {
        SyntaxElement::Token(t) => Some(t.clone()),
        SyntaxElement::Node(n) if matches!(n.kind(), K::VerbExpr | K::IdentExpr) => first_token(n),
        SyntaxElement::Node(_) => None,
    };
    token.is_some_and(|t| {
        matches!(
            t.kind(),
            K::Plus | K::Minus | K::Star | K::Percent | K::Amp | K::Pipe
        ) || (t.kind() == K::Ident && matches!(t.text(), "and" | "or"))
    })
}
