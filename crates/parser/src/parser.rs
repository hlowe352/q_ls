use logos::Logos;
use smol_str::SmolStr;

use crate::grammar::expressions::{is_literal, is_scalar_literal};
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

/// The kind of the number-like word `text`, lexed as `kind`, with its
/// `sign` if it has one (`word` is the text with the sign).
///
/// q reads `-0N` as no literal, and `-0n` as the timespan `-0`, which takes
/// no type letter: `-0Nd`, `-0Ng` and `-0nh` are errors. It signs a date
/// infinity (`-0Wd`) but no written date without its type letter
/// (`-2020.01.01`, one bad literal; `-2020.01.01d` is a date, `-2020.01m` a
/// month). A char or a symbol reads its word as text, sign and all
/// (`-0Nc`, `-1s`). Any other word takes no sign, and is one bad word with
/// it: a boolean or byte (`x -1b`, `-0x01`), a file verb (`x -0:`), or a
/// word that is no literal (`x -1a`, `x -9:`). A clock word takes the kind
/// q types it as ([`clock_kind`]), a time written as digits is an error
/// where q rejects it ([`rejects_digits`]), and a bad word q reads as text
/// in a char or symbol vector is a [`SyntaxKind::TextWord`] (`1a`).
fn word_kind(kind: SyntaxKind, text: &str, sign: bool, word: &str) -> SyntaxKind {
    let kind = match text {
        _ if kind == SyntaxKind::Clock => clock_kind(word),
        _ if matches!(kind, SyntaxKind::NumChar | SyntaxKind::NumSymbol) => kind,
        _ if sign && !is_scalar_literal(kind) => SyntaxKind::Error,
        t if sign && t.starts_with("0N") => SyntaxKind::Error,
        "0n" if sign => SyntaxKind::Timespan,
        t if sign && t.starts_with("0n") => SyntaxKind::Error,
        t if sign && kind == SyntaxKind::Date && t.contains('.') && !t.ends_with('d') => {
            SyntaxKind::Error
        }
        t if rejects_digits(kind, t) => SyntaxKind::Error,
        t if lacks_day(kind, t) => SyntaxKind::Error,
        _ => kind,
    };
    if kind == SyntaxKind::Error && q_lexer::is_text_word(word) {
        SyntaxKind::TextWord
    } else {
        kind
    }
}

/// Whether `word`, a date, timestamp, datetime or timespan written from a
/// date (`2020.02.30`, `2021.02.29D12:00`, `1708.01.01n`), names a day q's
/// calendar lacks: in year 0, past its month's end (with Gregorian leap
/// years: `2000.02.29` is a day, `1900.02.29` none), or, for a timestamp or
/// timespan, in a year outside 1709 to 2290 (its nanoseconds since
/// 2000.01.01 must fit).
fn lacks_day(kind: SyntaxKind, word: &str) -> bool {
    use SyntaxKind as K;
    // The lexer's dates are `yyyy.mm.dd`, then anything.
    let field = |range: std::ops::Range<usize>| word.get(range)?.parse::<u32>().ok();
    let date = || {
        let dotted = word.get(4..5) == Some(".") && word.get(7..8) == Some(".");
        dotted.then_some((field(0..4)?, field(5..7)?, field(8..10)?))
    };
    let dated = matches!(kind, K::Date | K::Timestamp | K::Datetime | K::Timespan);
    let Some((year, month, day)) = dated.then(date).flatten() else {
        return false;
    };
    let leap = year % 4 == 0 && (year % 100 != 0 || year % 400 == 0);
    let days = match month {
        2 if leap => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    };
    year == 0
        || day > days
        || (matches!(kind, K::Timestamp | K::Timespan) && !(1709..=2290).contains(&year))
}

/// Whether q rejects `word`, a time, timespan or timestamp written as
/// digits and a type letter (`1.60n` is fine, `2360t` is not;
/// [`q_lexer::clock::reads_digits`]).
fn rejects_digits(kind: SyntaxKind, word: &str) -> bool {
    let timed = matches!(
        kind,
        SyntaxKind::Time | SyntaxKind::Timespan | SyntaxKind::Timestamp
    );
    timed
        && word
            .strip_suffix(['t', 'n', 'p'])
            .is_some_and(|d| q_lexer::clock::reads_digits(d) == Some(false))
}

/// Whether `word` starts like a number: a digit, or `.` and a digit.
fn starts_number(word: &str) -> bool {
    let digits = word.strip_prefix('.').unwrap_or(word);
    digits.starts_with(|c: char| c.is_ascii_digit())
}

/// Whether the last token is a symbol.
fn after_symbol(tokens: &[LexedToken]) -> bool {
    tokens
        .last()
        .is_some_and(|t| matches!(t.kind, SyntaxKind::Symbol | SyntaxKind::FileSymbol))
}

/// Whether the last token is a blank: a `/` after one starts a comment.
fn after_blank(tokens: &[LexedToken]) -> bool {
    tokens
        .last()
        .is_some_and(|t| t.kind == SyntaxKind::Whitespace)
}

/// Whether `token`, first on its line, indents it: a blank other than a
/// bare `\r`, which q reads as a blank only within a line (`x:1\r2` is
/// `x:1 2`, but `\ry:2` starts a statement).
fn indents(token: &LexedToken) -> bool {
    token.kind == SyntaxKind::Whitespace && !token.text.starts_with('\r')
}

/// What q reads as a blank on a system command line: a space, a tab, or a
/// `\r` not before a newline (`\d\r.ns` is `\d .ns`).
pub const COMMAND_BLANKS: [char; 3] = [' ', '\t', '\r'];

/// Lex `source`, re-inserting the whitespace logos skips. Comments, DSL
/// lines and system commands depend on line context the lexer can't see, so
/// they are recognised here, before the text they cover is lexed:
/// - a `#!` line first in the script is a shebang; elsewhere `#!` is `#`
///   then `!`;
/// - an indented line before the script's first column-0 code is a
///   comment: q skips it, having no statement to join it to;
/// - a column-0 `/` line opens a block comment closed by a column-0 `\` line;
/// - outside one, a column-0 `\` line ends the script;
/// - a `\r` not before a newline is a blank (it ends no line);
/// - a `/` at line start or after a blank comments to end of line;
/// - a column-0 `k)` is a `KPrefix`, the k code after it lexed as q's, as
///   if at column 0 (`k)\d .ns` is a command, `k)/ c` a comment);
/// - `p)` at line start, or `k)` indented, makes the rest of the line a
///   `DslLine`, with the lines q joins to it at column 0 ([`joined_len`]);
/// - any other column-0 `\` line is a system command (`\l f.q`, `\:`,
///   `\\x`) with the lines q joins to it, or exit if it is `\\` alone
///   (trailing blanks aside) with no line joined, or `\\` before a blank and
///   more text. After an exit the rest of the text is a comment, as after
///   the terminator; a `\` elsewhere is the scan adverb (`x+\y`, `x+ \y`), or
///   with `:` each-left;
/// - a symbol starts with `_` only touching a symbol before it (`` `a`_b ``):
///   elsewhere `` `_a `` is the null symbol, then `_` and `a`;
/// - a `-` before a word that starts like a number is its sign unless it
///   follows a noun, and q reads the two as one word: a bad one unless it is
///   a literal that takes a sign (`x -1b`, `x -0:`, `x -1a` are errors);
/// - a clock word takes the kind q types it as ([`clock_kind`]).
fn lex(source: &str) -> Vec<LexedToken> {
    let mut tokens = Vec::new();
    // Has any code been lexed?
    let mut code = false;
    let mut lexer = q_lexer::Token::lexer(source);
    loop {
        let pos = lexer.span().end;
        let rest = source[pos..].trim_start_matches([' ', '\t']);
        let start = source.len() - rest.len();
        if start > pos {
            tokens.push(LexedToken::new(SyntaxKind::Whitespace, &source[pos..start]));
        }
        // The rest of the line, read only where needed: read for every token,
        // it made a long line quadratic.
        let line = || {
            let line = &rest[..rest.find('\n').unwrap_or(rest.len())];
            line.strip_suffix('\r').unwrap_or(line)
        };
        // A `k)` starts a q line for the k code after it, though not a line
        // of text: `k)/` opens no block comment, `k)\` ends no script.
        let new_line = pos == 0 || source[..pos].ends_with('\n');
        let line_start = new_line || tokens.last().is_some_and(|t| t.kind == SyntaxKind::KPrefix);
        let (text_col0, col0) = (new_line && start == pos, line_start && start == pos);
        let special = if new_line && !text_col0 && !code && !line().is_empty() {
            Some((SyntaxKind::LineComment, line().len()))
        } else if rest.starts_with('\r') && !rest.starts_with("\r\n") {
            Some((SyntaxKind::Whitespace, 1))
        } else if start == 0 && rest.starts_with("#!") {
            Some((SyntaxKind::Shebang, line().len()))
        } else if text_col0 && line().trim_end() == "/" {
            Some((SyntaxKind::CommentBlock, block_comment_len(rest)))
        } else if text_col0 && line().trim_end() == "\\" {
            Some((SyntaxKind::CommentBlock, rest.len()))
        } else if col0 && rest.starts_with('\\') {
            // q exits at `\\` alone with no line joined, or before a blank
            // and more text; a bare `\r` is a blank there.
            let len = joined_len(rest);
            let first = line().trim_end_matches('\r');
            let exit = first.strip_prefix("\\\\").is_some_and(|arg| {
                if arg.trim_matches(COMMAND_BLANKS).is_empty() {
                    len == first.len()
                } else {
                    arg.starts_with(COMMAND_BLANKS)
                }
            });
            if exit {
                // q never reads the text after an exit: it is a comment,
                // as after the terminator.
                tokens.push(LexedToken::new(SyntaxKind::Exit, &rest[..len]));
                if len < rest.len() {
                    tokens.push(LexedToken::new(SyntaxKind::CommentBlock, &rest[len..]));
                }
                return tokens;
            }
            Some((SyntaxKind::SystemCmd, len))
        } else if rest.starts_with('/') && (line_start || after_blank(&tokens)) {
            Some((SyntaxKind::LineComment, line().len()))
        } else if col0 && rest.starts_with("k)") {
            Some((SyntaxKind::KPrefix, 2))
        } else if line_start && (rest.starts_with("k)") || rest.starts_with("p)")) {
            let len = if col0 { joined_len(rest) } else { line().len() };
            Some((SyntaxKind::DslLine, len))
        } else if !col0 && rest.starts_with('\\') && !rest.starts_with("\\:") {
            Some((SyntaxKind::Backslash, 1))
        } else if rest.starts_with("`_") && !(start == pos && after_symbol(&tokens)) {
            Some((SyntaxKind::Symbol, 1))
        } else {
            None
        };
        if let Some((kind, len)) = special {
            tokens.push(LexedToken::new(kind, &rest[..len]));
            code |= !kind.is_trivia();
            lexer.bump(start - pos + len);
        } else if let Some(result) = lexer.next() {
            let kind = result.map_or(SyntaxKind::Error, SyntaxKind::from_token);
            let span = lexer.span();
            // `-` right before a word that starts like a number is its sign
            // unless it follows a noun (`x-1`, `f[a]-1` subtract; `x -1`,
            // `x*-1` are literals).
            let text = &source[span.clone()];
            let sign = starts_number(text)
                && tokens.last().is_some_and(|t| t.kind == SyntaxKind::Minus)
                && !tokens
                    .iter()
                    .rev()
                    .nth(1)
                    .is_some_and(|t| ends_noun(t.kind));
            if sign {
                tokens.pop();
            }
            let kind = word_kind(
                kind,
                text,
                sign,
                &source[span.start - usize::from(sign)..span.end],
            );
            tokens.push(LexedToken::new(
                kind,
                &source[span.start - usize::from(sign)..span.end],
            ));
            code |= !kind.is_trivia();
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

/// Length of the column-0 line opening `rest` with the lines q joins to it,
/// for a system command or a `k)` / `p)` line, as for a statement: through
/// the last indented line before the next column-0 line of code (`\c 20 80`
/// then ` 100` is `'domain`). Blank and comment lines between are joined
/// too, column-0 ones and a block comment's lines included; after the last
/// indented line they are not.
fn joined_len(rest: &str) -> usize {
    let first = rest.find('\n').map_or(rest.len(), |i| i + 1);
    let mut len = rest[..first].trim_end_matches(['\r', '\n']).len();
    let mut pos = first;
    while pos < rest.len() {
        let tail = &rest[pos..];
        let line = &tail[..tail.find('\n').map_or(tail.len(), |i| i + 1)];
        let text = line.trim_end_matches(['\r', '\n']);
        if text.trim_end() == "/" {
            pos += block_comment_len(tail);
            continue;
        }
        if text.starts_with([' ', '\t']) && !text.trim().is_empty() {
            len = pos + text.len();
        } else if !text.trim().is_empty() && !text.starts_with('/') {
            break;
        }
        pos += line.len();
    }
    len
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
