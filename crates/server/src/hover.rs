//! `textDocument/hover`: what a builtin or operator does, or a name's
//! qualified name, parameters and leading comment.

use crate::binder::{Role, Symbol};
use crate::builtins::{OPERATORS, lookup_doc, word_in_q};
use crate::document::Document;
use crate::workspace_index::WorkspaceIndex;
use q_parser::ast::Lambda;
use q_parser::{SyntaxKind, SyntaxToken};
use tower_lsp_server::ls_types::{Hover, HoverContents, MarkupContent, MarkupKind, Position};

pub fn hover(doc: &Document, pos: Position, workspace: &WorkspaceIndex) -> Option<Hover> {
    let offset = doc.offset_of(pos);
    let word_doc = |word: &str| Some(format!("**{word}** - {}", lookup_doc(word)?));
    let markdown = |value: String| {
        Some(Hover {
            contents: HoverContents::Markup(MarkupContent {
                kind: MarkupKind::Markdown,
                value,
            }),
            range: None,
        })
    };
    let Some(name) = doc.bindings().name_at(offset) else {
        // Not a name: a builtin's or operator's documentation.
        let token = doc.token_at(offset)?;
        let text = token.text();
        return match token.kind() {
            SyntaxKind::Ident | SyntaxKind::DottedIdent => word_doc(text).and_then(markdown),
            _ => operator_doc(text).and_then(markdown),
        };
    };
    let text = &doc.text()[name.range];
    let (symbol, spelled) = workspace.target(doc, name);
    if let Symbol::Global(owner) = &symbol
        && symbol != name.symbol
    {
        let column = text[spelled.len().into()..].trim_start_matches('.');
        return markdown(format!("column `{column}` of **`{owner}`**"));
    }
    let defs = workspace.definitions(doc, &name.symbol, name.range.start());
    let (sig, comment) = defs.first().map_or_default(|&(_, d, off)| {
        (
            signature(d, off).unwrap_or_default(),
            leading_comment(d, off),
        )
    });
    let heading = match (&name.symbol, defs.first()) {
        (Symbol::Local { .. }, _) => format!("**`{text}{sig}`**"),
        (Symbol::Global(q), Some((None, ..))) if q == text => format!("**`{text}{sig}`**"),
        (Symbol::Global(q), Some((None, ..))) => format!("`{text}` → **`{q}{sig}`**"),
        (Symbol::Global(q), Some(_)) => format!("**`{q}{sig}`** *(workspace)*"),
        // Undefined, unless it is q's own.
        (Symbol::Global(q), None) => return word_in_q(q).and_then(word_doc).and_then(markdown),
    };
    let column = if name.role == Role::Column {
        " *(or the table's column)*"
    } else {
        ""
    };
    markdown(heading + column + &comment)
}

/// The parameters of the lambda the definition at `offset` assigns, as a
/// call spells them: its signature's (`[a;b]`), else its implicit ones by
/// rank (`{x+y}` is `[x;y]`).
fn signature(doc: &Document, offset: u32) -> Option<String> {
    let rank = doc.bindings().def_rank(offset)?;
    let lambda = doc
        .parse()
        .syntax()
        .covering_element(doc.bindings().function(offset)?);
    let params: Vec<String> = match lambda.into_node().and_then(Lambda::cast)?.signature() {
        Some(slots) => (slots.iter())
            .map(|p| {
                p.as_ref()
                    .map_or_default(|p| p.to_string().trim().to_owned())
            })
            .collect(),
        None => ["x", "y", "z"][..rank]
            .iter()
            .map(ToString::to_string)
            .collect(),
    };
    Some(format!("[{}]", params.join(";")))
}

/// The `/` comment lines directly above the line holding the definition at
/// `offset`, markers stripped, as a paragraph after a blank line. A blank
/// line, a block comment or a line of code ends them.
fn leading_comment(doc: &Document, offset: u32) -> String {
    let first = doc.token_at(offset as usize);
    let lines: Vec<String> =
        std::iter::successors(first.as_ref().and_then(comment_above), comment_above)
            .map(|c| c.text().trim_start_matches('/').trim().to_owned())
            .collect();
    let text = lines.into_iter().rev().collect::<Vec<_>>().join("\n");
    if text.is_empty() {
        text
    } else {
        format!("\n\n{text}")
    }
}

/// The line comment alone on the line above the one holding `token` (not
/// a line q skips, which q-ls also reads as a comment).
fn comment_above(token: &SyntaxToken) -> Option<SyntaxToken> {
    let mut before = std::iter::successors(token.prev_token(), SyntaxToken::prev_token);
    let newline = before.find(|t| t.kind() == SyntaxKind::Newline)?;
    let mut line = std::iter::successors(newline.prev_token(), SyntaxToken::prev_token)
        .filter(|t| t.kind() != SyntaxKind::Whitespace);
    let comment = line
        .next()
        .filter(|t| t.kind() == SyntaxKind::LineComment && t.text().starts_with('/'))?;
    line.next()
        .is_none_or(|t| t.kind() == SyntaxKind::Newline)
        .then_some(comment)
}

fn operator_doc(op: &str) -> Option<String> {
    let (_, doc) = OPERATORS.iter().find(|(o, _)| *o == op)?;
    Some(format!("**`{op}`** - {doc}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::document::Document;

    fn hover_text(src: &str, cursor: usize, workspace: &WorkspaceIndex) -> Option<String> {
        let doc = Document::new(src.to_string(), 0);
        let pos = doc.position_of(cursor);
        hover(&doc, pos, workspace).map(|h| match h.contents {
            HoverContents::Markup(m) => m.value,
            _ => String::new(),
        })
    }

    /// `(case, exact hover text)`; `«` marks the cursor.
    #[rustfmt::skip]
    const CASES: &[(&str, Option<&str>)] = &[
        ("«count x", Some("**count** - Count elements")),             // builtin doc
        ("«setenv", Some("**setenv** - Set env variable")),           // every reserved name has one
        ("k)«count x", None),                                         // a plain name in k
        ("k)count:{x}\nk)«count", Some("**`count[x]`**")),
        ("\\d .q\nk)f:{«count x}", Some("**count** - Count elements")), // ...which `.q` defines
        (".q.co«unt x", Some("**count** - Count elements")),
        ("«.q.max x", None),                                          // not in `.q`
        ("k)«max x", Some("**max** - Maximum")),
        ("a «: 1", Some("**`:`** - Assign (dyadic) / Identity (monadic)")),
        ("read0 `«:f.txt", None),                                     // `:` of a symbol isn't an operator
        ("f:1; «f", Some("**`f`**")),
        ("«ghost", None),
        ("f:1 / «f", None),                                            // comments and strings
        ("f:1; \"«f\"", None),                                          // hold no names
        ("\\d .cache\n«cache:1\n\\d .", Some("`cache` → **`.cache.cache`**")), // namespace-qualified
        ("\\d .cache\ncache:1\n\\d .\n`«.cache.cache upsert 2", Some("**`.cache.cache`**")),
        ("\\d .cache\nid:0j\ncache:([«id:`u#`long$()] size:`long$())\n\\d .", None), // a column, not a name
        ("\\d .cache\nid:0j\nadd:{[id] «id+1}\n\\d .", Some("**`id`**")), // param shadows .cache.id
        ("t:([]age:1 2); «t.age", Some("column `age` of **`t`**")),
        ("\\d .ns\nu:([]c:3 4)\n«u.c", Some("column `c` of **`.ns.u`**")),
        (".ns.t:([]a:1 2); «.ns.t.a", Some("column `a` of **`.ns.t`**")),
        ("a.b:([]c:1 2); «a.b.c", Some("column `c` of **`a.b`**")), // the longest defined prefix
        ("f:{[a;b] a}; «f", Some("**`f[a;b]`**")),                    // signature
        ("f:{y}; «f", Some("**`f[x;y]`**")),                           // implicit params by rank
        ("f:{1}; «f", Some("**`f[x]`**")),
        ("f:{x}/; «f", Some("**`f`**")),                               // a lambda only
        ("f:{[a] «a}", Some("**`a`**")),
        ("{«x}", Some("**`x`**")),                                     // implicit: no definition
        ("f:{[k] select from t where a<«k}", Some("**`k`** *(or the table's column)*")),
        ("g:{g:{x};«g}", Some("**`g[x]`**")),                          // a local function
        ("/ add\n//  two\nf:{x}\n«f", Some("**`f[x]`**\n\nadd\ntwo")), // leading comment
        ("  /indented\nf:1\n«f", Some("**`f`**\n\nindented")),
        (" a:1\nf:1\n«f", Some("**`f`**")),                        // a skipped line is no doc
        ("/ gap\n\nf:1\n«f", Some("**`f`**")),                    // a blank line detaches it
        ("a:1 / trailing\nf:1\n«f", Some("**`f`**")),               // not its own line
        ("/\nblock\n\\\nf:1\n«f", Some("**`f`**")),                // block comment
        ("/ c\na:1;f:1\n«f", Some("**`f`**\n\nc")),                 // the comment of its line
        ("/ c\n(f):{x}\n«f", Some("**`f[x]`**\n\nc")),
        ("/ c\n`f set {x}\n«f", Some("**`f[x]`**\n\nc")),
        ("/ c\r\nf:1\r\n«f", Some("**`f`**\n\nc")),
        ("/ c\n  \nf:1\n«f", Some("**`f`**")),                     // a blank line of spaces
        ("g:{\n  / in\n  h:{x}; «h}", Some("**`h[x]`**\n\nin")),
        ("f:{[]1}; «f", Some("**`f[]`**")),
        ("f:{[;]1}; «f", Some("**`f[;]`**")),                          // empty slots count
        ("f:{ [a;\n b] a}; «f", Some("**`f[a;b]`**")),                // the signature's names only
        ("\\d .ns\n/ doc\nf:{x}\n\\d .\n«.ns.f", Some("**`.ns.f[x]`**\n\ndoc")),
    ];

    #[test]
    fn hover_cases() {
        for (case, want) in CASES {
            let (src, cursor, _) = crate::workspace_index::tests::markers(case);
            assert_eq!(
                hover_text(&src, cursor, &WorkspaceIndex::default()).as_deref(),
                *want,
                "case {case:?}"
            );
        }
    }

    #[test]
    fn hover_shows_a_definition_in_another_file() {
        let ws = crate::workspace_index::tests::index(&[(
            "a.q",
            "\\d .proc\n// now\ncp:{[t] .z.p}\n\\d .",
        )]);
        let src = "\\d .cache\nadd:{.proc.cp[]}";
        let text = hover_text(src, src.find(".proc").unwrap(), &ws);
        assert_eq!(
            text.as_deref(),
            Some("**`.proc.cp[t]`** *(workspace)*\n\nnow")
        );
    }
}
