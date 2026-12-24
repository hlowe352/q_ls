//! Lexing with line context: q's comments, terminator, system command and
//! DSL lines, and number signs depend on where a word stands, which the
//! context-free [`q_lexer`] can't see; so does the kind of some number-like
//! words.

use logos::Logos;
use smol_str::SmolStr;

use crate::grammar::expressions::{is_literal, is_scalar_literal};
use crate::syntax_kind::SyntaxKind;

/// Post-lex token, with skipped whitespace re-inserted.
#[derive(Debug, Clone)]
pub(crate) struct LexedToken {
    pub(crate) kind: SyntaxKind,
    pub(crate) text: SmolStr,
}

impl LexedToken {
    fn new(kind: SyntaxKind, text: &str) -> Self {
        Self {
            kind,
            text: SmolStr::new(text),
        }
    }
}

/// The kind of a clock word, sign and all, as q types it: its clock reader's
/// type ([`q_lexer::temporal`]), or an error where no reader reads it
/// (`12:30b`). Whether q reads its text depends on where it stands, so the
/// parser checks that (`100:30:45t` alone is an error, but `100:30:45t 0N`
/// a time vector).
fn clock_kind(word: &str) -> SyntaxKind {
    use q_lexer::temporal::Reader;
    match Reader::of_clock(word).map(|(reader, _)| reader) {
        Some(Reader::Minute) => SyntaxKind::Minute,
        Some(Reader::Second) => SyntaxKind::Second,
        Some(Reader::Time) => SyntaxKind::Time,
        Some(Reader::Timespan) => SyntaxKind::Timespan,
        Some(Reader::Timestamp) => SyntaxKind::Timestamp,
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
/// month). A word with a `D` after its `T` is no literal, though q's
/// datetime reader reads some (`2020.01.01T12D`, `2020.01.01T12Dz`). A char
/// or a symbol reads its word as text, sign and all
/// (`-0Nc`, `-1s`). Any other word takes no sign, and is one bad word with
/// it: a boolean or byte (`x -1b`, `-0x01`), or a word that is no literal
/// (`x -1a`); after a sign, a file verb reads on ([`signed_word`]). A
/// clock word takes the kind q types it as ([`clock_kind`]); another word
/// is an error where its type's reader rejects it ([`rejects`]), and a bad
/// word q reads as text in a char or symbol vector is a
/// [`SyntaxKind::TextWord`] (`1a`).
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
        t if kind == SyntaxKind::Datetime
            && t.split_once('T').is_some_and(|(_, t)| t.contains('D')) =>
        {
            SyntaxKind::Error
        }
        t if rejects(kind, t) => SyntaxKind::Error,
        _ => kind,
    };
    if kind == SyntaxKind::Error && q_lexer::is_text_word(word) {
        SyntaxKind::TextWord
    } else {
        kind
    }
}

/// Whether q's reader for the type `kind` ([`q_lexer::temporal`]) rejects
/// `text`, a word without its sign: the text before its type letter, or the
/// whole word without one. A null or an infinity (`0Nd`, `0Wp`) needs no
/// reader.
fn rejects(kind: SyntaxKind, text: &str) -> bool {
    use SyntaxKind as K;
    use q_lexer::temporal::Reader;
    let (letter, reader) = match kind {
        K::Date => ('d', Reader::Date),
        K::Month => ('m', Reader::Month),
        K::Timestamp => ('p', Reader::Timestamp),
        K::Timespan => ('n', Reader::Timespan),
        K::Datetime => ('z', Reader::Datetime),
        K::Minute => ('u', Reader::Minute),
        K::Second => ('v', Reader::Second),
        K::Time => ('t', Reader::Time),
        _ => return false,
    };
    let text = text.strip_suffix(letter).unwrap_or(text);
    !matches!(text, "0N" | "0W" | "0n" | "0w") && !reader.reads(text)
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

/// Whether a `/` after `tokens` starts a comment: at the start of a line (a
/// `k)` starts one) or after a blank.
fn starts_comment(tokens: &[LexedToken]) -> bool {
    use SyntaxKind as K;
    (tokens.last()).is_none_or(|t| matches!(t.kind, K::Newline | K::KPrefix | K::Whitespace))
}

/// Whether `token`, first on its line, indents it: a blank other than a
/// bare `\r`, which q reads as a blank only within a line (`x:1\r2` is
/// `x:1 2`, but `\ry:2` starts a statement).
pub(crate) fn indents(token: &LexedToken) -> bool {
    token.kind == SyntaxKind::Whitespace && !token.text.starts_with('\r')
}

/// What q reads as a blank on a system command line: a space, a tab, or a
/// `\r` not before a newline (`\d\r.ns` is `\d .ns`).
pub const COMMAND_BLANKS: [char; 3] = [' ', '\t', '\r'];

/// Where the next token starts, and what stands before it.
struct Place<'a> {
    source: &'a str,
    /// Where the lexer is: the token starts there, or past the blanks there.
    pos: usize,
    start: usize,
    /// The tokens before it, blanks included.
    tokens: &'a [LexedToken],
    /// Has any code been lexed?
    code: bool,
}

impl<'a> Place<'a> {
    fn rest(&self) -> &'a str {
        &self.source[self.start..]
    }

    /// The rest of the line. Read it only where a rule needs it: read for
    /// every token, it made a long line quadratic.
    fn line(&self) -> &'a str {
        let rest = self.rest();
        let line = &rest[..rest.find('\n').unwrap_or(rest.len())];
        line.strip_suffix('\r').unwrap_or(line)
    }

    /// The kind and length of the token here, if the start of a line makes
    /// it one:
    /// - an indented line before the script's first column-0 code is a
    ///   comment: q skips it, having no statement to join it to;
    /// - a `#!` line first in the script is a shebang; elsewhere `#!` is `#`
    ///   then `!`;
    /// - a column-0 `/` line opens a block comment closed by a column-0 `\`
    ///   line;
    /// - outside one, a column-0 `\` line ends the script;
    /// - any other column-0 `\` line is a [command](command_token);
    /// - a column-0 `k)` is a `KPrefix`, the k code after it lexed as q's, as
    ///   if at column 0 (`k)\d .ns` is a command, `k)/ c` a comment);
    /// - `p)`, or `k)` indented, makes the rest of the line a `DslLine`, with
    ///   the lines q joins to it at column 0 ([`joined_len`]).
    fn line_token(&self) -> Option<(SyntaxKind, usize)> {
        // A `k)` starts a q line for the k code after it, though not a line
        // of text: `k)/` opens no block comment, `k)\` ends no script.
        let new_line = self.pos == 0 || self.source[..self.pos].ends_with('\n');
        let after_k = (self.tokens.last()).is_some_and(|t| t.kind == SyntaxKind::KPrefix);
        if !new_line && !after_k {
            return None;
        }
        let rest = self.rest();
        let col0 = self.start == self.pos;
        let text_col0 = new_line && col0;
        if new_line && !col0 && !self.code && !self.line().is_empty() {
            Some((SyntaxKind::LineComment, self.line().len()))
        } else if self.start == 0 && rest.starts_with("#!") {
            Some((SyntaxKind::Shebang, self.line().len()))
        } else if text_col0 && self.line().trim_end() == "/" {
            Some((SyntaxKind::CommentBlock, block_comment_len(rest)))
        } else if text_col0 && self.line().trim_end() == "\\" {
            Some((SyntaxKind::CommentBlock, rest.len()))
        } else if col0 && rest.starts_with('\\') {
            Some(command_token(rest, self.line()))
        } else if col0 && rest.starts_with("k)") {
            Some((SyntaxKind::KPrefix, 2))
        } else if rest.starts_with("k)") || rest.starts_with("p)") {
            let len = if col0 {
                joined_len(rest)
            } else {
                self.line().len()
            };
            Some((SyntaxKind::DslLine, len))
        } else {
            None
        }
    }

    /// The kind and length of the token here, not a [line's](Self::line_token),
    /// if what stands before it makes it one:
    /// - after an exit the rest of the text is a comment, as after the
    ///   terminator: q never reads it;
    /// - a `\r` not before a newline is a blank (it ends no line);
    /// - a `/` at line start or after a blank comments to the end of the
    ///   line;
    /// - a `\` is the scan adverb (`x+\y`, `x+ \y`), or with `:` each-left;
    /// - a symbol starts with `_` only touching a symbol before it
    ///   (`` `a`_b ``): elsewhere `` `_a `` is the null symbol, then `_` and
    ///   `a`.
    fn inner_token(&self) -> Option<(SyntaxKind, usize)> {
        let rest = self.rest();
        let exited = (self.tokens.last()).is_some_and(|t| t.kind == SyntaxKind::Exit);
        if exited && !rest.is_empty() {
            Some((SyntaxKind::CommentBlock, rest.len()))
        } else if rest.starts_with('\r') && !rest.starts_with("\r\n") {
            Some((SyntaxKind::Whitespace, 1))
        } else if rest.starts_with('/') && starts_comment(self.tokens) {
            Some((SyntaxKind::LineComment, self.line().len()))
        } else if rest.starts_with('\\') && !rest.starts_with("\\:") {
            Some((SyntaxKind::Backslash, 1))
        } else if rest.starts_with("`_") && !after_symbol(self.tokens) {
            Some((SyntaxKind::Symbol, 1))
        } else {
            None
        }
    }
}

/// The kind and length of the column-0 `\` line opening `rest`, whose first
/// line is `line`: a system command (`\l f.q`, `\:`, `\\x`) with the lines q
/// joins to it, or exit if it is `\\` alone (trailing blanks aside, a bare
/// `\r` one of them) with no line joined, or `\\` before a blank and more
/// text.
fn command_token(rest: &str, line: &str) -> (SyntaxKind, usize) {
    let len = joined_len(rest);
    let first = line.trim_end_matches('\r');
    let exit = first.strip_prefix("\\\\").is_some_and(|arg| {
        if arg.trim_matches(COMMAND_BLANKS).is_empty() {
            len == first.len()
        } else {
            arg.starts_with(COMMAND_BLANKS)
        }
    });
    let kind = if exit {
        SyntaxKind::Exit
    } else {
        SyntaxKind::SystemCmd
    };
    (kind, len)
}

/// Is a `-` that ends `tokens` the sign of the word `text` after it? It is
/// if `text` starts like a number, unless the `-` follows a noun (`x-1`,
/// `f[a]-1` subtract; `x -1`, `x*-1` are literals).
fn signs(tokens: &[LexedToken], text: &str) -> bool {
    let mut before = tokens.iter().rev();
    starts_number(text)
        && before.next().is_some_and(|t| t.kind == SyntaxKind::Minus)
        && !before.next().is_some_and(|t| ends_noun(t.kind))
}

/// Lex the next word by itself, with its sign: a `-` that [signs] it is
/// taken from `tokens`, as q reads the two as one word, a bad one unless it
/// is a literal that takes a sign (`x -1b`, `x -0:`, `x -1a` are errors).
fn next_word(
    lexer: &mut logos::Lexer<'_, q_lexer::Token>,
    tokens: &mut Vec<LexedToken>,
) -> Option<LexedToken> {
    let mut kind = lexer
        .next()?
        .map_or(SyntaxKind::Error, SyntaxKind::from_token);
    let source = lexer.source();
    let start = lexer.span().start;
    let sign = signs(tokens, lexer.slice());
    if sign {
        tokens.pop();
        if let Some((signed, len)) = signed_word(&source[start..]) {
            lexer.bump(len - lexer.slice().len());
            kind = signed;
        }
    }
    let word = &source[start - usize::from(sign)..lexer.span().end];
    let kind = word_kind(kind, lexer.slice(), sign, word);
    Some(LexedToken::new(kind, word))
}

/// Lex `source`, re-inserting the whitespace logos skips. A token whose kind
/// depends on where it stands, which the lexer can't see, is recognised
/// before the text it covers is lexed: by where its line starts
/// ([`Place::line_token`]), then by what is before it
/// ([`Place::inner_token`]). Any other is a word ([`next_word`]), with its
/// sign.
pub(crate) fn lex(source: &str) -> Vec<LexedToken> {
    let mut tokens = Vec::new();
    let mut code = false;
    let mut lexer = q_lexer::Token::lexer(source);
    loop {
        let pos = lexer.span().end;
        let start = source.len() - source[pos..].trim_start_matches([' ', '\t']).len();
        if start > pos {
            tokens.push(LexedToken::new(SyntaxKind::Whitespace, &source[pos..start]));
        }
        let place = Place {
            source,
            pos,
            start,
            tokens: &tokens,
            code,
        };
        let token = if let Some((kind, len)) = place.line_token().or_else(|| place.inner_token()) {
            lexer.bump(start - pos + len);
            LexedToken::new(kind, &source[start..start + len])
        } else if let Some(word) = next_word(&mut lexer, &mut tokens) {
            word
        } else {
            return tokens;
        };
        code |= !token.kind.is_trivia();
        tokens.push(token);
    }
}

/// The kind and length of the word q reads at `rest`, a word after its
/// sign, if it starts with a digit then `:`: no file verb takes a sign, so
/// q reads on, as through a clock word's two hour digits (`-1:23` is the
/// minute `-01:23`, `-1:2c` a char; unsigned, `1:` is a file verb, `3:`
/// an error).
fn signed_word(rest: &str) -> Option<(SyntaxKind, usize)> {
    if rest.as_bytes().get(1) != Some(&b':') {
        return None;
    }
    // As far as the word can reach: a sign only after an `e` that no `e`
    // before it takes (the lexer's `step`).
    let mut after_e = false;
    let mut in_word = |b: &u8| {
        let sign = after_e && matches!(b, b'+' | b'-');
        after_e = *b == b'e' && !after_e;
        sign || b.is_ascii_alphanumeric() || matches!(b, b'.' | b':')
    };
    let len = rest.bytes().take_while(|b| in_word(b)).count();
    let padded = format!("0{}", &rest[..len]);
    let mut lexer = q_lexer::Token::lexer(&padded);
    let kind = SyntaxKind::from_token(lexer.next()?.ok()?);
    Some((kind, lexer.span().len() - 1))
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
        ("12:60", K::Error),
        ("10:x", K::Error),
        ("10:1", K::Error),
        ("12:5", K::Error),
        ("12:42:62346.123", K::Error),
        ("12:30e", K::Error),           // `e` is a type letter
        ("10:", K::Minute),
        ("12:30n", K::Timespan),         // `n` picks the timespan reader
        ("-12:30:45.678", K::Time),      // 13 characters, sign and all
        ("-12:30:45.6789", K::Timespan), // 14
        ("-999:45v", K::Error),          // 9:99:45
        ("12:30p", K::Timestamp),        // ...and `p` the timestamp one
        ("12:30:45.123p", K::Timestamp),
        ("-12:30p", K::Timestamp),
        ("12:60p", K::Error),
        ("12:30z", K::Error),
        ("-1:23", K::Minute),            // after a sign, one hour digit
        ("-0:12u", K::Minute),
        ("-1:2", K::Error),
        ("-1:", K::Error),
        ("-3:2", K::Error),
        ("-1:2c", K::NumChar),           // a char word, not a clock
        ("-1:30:00", K::Second),         // read as a two-digit hour's clock
        ("-1:30v", K::Second),
        ("-1:30t", K::Time),
        ("-1:30n", K::Timespan),
        ("-1:30:00.5", K::Time),
        ("00227:43:42", K::Time),        // 002:27, :43, then .42
        ("12:305", K::Minute),           // the minute reader's 12:30
        ("12:060v", K::Error),           // ...seconds below 60
        ("12:305.5v", K::Error),         // ...no fraction for a second
        ("12:3055n", K::Error),
        ("123:305n", K::Error),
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

    #[test]
    fn long_line_of_signed_clocks() {
        // Each word copied the rest of its line, which took quadratic time
        // (#454).
        let minutes = super::lex(&"-1:23 ".repeat(200_000));
        let minutes = minutes.iter().filter(|t| t.kind == K::Minute);
        assert_eq!(minutes.count(), 200_000);
    }
}
