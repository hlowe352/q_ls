use crate::binder::Role;
use crate::document::Document;
use q_parser::ast::{Assign, unparen};
use q_parser::{SyntaxKind, SyntaxNode};
#[allow(clippy::wildcard_imports)]
use tower_lsp_server::ls_types::*;

pub fn document_symbols(doc: &Document) -> Vec<DocumentSymbol> {
    symbols_under(doc, &doc.parse().syntax())
}

/// A symbol for each assignment under `node` that declares a name; a
/// lambda's own assignments become its symbol's children. A lambda that
/// isn't assigned is skipped.
fn symbols_under(doc: &Document, node: &SyntaxNode) -> Vec<DocumentSymbol> {
    let mut out = Vec::new();
    // Iterative DFS: real q files nest deeper than the default stack.
    let mut work: Vec<SyntaxNode> = node.children().collect();
    work.reverse();
    while let Some(node) = work.pop() {
        if node.kind() == SyntaxKind::Lambda {
            continue;
        }
        let mut next: Vec<SyntaxNode> = node.children().collect();
        if let Some(assign) = Assign::cast(node.clone()) {
            let syms = symbols(doc, &assign);
            if !syms.is_empty() {
                // A lambda it holds is walked for the symbol's children; any
                // other value may assign more names (`a:b:1`, `f:g:{x}`).
                let holds = assign.value().and_then(|v| lambda_of(&v, false));
                next = if holds.is_some() {
                    Vec::new()
                } else {
                    assign.value().into_iter().collect()
                };
                out.extend(syms);
            }
        }
        work.extend(next.into_iter().rev());
    }
    out
}

/// A symbol for each name `assign` declares (`name:`, a top-level
/// `name::`, each of a pattern `(a;b):`): a function if its value is a
/// lambda, even through another assignment (`f:g:{x}`), with that lambda's
/// assignments as children when `assign` holds it itself.
fn symbols(doc: &Document, assign: &Assign) -> Vec<DocumentSymbol> {
    let range = |r: q_parser::TextRange| {
        Range::new(
            doc.position_of(r.start().into()),
            doc.position_of(r.end().into()),
        )
    };
    // Without leading trivia, which rowan gives the node.
    let Some(start) = q_parser::first_token(assign.syntax()) else {
        return Vec::new();
    };
    let whole = q_parser::TextRange::new(
        start.text_range().start(),
        assign.syntax().text_range().end(),
    );
    let declared: Vec<_> = assign
        .targets()
        .into_iter()
        .map(|t| t.name)
        .filter(|t| {
            doc.bindings()
                .name_at(t.text_range().start().into())
                .is_some_and(|n| n.role == Role::Declare && n.range == t.text_range())
        })
        .collect();
    let Some(value) = assign.value().filter(|_| !declared.is_empty()) else {
        return Vec::new();
    };
    let function = lambda_of(&value, true).is_some();
    let children = lambda_of(&value, false).map(|l| symbols_under(doc, &l));
    #[allow(deprecated)]
    declared
        .into_iter()
        .map(|name| DocumentSymbol {
            name: name.text().to_string(),
            detail: None,
            kind: if function {
                SymbolKind::FUNCTION
            } else {
                SymbolKind::VARIABLE
            },
            tags: None,
            deprecated: None,
            range: range(whole),
            selection_range: range(name.text_range()),
            children: children.clone(),
        })
        .collect()
}

/// The lambda `value` is, through parentheses and iterators (`({x}/)`),
/// and with `chain` through assignments (`g:{x}` of `f:g:{x}`); not one
/// passed as an argument (`g[{x+1}]`).
fn lambda_of(value: &SyntaxNode, chain: bool) -> Option<SyntaxNode> {
    let mut value = value.clone();
    loop {
        value = unparen(&value);
        match value.kind() {
            SyntaxKind::Lambda => return Some(value),
            SyntaxKind::AdverbExpr => value = value.first_child()?,
            SyntaxKind::BinExpr if chain => value = Assign::cast(value)?.value()?,
            _ => return None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(syms: &[DocumentSymbol]) -> Vec<&str> {
        syms.iter().map(|s| s.name.as_str()).collect()
    }

    #[test]
    fn top_level_assigns_emitted() {
        let doc = Document::new("a:1; b:2; c:{x+1}".to_string(), 0);
        let syms = document_symbols(&doc);
        assert_eq!(names(&syms), vec!["a", "b", "c"]);
        assert!(matches!(syms[2].kind, SymbolKind::FUNCTION));
        assert!(matches!(syms[0].kind, SymbolKind::VARIABLE));
    }

    #[test]
    fn nested_top_level_assigns_emitted() {
        // As in a lambda body: an assignment inside an expression or a
        // `$[…]` branch is still a definition.
        let doc = Document::new("(a:1)+b; $[1b;[c:1];[d:{x}]]".to_string(), 0);
        let syms = document_symbols(&doc);
        assert_eq!(names(&syms), vec!["a", "c", "d"]);
        assert!(matches!(syms[2].kind, SymbolKind::FUNCTION));
    }

    #[test]
    fn assignments_in_a_value_emitted() {
        // q defines `b` and `d` too; a lambda's assignments stay its children.
        let doc = Document::new(
            "a:b:1; c:(d:2)+1; f:{(p:1) in q:2}; (g;h):1 2".to_string(),
            0,
        );
        let syms = document_symbols(&doc);
        assert_eq!(names(&syms), vec!["a", "b", "c", "d", "f", "g", "h"]);
        let kids = syms[4].children.as_ref().expect("f has children");
        let spans: Vec<_> = kids
            .iter()
            .map(|k| {
                (
                    k.name.as_str(),
                    k.range.start.character,
                    k.range.end.character,
                )
            })
            .collect();
        assert_eq!(spans, vec![("p", 22, 25), ("q", 30, 33)]);
    }

    #[test]
    fn chained_and_commented_assignments() {
        // Both names are the function; a range starts after a comment.
        let doc = Document::new("f:g:{x}\n/ note\nh:1".to_string(), 0);
        let syms = document_symbols(&doc);
        let kinds: Vec<_> = syms
            .iter()
            .map(|s| (s.name.as_str(), s.kind, s.range.start.line))
            .collect();
        assert_eq!(
            kinds,
            [
                ("f", SymbolKind::FUNCTION, 0),
                ("g", SymbolKind::FUNCTION, 0),
                ("h", SymbolKind::VARIABLE, 2)
            ]
        );
    }

    #[test]
    fn lambda_locals_become_children() {
        let doc = Document::new("f:{[p] x:p+1; y:x*2; y}".to_string(), 0);
        let syms = document_symbols(&doc);
        assert_eq!(names(&syms), vec!["f"]);
        let kids = syms[0].children.as_ref().expect("f has children");
        assert_eq!(names(kids), vec!["x", "y"]);
    }

    #[test]
    fn parenthesised_lambda_rhs_is_a_function() {
        let doc = Document::new("f:({x+1})".to_string(), 0);
        let syms = document_symbols(&doc);
        let f = syms.iter().find(|s| s.name == "f").expect("f present");
        assert!(
            matches!(f.kind, SymbolKind::FUNCTION),
            "paren-wrapped lambda RHS should still be FUNCTION, got {:?}",
            f.kind
        );
    }

    #[test]
    fn lambda_passed_as_arg_does_not_make_lhs_a_function() {
        // `f:g[{x+1}]` — the lambda is g's argument, f isn't a function.
        let doc = Document::new("g:{x}; f:g[{x+1}]".to_string(), 0);
        let syms = document_symbols(&doc);
        let f = syms.iter().find(|s| s.name == "f").expect("f present");
        assert!(
            matches!(f.kind, SymbolKind::VARIABLE),
            "f should be VARIABLE (lambda is just an arg), got {:?}",
            f.kind
        );
        assert!(
            f.children.is_none(),
            "f shouldn't carry the arg-lambda's locals"
        );
    }

    #[test]
    fn nested_lambda_emits_grandchildren() {
        let doc = Document::new("f:{[a] g:{[b] z:b+1; z}; g a}".to_string(), 0);
        let syms = document_symbols(&doc);
        let f_kids = syms[0].children.as_ref().expect("f has kids");
        assert_eq!(names(f_kids), vec!["g"]);
        let g_kids = f_kids[0].children.as_ref().expect("g has kids");
        assert_eq!(names(g_kids), vec!["z"]);
    }
}
