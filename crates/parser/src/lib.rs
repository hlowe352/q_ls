//! Parser for q/kdb+ 4.1 source text.
//!
//! Produces a lossless concrete syntax tree (CST) via
//! [rowan](https://docs.rs/rowan). Every byte of the input is preserved in
//! the tree, including whitespace and comments.
//!
//! # Quick start
//! ```
//! let src = "select avg price by sym from trade";
//! let parse = q_parser::parse(src);
//! assert!(parse.errors.is_empty());
//! assert_eq!(parse.syntax().text().to_string(), src);
//! ```
//!
//! # Architecture
//! - `ast` — typed views over the tree
//! - `execution` — when q runs and compiles the parts of a tree
//! - `grammar` — grammar rules (noun/verb terms read right to left, no precedence)
//! - `parser` — event-driven parser driver and token-stream fix-ups
//! - `sink` — converts events into a rowan `GreenNode`
//! - `syntax_kind` — all token + node kind discriminants

pub mod ast;
pub mod execution;
mod grammar;
mod lex;
mod parser;
mod sink;
mod syntax_kind;

pub use grammar::joins_to_vector;
pub use grammar::keywords::{RESERVED, has_value, is_builtin_infix, is_reserved, is_reserved_in_k};
pub use lex::COMMAND_BLANKS;
pub use parser::{MAX_NESTING, ParseError};
pub use rowan::{TextRange, TextSize, WalkEvent};
pub use syntax_kind::{QLang, SyntaxElement, SyntaxKind, SyntaxNode, SyntaxToken};

use rowan::GreenNode;

/// Parse q source text into a lossless syntax tree.
///
/// Always succeeds — parse errors are accumulated in [`Parse::errors`] rather
/// than returned as a `Result`. The returned tree covers 100 % of the input
/// bytes regardless of errors.
#[must_use]
pub fn parse(source: &str) -> Parse {
    let mut p = parser::Parser::new(source);
    let m = p.start();
    grammar::root(&mut p);
    p.eat_trivia(); // trailing trivia
    m.complete(&mut p, SyntaxKind::Root);

    let (events, mut errors) = p.finish();
    let green = sink::build(events);
    let mut warnings = Vec::new();
    grammar::validate(
        &SyntaxNode::new_root(green.clone()),
        &mut errors,
        &mut warnings,
    );
    errors.sort_by_key(|e| e.offset);
    Parse {
        green,
        errors,
        warnings,
    }
}

/// First non-trivia token under `node`. rowan attaches whitespace and
/// comments to the next token, so `node.first_token()` may be trivia.
#[must_use]
pub fn first_token(node: &SyntaxNode) -> Option<SyntaxToken> {
    node.descendants_with_tokens()
        .filter_map(SyntaxElement::into_token)
        .find(|t| !t.kind().is_trivia())
}

/// Result of parsing a q source file.
///
/// The tree is always lossless: `parse.syntax().text() == original_source`.
#[derive(Debug)]
pub struct Parse {
    green: GreenNode,
    /// Syntax errors encountered during parsing. Non-empty does not prevent
    /// tree construction — the CST is always returned.
    pub errors: Vec<ParseError>,
    /// What q signals on only if it takes a path it may skip: a return
    /// outside a lambda in a branch or a view's body
    /// ([`ast::Return::outside_lambda`]).
    pub warnings: Vec<ParseError>,
}

impl Parse {
    /// Root [`SyntaxNode`] of the concrete syntax tree.
    #[must_use]
    pub fn syntax(&self) -> SyntaxNode {
        SyntaxNode::new_root(self.green.clone())
    }
}
