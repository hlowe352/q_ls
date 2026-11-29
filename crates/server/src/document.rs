use q_parser::{Parse, SyntaxToken, TextSize};
#[allow(clippy::wildcard_imports)]
use tower_lsp_server::ls_types::*;

use crate::binder::Bindings;
use crate::line_index::LineIndex;

pub struct Document {
    text: String,
    version: i32,
    parse: Parse,
    line_index: LineIndex,
    bindings: Bindings,
}

impl Document {
    pub fn new(text: String, version: i32) -> Self {
        let parse = q_parser::parse(&text);
        let line_index = LineIndex::new(&text);
        let bindings = Bindings::build(&parse.syntax());
        Self {
            text,
            version,
            parse,
            line_index,
            bindings,
        }
    }

    pub fn bindings(&self) -> &Bindings {
        &self.bindings
    }

    pub fn version(&self) -> i32 {
        self.version
    }

    pub fn text(&self) -> &str {
        &self.text
    }

    pub fn parse(&self) -> &Parse {
        &self.parse
    }

    pub fn apply_changes(&mut self, changes: Vec<TextDocumentContentChangeEvent>, version: i32) {
        // Each change applies to the text the previous one left (LSP spec),
        // so the line index is rebuilt after every edit. A change with no
        // range replaces the whole text. Positions clamp to the text and
        // land on char boundaries (`LineIndex::offset`); a reversed range
        // covers the same span, as in vscode-languageserver-textdocument.
        for change in changes {
            if let Some(range) = change.range {
                let [s, e] =
                    [range.start, range.end].map(|p| self.line_index.offset(&self.text, p));
                self.text.replace_range(s.min(e)..s.max(e), &change.text);
                self.line_index = LineIndex::new(&self.text);
            } else {
                self.text = change.text;
                self.line_index = LineIndex::new(&self.text);
            }
        }

        self.version = version;
        self.parse = q_parser::parse(&self.text);
        self.bindings = Bindings::build(&self.parse.syntax());
    }

    pub fn offset_of(&self, pos: Position) -> usize {
        self.line_index.offset(&self.text, pos)
    }

    pub fn position_of(&self, offset: usize) -> Position {
        self.line_index.position(&self.text, offset)
    }

    /// The non-trivia token at byte `offset`, or ending there (a cursor
    /// just after a name).
    #[allow(clippy::cast_possible_truncation)]
    pub fn token_at(&self, offset: usize) -> Option<SyntaxToken> {
        let at = self
            .parse
            .syntax()
            .token_at_offset(TextSize::from(offset as u32));
        at.clone()
            .right_biased()
            .filter(|t| !t.kind().is_trivia())
            .or_else(|| at.left_biased().filter(|t| !t.kind().is_trivia()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A ranged edit: `(start line, start character, end line, end
    /// character, replacement)`, with characters in UTF-16 units.
    type Edit = (u32, u32, u32, u32, &'static str);

    /// Text, then edits sent in one `didChange`, then the resulting text.
    const CASES: &[(&str, &[Edit], &str)] = &[
        ("a:1", &[(0, 2, 0, 3, "22")], "a:22"),
        ("a:1\nb:2", &[(0, 3, 1, 3, "")], "a:1"),
        // Each edit applies to the text the previous one left.
        ("ab", &[(0, 0, 0, 0, "x"), (0, 1, 0, 2, "")], "xb"),
        // Columns count UTF-16 units: `é` is one, `🦀` two.
        ("\"é🦀\"", &[(0, 1, 0, 4, "")], "\"\""),
        // A reversed range covers the same span, as in
        // vscode-languageserver-textdocument.
        ("abc", &[(0, 2, 0, 1, "x")], "axc"),
        ("a\nb", &[(1, 1, 0, 0, "")], ""),
        // Positions past the end clamp to it.
        ("ab", &[(0, 9, 9, 9, "c")], "abc"),
    ];

    #[test]
    fn apply_changes() {
        for &(text, edits, want) in CASES {
            let mut doc = Document::new(text.to_string(), 0);
            let changes = edits
                .iter()
                .map(|&(sl, sc, el, ec, new)| TextDocumentContentChangeEvent {
                    range: Some(Range::new(Position::new(sl, sc), Position::new(el, ec))),
                    range_length: None,
                    text: new.to_string(),
                })
                .collect();
            doc.apply_changes(changes, 1);
            assert_eq!(doc.text(), want, "{text:?} with {edits:?}");
        }
    }

    #[test]
    fn full_replace_then_ranged_edit() {
        let mut doc = Document::new("old".to_string(), 0);
        let change = |range, text: &str| TextDocumentContentChangeEvent {
            range,
            range_length: None,
            text: text.to_string(),
        };
        doc.apply_changes(
            vec![
                change(None, "new"),
                change(
                    Some(Range::new(Position::new(0, 3), Position::new(0, 3))),
                    "er",
                ),
            ],
            1,
        );
        assert_eq!(doc.text(), "newer");
    }
}
