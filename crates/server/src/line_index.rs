//! Byte-offset ↔ LSP Position conversion.
//!
//! LSP Position uses UTF-16 code units for `character`. We keep the source as
//! UTF-8, and record where each character that is not ASCII sits, so a
//! column converts by its line's non-ASCII characters alone, never walking
//! the text: on an ASCII run, a byte is a code unit.
//!
//! Line endings: `\n`, `\r\n` and a lone `\r` each end a line, as the LSP
//! spec says, so positions agree with editors such as VS Code. (q itself
//! treats a lone `\r` as text; the parser keeps that view.)

use tower_lsp_server::ls_types::Position;

/// Line-start byte offsets, the non-ASCII characters, and the total length.
/// `starts[i]` is the byte offset of the first character on line `i`.
pub struct LineIndex {
    starts: Vec<u32>,
    /// Each non-ASCII character's byte offset and UTF-8 length, in order.
    wide: Vec<(u32, u32)>,
    len: u32,
}

impl LineIndex {
    // Offsets fit in `u32`, as in the syntax tree (`TextSize`).
    #[allow(clippy::cast_possible_truncation)]
    pub fn new(text: &str) -> Self {
        let mut starts = Vec::with_capacity(text.len() / 40 + 1);
        starts.push(0);
        let bytes = text.as_bytes();
        for (i, &b) in bytes.iter().enumerate() {
            if b == b'\n' || (b == b'\r' && bytes.get(i + 1) != Some(&b'\n')) {
                starts.push((i + 1) as u32);
            }
        }
        let wide = text
            .char_indices()
            .filter(|(_, c)| !c.is_ascii())
            .map(|(i, c)| (i as u32, c.len_utf8() as u32))
            .collect();
        Self {
            starts,
            wide,
            len: text.len() as u32,
        }
    }

    /// The non-ASCII characters in the bytes `from..to`, with each one's
    /// UTF-8 and UTF-16 lengths: two units exactly for a 4-byte character,
    /// a character outside the Basic Multilingual Plane.
    fn wide_in(&self, from: usize, to: usize) -> impl Iterator<Item = (usize, usize, usize)> + '_ {
        let first = self.wide.partition_point(|&(at, _)| (at as usize) < from);
        self.wide[first..]
            .iter()
            .take_while(move |&&(at, _)| (at as usize) < to)
            .map(|&(at, len)| (at as usize, len as usize, if len == 4 { 2 } else { 1 }))
    }

    /// Convert an LSP Position (UTF-16) to a UTF-8 byte offset, clamping to
    /// the end of the document if out of range.
    pub fn offset(&self, text: &str, pos: Position) -> usize {
        let line = pos.line as usize;
        if line >= self.starts.len() {
            return self.len as usize;
        }
        let line_start = self.starts[line] as usize;
        let line_end = self
            .starts
            .get(line + 1)
            .map_or(self.len as usize, |&n| n as usize);
        // Trim the line terminator: `\n`, `\r\n` or `\r`.
        let line_text = &text[line_start..line_end];
        let line_text = line_text.strip_suffix('\n').unwrap_or(line_text);
        let line_text = line_text.strip_suffix('\r').unwrap_or(line_text);
        let line_end = line_start + line_text.len();

        // The byte offset of UTF-16 column `target`: past each wide
        // character before it, a byte is a unit. A column inside one moves
        // to its end.
        let target = pos.character as usize;
        let mut offset = line_start + target;
        for (at, utf8, utf16) in self.wide_in(line_start, line_end) {
            if offset <= at {
                break;
            }
            if offset < at + utf16 {
                return at + utf8;
            }
            offset += utf8 - utf16;
        }
        // Past end of line — clamp to line end (excluding newline).
        offset.min(line_end)
    }

    /// Convert a UTF-8 byte offset to an LSP Position (UTF-16).
    // Offsets, and so line and column numbers, fit in `u32` (`new`).
    #[allow(clippy::cast_possible_truncation)]
    pub fn position(&self, offset: usize) -> Position {
        let offset = offset.min(self.len as usize);
        // Binary search: find the largest line whose start ≤ offset.
        let line = match self.starts.binary_search(&(offset as u32)) {
            Ok(i) => i,
            Err(i) => i - 1,
        };
        let line_start = self.starts[line] as usize;
        let narrower: usize = self
            .wide_in(line_start, offset)
            .map(|(_, utf8, utf16)| utf8 - utf16)
            .sum();
        Position::new(line as u32, (offset - line_start - narrower) as u32)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ascii_round_trip() {
        for text in ["abc\ndef\nghi", "a\r", "a\rb", "a\r\rb\r"] {
            let li = LineIndex::new(text);
            for off in 0..=text.len() {
                let pos = li.position(off);
                let back = li.offset(text, pos);
                assert_eq!(back, off, "{text:?}: offset {off} round-trip via {pos:?}");
            }
        }
    }

    #[test]
    fn utf8_multibyte_uses_utf16_columns() {
        // "é" = 2 bytes UTF-8, 1 UTF-16 unit.
        let text = "café\nx";
        let li = LineIndex::new(text);
        // After "caf" + "é" -> column 4 (UTF-16), byte offset 5.
        let end_of_line0 = li.position(5);
        assert_eq!(end_of_line0, Position::new(0, 4));
        let off = li.offset(text, Position::new(0, 4));
        assert_eq!(off, 5);
    }

    /// Each line converts by its own text: an ASCII line by bytes, one
    /// holding other characters by UTF-16 units, in either order.
    #[test]
    fn ascii_and_other_lines_mix() {
        let text = "ab\ncafé\r\ncd";
        let li = LineIndex::new(text);
        for (offset, pos) in [(1, (0, 1)), (8, (1, 4)), (11, (2, 1))] {
            assert_eq!(li.position(offset), Position::new(pos.0, pos.1));
            assert_eq!(li.offset(text, Position::new(pos.0, pos.1)), offset);
        }
        assert_eq!(li.offset(text, Position::new(2, 9)), text.len());
        // Past the end of a line holding a wide character; a lone `\r`.
        assert_eq!(li.offset(text, Position::new(1, 99)), 8);
        let text = "é\rab";
        let li = LineIndex::new(text);
        assert_eq!(li.position(4), Position::new(1, 1));
        assert_eq!(li.offset(text, Position::new(1, 1)), 4);
    }

    #[test]
    fn supplementary_plane_is_two_utf16_units() {
        // 🦀 = U+1F980, 4 bytes UTF-8, 2 UTF-16 units.
        let text = "🦀x";
        let li = LineIndex::new(text);
        // Position after the crab is column 2 in UTF-16, byte 4.
        assert_eq!(li.position(4), Position::new(0, 2));
        assert_eq!(li.offset(text, Position::new(0, 2)), 4);
        // A position inside the crab (column 1) moves to its end.
        assert_eq!(li.offset(text, Position::new(0, 1)), 4);
    }

    #[test]
    fn crlf_line_endings() {
        let text = "abc\r\ndef";
        let li = LineIndex::new(text);
        // End of line 0 (before CR) is column 3.
        assert_eq!(li.position(3), Position::new(0, 3));
        // Start of line 1 is byte 5 (after \r\n).
        assert_eq!(li.offset(text, Position::new(1, 0)), 5);
        assert_eq!(li.position(5), Position::new(1, 0));
    }

    #[test]
    fn lone_cr_ends_a_line() {
        let text = "ab\rcd\r\r\ne";
        let li = LineIndex::new(text);
        assert_eq!(li.position(3), Position::new(1, 0));
        assert_eq!(li.offset(text, Position::new(1, 0)), 3);
        // Line 2 is empty: `\r\n` ends it.
        assert_eq!(li.offset(text, Position::new(2, 9)), 6);
        assert_eq!(li.position(8), Position::new(3, 0));
    }

    #[test]
    fn out_of_range_clamps() {
        let text = "ab\ncd";
        let li = LineIndex::new(text);
        // Line past end → clamps to text length.
        assert_eq!(li.offset(text, Position::new(99, 0)), text.len());
        // Column past end of line → clamps to end of that line.
        assert_eq!(li.offset(text, Position::new(0, 99)), 2);
    }

    #[test]
    fn empty_text() {
        let text = "";
        let li = LineIndex::new(text);
        assert_eq!(li.offset(text, Position::new(0, 0)), 0);
        assert_eq!(li.position(0), Position::new(0, 0));
    }
}
