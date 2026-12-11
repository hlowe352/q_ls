use logos::Logos;

/// All tokens produced by the q/kdb+ 4.1 lexer.
///
/// Horizontal whitespace (spaces and tabs) is skipped automatically.
/// Newlines are significant in q (statement separators) and are emitted as
/// [`Token::Newline`].
// clippy >= 1.100 flags repeated `priority = N` arguments across separate
// `#[regex]` attributes as duplicates; they are distinct logos patterns.
#[allow(clippy::duplicated_attributes)]
#[derive(Logos, Debug, Clone, Copy, PartialEq, Eq, Hash)]
// Skip horizontal whitespace only.
#[logos(skip r"[ \t]+")]
// A date's shape, `yyyy.mm.dd`: which days q's calendar has, the parser
// checks (`crate::date`).
#[logos(subpattern ymd = r"[0-9]{4}\.[0-9]{2}\.[0-9]{2}")]
// Digits with perhaps a fraction, which q reads by count with the type
// letter `t` (`1234t` is 12:34, `1.5t` an hour and half a second; see
// `crate::clock::Reader::Time`).
#[logos(subpattern digits = r"[0-9]+(\.[0-9]*)?|\.[0-9]+")]
// A number-like word (`2b`, `1e-5`, `12:30v`) is a digit and a run of
// steps: a letter or digit, where an `e` takes the next char with it (a
// letter, digit or `-`, or a `+` or `.` before a digit); then any `.`s and
// `:`s. A `.` or `:` can't follow an unpaired `e`, which can only come last:
// `1e.h` is the real `1e` applied to `.h` and `1e+` is `1e` then `+`, but
// `1ee.h`, `1e-.h` and `12::2` are each one bad word.
#[logos(subpattern step = r"([0-9A-Za-df-z]|e([0-9A-Za-z-]|[+.][0-9]))[.:]*")]
// A step before a word's day mark `D` or `T`: no `.`, `:`, `D` or `T`,
// which q reads as its date and time separators.
#[logos(subpattern dayunit = r"[0-9A-CE-SU-Za-df-z]|e([0-9A-CE-SU-Za-z-]|\+[0-9])")]
// The last step of a word with a `D` or `T`: a type letter there types the
// word (`1D12h` is a short's), but one before a last `.` or `:` doesn't (q
// reads `1D12:30:45h.` as a timespan).
#[logos(subpattern daylast = r"([0-9A-Zakloqrwxy]|e([0-9A-Zakloqrwxy-]|[+.][0-9]))[.:]*|[a-df-z][.:]")]
// A number-like word a type letter can end: any but one q reads as a byte,
// whose second char is `x` (`1xc` and `1xs` are errors, `0xc` the byte
// `0x0c`).
#[logos(subpattern textword = r"((\.[0-9]|[0-9]\.)[.:]*|[0-9]([0-9A-Za-df-wyz][.:]*|e([0-9A-Za-z-]|[+.][0-9])[.:]*))(?&step)*e?|[0-9]e?")]
// One char of a string, as q 4.1 reads it: a printable ASCII byte, a tab,
// newline, form feed, carriage return or DEL (other control bytes are
// errors), or an escape (`\n \r \t \/ \\ \"`, octal `\000` to `\377`; any
// other is an error).
#[logos(subpattern qchar = r#"[\t\n\x0C\r\x20\x21\x23-\x5B\x5D-\x7F]|\\([nrt/\\"]|[0-3][0-7][0-7])"#)]
pub enum Token {
    // -----------------------------------------------------------------------
    // Literals
    // -----------------------------------------------------------------------
    // Numbers and times. `0[NWnw]` + a type letter is that type's null or
    // infinity. Any other number-like word is one `Error` token (`2b`,
    // `1.5i`, `12:60`), as in q, rather than a literal followed by a name.
    /// Boolean atom: `0b`, `1b`
    #[regex(r"[01]b", priority = 10)]
    Boolean,

    /// Boolean list: `01b`, `010101b`
    #[regex(r"[01]+b")]
    BooleanList,

    /// Integer literal: `42`, `42i`, `42j`, `42h`, `0N`, `0W`, `0Ni`, `0wj`.
    /// The sign is merged by the parser.
    #[regex(r"[0-9]+[ijh]?|0[NW]|0[NWnw][ijh]")]
    Integer,

    /// Float literal: `3.14`, `.5`, `1.`, `1e-5`, `3f`, `3e`, `0n`, `0w`, `0Nf`
    /// (priority: `0n` is a float, not `[0-9]+n`)
    #[regex(r"([0-9]+\.[0-9]*|\.[0-9]+)(e[-+]?[0-9]+)?[ef]?|[0-9]+(e[-+]?[0-9]+)?[ef]|[0-9]+e[-+]?[0-9]+|0[nw]|0[NWnw][ef]", priority = 10)]
    Float,

    /// Timestamp literal: a number-like word whose first `D` or `T` is a `D`
    /// with a `.` before it (`2024.01.15D12:30:00.000000000`, `2024.01.15D`),
    /// or any with the type letter `p` (`2024.01.15p`, `5p`, `0Np`), which is
    /// the timestamp q's timestamp reader makes of the word, or of the text
    /// before its letter ([`crate::timespan`]). The parser checks that it
    /// reads one (`2024.01.15D1:30` is an error). A `D` word ending in
    /// another type's letter is no timestamp (`2024.01.15D12h`), and one
    /// with a `:` before its `D`, or a clock with the letter `p` (`12:30p`),
    /// a [`Token::Clock`] or an error.
    #[regex(
        r"([0-9](?&dayunit)*(\.|e\.[0-9])|\.[0-9])(\.|(?&dayunit)|e\.[0-9])*D[.:]*((?&step)*(?&daylast))?",
        priority = 1
    )]
    #[regex(r"((?&textword))p", priority = 2)]
    Timestamp,

    /// Date literal: `2024.01.15`, `0Nd`, and any number-like word with the
    /// type letter `d` (`2024.1.15d`), which is the date q's date reader
    /// makes of the text before it ([`crate::date`]). The parser checks
    /// that it reads one (`2024.02.30` and `5d` are errors).
    #[regex(r"(?&ymd)|((?&textword))d", priority = 2)]
    Date,

    /// Month literal: any number-like word with the type letter `m`
    /// (`2024.01m`, `0Nm`), which is the month q's month reader makes of
    /// the text before it, the month in its last two chars (`2024.13.05m`
    /// is 2024.05m). The parser checks that it reads one (`2024.01.15m` is
    /// an error).
    #[regex(r"((?&textword))m", priority = 2)]
    Month,

    /// Guid null: `0Ng`
    #[regex(r"0[Nn]g")]
    Guid,

    /// Timespan literal: a number-like word whose first `D` or `T` is a `D`
    /// without a `.` before it (`1D`, `0D12:30:00.000000000`), or any with
    /// the type letter `n` (`5n`, `0Nn`, `2024.01.15n`), which is the
    /// timespan q's timespan reader makes of the word, or of the text before
    /// its letter ([`crate::timespan`]). The parser checks that it reads one
    /// (`1D1:30` is an error). A timespan written as a clock is a
    /// [`Token::Clock`] (`12:30n`).
    #[regex(r"[0-9](?&dayunit)*D[.:]*((?&step)*(?&daylast))?", priority = 1)]
    #[regex(r"((?&textword))n", priority = 2)]
    Timespan,

    /// Datetime literal: a number-like word whose first `D` or `T` is a `T`
    /// (`2024.01.15T12:30:00.000`, `2024.01.T`), or any with the type letter
    /// `z` (`2024.01.15z`, `0Nz`, `2024.01.15D12z`), which is the datetime
    /// q's datetime reader makes of the word, or of the text before its
    /// letter ([`crate::datetime`]). The parser checks that it reads one
    /// (`2024.01.15T1:30` is an error). A clock with the letter `z`
    /// (`12:30z`) is a [`Token::Clock`].
    #[regex(
        r"([0-9]|\.[0-9])(\.|(?&dayunit)|e\.[0-9])*T[.:]*((?&step)*(?&daylast))?",
        priority = 1
    )]
    #[regex(r"((?&textword))z", priority = 2)]
    Datetime,

    /// A clock word: two or more digits, `:`, and the rest of a number-like
    /// word (`12:30`, `123:45v`, `12:30:45.678`, `12:30:45.12345`). Its type
    /// is its clock reader's ([`crate::clock::Reader::of_word`]), sign and
    /// all: `12:30` is a minute, `-12:30:45.6789` a timespan and `12:30b`
    /// none. The parser retypes it so (it never reaches the tree), and
    /// checks where it stands whether q reads it (`12:60` is no minute).
    #[regex(r"[0-9]{2,}:[.:]*(?&step)*e?", priority = 1)]
    // A clock's `n`, `p` or `z` makes it a timespan, timestamp or datetime
    // clock, not a textword's.
    #[regex(r"[0-9]{2,}:[.:]*(?&step)*[npz]", priority = 3)]
    Clock,

    /// Minute literal not written as a clock: `5u`, `0Nu`
    #[regex(r"[0-9]+u|0[NWnw]u")]
    Minute,

    /// Second literal not written as a clock: `5v`, `0Nv`
    #[regex(r"[0-9]+v|0[NWnw]v")]
    Second,

    /// Time literal not written as a clock: `5t`, `1.5t`, `0Nt`
    #[regex(r"(?&digits)t|0[NWnw]t")]
    Time,

    /// Byte atom: one or two hex digits, `0x2A`, `0x0`
    #[regex(r"0x[0-9A-Fa-f]{1,2}", priority = 10)]
    Byte,

    /// Byte list: `0x`, `0x2A3B`, `0x123` (q pads an odd count)
    #[regex(r"0x[0-9A-Fa-f]*")]
    ByteList,

    /// Char atom: one ASCII char or one escape between quotes, `"a"`,
    /// `"\n"`, `"\012"`. `"é"` is two bytes, so a [`Token::String`].
    #[regex(r#""(?&qchar)""#, priority = 10)]
    Char,

    /// Char atom written as a number-like word with the type letter `c`:
    /// `9c` is `"9"`, and any other (`10c`, `1.5c`, `0Nc`, `12:00c`, `12:c`)
    /// is a blank, `" "`, as each item of a char vector is (`1 2c` is
    /// `"12"`). The `c` ends the word (`1cd` is an error).
    #[regex(r"((?&textword))c", priority = 2)]
    NumChar,

    /// A number-like word with the type letter `s`: q parses it as the
    /// symbol of its text, sign and letters included (`1s`, `-1s` and `1js`
    /// are `` `1 ``, `` `-1 `` and `` `1j ``), but leaves it out of the `enlist`
    /// that quotes a symbol, so it runs as a name: `1s` reads the name `1`
    /// (a global, or in qSQL a column), and `1 2s` is the call `1[2]`. A char vector reads it as
    /// text (`1s 2c` is `" 2"`). The `s` ends the word (`1sx` is an error).
    #[regex(r"((?&textword))s", priority = 2)]
    NumSymbol,

    /// String (char list): `""`, `"hello"`, `"é"`. Quoted text q rejects
    /// (`"\a"`, a raw control byte) is one [`Token::Error`].
    #[regex(r#""((?&qchar)|[^\x00-\x7F])*""#)]
    String,

    /// File handle symbol: `` `:path/to/file ``, `` `:host:port ``. As in
    /// q, `/` is the only character it adds to a [`Token::Symbol`]'s: any
    /// other ends it (`` `:a-b `` is `` `:a `` then `-b`).
    #[regex(r"`:[a-zA-Z0-9_.:/]*", priority = 4)]
    FileSymbol,

    /// One symbol: `` `sym ``, `` `1 ``, `` `a:b ``, `` ` `` (null). Past a
    /// `:` it takes `/` too, as a [`Token::FileSymbol`] does (`` `a:b/c ``;
    /// `` `ab/c `` is `` `ab `` then `/c`). A backtick always starts a new
    /// one: `` `a`b`c `` is three tokens, which the parser joins into a
    /// vector because nothing separates them. The parser splits a leading
    /// `` `_ `` that touches no symbol before it: `` `_a `` is `` ` `` then
    /// `_` and `a`, while `` `a`_b `` is a vector.
    #[regex(r"`[a-zA-Z0-9_.]*(:[a-zA-Z0-9_.:/]*)?", priority = 3)]
    Symbol,

    // -----------------------------------------------------------------------
    // Identifiers
    // -----------------------------------------------------------------------
    /// DSL escape line: `k)expr` or `p)expr` at line start (recognised by
    /// the parser, which knows the line context).
    DslLine,

    /// `k)` opening a column-0 line, the k code after it lexed as q's
    /// (recognised by the parser).
    KPrefix,

    /// Identifier starting with a dot: `.q.func`, `.Q.en`, `.z.ts`, `.d`
    #[regex(r"\.[a-zA-Z][a-zA-Z0-9_.]*")]
    DottedIdent,

    /// Identifier; may contain dots (`assert.true`, `.a.1b`, `x.`).
    #[regex(r"[a-zA-Z][a-zA-Z0-9_.]*")]
    Ident,

    // -----------------------------------------------------------------------
    // Operators / verbs
    // -----------------------------------------------------------------------
    #[token("+")]
    Plus,
    #[token("-")]
    Minus,
    #[token("*")]
    Star,
    #[token("%")]
    Percent,
    #[token("!")]
    Bang,
    #[token("&")]
    Amp,
    #[token("|")]
    Pipe,
    #[token("^")]
    Caret,
    #[token("#")]
    Hash,
    #[token("_")]
    Underscore,
    #[token("~")]
    Tilde,
    #[token("$")]
    Dollar,
    #[token("?")]
    Query,
    #[token("@")]
    At,
    #[token(",")]
    Comma,
    // q's comparison words: `<>` or `>>` (both not-equal), then any `>`s
    // and `=`s, then any `:`s (`x>>=:y` is `x<>y`); `<=` and `>=`, then any
    // `:`s (`x<=:y` is `x<=y`, no assignment).
    #[regex(r"(<>|>>)[>=]*:*")]
    NotEq,
    #[regex(r"<=:*")]
    LtEq,
    #[regex(r">=:*")]
    GtEq,
    #[token("=")]
    Eq,
    #[token("<")]
    Lt,
    #[token(">")]
    Gt,
    /// `.`, or with one or more `:`s the verb `.:` (`value`; `.::` and `.:::`
    /// are `.:` too).
    #[regex(r"\.(::*)?")]
    Dot,

    // -----------------------------------------------------------------------
    // Assignment / colon variants
    // -----------------------------------------------------------------------
    /// Compound assignment: `+:`, `,:`, and `+::` (which, like `::`, amends
    /// a global unless a local of that name exists); more `:`s are part of
    /// the word (`+:::` is `+::`).
    #[regex(r"[-+*%><~=_#$!|&?^,@]::*", priority = 3)]
    CompoundAssign,

    /// File I/O operators `0:`, `1:`, `2:`, and with more `:`s one word,
    /// another verb (`0::`, `x 2:::y`); no other number takes `::` (`3::`
    /// is an error).
    #[regex("0::*", priority = 5)]
    FileOp0,
    #[regex("1::*", priority = 5)]
    FileOp1,
    #[regex("2::*", priority = 5)]
    FileOp2,

    /// `::`: global assign, or the identity; with more `:`s the same word
    /// (`a:::1` is `a::1`).
    #[regex("::+")]
    ColonColon,

    /// Assignment / return `:`
    #[token(":")]
    Colon,

    // -----------------------------------------------------------------------
    // Adverbs. q reads `':`, `/:` or `\:` followed by more `:`s as one word
    // with the same meaning: `f'::` is `f':`, `f/:::` is `f/:`.
    // -----------------------------------------------------------------------
    /// Each-prior `':`
    #[regex("'::*")]
    EachPrior,

    /// Each-right `/:`
    #[regex("/::*")]
    EachRight,

    /// Each-left `\:`
    #[regex(r"\\::*")]
    EachLeft,

    /// Each `'`
    #[token("'")]
    Each,

    // -----------------------------------------------------------------------
    // Delimiters
    // -----------------------------------------------------------------------
    #[token("(")]
    LParen,
    #[token(")")]
    RParen,
    #[token("[")]
    LBracket,
    #[token("]")]
    RBracket,
    #[token("{")]
    LBrace,
    #[token("}")]
    RBrace,
    #[token(";")]
    Semi,

    // -----------------------------------------------------------------------
    // Special / structural
    // -----------------------------------------------------------------------
    /// Newline — significant in q as a statement separator
    #[regex(r"\r?\n")]
    Newline,

    /// Line comment: `/` at line start or after whitespace, to end of line.
    /// Comments need line context, so the parser recognises them.
    LineComment,

    /// Block comment: a column-0 `/` line up to a column-0 `\` line, or a
    /// column-0 `\` line to the end of the script. Recognised by the parser.
    CommentBlock,

    /// Shebang: a `#!` line first in the script (`#!/usr/bin/env q`);
    /// elsewhere `#!` is `#` then `!`. Recognised by the parser.
    Shebang,

    /// Exit: a column-0 `\\` line, alone with no line joined to it, or before
    /// a blank and more text. The text after it is one `CommentBlock`.
    /// Recognised by the parser.
    Exit,

    /// A number-like word that is no literal alone, which q reads as text in
    /// a char or symbol vector (`1a` in `1a 1c`; [`is_text_word`]); elsewhere
    /// an error. Recognised by the parser.
    TextWord,

    /// System command: a column-0 `\` line (`\l file.q`, `\t expr`, `\:`,
    /// `\\x`) with the lines q joins to it, but for a lone `\` and exit.
    /// Recognised by the parser.
    SystemCmd,

    /// Backslash: the scan adverb, a `\` outside column 0 but for `\:`.
    /// Recognised by the parser.
    Backslash,

    /// Forward slash — "over" adverb (bare `/` not matched by `LineComment`)
    #[token("/")]
    Slash,

    // -----------------------------------------------------------------------
    // Error (unrecognized input)
    // -----------------------------------------------------------------------
    /// Unrecognised input, including number-like words that are no literal
    /// (`2b`, `1.5i`), and a literal q doesn't let a `:` follow (`1.5:`,
    /// `0D12:30:`). Lowest priority, so only wins as the longest match: `12:`
    /// stays a minute and `1:` a file verb.
    // A digit then `:`s is one bad word (`3::`), but `0:`-`2:` and their
    // `::` forms, which tie in length, are the file verbs.
    #[regex(r"((\.[0-9]|[0-9]\.)[.:]*|[0-9])(?&step)*e?|[0-9]::*", priority = 0)]
    #[regex(r#""([^"\\]|\\.)*""#, priority = 0)]
    Error,
}

/// Does q read `word`, a number-like word that is no literal alone (`1a`,
/// `-.5be`), as text in a char or symbol vector (`1a 1c` is `" 1"`)? Any
/// such word not ending in `b`, which q reads as a boolean (`1.22b 1c` is an
/// error): signed, any; unsigned, just those the type letter `c` can end in
/// one word ([`Token::NumChar`]: `1ac`), as q reads an unsigned `1x` as a
/// byte and `9:` as a file verb (`-9: 1c` is `" 1"`, `9: 1c` an error).
#[must_use]
pub fn is_text_word(word: &str) -> bool {
    if word.ends_with('b') {
        return false;
    }
    if word.starts_with('-') {
        return true;
    }
    let lettered = format!("{word}c");
    let mut tokens = Token::lexer(&lettered);
    tokens.next() == Some(Ok(Token::NumChar)) && tokens.next().is_none()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Each input must lex to exactly the listed token kinds (space-separated).
    /// Single-token cases therefore also pin the token's span to the input.
    #[rustfmt::skip]
    const CASES: &[(&str, &str)] = &[
    ("42", "Integer"),
    ("42j", "Integer"),
    ("42i", "Integer"),
    ("42h", "Integer"),
    ("0x2A", "Byte"),
    ("0x0", "Byte"),
    ("0xAb", "Byte"),
    ("0x012", "ByteList"),
    ("0x0123", "ByteList"),
    ("01b", "BooleanList"),
    (r#""""#, "String"),
    (r#""a""#, "Char"),
    ("1c", "NumChar"),
    ("10c", "NumChar"),
    ("1.5c", "NumChar"),
    (".5xc", "NumChar"),
    ("1e-5c", "NumChar"),
    ("12:30c", "NumChar"),
    ("12:c", "NumChar"),
    ("2020.01.01c", "NumChar"),
    ("0Nc", "NumChar"),
    ("0Wc", "NumChar"),
    ("12xc", "NumChar"),
    ("1Xc", "NumChar"),
    ("0xc", "Byte"),      // q reads `0x` as a byte first
    ("1xc", "Error"),     // ...and fails to here
    ("1cx", "Error"),     // a type letter ends the word
    ("1:2c", "FileOp1 NumChar"),
    ("1s", "NumSymbol"),
    ("1.5s", "NumSymbol"),
    ("1e5s", "NumSymbol"),
    ("1e-s", "NumSymbol"),
    ("1es", "NumSymbol"),
    (".5:eas", "NumSymbol"),
    ("2020.01.01s", "NumSymbol"),
    ("12:30ps", "NumSymbol"),
    ("0Ns", "NumSymbol"),
    ("1js", "NumSymbol"),
    ("1cs", "NumSymbol"),     // a `c` short of last is a step
    ("1sc", "NumChar"),       // ...as is an `s`
    ("1ss", "NumSymbol"),
    ("1scs", "NumSymbol"),
    ("0D12:00s", "NumSymbol"),
    ("12xs", "NumSymbol"),
    ("1xs", "Error"),         // a second char `x` is a byte's
    ("1sx", "Error"),         // the `s` ends the word
    ("1:2s", "FileOp1 NumSymbol"),
    (r#"" ""#, "Char"),
    (r#""\n""#, "Char"),
    (r#""\t""#, "Char"),
    (r#""\/""#, "Char"),
    (r#""\\""#, "Char"),
    (r#""\"""#, "Char"),
    (r#""\012""#, "Char"),
    (r#""\377""#, "Char"),
    (r#""\400""#, "Error"), // not an escape: an error in q
    (r#""a\qb""#, "Error"),
    (r#""\0""#, "Error"),
    ("\"\u{1}\"", "Error"),  // a raw control byte
    ("\"\t\"", "Char"),     // ...but tab, newline, form feed, CR and DEL are chars
    ("\"\u{7f}\"", "Char"),
    ("\"\u{c}\"", "Char"),
    ("\"\r\"", "Char"),
    ("\"a\u{1b}b\"", "Error"), // a raw ESC inside a longer string
    ("\"a\nb\"", "String"),
    (r#""\1234""#, "String"),
    (r#""é""#, "String"),
    (r#""ab""#, "String"),
    (r#""a\n""#, "String"),
    ("0Ni", "Integer"),
    ("0Wi", "Integer"),
    ("0Nh", "Integer"),
    ("3.14", "Float"),
    (".5", "Float"),
    ("3.14e10", "Float"),
    ("3.14f", "Float"),
    ("3f", "Float"),
    ("0f", "Float"),
    ("100f", "Float"),
    ("3e", "Float"),
    ("1e+", "Float Plus"),       // the `1e` an exponent might have followed
    ("1.5e+", "Float Plus"),
    ("1e+x", "Float Plus Ident"),
    ("1e-", "Error"),             // `e-` continues the word
    ("1.5e-", "Error"),
    ("1e-x", "Error"),
    ("1e- 2", "Error Integer"),
    ("1e-c", "NumChar"),
    ("1e.h", "Float DottedIdent"), // an unpaired `e` stops a `.`
    ("1e.", "Float Dot"),
    ("1e:2", "Float Colon Integer"), // ...and a `:`
    ("1e:", "Float Colon"),
    ("0xe.", "Byte Dot"),
    ("12:30e:u", "Clock Colon Ident"),
    ("1e.5", "Error"),            // `e` takes the next char: a digit after `.`
    ("1e+5.h", "Error"),
    ("1e-.h", "Error"),           // ...a `-`
    ("1ee.h", "Error"),           // ...or a letter, then `.`s and `:`s may follow
    ("1eee.h", "Error DottedIdent"),            // the third `e` is unpaired
    ("1ee-", "Error Minus"),
    ("1ee-c", "Error Minus Ident"),
    ("12::2", "Clock"),           // `.`s and `:`s follow any other char
    ("1a:.", "Error"),
    (".5:eac", "NumChar"),
    (".5:each", "Error"),         // ...but the `c` must end the word
    ("1:2c", "FileOp1 NumChar"),  // a first digit's `:` is the file verb
    ("1e-5", "Float"),
    ("1e+5", "Float"),
    ("0e", "Float"),
    ("100e", "Float"),
    ("3e10", "Float"),
    ("0n", "Float"),
    ("0w", "Float"),
    ("0Nf", "Float"),
    ("0Wf", "Float"),
    ("010101b", "BooleanList"),
    ("0b", "Boolean"),
    ("1b", "Boolean"),
    ("`hello", "Symbol"),
    ("`", "Symbol"),
    ("`a.b", "Symbol"),
    ("`a`b`c", "Symbol Symbol Symbol"),
    ("``a", "Symbol Symbol"),
    ("`a `b", "Symbol Symbol"),
    ("`1", "Symbol"),
    ("`a:b", "Symbol"),
    ("`a:b/c", "Symbol"),
    ("`a:/", "Symbol"),
    ("`a:b/c:d/e", "Symbol"),
    ("`a`b:/c", "Symbol Symbol"),
    ("`a:b/c-d", "Symbol Minus Ident"),
    ("`a:b/ c", "Symbol Ident"),
    ("`ab/c", "Symbol Slash Ident"),
    ("`a32`2`:ad", "Symbol Symbol FileSymbol"),
    ("trade", "Ident"),
    ("x1", "Ident"),
    (".q.func", "DottedIdent"),
    (".Q.en", "DottedIdent"),
    ("my_var", "Ident"),
    (".proc.my_func", "DottedIdent"),
    (".my_ns.func", "DottedIdent"),
    ("+ - * %", "Plus Minus Star Percent"),
    ("{[x;y] x+y}", "LBrace LBracket Ident Semi Ident RBracket Ident Plus Ident RBrace"),
    ("\"hello world\"", "String"),
    ("\"a\\nb\"", "String"),
    ("::", "ColonColon"),
    (":", "Colon"),
    ("':", "EachPrior"),
    ("/:", "EachRight"),
    ("\\:", "EachLeft"),
    ("'::", "EachPrior"),     // more `:`s are part of the word
    ("f/:::", "Ident EachRight"),
    ("f\\::", "Ident EachLeft"),
    (".:", "Dot"),
    (".::", "Dot"),
    ("x .: y", "Ident Dot Ident"),
    ("x/::y", "Ident EachRight Ident"),
    ("x.::y", "Ident ColonColon Ident"),  // `x.` is a name
    (".:5", "Dot Integer"),
    (".a::1", "DottedIdent ColonColon Integer"),
    (".::5", "Dot Integer"),
    ("..:", "Dot Dot"),           // `.` then `.:`
    ("x[1].:2", "Ident LBracket Integer RBracket Dot Integer"),
    ("12:30/::", "Clock EachRight"),
    ("0D12:30/::", "Timespan EachRight"),
    ("12:30.::", "Clock"),        // one word, as in q; the parser rejects it
    ("1.::", "Error"),
    ("2020.01.01.::", "Error"),
    ("'", "Each"),
    ("a\nb", "Ident Newline Ident"),
    ("/", "Slash"),
    ("2024.01.15", "Date"),
    ("2024.01.15d", "Date"),
    ("2024.01.15m", "Month"), // the parser rejects it
    ("2024.13.05m", "Month"),
    ("2024.1.15d", "Date"),
    ("2024.01.15dd", "Date"),
    ("5d", "Date"),           // ...and this
    ("1e5d", "Date"),
    ("2024.01.15z", "Datetime"),
    ("2024.01.T", "Datetime"),      // the reader decides, the parser checks
    ("1.5T.", "Datetime"),
    ("20240115z", "Datetime"),
    ("2024.01.15D12z", "Datetime"), // a last `z` types the word
    ("2024.01.15T12:30:45h.", "Datetime"),
    ("2024.01.15T12h", "Error"),    // a short's letter
    ("12:30z", "Clock"),
    ("2024.01.15p", "Timestamp"),
    ("2024.01.15n", "Timespan"),
    ("2024.01.15t", "Error"),
    ("2024.01.15u", "Error"),
    ("2024.01.15e", "Error"),
    ("0Nd", "Date"),
    ("12:30:00.000", "Clock"),
    ("0Nt", "Time"),
    ("2024.01.15D12:30:00.000000000", "Timestamp"),
    ("= < >", "Eq Lt Gt"),
    ("! & | ^ # _ ~ $ ? @ , .", "Bang Amp Pipe Caret Hash Underscore Tilde Dollar Query At Comma Dot"),
    ("x:42", "Ident Colon Integer"),
    ("assert.true", "Ident"),
    ("-42", "Minus Integer"),
    ("<=", "LtEq"),
    (">=", "GtEq"),
    ("<>", "NotEq"),
    ("x<=y", "Ident LtEq Ident"),
    ("0: x", "FileOp0 Ident"),
    ("1:", "FileOp1"),
    ("2:", "FileOp2"),
    ("0::", "FileOp0"),
    ("2:::", "FileOp2"),
    ("1 2::", "Integer FileOp2"),
    ("0::x", "FileOp0 Ident"),
    ("3::", "Error"),
    ("00::", "Clock"),  // a clock word q rejects (the parser says so)
    ("1j::", "Error"),
    ("11::", "Clock"),
    ("12:30::", "Clock"),
    ("x:0", "Ident Colon Integer"),
    ("`:data.csv", "FileSymbol"),
    ("`:/abs/path", "FileSymbol"),
    ("`:host:5001", "FileSymbol"),
    ("`:x/y`a", "FileSymbol Symbol"),
    ("`a`:x/y", "Symbol FileSymbol"),
    ("`:a-b", "FileSymbol Minus Ident"),
    ("`:a+b", "FileSymbol Plus Ident"),
    ("`a``", "Symbol Symbol Symbol"),
    ("x+:1", "Ident CompoundAssign Integer"),
    ("x>>y", "Ident NotEq Ident"),    // `>>` is `<>`
    ("x<>>=:y", "Ident NotEq Ident"), // ...either, then `>`s and `=`s, then `:`s
    (">>>", "NotEq"),
    ("x<>:y", "Ident NotEq Ident"),   // no assignment
    ("x>><y", "Ident NotEq Lt Ident"),
    ("x<>=:>y", "Ident NotEq Gt Ident"),
    ("x<=:y", "Ident LtEq Ident"),    // `<=`, `>=` take `:`s
    ("x>=::y", "Ident GtEq Ident"),
    ("x<=>y", "Ident LtEq Gt Ident"),
    ("x<:y", "Ident CompoundAssign Ident"),
    ("x<<y", "Ident Lt Lt Ident"),
    ("a>=:1", "Ident GtEq Integer"),
    ("{x<>:}", "LBrace Ident NotEq RBrace"),
    ("x<>-1", "Ident NotEq Minus Integer"), // the parser joins the sign
    ("x>>/:y", "Ident NotEq EachRight Ident"),
    ("x>>\\:y", "Ident NotEq EachLeft Ident"),
    ("x,:y", "Ident CompoundAssign Ident"),
    ("0Nm", "Month"),
    ("0Ng", "Guid"),
    ("0N", "Integer"),
    ("0Nj", "Integer"),
    ("0Nn", "Timespan"),
    ("0Np", "Timestamp"),
    ("0Wm", "Month"),
    ("0Wg", "Error"), // q has no guid infinity
    ("0Wn", "Timespan"),
    ("0Wz", "Datetime"),
    ("0Wu", "Minute"),
    ("0Wv", "Second"),
    ("0Wp", "Timestamp"),
    ("#!x", "Hash Bang Ident"),
    ("# !x", "Hash Bang Ident"),
    ("2024.01m", "Month"),
    ("0D00:00:00.000000000", "Timespan"),
    ("1D", "Timespan"),
    ("2D", "Timespan"),
    ("0D", "Timespan"),
    ("0Nz", "Datetime"),
    ("12:30", "Clock"),
    ("0Nu", "Minute"),
    ("12:30:45", "Clock"),
    ("0Nv", "Second"),
    ("12:30:45.678", "Clock"),
    ("0xABCD", "ByteList"),
    ("0x0011223344", "ByteList"),
    ("0xAB", "Byte"),
    ("0x2A3", "ByteList"),
    ("k", "Ident"),
    ("+:", "CompoundAssign"),
    ("-:", "CompoundAssign"),
    ("*:", "CompoundAssign"),
    ("%:", "CompoundAssign"),
    (">:", "CompoundAssign"),
    ("<:", "CompoundAssign"),
    ("~:", "CompoundAssign"),
    ("=:", "CompoundAssign"),
    ("_:", "CompoundAssign"),
    ("#:", "CompoundAssign"),
    ("$:", "CompoundAssign"),
    ("!:", "CompoundAssign"),
    ("|:", "CompoundAssign"),
    ("&:", "CompoundAssign"),
    ("?:", "CompoundAssign"),
    ("^:", "CompoundAssign"),
    (",:", "CompoundAssign"),
    ("@:", "CompoundAssign"),
    ("x+::1", "Ident CompoundAssign Integer"),
    ("x+:::1", "Ident CompoundAssign Integer"),
    ("a:::1", "Ident ColonColon Integer"),
    ("(::::)", "LParen ColonColon RParen"),
    // Forms checked against q 4.1.
    ("0W", "Integer"),
    ("0wj", "Integer"),
    (".5", "Float"),
    ("1.", "Float"),
    ("1e-5", "Float"),
    ("1e+5", "Float"),
    ("1.5e5e", "Float"),
    ("0nf", "Float"),
    ("0p", "Timestamp"),
    ("2000.01.05D", "Timestamp"),
    ("1970.01.01D00:00", "Timestamp"),
    ("0wz", "Datetime"),
    ("2000.01.01T12", "Datetime"),
    ("0D00", "Timespan"),
    ("0D1", "Timespan"),
    ("2000.01.01D0", "Timestamp"),
    ("0D1:30", "Timespan"),     // the parser rejects it
    ("5n", "Timespan"),
    ("1.5n", "Timespan"),
    (".5n", "Timespan"),
    ("120.n", "Timespan"),
    (".5t", "Time"),
    ("1.5t", "Time"),
    ("0.p", "Timestamp"),
    ("12.5p", "Timestamp"),
    ("1.5u", "Error"),
    ("1.5v", "Error"),
    ("1.5.5n", "Timespan"),     // ...and this
    ("0wu", "Minute"),
    ("12:30u", "Clock"),
    ("99:59", "Clock"),
    ("12:30:00t", "Clock"),
    ("0Wd", "Date"),
    ("0x", "ByteList"),
    (".adv.sr.223", "DottedIdent"),
    ("x.", "Ident"),
    ("a.1", "Ident"),
    ("1:2", "FileOp1 Integer"),
    ("12:", "Clock"),
    ("325:", "Clock"),
    ("12:30:", "Clock"),
    ("12:30:45:", "Clock"),
    ("100D12:", "Timespan"),
    ("2000.01.01D12:", "Timestamp"),
    // A trailing `:` only after a whole time field (q 4.1; a timestamp's and
    // timespan's the parser checks).
    ("0D12:30:45:", "Timespan"),
    ("0D12:30:45.123456789:", "Timespan"),
    ("2000.01.01D12:30:45:", "Timestamp"),
    ("2000.01.01T12:30:45:", "Datetime"),
    ("2000.01.01T12:30:45.123:", "Datetime"),
    ("2000.01.01T:", "Datetime"),
    ("12:30:45v:", "Clock"),     // a letter then `:` makes a time
    ("12:30:45u:", "Clock"),
    ("12:30v", "Clock"),
    ("12:30n", "Clock"),
    ("12:30p", "Clock"),
    ("1D12h", "Error"),        // a short's letter
    ("2020.01.01D12:30:45t", "Error"),
    ("1D12:30n", "Timespan"),
    ("12:30t", "Clock"),
    ("12:v", "Clock"),
    ("12:t", "Clock"),
    ("123:45v", "Clock"),
    ("12:30:45u", "Clock"),
    ("12:30:45:u", "Clock"),
    ("12:30:45:t", "Clock"),
    ("12:30:45.678u", "Clock"),
    ("12:30:45.678v", "Clock"),
    ("12:30:45.u", "Clock"),
    ("12:30:u", "Clock"),
    ("12:30:v", "Clock"),       // only `u` follows `12:30:`
    ("12:30:t", "Clock"),
    ("12:30u:", "Clock"),
    ("12:30:45.678t:", "Clock"),
    ("12:30:45.678:u", "Clock"),  // a fraction, then `:`, then a letter
    ("12:30:45.6:v", "Clock"),
    ("12:30:45.:u", "Clock"),
    ("12:30:45.678:t", "Clock"),
    ("12:30:45.6789:t", "Clock"),
    ("12:30:45.6:t", "Clock"),     // ...`t` only after three digits
    ("12:30:45.6:", "Clock"),
    ("12:00:00.", "Clock"),       // a fraction's digits set the type
    ("12:00:00.1", "Clock"),
    ("12:00:00.1234", "Clock"),
    ("12:00:00.12345", "Clock"),
    ("12:00:00.123456789", "Clock"),
    ("12:00:00.123456789:", "Clock"),
    ("12:00:00.12345678:", "Clock"),
    ("12:00:00.12345678u", "Clock"),
    ("123:30:45.", "Clock"),          // ...but a longer hour's is a time
    ("12:30:45.6t", "Clock"),
    ("12:30:45.t", "Clock"),
    ("12:30:45:v", "Clock"),
    ("12:30:45t:", "Clock"),
    ("12:30:45.123:", "Clock"),
    ("0D12:30:", "Timespan"),   // the parser rejects these
    ("0D1:", "Timespan"),
    ("0D:", "Timespan"),
    ("0D12:30:45.5:", "Timespan"),
    ("2000.01.01D12:30:", "Timestamp"),
    ("2000.01.01T12:30:", "Datetime"),
    ("12:30:45.12:", "Clock"),
    ("12:30u:", "Clock"),
    // Only a time can end in `:`; `0:`, `1:` and `2:` are file verbs.
    ("2000.01.01:", "Error"),
    ("2000.01m:", "Error"),
    ("1.5:", "Error"),
    ("1b:", "Error"),
    ("0Ng:", "Error"),
    ("5p:", "Error"),
    ("0x01:", "Error"),
    ("3:", "Error"),
    ("2000.01.01 :", "Date Colon"),
    ("10: x", "Clock Ident"),
    ("0:x", "FileOp0 Ident"),
    // Number-like words that are no literal are one error token.
    ("2b", "Error"),
    ("1E5", "Error"),
    ("1.22i", "Error"),
    ("1e22i", "Error"),
    ("12:60", "Clock"),
    ("10:x", "Clock"),
    ("10:1", "Clock"),
    ("12:5", "Clock"),
    ("2024.13.01", "Date"), // the parser rejects it
    ("1..2", "Error"),
    ("12:42:62346.123", "Clock"),
    ];

    /// Which words q reads as text in a char vector (`1a 1c`), from q 4.1.
    #[test]
    fn text_words() {
        for (word, text) in [
            ("1a", true),
            ("-.5be", true),
            ("1zp", true),
            ("0D12:30:", true),
            ("-0N", true),
            ("-9:", true),
            ("-1x", true),
            ("-1b", false),
            ("1.22b", false),
            ("3::", false),
            ("1xc", false),
            ("\"a\"", false),
        ] {
            assert_eq!(super::is_text_word(word), text, "{word:?}");
        }
    }

    #[test]
    fn token_sequences() {
        for (src, expected) in CASES {
            let mut lex = Token::lexer(src);
            let mut kinds = Vec::new();
            while let Some(tok) = lex.next() {
                kinds.push(tok.map_or_else(|()| "ERR".to_string(), |t| format!("{t:?}")));
                if kinds.len() == 1 && !expected.contains(' ') {
                    assert_eq!(lex.slice(), *src, "span of {src:?}");
                }
            }
            assert_eq!(kinds.join(" "), *expected, "tokens of {src:?}");
        }
    }
}
