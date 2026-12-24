//! The parser's cursor over the tokens, which the grammar rules drive.
//! Rules open and close nodes with markers, recorded as [`Event`]s, and
//! report [`ParseError`]s.

use smol_str::SmolStr;

use crate::lex::{LexedToken, indents, lex};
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
        let height = p.open.pop().expect("an open marker has a height") + 1;
        if let Some(parent) = p.open.last_mut() {
            *parent = (*parent).max(height);
        }
        CompletedMarker {
            pos: self.pos,
            height,
        }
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
    /// How deep the node's subtree goes: 1 for a node of tokens only.
    height: usize,
}

impl CompletedMarker {
    /// How deep the node's subtree goes ([`Parser::fits`]).
    #[must_use]
    pub fn height(&self) -> usize {
        self.height
    }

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
        p.open.push(self.height);
        Marker::new(new_pos)
    }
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

/// The deepest q nests brackets: q 5.0 signals at the 101st opener.
pub const MAX_DEPTH: usize = 100;

/// How deep q-ls nests an expression: a bound of its own, as q has none it
/// signals (it reads `f` then `[1]` 100,000 times, and crashes on a long
/// enough `a+a+…`). Every pass over the tree, rowan's included, recurses
/// on its depth, and rowan's node cache rehashes whole subtrees, so a
/// deep chain would overflow a thread's stack and take quadratic time.
///
/// A term starts only where it fits; the nodes an atom opens before its
/// first term (`([k:…]…)` opens four) can take a tree a few levels past.
pub const MAX_NESTING: usize = 1_000;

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
    /// Whether this is a `k)` line, where only the words k reserves are
    /// verbs.
    pub(crate) in_k: bool,
    /// The closers the open brackets, parentheses and braces expect,
    /// innermost last ([`Parser::enclose`]).
    closing: Vec<SyntaxKind>,
    /// By rank: the next token after it that starts a column-0 line, which
    /// starts a new statement ([`Parser::fence`]).
    next_line: Vec<usize>,
    /// Rank of the current statement's first token ([`Parser::next_statement`]).
    stmt_start: usize,
    /// The fence that last cut off open brackets, and their closers,
    /// innermost first: on the fence's line they close nothing, so they
    /// are skipped without another error ([`Parser::eat_cut_closer`]).
    cut_fence: Option<usize>,
    cut: Vec<SyntaxKind>,
    /// Whether the current statement went past [`MAX_NESTING`]
    /// ([`Parser::cut_nesting`]); [`Parser::next_statement`] clears it.
    nesting_cut: bool,
    /// For each open marker, outermost first, the height of its tallest
    /// child so far ([`Parser::fits`]).
    open: Vec<usize>,
}

impl Parser {
    /// Lex `source` and apply the token-stream fix-ups q's grammar needs.
    #[must_use]
    pub fn new(source: &str) -> Self {
        let tokens = lex(source);

        let nt: Vec<usize> = (0..tokens.len())
            .filter(|&i| !tokens[i].kind.is_trivia())
            .collect();
        // By rank, the next token that starts a column-0 line. q's
        // continuation rule: a line starting with a blank continues the
        // statement; one starting in column 0 starts a new one. A comment
        // line, or a block comment, between is no line of its own.
        let mut next_line = vec![nt.len(); nt.len() + 1];
        for r in (1..nt.len()).rev() {
            let run_start = nt[r - 1] + 1;
            let line_start = tokens[run_start..nt[r]]
                .iter()
                .rposition(|t| t.kind == SyntaxKind::Newline)
                .is_some_and(|n| !indents(&tokens[run_start + n + 1]));
            next_line[r - 1] = if line_start { r } else { next_line[r] };
        }
        Self {
            tokens,
            pos: 0,
            nt,
            nt_cursor: 0,
            events: Vec::new(),
            errors: Vec::new(),
            qsql_stop: QsqlStop::No,
            qsql_comma_stop: false,
            in_k: false,
            closing: Vec::new(),
            next_line,
            stmt_start: 0,
            cut_fence: None,
            cut: Vec::new(),
            open: Vec::new(),
            nesting_cut: false,
        }
    }

    /// Open a new marker at the current position.
    pub fn start(&mut self) -> Marker {
        let pos = self.events.len();
        self.events.push(Event::Placeholder);
        self.open.push(0);
        Marker::new(pos)
    }

    /// Index into `tokens` of the `n`-th non-trivia token from here, short
    /// of the [fence](Self::fence).
    fn non_trivia_idx(&self, n: usize) -> Option<usize> {
        let rank = self.nt_cursor + n;
        if rank >= self.fence() {
            return None;
        }
        self.nt.get(rank).copied()
    }

    /// Rank of the first token the current statement can't reach: the next
    /// column-0 line, which starts a new statement even inside an open
    /// bracket or query (`f:{a` then `}` is `'{`). Past it the parser sees
    /// the end of the text, and only [`Self::next_statement`] moves on.
    fn fence(&self) -> usize {
        self.next_line[self.stmt_start]
    }

    /// Is the cursor at the [fence](Self::fence), with text past it?
    fn fenced(&self) -> bool {
        self.nt_cursor < self.nt.len() && self.nt_cursor >= self.fence()
    }

    /// Start the next top-level statement at the cursor, past the fence.
    pub fn next_statement(&mut self) {
        self.stmt_start = self.nt_cursor;
        self.nesting_cut = false;
        if self.next_line[self.nt_cursor.saturating_sub(1)] == self.nt_cursor
            && self.cut_fence != Some(self.nt_cursor)
        {
            self.cut.clear();
        }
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

    /// Emit leading trivia tokens, advancing past them.
    pub fn eat_trivia(&mut self) {
        while self.pos < self.tokens.len() && self.tokens[self.pos].kind.is_trivia() {
            self.push_token(None);
        }
    }

    /// Emit leading trivia then consume one non-trivia token. Never at the
    /// [fence](Self::fence): callers bump a token they have seen.
    pub fn bump(&mut self) {
        debug_assert!(!self.fenced(), "bump at the fence");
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

    /// Parse a bracketed construct: consume the opener at the cursor (`(`,
    /// `[` or `{`), run `f` for what it holds, then consume its closer. A
    /// closer closes the innermost open construct that expects it.
    ///
    /// q nests brackets at most [`MAX_DEPTH`] deep, counting every kind
    /// and an empty `[]` too, and signals at the first opener past it. That
    /// bracket is skipped to its closer, as an error node, without `f`, so
    /// nesting can't overflow the parser's stack: `None`.
    ///
    /// Without its closer, the error consumes the token there, unless it is
    /// one an open construct expects ([`Self::at_closing`]). At a fence
    /// the bracket never closes: q signals at the innermost opener the
    /// fence cuts off, once, and that line's matching closers are skipped
    /// ([`Self::eat_cut_closer`]).
    pub fn enclose<T>(&mut self, f: impl FnOnce(&mut Self) -> T) -> Option<T> {
        let opener = self.nt_cursor;
        if self.closing.len() == MAX_DEPTH {
            let message = format!("q nests brackets at most {MAX_DEPTH} deep");
            self.error_tokens(message, opener..opener + 1);
            self.skip_reported_bracket();
            return None;
        }
        let closer = match self.current() {
            Some(SyntaxKind::LParen) => SyntaxKind::RParen,
            Some(SyntaxKind::LBracket) => SyntaxKind::RBracket,
            _ => SyntaxKind::RBrace,
        };
        self.bump();
        self.closing.push(closer);
        let out = f(self);
        if !self.eat(closer) {
            self.unclosed(closer, opener);
        }
        self.closing.pop();
        Some(out)
    }

    /// [Skip](Self::skip_bracket) the bracket at the cursor, inside a
    /// region an error already covers. Where a fence cuts it off, that
    /// error is the one signal: the brackets around it don't report the
    /// fence again, and the closers on its line are skipped
    /// ([`Self::eat_cut_closer`]).
    pub fn skip_reported_bracket(&mut self) {
        let open = self.skip_bracket();
        if self.fenced() {
            self.cut_fence = Some(self.nt_cursor);
            self.cut = open.into_iter().rev().collect();
        }
    }

    /// Consume the bracket at the cursor through its closer, as an error
    /// node, by matching openers and closers rather than parsing. Returns
    /// the closers still expected where it stopped short, innermost last.
    fn skip_bracket(&mut self) -> Vec<SyntaxKind> {
        let m = self.start();
        let mut open = Vec::new();
        while let Some(kind) = self.current() {
            match kind {
                SyntaxKind::LParen => open.push(SyntaxKind::RParen),
                SyntaxKind::LBracket => open.push(SyntaxKind::RBracket),
                SyntaxKind::LBrace => open.push(SyntaxKind::RBrace),
                SyntaxKind::RParen | SyntaxKind::RBracket | SyntaxKind::RBrace => {
                    open.pop();
                }
                _ => {}
            }
            self.bump();
            if open.is_empty() {
                break;
            }
        }
        m.complete(self, SyntaxKind::Error);
        open
    }

    fn unclosed(&mut self, closer: SyntaxKind, opener: usize) {
        if self.fenced() {
            let fence = self.nt_cursor;
            if self.cut_fence != Some(fence) {
                let text = &self.tokens[self.nt[opener]].text;
                let message = format!(
                    "a column-0 line starts a new statement, so this `{text}` never closes"
                );
                self.error_tokens(message, opener..opener + 1);
                self.cut_fence = Some(fence);
                self.cut.clear();
            }
            self.cut.push(closer);
            return;
        }
        let message = format!("expected {closer:?}");
        if self.at_closing() {
            self.error_since(message, self.token_index());
        } else {
            self.error(message);
        }
    }

    /// Skip a closer of a bracket the fence cut off, as an error token with
    /// no error of its own: q never reads it (`f:{[x]`, ` x`, `}`).
    pub fn eat_cut_closer(&mut self) -> bool {
        let at = self.cut.first().is_some_and(|&k| self.at(k));
        if at {
            self.cut.remove(0);
            self.eat_trivia();
            self.push_token(Some(SyntaxKind::Error));
            self.nt_cursor += 1;
        }
        at
    }

    /// Is the current token a closer an open construct expects? A construct
    /// stops there, so a missing `]` in `{f[a}` leaves the `}` to the lambda.
    #[must_use]
    pub fn at_closing(&self) -> bool {
        self.current().is_some_and(|k| self.closing.contains(&k))
    }

    /// Run `f`, dropping the errors it reports.
    pub fn without_errors(&mut self, f: impl FnOnce(&mut Self)) {
        let reported = self.errors.len();
        f(self);
        self.errors.truncate(reported);
    }

    /// Record an error spanning the current token and emit that token as
    /// [`SyntaxKind::Error`] so the tree stays lossless.
    pub fn error(&mut self, message: String) {
        debug_assert!(!self.fenced(), "an error token at the fence");
        let start = self.nt_cursor;
        self.eat_trivia();
        if self.pos < self.tokens.len() {
            self.push_token(Some(SyntaxKind::Error));
            self.nt_cursor += 1;
        }
        self.error_since(message, start);
    }

    /// Can a node of `height` start here and nest at most [`MAX_NESTING`]
    /// deep, under the markers open now? Never, once the statement is
    /// [cut](Self::cut_nesting).
    #[must_use]
    pub fn fits(&self, height: usize) -> bool {
        !self.nesting_cut && self.open.len() + height <= MAX_NESTING
    }

    /// The statement went past [`MAX_NESTING`] at the tokens since
    /// `token_index`: the rest of it doesn't [fit](Self::fits), under one
    /// error.
    pub fn cut_nesting(&mut self, token_index: usize) {
        if !std::mem::replace(&mut self.nesting_cut, true) {
            let message = format!("q-ls nests an expression at most {MAX_NESTING} deep");
            self.error_since(message, token_index);
        }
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
