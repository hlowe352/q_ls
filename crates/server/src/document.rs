use q_parser::{Parse, SyntaxToken, TextRange, TextSize};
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

    /// The editor range of the byte range `range`.
    pub fn range_of(&self, range: TextRange) -> Range {
        let [start, end] = [range.start(), range.end()].map(|o| self.position_of(o.into()));
        Range::new(start, end)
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

    /// A change: its range as `[start line, start character, end line, end
    /// character]` in UTF-16 units, or `None` for the whole text, and its
    /// replacement.
    type Change = (Option<[u32; 4]>, &'static str);

    /// Text, then changes sent in one `didChange`, then the resulting text.
    const CASES: &[(&str, &[Change], &str)] = &[
        ("a:1", &[(Some([0, 2, 0, 3]), "22")], "a:22"),
        ("a:1\nb:2", &[(Some([0, 3, 1, 3]), "")], "a:1"),
        // Each change applies to the text the previous one left.
        (
            "ab",
            &[(Some([0, 0, 0, 0]), "x"), (Some([0, 1, 0, 2]), "")],
            "xb",
        ),
        ("old", &[(None, "new"), (Some([0, 3, 0, 3]), "er")], "newer"),
        // Columns count UTF-16 units: `é` is one, `🦀` two. A position
        // inside `🦀` moves to its end.
        ("\"é🦀\"", &[(Some([0, 1, 0, 4]), "")], "\"\""),
        ("🦀", &[(Some([0, 1, 0, 2]), "x")], "🦀x"),
        // A reversed range covers the same span, as in
        // vscode-languageserver-textdocument.
        ("abc", &[(Some([0, 2, 0, 1]), "x")], "axc"),
        ("a\nb", &[(Some([1, 1, 0, 0]), "")], ""),
        // Positions past the end of a line or of the text clamp to it; the
        // end of a line is before its `\r\n`.
        ("a\r\nb", &[(Some([0, 9, 1, 0]), "")], "ab"),
        // A lone `\r` ends a line too (LSP), though q reads it as text.
        ("a\rb", &[(Some([1, 0, 1, 1]), "x")], "a\rx"),
        ("ab", &[(Some([0, 9, 9, 9]), "c")], "abc"),
    ];

    #[test]
    fn apply_changes() {
        for &(text, changes, want) in CASES {
            let mut doc = Document::new(text.to_string(), 0);
            let events = changes
                .iter()
                .map(|&(range, new)| TextDocumentContentChangeEvent {
                    range: range.map(|[sl, sc, el, ec]| {
                        Range::new(Position::new(sl, sc), Position::new(el, ec))
                    }),
                    range_length: None,
                    text: new.to_string(),
                })
                .collect();
            doc.apply_changes(events, 1);
            assert_eq!(doc.text(), want, "{text:?} with {changes:?}");
        }
    }
}
