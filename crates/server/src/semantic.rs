//! Semantic-token classifier.
//!
//! Walks every CST token in source order and classifies it against the
//! legend below, then emits the LSP delta-encoded
//! `[deltaLine, deltaStart, length, type, modifiers]` quintuples.

use q_parser::{SyntaxKind, SyntaxToken};
use tower_lsp_server::ls_types::{SemanticToken, SemanticTokenModifier, SemanticTokenType};

use crate::binder::{Bindings, Role};
use crate::builtins::{in_builtin_namespace, is_own_word};
use crate::document::Document;
use crate::syntax::tokens;

/// Token-type legend, in the order LSP indices reference. Keep this aligned
/// with `TYPE_*` consts below — `legend()` returns it for capability
/// registration.
pub const TYPES: &[SemanticTokenType] = &[
    SemanticTokenType::FUNCTION,  // 0
    SemanticTokenType::VARIABLE,  // 1
    SemanticTokenType::PARAMETER, // 2
    SemanticTokenType::NAMESPACE, // 3
    SemanticTokenType::KEYWORD,   // 4
    SemanticTokenType::STRING,    // 5
    SemanticTokenType::NUMBER,    // 6
    SemanticTokenType::COMMENT,   // 7
    SemanticTokenType::OPERATOR,  // 8
];

const TYPE_FUNCTION: u32 = 0;
const TYPE_VARIABLE: u32 = 1;
const TYPE_PARAMETER: u32 = 2;
const TYPE_NAMESPACE: u32 = 3;
const TYPE_KEYWORD: u32 = 4;
const TYPE_STRING: u32 = 5;
const TYPE_NUMBER: u32 = 6;
const TYPE_COMMENT: u32 = 7;
const TYPE_OPERATOR: u32 = 8;

pub const MODIFIERS: &[SemanticTokenModifier] = &[
    SemanticTokenModifier::DECLARATION,     // bit 0
    SemanticTokenModifier::DEFAULT_LIBRARY, // bit 1
];
const MOD_DECLARATION: u32 = 1 << 0;
const MOD_DEFAULT_LIBRARY: u32 = 1 << 1;

pub fn legend() -> (Vec<SemanticTokenType>, Vec<SemanticTokenModifier>) {
    (TYPES.to_vec(), MODIFIERS.to_vec())
}

pub fn semantic_tokens(doc: &Document) -> Vec<SemanticToken> {
    let root = doc.parse().syntax();

    let mut out: Vec<SemanticToken> = Vec::new();
    let mut prev_line: u32 = 0;
    let mut prev_start: u32 = 0;

    for tok in tokens(&root) {
        let Some((ty, modifiers)) = classify_token(&tok, doc.bindings()) else {
            continue;
        };

        // LSP forbids tokens spanning multiple lines. Split block comments,
        // multi-line strings, etc. into one token per line.
        let off: usize = tok.text_range().start().into();
        let text = tok.text();
        let mut line_off = off;
        // Lines end as in `LineIndex`: at `\n`, `\r\n` or a lone `\r`. The
        // line ends belong between lines, not to the token.
        for line in text.split_inclusive(['\n', '\r']) {
            let visible = line.trim_end_matches(['\r', '\n']);
            if !visible.is_empty() {
                let pos = doc.position_of(line_off);
                let length = doc.position_of(line_off + visible.len()).character - pos.character;
                let delta_line = pos.line - prev_line;
                let delta_start = if delta_line == 0 {
                    pos.character - prev_start
                } else {
                    pos.character
                };
                out.push(SemanticToken {
                    delta_line,
                    delta_start,
                    length,
                    token_type: ty,
                    token_modifiers_bitset: modifiers,
                });
                prev_line = pos.line;
                prev_start = pos.character;
            }
            line_off += line.len();
        }
    }

    out
}

/// Classify a single token. Returns `(type_index, modifiers_bitset)` or
/// `None` if the token shouldn't be highlighted (whitespace, structural
/// punctuation we leave to the editor's grammar).
fn classify_token(tok: &SyntaxToken, bindings: &Bindings) -> Option<(u32, u32)> {
    // The match below names dozens of kinds; `SyntaxKind::` on each buries it.
    #[allow(clippy::enum_glob_use)]
    use SyntaxKind::*;
    let kind = tok.kind();
    match kind {
        LineComment | CommentBlock | Shebang => Some((TYPE_COMMENT, 0)),

        Char | NumChar | NumSymbol | TextWord | String | Symbol | FileSymbol => {
            Some((TYPE_STRING, 0))
        }

        Boolean | BooleanList | Integer | Float | Timestamp | Date | Month | Guid | Timespan
        | Datetime | Minute | Second | Time | Byte | ByteList => Some((TYPE_NUMBER, 0)),

        DslLine | KPrefix | SystemCmd | Exit => Some((TYPE_KEYWORD, 0)),

        // Operator tokens.
        Colon | ColonColon | CompoundAssign | Plus | Minus | Star | Slash | Backslash | Percent
        | Bang | Amp | Pipe | Caret | Hash | Underscore | Tilde | Dollar | Query | At | Dot
        | Comma | Eq | Lt | Gt | NotEq | LtEq | GtEq | Each | EachPrior | EachLeft | EachRight => {
            Some((TYPE_OPERATOR, 0))
        }

        Ident | DottedIdent => Some(classify_ident(tok, bindings)),

        _ => None,
    }
}

fn classify_ident(tok: &SyntaxToken, bindings: &Bindings) -> (u32, u32) {
    if in_builtin_namespace(tok.text()) || is_own_word(tok) {
        return (TYPE_FUNCTION, MOD_DEFAULT_LIBRARY);
    }
    if tok
        .parent()
        .is_some_and(|p| p.kind() == SyntaxKind::Namespace)
    {
        return (TYPE_NAMESPACE, 0);
    }
    let role = bindings
        .name_at(tok.text_range().start().into())
        .filter(|n| n.range == tok.text_range())
        .map(|n| n.role);
    match role {
        Some(Role::Param) => (TYPE_PARAMETER, MOD_DECLARATION),
        Some(Role::Declare) => (TYPE_VARIABLE, MOD_DECLARATION),
        _ => (TYPE_VARIABLE, 0),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builtin_is_function() {
        let doc = Document::new("count x".to_string(), 0);
        let toks = semantic_tokens(&doc);
        // First semantic token is `count` (function/builtin).
        assert_eq!(toks[0].token_type, TYPE_FUNCTION);
        assert_eq!(toks[0].token_modifiers_bitset, MOD_DEFAULT_LIBRARY);
    }

    /// Most of q's words are plain names on a `k)` line, coloured as such.
    #[test]
    fn k_line_words() {
        assert_eq!(spans("k)aj:max x", TYPE_FUNCTION), [(0, 5, 3)]);
        assert_eq!(spans("k)aj:max x", TYPE_VARIABLE), [(0, 2, 2), (0, 9, 1)]);
        assert_eq!(spans("k)a:.z.p", TYPE_FUNCTION), [(0, 4, 4)]);
        assert_eq!(spans("k){[count]count}", TYPE_PARAMETER), [(0, 4, 5)]);
    }

    #[test]
    fn lambda_param_is_parameter() {
        let doc = Document::new("f:{[p] p+1}".to_string(), 0);
        let toks = semantic_tokens(&doc);
        // Find the token with PARAMETER type — the param `p`.
        assert!(toks.iter().any(|t| t.token_type == TYPE_PARAMETER));
    }

    #[test]
    fn assignment_lhs_has_declaration() {
        let doc = Document::new("foo:42".to_string(), 0);
        let toks = semantic_tokens(&doc);
        let first = &toks[0];
        assert_eq!(first.token_type, TYPE_VARIABLE);
        assert_eq!(
            first.token_modifiers_bitset & MOD_DECLARATION,
            MOD_DECLARATION
        );
    }

    /// Every char, byte and boolean literal is coloured, atom or list.
    #[test]
    fn literals_are_coloured() {
        for (src, ty) in [
            (r#""a""#, TYPE_STRING),
            (r#""ab""#, TYPE_STRING),
            ("1b", TYPE_NUMBER),
            ("01b", TYPE_NUMBER),
            ("0x0", TYPE_NUMBER),
            ("0x0102", TYPE_NUMBER),
        ] {
            let len = u32::try_from(src.len()).unwrap();
            assert_eq!(spans(src, ty), [(0, 0, len)], "{src}");
        }
        // A word q reads as text in a char vector is text.
        assert_eq!(spans("1a 1c", TYPE_STRING), [(0, 0, 2), (0, 3, 2)]);
    }

    #[test]
    fn multi_line_comment_block_split_per_line() {
        // q block comment: `/` opens, `\` closes, body lines in between.
        let src = "/\nblock\nstuff\n\\\na:1";
        let comment_spans = spans(src, TYPE_COMMENT);
        // 4 visible lines: "/", "block", "stuff", "\\".
        assert_eq!(comment_spans.len(), 4, "got: {comment_spans:?}");
        // LSP forbids tokens that cross a newline — every token's end-col
        // (start + length, in UTF-16 units) must fit in its own source line.
        let lines: Vec<&str> = src.split('\n').collect();
        for &(ln, start, length) in &comment_spans {
            let line_text = lines[ln as usize];
            let line_utf16 = u32::try_from(line_text.encode_utf16().count()).unwrap();
            assert!(
                start + length <= line_utf16,
                "token at line {ln} col {start} len {length} runs past line end ({line_utf16})"
            );
        }
    }

    /// The absolute `(line, start, length)` of each token of type `ty`,
    /// decoded from the delta encoding.
    fn spans(src: &str, ty: u32) -> Vec<(u32, u32, u32)> {
        let (mut line, mut col, mut out) = (0, 0, Vec::new());
        for t in semantic_tokens(&Document::new(src.to_string(), 0)) {
            line += t.delta_line;
            col = if t.delta_line == 0 {
                col + t.delta_start
            } else {
                t.delta_start
            };
            if t.token_type == ty {
                out.push((line, col, t.length));
            }
        }
        out
    }

    #[test]
    fn a_lone_cr_splits_a_token() {
        // LSP lines end at a lone `\r` too, though q reads it as text.
        assert_eq!(spans("x:\"a\rb\"", TYPE_STRING), [(0, 2, 2), (1, 0, 2)]);
        assert_eq!(spans("x:\"a\r\nb\"", TYPE_STRING), [(0, 2, 2), (1, 0, 2)]);
    }

    #[test]
    fn delta_encoding_resets_per_line() {
        let doc = Document::new("a:1\nb:2".to_string(), 0);
        let toks = semantic_tokens(&doc);
        // a → delta_line=0, delta_start=0
        // : on same line at col 1 (op token)
        // 1 (number) at col 2
        // b → delta_line=1, delta_start=0 (resets)
        let b_idx = toks
            .iter()
            .position(|t| t.delta_line == 1)
            .expect("found newline-separated token");
        assert_eq!(toks[b_idx].delta_start, 0);
    }

    #[test]
    fn legend_indices_match_consts() {
        // Sanity: the Function variant maps to index 0 etc. If anyone
        // reorders TYPES this test catches it.
        assert_eq!(TYPES[TYPE_FUNCTION as usize], SemanticTokenType::FUNCTION);
        assert_eq!(TYPES[TYPE_VARIABLE as usize], SemanticTokenType::VARIABLE);
        assert_eq!(TYPES[TYPE_PARAMETER as usize], SemanticTokenType::PARAMETER);
        assert_eq!(TYPES[TYPE_NAMESPACE as usize], SemanticTokenType::NAMESPACE);
        assert_eq!(TYPES[TYPE_KEYWORD as usize], SemanticTokenType::KEYWORD);
        assert_eq!(TYPES[TYPE_STRING as usize], SemanticTokenType::STRING);
        assert_eq!(TYPES[TYPE_NUMBER as usize], SemanticTokenType::NUMBER);
        assert_eq!(TYPES[TYPE_COMMENT as usize], SemanticTokenType::COMMENT);
        assert_eq!(TYPES[TYPE_OPERATOR as usize], SemanticTokenType::OPERATOR);
    }
}
