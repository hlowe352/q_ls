//! The current namespace: what switches it, and the name it gives a global.

use q_parser::ast::{Application, Literal};
use q_parser::{COMMAND_BLANKS, SyntaxKind, SyntaxNode};
use smol_str::SmolStr;

use crate::syntax::{tokens, word};

/// The expression that switches namespace by the command `node`, and the
/// namespace: `\d .ns` / `\d .`, or the string `"d .ns"` that `system` is
/// [applied](Application) to. A bare `\d` (`system "d"`) only shows the
/// current one, and `\d.ns` is a shell command: `d` takes its namespace
/// after a blank, and only the first word (`\d .ns x` is `\d .ns`). A
/// newline is no blank: with ` x` on a line q joins to it, the namespace is
/// `.ns` and a newline.
#[must_use]
pub fn namespace_change(node: &SyntaxNode) -> Option<(SyntaxNode, SmolStr)> {
    let (switch, command) = if node.kind() == SyntaxKind::SystemCmdStmt {
        // q drops each line's `\r` before joining lines to a command.
        let t = tokens(node).find(|t| t.kind() == SyntaxKind::SystemCmd)?;
        (node.clone(), t.text()[1..].replace("\r\n", "\n"))
    } else {
        let command = (Literal::cast(node.clone())?.chars()).filter(|c| c.starts_with('d'))?;
        let (call, _) = Application::of_arg(node)
            .filter(|(c, _)| c.args.len() == 1 && word(&c.function, &["system"]))?;
        (call.syntax, command)
    };
    let directive = command
        .strip_prefix('d')
        .filter(|d| d.starts_with(COMMAND_BLANKS))?;
    match directive.split(COMMAND_BLANKS).find(|w| !w.is_empty())? {
        "." => Some((switch, SmolStr::default())),
        ns if ns.starts_with('.') => Some((switch, SmolStr::new(ns))),
        _ => None,
    }
}

/// `name` qualified by namespace `ns`, unless it starts with a dot; a
/// leading `..` names the root (`` `..qs `` is `qs` inside any `\d`).
pub(super) fn qualify(name: &str, ns: &str) -> SmolStr {
    if let Some(root) = name.strip_prefix("..") {
        SmolStr::new(root)
    } else if ns.is_empty() || name.starts_with('.') {
        SmolStr::new(name)
    } else {
        SmolStr::new(format!("{ns}.{name}"))
    }
}
