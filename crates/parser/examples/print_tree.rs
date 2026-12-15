//! Prints a q file's syntax tree and errors (`cargo qtree`).

mod support;

use q_parser::{SyntaxElement, SyntaxKind, SyntaxNode};

fn print_node(node: &SyntaxNode, indent: usize) {
    let pad = "  ".repeat(indent);
    let kind = node.kind();
    let text = node.text().to_string();
    // Leaf-equivalent: single token child with same span — print inline
    let tokens: Vec<_> = node
        .children_with_tokens()
        .filter(|e| {
            !matches!(
                e.kind(),
                SyntaxKind::Whitespace | SyntaxKind::LineComment | SyntaxKind::CommentBlock
            )
        })
        .collect();
    if tokens.len() == 1
        && let SyntaxElement::Token(t) = &tokens[0]
    {
        println!("{pad}{kind:?} {:?}", t.text());
        return;
    }
    // Non-trivial text — print node kind then children
    let preview: String = text.chars().take(40).collect();
    println!("{pad}{kind:?} ({preview:?})");
    for child in node.children_with_tokens() {
        match child {
            SyntaxElement::Node(n) => print_node(&n, indent + 1),
            SyntaxElement::Token(t) => {
                if !matches!(
                    t.kind(),
                    SyntaxKind::Whitespace | SyntaxKind::LineComment | SyntaxKind::CommentBlock
                ) {
                    println!("{pad}  {:?} {:?}", t.kind(), t.text());
                }
            }
        }
    }
}

fn main() {
    for (path, source) in support::sources() {
        if let Some(path) = path {
            println!("=== {path} ===");
        }
        let parse = q_parser::parse(&source);
        for error in support::errors(&source, &parse) {
            eprintln!("  {error}");
        }
        print_node(&parse.syntax(), 0);
    }
}
