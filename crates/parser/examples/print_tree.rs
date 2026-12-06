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

/// Print each error with where it starts (`line:column`, from 1) and the
/// text it covers, as a Rust string to paste into an error table, then
/// the tree.
fn print(source: &str) {
    let parse = q_parser::parse(source);
    for err in &parse.errors {
        let before = &source[..err.offset];
        let line = before.matches('\n').count() + 1;
        let column = before.rsplit('\n').next().map_or(0, |l| l.chars().count()) + 1;
        let span = &source[err.offset..err.offset + err.len];
        eprintln!("  ERROR {line}:{column} {span:?}: {}", err.message);
    }
    print_node(&parse.syntax(), 0);
}

/// The text `read` gave, or exit with why `what` couldn't be read.
fn or_exit(read: std::io::Result<String>, what: &str) -> String {
    read.unwrap_or_else(|e| {
        eprintln!("error reading {what}: {e}");
        std::process::exit(1);
    })
}

fn main() {
    let paths: Vec<String> = std::env::args().skip(1).collect();
    if paths.is_empty() {
        print(&or_exit(std::io::read_to_string(std::io::stdin()), "stdin"));
    }
    for path in &paths {
        let source = or_exit(std::fs::read_to_string(path), &format!("{path:?}"));
        println!("=== {path} ===");
        print(&source);
    }
}
