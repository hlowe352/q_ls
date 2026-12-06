use logos::Logos;
use smol_str::SmolStr;

use crate::grammar::expressions::{is_bit_literal, is_literal, is_scalar_literal};
use crate::syntax_kind::{SyntaxKind, SyntaxNode, SyntaxToken};

#[derive(Debug, Clone)]
pub struct ParseError {
    pub message: String,
    pub offset: usize,
    pub len: usize,
}

impl ParseError {
    /// An error covering `token`.
    pub(crate) fn at(token: &SyntaxToken, message: impl Into<String>) -> Self {
        let range = token.text_range();
        Self {
            message: message.into(),
            offset: range.start().into(),
            len: range.len().into(),
        }
    }

    /// An error covering `node`, from its first non-trivia token to its end.
    pub(crate) fn covering(node: &SyntaxNode, message: impl Into<String>) -> Self {
        let range = node.text_range();
        let start = crate::first_token(node)
            .map_or(range, |t| t.text_range())
            .start();
        Self {
            message: message.into(),
            offset: start.into(),
            len: (range.end() - start).into(),
        }
    }
}

/// Parser output, converted to a tree by [`crate::sink::build`].
#[derive(Debug, Clone)]
pub enum Event {
    /// Open a node. `forward_parent` is the relative index of a later
    /// `Start` that must wrap this one (set by [`CompletedMarker::precede`]).
    Start {
        kind: SyntaxKind,
        forward_parent: Option<usize>,
    },
    Token {
        kind: SyntaxKind,
        text: SmolStr,
    },
    Finish,
    /// Not-yet-completed marker, or a parent opened via `forward_parent`; emits nothing.
    Placeholder,
}

/// Post-lex token, with skipped whitespace re-inserted.
#[derive(Debug, Clone)]
struct LexedToken {
    kind: SyntaxKind,
    text: SmolStr,
}

impl LexedToken {
    fn new(kind: SyntaxKind, text: &str) -> Self {
        Self {
            kind,
            text: SmolStr::new(text),
        }
    }
}

/// An open marker returned by [`Parser::start`]. Must be closed with
/// [`Marker::complete`].
pub struct Marker {
    pos: usize,
    /// Drop bomb: catches markers that are silently forgotten.
    completed: bool,
}

impl Marker {
    fn new(pos: usize) -> Self {
        Self {
            pos,
            completed: false,
        }
    }

    /// Close the marker, turning the events since `start()` into a node of
    /// `kind`. The result can be wrapped later via [`CompletedMarker::precede`].
    pub fn complete(mut self, p: &mut Parser, kind: SyntaxKind) -> CompletedMarker {
        self.completed = true;
        let slot = &mut p.events[self.pos];
        assert!(
            matches!(slot, Event::Placeholder),
            "marker position must point to a Placeholder"
        );
        *slot = Event::Start {
            kind,
            forward_parent: None,
        };
        p.events.push(Event::Finish);
        CompletedMarker { pos: self.pos }
    }
}

impl Drop for Marker {
    fn drop(&mut self) {
        assert!(self.completed, "Marker dropped without being completed");
    }
}

/// A closed marker. Can be re-opened as a parent node via [`Self::precede`].
pub struct CompletedMarker {
    pos: usize,
}

impl CompletedMarker {
    /// Wrap this completed node inside a new parent. Pushes a Placeholder
    /// for the parent and links this node's `Start` to it via
    /// `forward_parent` so the sink opens the parent first.
    pub fn precede(self, p: &mut Parser) -> Marker {
        let new_pos = p.events.len();
        p.events.push(Event::Placeholder);
        match &mut p.events[self.pos] {
            Event::Start { forward_parent, .. } => *forward_parent = Some(new_pos - self.pos),
            _ => unreachable!("CompletedMarker must point to a Start event"),
        }
        Marker::new(new_pos)
    }
}

/// The kind of a clock word, sign and all, as q types it: its clock reader's
/// type ([`q_lexer::clock`]), or an error where no reader reads it
/// (`12:30b`). Whether q reads its text depends on where it stands, so the
/// parser checks that (`100:30:45t` alone is an error, but `100:30:45t 0N`
/// a time vector).
fn clock_kind(word: &str) -> SyntaxKind {
    use q_lexer::clock::Reader;
    match Reader::of_word(word) {
        Some((reader, _)) => match reader {
            Reader::Minute => SyntaxKind::Minute,
            Reader::Second => SyntaxKind::Second,
            Reader::Time => SyntaxKind::Time,
            Reader::Timespan => SyntaxKind::Timespan,
        },
        _ => SyntaxKind::Error,
    }
}

/// Lex `source`, re-inserting the whitespace logos skips. Comments, DSL
/// lines and system commands depend on line context the lexer can't see, so
/// they are recognised here, before the text they cover is lexed:
/// - a column-0 `/` line opens a block comment closed by a column-0 `\` line;
/// - outside one, a column-0 `\` line ends the script;
/// - a `/` at line start or after whitespace comments to end of line;
/// - `k)` / `p)` at line start make the rest of the line a `DslLine`;
/// - any other column-0 `\` line is a system command (`\l f.q`, `\:`,
///   `\\x`), or exit if it is `\\` alone or before a blank; a `\` elsewhere
///   is the scan adverb (`x+\y`, `x+ \y`), or with `:` each-left;
/// - a `-` is a number's sign unless it follows a noun; a boolean or byte
///   takes it the same way, but never takes a sign (an error);
/// - a clock word takes the kind q types it as ([`clock_kind`]).
fn lex(source: &str) -> Vec<LexedToken> {
    let mut tokens = Vec::new();
    let mut lexer = q_lexer::Token::lexer(source);
    loop {
        let pos = lexer.span().end;
        let rest = source[pos..].trim_start_matches([' ', '\t']);
        let start = source.len() - rest.len();
        if start > pos {
            tokens.push(LexedToken::new(SyntaxKind::Whitespace, &source[pos..start]));
        }
        let line = &rest[..rest.find(['\r', '\n']).unwrap_or(rest.len())];
        let line_start = pos == 0 || source[..pos].ends_with('\n');
        let col0 = line_start && start == pos;
        let special = if col0 && line.trim_end() == "/" {
            Some((SyntaxKind::CommentBlock, block_comment_len(rest)))
        } else if col0 && line.trim_end() == "\\" {
            Some((SyntaxKind::CommentBlock, rest.len()))
        } else if col0 && rest.starts_with('\\') {
            let kind = if line.split([' ', '\t']).next() == Some("\\\\") {
                SyntaxKind::Exit
            } else {
                SyntaxKind::SystemCmd
            };
            Some((kind, line.len()))
        } else if rest.starts_with('/') && (line_start || start > pos) {
            Some((SyntaxKind::LineComment, line.len()))
        } else if line_start && (rest.starts_with("k)") || rest.starts_with("p)")) {
            Some((SyntaxKind::DslLine, line.len()))
        } else if !col0 && rest.starts_with('\\') && !rest.starts_with("\\:") {
            Some((SyntaxKind::Backslash, 1))
        } else {
            None
        };
        if let Some((kind, len)) = special {
            tokens.push(LexedToken::new(kind, &rest[..len]));
            lexer.bump(start - pos + len);
        } else if let Some(result) = lexer.next() {
            let kind = result.map_or(SyntaxKind::Error, SyntaxKind::from_token);
            let span = lexer.span();
            // `-` right before a number or time is its sign unless it follows
            // a noun (`x-1`, `f[a]-1` subtract; `x -1`, `x*-1` are literals).
            let text = &source[span.clone()];
            let sign =
                (is_scalar_literal(kind) || is_bit_literal(kind) || kind == SyntaxKind::Clock)
                    && tokens.last().is_some_and(|t| t.kind == SyntaxKind::Minus)
                    && !tokens
                        .iter()
                        .rev()
                        .nth(1)
                        .is_some_and(|t| ends_noun(t.kind));
            if sign {
                tokens.pop();
            }
            // q reads `-0N` as no literal, and `-0n` as the timespan `-0`,
            // which takes no type letter: `-0Nd`, `-0Ng` and `-0nh` are
            // errors. It signs a date infinity (`-0Wd`) but no written date
            // (`-2020.01.01`, one bad literal; `-2020.01m` is a month). A
            // char reads its word as text, sign and all (`-0Nc`). A boolean
            // or byte takes no sign (`x -1b`, `-0x01`).
            let kind = match text {
                _ if kind == SyntaxKind::Clock => {
                    clock_kind(&source[span.start - usize::from(sign)..span.end])
                }
                _ if kind == SyntaxKind::NumChar => kind,
                _ if sign && is_bit_literal(kind) => SyntaxKind::Error,
                t if sign && t.starts_with("0N") => SyntaxKind::Error,
                "0n" if sign => SyntaxKind::Timespan,
                t if sign && t.starts_with("0n") => SyntaxKind::Error,
                t if sign && kind == SyntaxKind::Date && t.contains('.') => SyntaxKind::Error,
                _ => kind,
            };
            tokens.push(LexedToken::new(
                kind,
                &source[span.start - usize::from(sign)..span.end],
            ));
        } else {
            return tokens;
        }
    }
}

/// Length of the block comment opening `rest`: through the first later line
/// that is exactly `\` in column 0 (trailing whitespace allowed), else all.
fn block_comment_len(rest: &str) -> usize {
    let mut len = 0;
    for (i, line) in rest.split_inclusive('\n').enumerate() {
        if i > 0 && line.trim_end() == "\\" {
            return len + line.trim_end_matches(['\r', '\n']).len();
        }
        len += line.len();
    }
    rest.len()
}

/// Can a token end a noun (so a following `-` is subtraction)?
fn ends_noun(kind: SyntaxKind) -> bool {
    is_literal(kind)
        || matches!(
            kind,
            SyntaxKind::Ident
                | SyntaxKind::DottedIdent
                | SyntaxKind::FileSymbol
                | SyntaxKind::RParen
                | SyntaxKind::RBracket
                | SyntaxKind::RBrace
        )
}

/// Where juxtaposition stops in qSQL (see [`Parser::qsql_stop`]).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum QsqlStop {
    /// Nowhere special.
    No,
    /// Before `where`: a `from` clause, where `by` and `from` are names
    /// (`select from t by a` selects from `t by a`).
    Where,
    /// Before `from`, `by` and `where`: a clause of a query in a column
    /// list (an error), which still ends at the list's end.
    Keywords,
    /// Before `from` and `by`: a `where` clause, where `where` is still the
    /// function (`select from t where b by c` applies the query to `by c`).
    FromBy,
    /// Before `from` and `by`: a column or `by` list, where a query needs
    /// parentheses (q ends the list at the query's own `from`), and
    /// `where` is still the function (`select a where b from t` selects
    /// `a where b`).
    Columns,
}

pub struct Parser {
    tokens: Vec<LexedToken>,
    pos: usize,
    /// Indices into `tokens` of every non-trivia token, so lookahead is O(1).
    nt: Vec<usize>,
    /// Rank in `nt` of the next non-trivia token at or after `pos`.
    nt_cursor: usize,
    pub(crate) events: Vec<Event>,
    errors: Vec<ParseError>,
    /// Where juxtaposition stops, so qSQL clause boundaries are respected.
    pub(crate) qsql_stop: QsqlStop,
    /// When `true`, comma is a separator rather than the join dyad (qSQL
    /// column lists and where clauses).
    pub(crate) qsql_comma_stop: bool,
    /// The closers the open brackets, parentheses and braces expect,
    /// innermost last ([`Parser::enclose`]).
    closing: Vec<SyntaxKind>,
}

impl Parser {
    /// Lex `source` and apply the token-stream fix-ups q's grammar needs.
    #[must_use]
    pub fn new(source: &str) -> Self {
        let tokens = lex(source);

        let nt = (0..tokens.len())
            .filter(|&i| !tokens[i].kind.is_trivia())
            .collect();
        Self {
            tokens,
            pos: 0,
            nt,
            nt_cursor: 0,
            events: Vec::new(),
            errors: Vec::new(),
            qsql_stop: QsqlStop::No,
            qsql_comma_stop: false,
            closing: Vec::new(),
        }
    }

    /// Open a new marker at the current position.
    pub fn start(&mut self) -> Marker {
        let pos = self.events.len();
        self.events.push(Event::Placeholder);
        Marker::new(pos)
    }

    /// Index into `tokens` of the `n`-th non-trivia token from here.
    fn non_trivia_idx(&self, n: usize) -> Option<usize> {
        self.nt.get(self.nt_cursor + n).copied()
    }

    /// Is there a newline between the current non-trivia token and the next?
    /// Used to decide whether adjacent literals belong to the same vector.
    #[must_use]
    pub fn has_newline_after_current(&self) -> bool {
        let Some(cur) = self.non_trivia_idx(0) else {
            return false;
        };
        let next = self.non_trivia_idx(1).unwrap_or(self.tokens.len());
        self.tokens[cur + 1..next]
            .iter()
            .any(|t| t.kind == SyntaxKind::Newline)
    }

    /// Does the next non-trivia token follow the current one with nothing
    /// between them?
    #[must_use]
    pub fn next_is_adjacent(&self) -> bool {
        self.non_trivia_idx(0)
            .zip(self.non_trivia_idx(1))
            .is_some_and(|(cur, next)| next == cur + 1)
    }

    /// Current (non-trivia) token kind.
    #[must_use]
    pub fn current(&self) -> Option<SyntaxKind> {
        self.nth(0)
    }

    /// Kind of the `n`-th non-trivia token from here.
    #[must_use]
    pub fn nth(&self, n: usize) -> Option<SyntaxKind> {
        self.non_trivia_idx(n).map(|i| self.tokens[i].kind)
    }

    /// Text of the current (non-trivia) token.
    #[must_use]
    pub fn current_text(&self) -> Option<&str> {
        self.nth_text(0)
    }

    /// Text of the `n`th non-trivia token from the current one.
    #[must_use]
    pub fn nth_text(&self, n: usize) -> Option<&str> {
        self.non_trivia_idx(n).map(|i| self.tokens[i].text.as_str())
    }

    #[must_use]
    pub fn at(&self, kind: SyntaxKind) -> bool {
        self.current() == Some(kind)
    }

    #[must_use]
    pub fn at_end(&self) -> bool {
        self.current().is_none()
    }

    /// Does a statement-ending newline precede the next non-trivia token?
    ///
    /// q's continuation rule: a line starting with whitespace continues the
    /// previous statement; a non-blank line in column 0 starts a new one.
    #[must_use]
    pub fn has_preceding_newline(&self) -> bool {
        let last_newline = self.tokens[self.pos..]
            .iter()
            .take_while(|t| t.kind.is_trivia())
            .enumerate()
            .filter(|(_, t)| t.kind == SyntaxKind::Newline)
            .last()
            .map(|(n, _)| n);
        last_newline.is_some_and(|n| {
            self.tokens
                .get(self.pos + n + 1)
                .is_none_or(|t| t.kind != SyntaxKind::Whitespace)
        })
    }

    /// Emit leading trivia tokens, advancing past them.
    pub fn eat_trivia(&mut self) {
        while self.pos < self.tokens.len() && self.tokens[self.pos].kind.is_trivia() {
            self.push_token(None);
        }
    }

    /// Emit leading trivia then consume one non-trivia token.
    pub fn bump(&mut self) {
        self.eat_trivia();
        if self.pos < self.tokens.len() {
            self.push_token(None);
            self.nt_cursor += 1;
        }
    }

    /// Emit the token at `pos` (optionally re-kinded) and advance.
    fn push_token(&mut self, kind: Option<SyntaxKind>) {
        let tok = &self.tokens[self.pos];
        self.events.push(Event::Token {
            kind: kind.unwrap_or(tok.kind),
            text: tok.text.clone(),
        });
        self.pos += 1;
    }

    /// Consume the current token if it is `kind`.
    pub fn eat(&mut self, kind: SyntaxKind) -> bool {
        let at = self.at(kind);
        if at {
            self.bump();
        }
        at
    }

    /// Parse a construct that `closer` ends, with `closer` expected: a
    /// closer closes the innermost open construct that expects it.
    pub fn enclose<T>(&mut self, closer: SyntaxKind, f: impl FnOnce(&mut Self) -> T) -> T {
        self.closing.push(closer);
        let out = f(self);
        self.closing.pop();
        out
    }

    /// Is the current token a closer an open construct expects? A construct
    /// stops there, so a missing `]` in `{f[a}` leaves the `}` to the lambda.
    #[must_use]
    pub fn at_closing(&self) -> bool {
        self.current().is_some_and(|k| self.closing.contains(&k))
    }

    /// Consume `kind` or emit a parse error. The error consumes the token,
    /// unless it is one an open construct expects ([`Self::at_closing`]) or
    /// starts a new statement on a line of its own: `x:(1` then `g:1`.
    pub fn expect(&mut self, kind: SyntaxKind) {
        if self.eat(kind) {
            return;
        }
        let message = format!("expected {kind:?}");
        if self.at_closing() || self.has_preceding_newline() {
            self.error_since(message, self.token_index());
        } else {
            self.error(message);
        }
    }

    /// Record an error spanning the current token and emit that token as
    /// [`SyntaxKind::Error`] so the tree stays lossless.
    pub fn error(&mut self, message: String) {
        let start = self.nt_cursor;
        self.eat_trivia();
        if self.pos < self.tokens.len() {
            self.push_token(Some(SyntaxKind::Error));
            self.nt_cursor += 1;
        }
        self.error_since(message, start);
    }

    /// Rank of the next non-trivia token, for [`Self::error_since`].
    #[must_use]
    pub fn token_index(&self) -> usize {
        self.nt_cursor
    }

    /// Record an error spanning the tokens consumed since `token_index`
    /// (or the current token if none were), without consuming anything.
    pub fn error_since(&mut self, message: impl Into<String>, token_index: usize) {
        let end = self.nt_cursor.max(token_index + 1);
        self.error_tokens(message, token_index..end);
    }

    /// Record an error spanning the non-trivia tokens ranked `tokens`, a
    /// non-empty range.
    pub fn error_tokens(&mut self, message: impl Into<String>, tokens: std::ops::Range<usize>) {
        let offset = |i: usize| self.tokens[..i].iter().map(|t| t.text.len()).sum::<usize>();
        let (offset, len) = match self.nt.get(tokens.start) {
            None => (offset(self.tokens.len()), 0),
            Some(&first) => {
                let last = self.nt[tokens.end - 1];
                let start = offset(first);
                (start, offset(last) + self.tokens[last].text.len() - start)
            }
        };
        self.errors.push(ParseError {
            message: message.into(),
            offset,
            len,
        });
    }

    #[must_use]
    pub fn finish(self) -> (Vec<Event>, Vec<ParseError>) {
        (self.events, self.errors)
    }
}

#[cfg(test)]
mod tests {
    use crate::SyntaxKind as K;

    /// Clock words, sign and all, alone: the kind q gives each, or `Error`
    /// where q rejects it.
    #[rustfmt::skip]
    const CLOCKS: &[(&str, K)] = &[
        ("12::2", K::Error), // `.`s and `:`s follow any other char
        ("12:30:00.000", K::Time),
        ("12:30", K::Minute),
        ("12:30:45", K::Second),
        ("12:30:45.678", K::Time),
        ("12:30u", K::Minute),
        ("99:59", K::Minute),
        ("12:30:00t", K::Time),
        ("12:", K::Minute),
        ("325:", K::Minute),
        ("12:30:", K::Minute),
        ("12:30:45:", K::Second),
        ("12:30:45v:", K::Time), // a letter then `:` makes a time
        ("12:30:45u:", K::Time),
        ("12:30v", K::Second),
        ("12:30t", K::Time),
        ("12:v", K::Second),
        ("12:t", K::Time),
        ("123:45v", K::Second),
        ("12:30:45u", K::Minute),
        ("12:30:45:u", K::Minute),
        ("12:30:45:t", K::Time),
        ("12:30:45.678u", K::Minute),
        ("12:30:45.678v", K::Second),
        ("12:30:45.u", K::Minute),
        ("12:30:u", K::Minute),
        ("12:30:v", K::Error), // only `u` follows `12:30:`
        ("12:30:t", K::Error),
        ("12:30u:", K::Error),
        ("12:30:45.678t:", K::Error),
        ("12:30:45.678:u", K::Minute), // a fraction, then `:`, then a letter
        ("12:30:45.6:v", K::Second),
        ("12:30:45.:u", K::Minute),
        ("12:30:45.678:t", K::Time),
        ("12:30:45.6789:t", K::Time),
        ("12:30:45.6:t", K::Error), // ...`t` only after three digits
        ("12:30:45.6:", K::Error),
        ("12:00:00.", K::Second), // a fraction's digits set the type
        ("12:00:00.1", K::Time),
        ("12:00:00.1234", K::Time),
        ("12:00:00.12345", K::Timespan),
        ("12:00:00.123456789", K::Timespan),
        ("12:00:00.123456789:", K::Timespan),
        ("12:00:00.12345678:", K::Error),
        ("12:00:00.12345678u", K::Minute),
        ("123:30:45.", K::Time), // ...but a longer hour's is a time
        ("12:30:45.6t", K::Time),
        ("12:30:45.t", K::Time),
        ("12:30:45:v", K::Second),
        ("12:30:45t:", K::Time),
        ("12:30:45.123:", K::Time),
        ("12:30:45.12:", K::Error),
        ("12:30u:", K::Error),
        ("12:60", K::Error),
        ("10:x", K::Error),
        ("10:1", K::Error),
        ("12:5", K::Error),
        ("12:42:62346.123", K::Error),
        ("12:30e", K::Error),           // `e` is a type letter
        ("10:", K::Minute),
        ("12:30n", K::Timespan),         // `n` picks the timespan reader
        ("12:30:45.6:", K::Error),       // a fraction cut short, then more
        ("-12:30:45.678", K::Time),      // 13 characters, sign and all
        ("-12:30:45.6789", K::Timespan), // 14
        ("-999:45v", K::Error),          // 9:99:45
        ("12:30p", K::Error),            // a timestamp: not yet read
    ];

    #[test]
    fn clock_kinds() {
        for &(word, kind) in CLOCKS {
            let parse = crate::parse(word);
            let token = parse.syntax().first_token().expect(word);
            let got = if parse.errors.is_empty() {
                token.kind()
            } else {
                K::Error
            };
            assert_eq!(got, kind, "{word:?}: {:?}", parse.errors);
        }
    }
}
