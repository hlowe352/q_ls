//! The lines of a text.

use q_parser::{SyntaxToken, TextSize};

/// Where each line of a text starts.
pub(crate) struct Lines<'a> {
    text: &'a str,
    pub(crate) starts: Vec<usize>,
}

impl<'a> Lines<'a> {
    pub(crate) fn new(text: &'a str) -> Self {
        let breaks = text.match_indices('\n').map(|(i, _)| i + 1);
        Lines {
            text,
            starts: std::iter::once(0).chain(breaks).collect(),
        }
    }

    /// The line `token` starts on.
    pub(crate) fn of(&self, token: &SyntaxToken) -> usize {
        self.of_offset(token.text_range().start())
    }

    /// The line byte `at` is on.
    pub(crate) fn of_offset(&self, at: TextSize) -> usize {
        self.starts.partition_point(|&s| s <= usize::from(at)) - 1
    }

    /// Is `token` the first thing on line `line`, past its blanks?
    pub(crate) fn starts_with(&self, line: usize, token: &SyntaxToken) -> bool {
        self.starts[line] + self.indent(line) == usize::from(token.text_range().start())
    }

    /// How many blanks and tabs line `line` starts with.
    pub(crate) fn indent(&self, line: usize) -> usize {
        let rest = &self.text[self.starts[line]..];
        rest.len() - rest.trim_start_matches([' ', '\t']).len()
    }
}
