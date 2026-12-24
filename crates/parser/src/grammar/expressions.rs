//! Expressions. q has no precedence: an expression is a run of terms read
//! right to left. A *term* is an atom followed by any `[args]` and adverbs;
//! it is a *verb* if it is a primitive (`+`, `in`) or ends in an adverb
//! (`f/`, `+'`), and a *noun* otherwise (`x`, `f[x]`, `+/[x]`, `(+)`).
//!
//! - noun verb expr: infix (`x+y`, `x f/ y`); without `expr`, a projection (`x+`)
//! - noun expr: application (`f x`)
//! - verb expr: an error — q has no prefix verbs; write `neg x` or `(+/)x`
//!
//! An expression ending in a verb with nothing to its right (`f+`, `+/`) is
//! *verb-valued*. Applied to one, or as the right operand of a verb, q builds
//! a composition instead (`g f+`, `x+y+`), except as the value of a plain
//! assignment (`f:+/`). `f::+` composes too: in a lambda it reads `f` and
//! assigns nothing. Brackets and parentheses delimit their own
//! expressions, so `f[g+]` and `g (x+)` are plain application.
//!
//! The only prefix forms are `'x` (signal) and `:x` (return).

use super::{keywords, vectors};
use crate::parser::{CompletedMarker, Parser, QsqlStop};
// Glob import: grammar code names dozens of kinds; `SyntaxKind::` everywhere buries the logic.
#[allow(clippy::enum_glob_use)]
use crate::syntax_kind::SyntaxKind::{self, *};

/// Parse an expression (empty before `;`, `(;1)`, `f[;1]`, and before a
/// closer an open construct expects, which belongs to it: `{(}`), returning
/// whether it is verb-valued.
pub fn expr(p: &mut Parser) -> bool {
    if p.at(Semi) || p.at_closing() {
        return false;
    }
    let start = p.token_index();
    term(p).is_some_and(|(lhs, verb)| rest(p, lhs, verb, start))
}

/// Parse an expression wrapped in an `ExprStmt` (list entries, arguments,
/// lambda body statements — anywhere an assignment like `x:42` may appear).
pub(crate) fn stmt(p: &mut Parser) {
    let m = p.start();
    expr(p);
    m.complete(p, ExprStmt);
}

/// Run `f` with the qSQL clause flags set to `(stop, comma_stop)`, restoring
/// the previous values afterwards. Bracketed sub-expressions run with both
/// flags cleared so clause-boundary behaviour never leaks into them.
pub(crate) fn with_qsql_flags<T>(
    p: &mut Parser,
    stop: QsqlStop,
    comma_stop: bool,
    f: impl FnOnce(&mut Parser) -> T,
) -> T {
    let saved = (p.qsql_stop, p.qsql_comma_stop);
    (p.qsql_stop, p.qsql_comma_stop) = (stop, comma_stop);
    let out = f(p);
    (p.qsql_stop, p.qsql_comma_stop) = saved;
    out
}

/// Continue an expression after its first term `lhs` (a verb if `verb`),
/// which began at token index `start`. Returns whether it is verb-valued.
fn rest(p: &mut Parser, lhs: CompletedMarker, verb: bool, start: usize) -> bool {
    if at_boundary(p) {
        return verb;
    }
    let m = lhs.precede(p);
    let (kind, verb_valued) = if verb {
        p.error_since("q has no prefix verbs: write `(f) x` or `f[x]`", start);
        expr(p);
        (ApplyExpr, false)
    } else if at_primitive(p) {
        let assign = p.at(Colon);
        p.bump();
        infix(p, assign)
    } else {
        let start = p.token_index();
        let (t, t_verb) = term(p).expect("a term follows when not at a boundary");
        if t_verb {
            infix(p, false)
        } else if rest(p, t, false, start) {
            (Composition, true)
        } else {
            (ApplyExpr, false)
        }
    };
    m.complete(p, kind);
    verb_valued
}

/// After `noun verb`: the right operand, or a projection (`x+`) without one.
/// A verb-valued right operand composes, unless the verb assigns. As in q,
/// it can't be a `:` return (`x+ :y`, `x,\ :y`, `a: :b`); a bare or
/// modified `:` is a verb (`x+ :`, `x+ :[1]`).
fn infix(p: &mut Parser, assign: bool) -> (SyntaxKind, bool) {
    if at_boundary(p) {
        return (InfixProjection, true);
    }
    let (start, ret) = (p.token_index(), p.at(Colon) && !modifies(p.nth(1)));
    let verb_valued = expr(p);
    if ret && !verb_valued {
        p.error_tokens(
            "a verb's right operand can't be a `:` return",
            start..start + 1,
        );
    }
    let kind = if verb_valued && !assign {
        Composition
    } else {
        BinExpr
    };
    (kind, verb_valued)
}

/// An atom with its `[args]` and adverbs, and whether it is a verb.
///
/// Every path that nests the tree deeper passes here: recursion reaches a
/// new term, and a chain of `[args]` and adverbs wraps the term it
/// follows. Past [`MAX_NESTING`](crate::parser::MAX_NESTING), the rest of
/// the statement is [skipped](skip_too_deep).
fn term(p: &mut Parser) -> Option<(CompletedMarker, bool)> {
    if !p.fits(1) {
        return p.current().map(|_| (skip_too_deep(p), false));
    }
    let (mut t, mut verb) = atom(p)?;
    loop {
        let (kind, is_verb) = if p.current().is_some_and(is_adverb) {
            (AdverbExpr, true)
        } else if p.at(LBracket) {
            (IndexExpr, false)
        } else {
            break;
        };
        if !p.fits(t.height() + 1) {
            skip_too_deep(p);
            break;
        }
        let m = t.precede(p);
        if is_verb {
            p.bump();
        } else {
            parse_bracketed(p, ArgList);
        }
        (t, verb) = (m.complete(p, kind), is_verb);
    }
    Some((t, verb))
}

/// Past [`MAX_NESTING`](crate::parser::MAX_NESTING): the rest of the
/// expression as an error node, its brackets [skipped](Parser::skip_reported_bracket)
/// rather than parsed, so nothing nests deeper. The statement is
/// [cut](Parser::cut_nesting), so its later expressions are skipped too.
fn skip_too_deep(p: &mut Parser) -> CompletedMarker {
    let (m, start) = (p.start(), p.token_index());
    while p.current().is_some() && !at_boundary(p) {
        if matches!(p.current(), Some(LParen | LBracket | LBrace)) {
            p.skip_reported_bracket();
        } else {
            p.bump();
        }
    }
    p.cut_nesting(start);
    m.complete(p, Error)
}

/// Parse an atom, and whether it is a verb. `None` only at end of input.
fn atom(p: &mut Parser) -> Option<(CompletedMarker, bool)> {
    let kind = p.current()?;
    let noun = |m| Some((m, false));
    match kind {
        LBracket => return noun(parse_bracketed(p, PrognExpr)),
        LParen => return noun(parse_paren(p)),
        LBrace => return noun(parse_lambda(p)),
        // qSQL keywords in expression position: select/exec/update/delete
        Ident if super::qsql::at_qsql_keyword(p) => return noun(super::qsql::parse_qsql(p)),
        // Adjacent scalar literals form a vector (`1 2 3`), across a
        // continuation line too (`1\n 2`).
        _ if is_vector_item(p, 0) && joins_vector(p, 1) => {
            return noun(parse_vector(p));
        }
        // Symbols with nothing between them form one (`` `a`b ``); a space
        // makes an application (`` `a `b ``).
        Symbol | FileSymbol if joins_symbols(p) => return noun(parse_symbols(p)),
        _ => {}
    }
    let m = p.start();
    let (node, verb) = match kind {
        k if is_literal(k) => {
            let unread = p.current_text().is_some_and(|t| vectors::unread(k, t));
            if unread {
                let i = p.token_index();
                p.error_tokens(UNREAD, i..i + 1);
            }
            p.bump();
            (LiteralExpr, false)
        }

        FileSymbol => {
            p.bump();
            (FileSymbolExpr, false)
        }

        Ident | DottedIdent => {
            // `.q` / `.z` alone is a bare namespace; `.q.f` is a member.
            let bare_ns = kind == DottedIdent
                && p.current_text()
                    .is_some_and(|t| t.matches('.').count() == 1);
            let verb = at_infix_word(p);
            p.bump();
            (if bare_ns { Namespace } else { IdentExpr }, verb)
        }

        // `'x` signal and `:x` return; bare, they are verbs (`x:'y`, `'[f;g]`).
        Each | Colon => {
            p.bump();
            if at_boundary(p) || modifies(p.current()) {
                (VerbExpr, true)
            } else {
                expr(p);
                (if kind == Each { SignalExpr } else { ReturnExpr }, false)
            }
        }

        k if is_glyph(k) || is_adverb(k) => {
            p.bump();
            (VerbExpr, true)
        }

        _ => {
            if !p.eat_cut_closer() {
                let msg = format!("unexpected `{}`", p.current_text().unwrap_or_default());
                p.error(msg);
            }
            (Error, false)
        }
    };
    Some((m.complete(p, node), verb))
}

/// The error on a clock word q can't read (`12:60`, `12:30:v`).
const UNREAD: &str = "q can't read this clock";

/// Can the `n`th token be an item of a vector? A scalar literal, or a
/// number-like word q reads as text in a char or symbol vector (`1a` in
/// `1a 1c`; [`q_lexer::is_text_word`]), which fits no other.
fn is_vector_item(p: &Parser, n: usize) -> bool {
    p.nth(n)
        .is_some_and(|k| k == TextWord || is_scalar_literal(k))
}

/// Can the `n`th token continue a vector? A [vector item](is_vector_item),
/// unless it ends in `:` (`12:`, `0D12:`, `1.5:`): as in q, such an item
/// only starts one, so `1 12:` applies `1` to `12:`.
fn joins_vector(p: &Parser, n: usize) -> bool {
    is_vector_item(p, n) && !p.nth_text(n).is_some_and(|t| t.ends_with(':'))
}

/// `1 2 3`: a scalar literal and the items that [join](joins_vector) it,
/// across continuation lines too, with an error on each item that can't
/// join the vector's type ([`vectors`]). Leading trivia is emitted before
/// opening the node so its range starts at the first literal.
fn parse_vector(p: &mut Parser) -> CompletedMarker {
    p.eat_trivia();
    let m = p.start();
    let (first, mut items) = (p.token_index(), Vec::new());
    loop {
        let (kind, text) = (p.current(), p.current_text());
        items.extend(kind.zip(text).map(|(k, t)| vectors::item(k, t)));
        let em = p.start();
        p.bump();
        em.complete(p, LiteralExpr);
        if !joins_vector(p, 0) {
            break;
        }
    }
    let (ty, misfits) = vectors::misfits(&items);
    for i in misfits {
        let msg = if items[i].is_text() {
            "only a char or symbol vector can hold this word".to_owned()
        } else if items[i].is_unread() {
            UNREAD.to_owned()
        } else if items[i].has_type_letter() {
            "only a vector's last item may have a type letter".to_owned()
        } else {
            format!("a vector of {ty:?}s can't hold this item").to_lowercase()
        };
        p.error_tokens(msg, first + i..first + i + 1);
    }
    m.complete(p, VectorExpr)
}

/// Does the current symbol join the next into a symbol vector?
fn joins_symbols(p: &Parser) -> bool {
    matches!(p.nth(1), Some(Symbol | FileSymbol)) && p.next_is_adjacent()
}

/// `` `a`b`c ``: a symbol and the symbols that [join](joins_symbols) it,
/// each its own item.
fn parse_symbols(p: &mut Parser) -> CompletedMarker {
    p.eat_trivia();
    let m = p.start();
    loop {
        let item = if p.at(FileSymbol) {
            FileSymbolExpr
        } else {
            LiteralExpr
        };
        let joins = joins_symbols(p);
        let em = p.start();
        p.bump();
        em.complete(p, item);
        if !joins {
            break;
        }
    }
    m.complete(p, VectorExpr)
}

/// `[stmt; stmt; ...]` as `kind` (`ArgList` or `PrognExpr`). Empty entries
/// (`$[c;t;]`) are allowed.
fn parse_bracketed(p: &mut Parser, kind: SyntaxKind) -> CompletedMarker {
    let m = p.start();
    bracketed(p);
    m.complete(p, kind)
}

/// The `[…;…]` of [`parse_bracketed`], returning how many slots it has
/// (`[]` one, `[;]` two).
fn bracketed(p: &mut Parser) -> usize {
    with_qsql_flags(p, QsqlStop::No, false, |p| {
        p.enclose(|p| {
            let mut slots = 1;
            while !p.at_closing() && !p.at_end() {
                if p.eat(Semi) {
                    slots += 1;
                    continue;
                }
                stmt(p);
                if !p.eat(Semi) {
                    break;
                }
                slots += 1;
            }
            slots
        })
        .unwrap_or(1)
    })
}

/// `(expr)`, `(a;b;c)`, `()`, a table `([keys] col:val; ...)`, or a
/// dictionary `([k:v; ...])`.
fn parse_paren(p: &mut Parser) -> CompletedMarker {
    let m = p.start();
    let kind =
        with_qsql_flags(p, QsqlStop::No, false, |p| p.enclose(paren_body)).unwrap_or(ParenExpr);
    m.complete(p, kind)
}

/// What follows `(` up to its `)`: the kind it makes.
fn paren_body(p: &mut Parser) -> SyntaxKind {
    if p.at(RParen) {
        return ListExpr;
    }
    if p.at(LBracket) {
        if p.nth(1) == Some(RBracket) {
            p.enclose(|_| {});
        } else {
            let keys = parse_bracketed(p, ArgList);
            // Nothing after the brackets: a dictionary, `([a:1;b:2])`.
            if p.at(RParen) {
                return DictExpr;
            }
            keys.precede(p).complete(p, TableKeys);
        }
        while !p.at_closing() && !p.at_end() {
            stmt(p);
            if !p.eat(Semi) {
                break;
            }
        }
        return TableExpr;
    }
    stmt(p);
    if p.at(Semi) {
        while p.eat(Semi) {
            if !p.at_closing() {
                stmt(p);
            }
        }
        ListExpr
    } else {
        ParenExpr
    }
}

/// `{[params] body}` or `{body}`.
fn parse_lambda(p: &mut Parser) -> CompletedMarker {
    let m = p.start();
    with_qsql_flags(p, QsqlStop::No, false, |p| {
        p.enclose(|p| {
            if p.at(LBracket) {
                parse_params(p);
            }
            while !p.at_closing() && !p.at_end() {
                stmt(p);
                if !p.eat(Semi) {
                    break;
                }
            }
        });
    });
    m.complete(p, Lambda)
}

/// The most parameters a lambda takes (q signals `'params` beyond it).
const MAX_PARAMS: usize = 8;

/// `[a;b]`: a lambda's parameters, slots like an argument list's (`[]` is
/// one, `[;]` two). Each is a pattern, as an assignment's target is in q
/// 4.1: a name, a literal, a list, dictionary or table of patterns
/// (`(a;b)`, `([a;b])`, `([]a;b)`), any of them with a type check
/// (`` a:`j ``, `` (a;b):`J ``), or empty (q names it by position).
fn parse_params(p: &mut Parser) {
    let m = p.start();
    let first = p.token_index();
    let slots = bracketed(p);
    if slots > MAX_PARAMS {
        p.error_since(
            format!("a lambda takes at most {MAX_PARAMS} parameters"),
            first,
        );
    }
    m.complete(p, ParamList);
}

/// At a bare primitive verb (`+`, `:`, `in`) with no adverb or `[args]`?
/// After a noun it is infix with the verb as a token of the `BinExpr`.
fn at_primitive(p: &Parser) -> bool {
    (p.current().is_some_and(is_glyph) || at_infix_word(p)) && !modifies(p.nth(1))
}

/// At a builtin word that q treats as a verb (`x in y`, `x each`), and on a
/// `k)` line k does too?
fn at_infix_word(p: &Parser) -> bool {
    p.at(Ident)
        && p.current_text().is_some_and(|word| {
            keywords::is_builtin_infix(word) && (!p.in_k || keywords::is_reserved_in_k(word))
        })
}

/// At the end of the current expression: a closer, the statement's end (a
/// column-0 line too: [`Parser::next_statement`]), or a qSQL clause boundary.
fn at_boundary(p: &Parser) -> bool {
    matches!(p.current(), None | Some(Semi | RBrace | RBracket | RParen))
        || at_qsql_stop(p)
        || (p.qsql_comma_stop && at_separator(p))
}

/// At a word that ends the current qSQL clause ([`QsqlStop`]).
pub(super) fn at_qsql_stop(p: &Parser) -> bool {
    let words: &[&str] = match p.qsql_stop {
        QsqlStop::No => &[],
        QsqlStop::Where => &["where"],
        QsqlStop::FromBy | QsqlStop::Columns => &["from", "by"],
        QsqlStop::Keywords => &["from", "by", "where"],
    };
    p.at(Ident) && p.current_text().is_some_and(|t| words.contains(&t))
}

/// At a qSQL item separator: `,`, or a `,:` (`,::`), which q splits there as
/// `,` and a `:` it ignores (`select a,:b` selects `a` and `b`).
pub(crate) fn at_separator(p: &Parser) -> bool {
    p.at(Comma) || (p.at(CompoundAssign) && p.current_text().is_some_and(|t| t.starts_with(',')))
}

/// A literal token that is a [`LiteralExpr`](SyntaxKind::LiteralExpr)
/// (`` `:path `` is a `FileSymbolExpr`).
pub(crate) fn is_literal(kind: SyntaxKind) -> bool {
    is_scalar_literal(kind) || is_bit_literal(kind) || matches!(kind, Char | String | Symbol)
}

/// Boolean and byte literals, atoms or lists (`1b`, `101b`, `0x2a`,
/// `0x0102`), which take no sign.
pub(crate) fn is_bit_literal(kind: SyntaxKind) -> bool {
    matches!(kind, Boolean | BooleanList | Byte | ByteList)
}

/// Literals that form a vector when space-separated (`1 2 3`). Other
/// literals juxtapose as application: `` `a `b ``, `1b 0b`, `0x01 0x02`
/// (their vectors are a `VectorExpr` of adjacent symbols, `` `a`b ``, or
/// one token: `10b`, `0x0102`, `"ab"`).
pub(crate) fn is_scalar_literal(kind: SyntaxKind) -> bool {
    matches!(
        kind,
        Integer
            | Float
            | Date
            | Month
            | Guid
            | Timespan
            | Datetime
            | Minute
            | Second
            | Time
            | Timestamp
            | NumChar
            | NumSymbol
    )
}

/// Primitive verb glyphs.
fn is_glyph(kind: SyntaxKind) -> bool {
    matches!(
        kind,
        Plus | Minus
            | Star
            | Percent
            | Bang
            | Amp
            | Pipe
            | Caret
            | Hash
            | Underscore
            | Tilde
            | At
            | Query
            | Dot
            | Comma
            | Eq
            | NotEq
            | LtEq
            | GtEq
            | Lt
            | Gt
            | Dollar
            | Colon
            | ColonColon
            | CompoundAssign
            | FileOp0
            | FileOp1
            | FileOp2
    )
}

/// Does `kind` (the token after a verb) modify it: `[args]` or an adverb?
fn modifies(kind: Option<SyntaxKind>) -> bool {
    kind.is_some_and(|k| k == LBracket || is_adverb(k))
}

/// Adverbs / iterators.
fn is_adverb(kind: SyntaxKind) -> bool {
    matches!(
        kind,
        Slash | Backslash | Each | EachPrior | EachRight | EachLeft
    )
}
