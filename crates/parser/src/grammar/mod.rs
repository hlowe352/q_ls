//! The grammar: one function per rule, from the file's statements down.
//! [`validate()`] then rejects what parses but q can't run.

pub mod expressions;
pub mod keywords;
pub mod qsql;
mod validate;
mod vectors;

pub use validate::{column_names, validate};
pub use vectors::joins_to_vector;

use crate::parser::Parser;
use crate::syntax_kind::SyntaxKind;

/// Parse the top-level file: a sequence of statements.
pub fn root(p: &mut Parser) {
    loop {
        p.next_statement();
        if p.at_end() {
            break;
        }
        if p.at(SyntaxKind::KPrefix) {
            k_line(p);
        } else {
            statement(p);
        }
        p.eat_trivia();
    }
}

/// Parse a single statement.
pub fn statement(p: &mut Parser) {
    // Skip semicolon separators (newlines are trivia).
    while p.eat(SyntaxKind::Semi) {}
    let single = match p.current() {
        None => return,
        Some(SyntaxKind::DslLine) => Some(SyntaxKind::DslStmt),
        Some(SyntaxKind::SystemCmd | SyntaxKind::Exit) => Some(SyntaxKind::SystemCmdStmt),
        Some(_) => None,
    };
    let m = p.start();
    if let Some(kind) = single {
        p.bump();
        m.complete(p, kind);
    } else {
        expressions::expr(p);
        m.complete(p, SyntaxKind::ExprStmt);
    }
}

/// A `k)` line: k code, whose assignments q makes as it does q's. Its
/// statements parse as q, but q-ls checks no k, so they report no errors.
/// Most of q's words are plain names there (`k)count:3` assigns, and
/// `k)x and y` applies `x` to `and y`: [`keywords::is_reserved_in_k`]).
fn k_line(p: &mut Parser) {
    let m = p.start();
    p.in_k = true;
    p.without_errors(|p| {
        // A `k)` line may itself start with `k)` (`k)k)d:4` assigns `d`).
        while p.eat(SyntaxKind::KPrefix) {}
        while !p.at_end() {
            statement(p);
            p.eat_trivia();
        }
    });
    p.in_k = false;
    m.complete(p, SyntaxKind::KLine);
}
