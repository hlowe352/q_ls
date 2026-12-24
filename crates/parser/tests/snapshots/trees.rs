//! Exact trees (`SNAPSHOTS`, non-trivia tokens only), so grammar changes
//! can't silently alter adverb or vector structure, and node kinds present
//! or absent (`SHAPES`).

use crate::tree;

#[test]
fn snapshots() {
    for (src, expected) in SNAPSHOTS {
        assert_eq!(tree(src), *expected, "snapshot mismatch for {src:?}");
    }
}

#[test]
fn shapes() {
    for (src, present, absent) in SHAPES {
        let dump = tree(src);
        for kind in *present {
            assert!(dump.contains(kind), "{src:?}: expected {kind}:\n{dump}");
        }
        for kind in *absent {
            assert!(!dump.contains(kind), "{src:?}: unexpected {kind}:\n{dump}");
        }
    }
}

/// `(source, node/token kinds that must appear, kinds that must not)`.
#[rustfmt::skip]
pub(crate) const SHAPES: &[(&str, &[&str], &[&str])] = &[
    // A vector continues across a continuation line (#351).
    ("x:1\n 2", &["VectorExpr"], &["ApplyExpr"]),
    ("x:1a\n 1c", &["VectorExpr"], &["ApplyExpr", "Error"]),
    ("x:(1\n 2 3)", &["VectorExpr"], &["ApplyExpr"]),
    // A symbol starts with `_` only touching a symbol before it; elsewhere
    // `` `_b `` is the null symbol, the verb `_` and `b`.
    ("`a`_b", &["VectorExpr"], &["Underscore"]),
    ("``_", &["VectorExpr"], &["Underscore"]),
    ("`:a`_b", &["VectorExpr"], &["Underscore"]),
    ("`a `_b", &["BinExpr", "Underscore"], &["VectorExpr"]),
    ("x`_a", &["BinExpr", "Underscore"], &["VectorExpr"]),
    ("1+", &["InfixProjection"], &[]),
    ("1+2", &["BinExpr"], &["InfixProjection"]),
    ("a +' b", &["BinExpr", "AdverbExpr"], &[]),
    ("a +/: b", &["BinExpr", "AdverbExpr"], &[]),
    ("x+/", &["InfixProjection", "AdverbExpr"], &["BinExpr"]),
    ("'[f;g]", &["IndexExpr", "VerbExpr"], &[]),
    ("x:'y", &["BinExpr", "AdverbExpr"], &["SignalExpr"]),
    ("'x+1", &["SignalExpr", "BinExpr"], &[]),
    // Brackets with nothing after are a dictionary; with columns, a table.
    ("([a:1;b:2])", &["DictExpr"], &["TableExpr", "TableKeys"]),
    ("([k:1 2] v:3 4)", &["TableExpr", "TableKeys"], &["DictExpr"]),
    ("([]a:1 2)", &["TableExpr"], &["DictExpr", "TableKeys"]),
    // An item ending in `:` only starts a vector, so `1` is not a vector.
    ("1 12:", &["ApplyExpr"], &["VectorExpr"]),
    // Before `from`, `where` is the function: no where clause.
    ("select a where b from t", &["FromClause"], &["WhereClause"]),
    // Only `where` ends a `from` clause: `by` there is a name.
    ("select from t by a", &["FromClause"], &["ByClause"]),
    // `by` ends a `where` clause, and the query applies to the rest.
    ("select from t where b by c", &["ApplyExpr", "WhereClause"], &["ByClause"]),
    // A column-0 `where` starts a new statement; an indented one continues.
    ("select a from t\nwhere b", &["FromClause"], &["WhereClause"]),
    ("select a from t\n where b", &["WhereClause"], &[]),
    ("select a\n by b from t", &["ByClause", "FromClause"], &[]),
    // `0::` is a verb word: infix, with an adverb, or alone.
    ("x 0::1", &["BinExpr"], &["Error"]),
    ("0::/", &["AdverbExpr"], &["Error"]),
    // A `-` after a noun with no space subtracts, from a boolean or byte too.
    ("x-1b", &["BinExpr"], &["Error"]),
    ("x - 1b", &["BinExpr"], &["Error"]),
    ("1 2-1b", &["BinExpr"], &["Error"]),
    ("(x)-0x01", &["BinExpr"], &["Error"]),
    // `':`, `/:`, `\:` and `.:` take any further `:`s as one word.
    ("x .: y", &["BinExpr"], &["Error"]),
    ("f/:::", &["AdverbExpr"], &["Error"]),
    ("f/:/::", &["AdverbExpr"], &["Error"]),
    // Any column-0 `\` line but `\` and exit is one system command
    // (`SystemCmd ` is the token, not its statement).
    ("\\:", &["SystemCmd "], &["Expr", "Error"]),
    ("\\::", &["SystemCmd "], &["Expr", "Error"]),
    ("\\+x", &["SystemCmd "], &["Expr", "Error"]),
    ("\\1 2", &["SystemCmd "], &["Expr", "Error"]),
    ("\\\"a\"", &["SystemCmd "], &["Expr", "Error"]),
    ("\\ ls", &["SystemCmd "], &["Expr", "Error"]),
    ("x:1\n\\_", &["SystemCmd "], &["Error"]),
    ("\\\\x", &["SystemCmd "], &["Expr", "Error"]),
    ("\\\\:", &["SystemCmd "], &["Expr", "Error"]),
    ("\\\\ x", &["Exit"], &["Expr", "Error"]),
    ("x f\\:y", &["EachLeft"], &["SystemCmd"]),
    ("(.:)", &["ParenExpr", "VerbExpr"], &["Error"]),
    ("x[1].:2", &["BinExpr", "IndexExpr"], &["Error"]),
    ("\"a\".::y", &["BinExpr"], &["Error"]),
    // A sign after `.:` makes a literal, as after any verb.
    ("x .:-1", &["BinExpr"], &["Error", "Minus"]),
    // After whitespace, or at a line start, `/::` starts a comment.
    ("x /:: y", &["ExprStmt"], &["EachRight", "\"y\""]),
    ("/:: y", &[], &["EachRight", "ExprStmt"]),
    ("select a by b where c from t", &["ByClause", "FromClause"], &["WhereClause"]),
    // `1e` then `+`: a projection of the real `1e`.
    ("1e+", &["InfixProjection"], &["Error"]),
    // A sign is part of a char's word.
    ("-1c", &["LiteralExpr"], &["ApplyExpr", "VerbExpr"]),
    ("-0Nc", &["LiteralExpr"], &["ApplyExpr", "VerbExpr"]),
    // A verb-valued argument or right operand composes (checked against q).
    ("g f+", &["Composition", "InfixProjection"], &["ApplyExpr"]),
    ("x+y+", &["Composition", "InfixProjection"], &["BinExpr"]),
    ("f g h+", &["Composition"], &["ApplyExpr"]),
    ("x,:+", &["Composition"], &["BinExpr"]),
    ("f x:y+", &["Composition", "BinExpr"], &[]),
    ("f:+/", &["BinExpr"], &["Composition"]),
    ("f::+", &["Composition"], &["BinExpr"]),
    ("g (x+)", &["ApplyExpr"], &["Composition"]),
    ("f[g+]", &["IndexExpr"], &["Composition"]),
    ("'`err", &["SignalExpr"], &[]),
    ("0Nm", &["Month"], &[]),
    ("0Ng", &["Guid"], &[]),
    ("0Nn", &["Timespan"], &[]),
    ("12:30", &["Minute"], &[]),
    ("12:30:45", &["Second"], &[]),
    ("0Nz", &["Datetime"], &[]),
    ("0xABCD", &["ByteList"], &[]),
    ("`:foo.csv", &["FileSymbolExpr"], &["LiteralExpr"]),
    ("([k:1 2] v:3 4)", &["TableExpr", "TableKeys"], &[]),
    ("([] v:3 4)", &["TableExpr"], &["TableKeys"]),
    (".q", &["Namespace"], &[]),
    (".q.func", &[], &["Namespace"]),
    ("{:42}", &["ReturnExpr"], &[]),
    ("x mmu y", &["BinExpr"], &[]),
    ("a in b", &["BinExpr"], &[]),
    ("1 within 2", &["BinExpr"], &[]),
    ("t lj u", &["BinExpr"], &[]),
    ("2 cut x", &["BinExpr"], &["ApplyExpr"]),
    ("f over x", &["BinExpr"], &["ApplyExpr"]),
    ("`t set x", &["BinExpr"], &["ApplyExpr"]),
    ("mmu", &["IdentExpr"], &[]),
    ("select[5] col from t", &["LimitClause"], &[]),
    ("select[5;>price] col from t", &["LimitClause", "OrderClause"], &[]),
    ("select[>price] col from t", &["OrderClause"], &[]),
    ("select a,b from t where c>0", &["WhereClause"], &[]),
    ("select sum a by b from t", &["ByClause"], &[]),
    ("delete from t where a>0", &["DeleteExpr", "FromClause", "WhereClause"], &[]),
    ("update s:sum v by g from t", &["UpdateExpr", "ByClause"], &[]),
    ("t:select a from t", &["SelectExpr", "BinExpr"], &[]),
    ("0!select a from t", &["SelectExpr"], &[]),
    ("select a:x, b:(x,y) from t", &["SelectExpr"], &[]),
    ("select (+/)price from t", &["SelectExpr", "AdverbExpr"], &[]),
    ("k)1+2", &["KLine"], &["DslStmt"]),
    // Only the words k reserves are infix on a `k)` line.
    ("k)x and y", &["ApplyExpr"], &["BinExpr"]),
    ("k)x in y", &["BinExpr"], &["ApplyExpr"]),
    ("k)and:1", &["BinExpr"], &["ReturnExpr"]),
    ("k)x in y\nx and y", &["BinExpr"], &["ApplyExpr"]),
    ("p)select * from t", &["DslStmt"], &[]),
    // `p)` mid-expression closes a paren; it is not a DSL escape.
    ("(3#p),fn", &[], &["DslLine", "DslStmt"]),
    // Space on both sides, or none before: subtraction, not a negative literal.
    ("1 2 3 - 23", &["BinExpr"], &["Integer \"-"]),
    ("3-1", &["BinExpr"], &[]),
];

#[rustfmt::skip]
pub(crate) const SNAPSHOTS: &[(&str, &str)] = &[
    // A vector continues across a continuation line, past comments and a
    // sign; a column-0 line still ends the statement (#351).
    ("1 /c\n 2", r#"Root
  ExprStmt
    VectorExpr
      LiteralExpr
        Integer "1"
      LiteralExpr
        Integer "2""#),
    ("1 2\n -3", r#"Root
  ExprStmt
    VectorExpr
      LiteralExpr
        Integer "1"
      LiteralExpr
        Integer "2"
      LiteralExpr
        Integer "-3""#),
    ("(1\n/c\n 2)", r#"Root
  ExprStmt
    ParenExpr
      LParen "("
      ExprStmt
        VectorExpr
          LiteralExpr
            Integer "1"
          LiteralExpr
            Integer "2"
      RParen ")""#),
    ("x:1\n2", r#"Root
  ExprStmt
    BinExpr
      IdentExpr
        Ident "x"
      Colon ":"
      LiteralExpr
        Integer "1"
  ExprStmt
    LiteralExpr
      Integer "2""#),
    // adverb_over_on_ident: f/  →  AdverbExpr(IdentExpr(f), /)
    ("f/", r#"Root
  ExprStmt
    AdverbExpr
      IdentExpr
        Ident "f"
      Slash "/""#),
    // adverb_scan_on_ident: f\  →  AdverbExpr(IdentExpr(f), \)
    ("f\\", r#"Root
  ExprStmt
    AdverbExpr
      IdentExpr
        Ident "f"
      Backslash "\\""#),
    // adverb_each_on_ident: f'  →  AdverbExpr(IdentExpr(f), ')
    ("f'", r#"Root
  ExprStmt
    AdverbExpr
      IdentExpr
        Ident "f"
      Each "'""#),
    // adverb_each_prior_on_ident: f':  →  AdverbExpr(IdentExpr(f), ':)
    ("f':", r#"Root
  ExprStmt
    AdverbExpr
      IdentExpr
        Ident "f"
      EachPrior "':""#),
    // adverb_each_right_on_ident: f/:  →  AdverbExpr(IdentExpr(f), /:)
    ("f/:", r#"Root
  ExprStmt
    AdverbExpr
      IdentExpr
        Ident "f"
      EachRight "/:""#),
    // adverb_each_left_on_ident: f\:  →  AdverbExpr(IdentExpr(f), \:)
    ("f\\:", r#"Root
  ExprStmt
    AdverbExpr
      IdentExpr
        Ident "f"
      EachLeft "\\:""#),
    // adverb_over_on_builtin: +/  →  AdverbExpr(VerbExpr(+), /)
    ("+/", r#"Root
  ExprStmt
    AdverbExpr
      VerbExpr
        Plus "+"
      Slash "/""#),
    // adverb_scan_on_builtin: +\  →  AdverbExpr(VerbExpr(+), \)
    ("+\\", r#"Root
  ExprStmt
    AdverbExpr
      VerbExpr
        Plus "+"
      Backslash "\\""#),
    // over_applied_to_args: +/[x]  →  IndexExpr(AdverbExpr(VerbExpr(+), /), [x])
    ("+/[x]", r#"Root
  ExprStmt
    IndexExpr
      AdverbExpr
        VerbExpr
          Plus "+"
        Slash "/"
      ArgList
        LBracket "["
        ExprStmt
          IdentExpr
            Ident "x"
        RBracket "]""#),
    // derived_infix: x f'y  →  BinExpr(x, AdverbExpr(f, '), y)
    ("x f'y", r#"Root
  ExprStmt
    BinExpr
      IdentExpr
        Ident "x"
      AdverbExpr
        IdentExpr
          Ident "f"
        Each "'"
      IdentExpr
        Ident "y""#),
    // infix_over: 1+/2  →  BinExpr(1, AdverbExpr(VerbExpr(+), /), 2)
    ("1+/2", r#"Root
  ExprStmt
    BinExpr
      LiteralExpr
        Integer "1"
      AdverbExpr
        VerbExpr
          Plus "+"
        Slash "/"
      LiteralExpr
        Integer "2""#),
    // infix_each_right: x,/:y  →  BinExpr(x, AdverbExpr(VerbExpr(,), /:), y)
    ("x,/:y", r#"Root
  ExprStmt
    BinExpr
      IdentExpr
        Ident "x"
      AdverbExpr
        VerbExpr
          Comma ","
        EachRight "/:"
      IdentExpr
        Ident "y""#),
    // infix_each_left: x,\:y  →  BinExpr(x, AdverbExpr(VerbExpr(,), \:), y)
    ("x,\\:y", r#"Root
  ExprStmt
    BinExpr
      IdentExpr
        Ident "x"
      AdverbExpr
        VerbExpr
          Comma ","
        EachLeft "\\:"
      IdentExpr
        Ident "y""#),
    // infix_each_prior: x-':y  →  BinExpr(x, AdverbExpr(VerbExpr(-), ':), y)
    ("x-':y", r#"Root
  ExprStmt
    BinExpr
      IdentExpr
        Ident "x"
      AdverbExpr
        VerbExpr
          Minus "-"
        EachPrior "':"
      IdentExpr
        Ident "y""#),
    // chained_adverbs_over_each_left: f/\:  →  AdverbExpr(AdverbExpr(IdentExpr(f), /), \:)
    ("f/\\:", r#"Root
  ExprStmt
    AdverbExpr
      AdverbExpr
        IdentExpr
          Ident "f"
        Slash "/"
      EachLeft "\\:""#),
    // seeded_over_bracket: f/[10;x]  →  IndexExpr(AdverbExpr(IdentExpr(f), /), ArgList)
    ("f/[10;x]", r#"Root
  ExprStmt
    IndexExpr
      AdverbExpr
        IdentExpr
          Ident "f"
        Slash "/"
      ArgList
        LBracket "["
        ExprStmt
          LiteralExpr
            Integer "10"
        Semi ";"
        ExprStmt
          IdentExpr
            Ident "x"
        RBracket "]""#),
    // seeded_scan_bracket: f\[10;x]  →  IndexExpr(AdverbExpr(IdentExpr(f), \), ArgList)
    ("f\\[10;x]", r#"Root
  ExprStmt
    IndexExpr
      AdverbExpr
        IdentExpr
          Ident "f"
        Backslash "\\"
      ArgList
        LBracket "["
        ExprStmt
          LiteralExpr
            Integer "10"
        Semi ";"
        ExprStmt
          IdentExpr
            Ident "x"
        RBracket "]""#),
    // each_keyword_form: count each x  →  BinExpr(IdentExpr(count), Ident(each), IdentExpr(x))
    ("count each x", r#"Root
  ExprStmt
    BinExpr
      IdentExpr
        Ident "count"
      Ident "each"
      IdentExpr
        Ident "x""#),
    // peach_keyword_form: f peach x  →  BinExpr(IdentExpr(f), Ident(peach), IdentExpr(x))
    ("f peach x", r#"Root
  ExprStmt
    BinExpr
      IdentExpr
        Ident "f"
      Ident "peach"
      IdentExpr
        Ident "x""#),
    // adverb_on_indexed_call: f[x]'  →  AdverbExpr(IndexExpr(IdentExpr(f), ArgList(x)), ')
    ("f[x]'", r#"Root
  ExprStmt
    AdverbExpr
      IndexExpr
        IdentExpr
          Ident "f"
        ArgList
          LBracket "["
          ExprStmt
            IdentExpr
              Ident "x"
          RBracket "]"
      Each "'""#),
    // integer_vector
    ("1 2 3", r#"Root
  ExprStmt
    VectorExpr
      LiteralExpr
        Integer "1"
      LiteralExpr
        Integer "2"
      LiteralExpr
        Integer "3""#),
    // float_vector
    ("1.0 2.0 3.0", r#"Root
  ExprStmt
    VectorExpr
      LiteralExpr
        Float "1.0"
      LiteralExpr
        Float "2.0"
      LiteralExpr
        Float "3.0""#),
    // symbol_list: adjacent backtick symbols are one vector, an item each
    // signature_pattern: a slot is a pattern expression; `:` checks a type
    ("{[(a;b);c:`long] c}", r#"Root
  ExprStmt
    Lambda
      LBrace "{"
      ParamList
        LBracket "["
        ExprStmt
          ListExpr
            LParen "("
            ExprStmt
              IdentExpr
                Ident "a"
            Semi ";"
            ExprStmt
              IdentExpr
                Ident "b"
            RParen ")"
        Semi ";"
        ExprStmt
          BinExpr
            IdentExpr
              Ident "c"
            Colon ":"
            LiteralExpr
              Symbol "`long"
        RBracket "]"
      ExprStmt
        IdentExpr
          Ident "c"
      RBrace "}""#),
    ("`a`b`c", r#"Root
  ExprStmt
    VectorExpr
      LiteralExpr
        Symbol "`a"
      LiteralExpr
        Symbol "`b"
      LiteralExpr
        Symbol "`c""#),
    // symbol_list_items: a null item, and a file symbol item
    ("``a`:x/y", r#"Root
  ExprStmt
    VectorExpr
      LiteralExpr
        Symbol "`"
      LiteralExpr
        Symbol "`a"
      FileSymbolExpr
        FileSymbol "`:x/y""#),
    // symbol_list_applied: a space ends the vector
    ("`a`b `c", r#"Root
  ExprStmt
    ApplyExpr
      VectorExpr
        LiteralExpr
          Symbol "`a"
        LiteralExpr
          Symbol "`b"
      LiteralExpr
        Symbol "`c""#),
    // symbols_with_spaces: application, not a list (q: `` `a `b `` is 'type)
    ("`a `b", r#"Root
  ExprStmt
    ApplyExpr
      LiteralExpr
        Symbol "`a"
      LiteralExpr
        Symbol "`b""#),
    // booleans_juxtapose: 0b 1b 0b  →  application, as in q (vectors are `010b`)
    ("0b 1b 0b", r#"Root
  ExprStmt
    ApplyExpr
      LiteralExpr
        Boolean "0b"
      ApplyExpr
        LiteralExpr
          Boolean "1b"
        LiteralExpr
          Boolean "0b""#),
    // vector_in_assignment: t: 1 2 3 — the user's reported case
    ("t: 1 2 3", r#"Root
  ExprStmt
    BinExpr
      IdentExpr
        Ident "t"
      Colon ":"
      VectorExpr
        LiteralExpr
          Integer "1"
        LiteralExpr
          Integer "2"
        LiteralExpr
          Integer "3""#),
    // func_applied_to_vector: f 1 2 3 — f applied to the vector 1 2 3
    ("f 1 2 3", r#"Root
  ExprStmt
    ApplyExpr
      IdentExpr
        Ident "f"
      VectorExpr
        LiteralExpr
          Integer "1"
        LiteralExpr
          Integer "2"
        LiteralExpr
          Integer "3""#),
    // vector_then_binop: 1 2 3 + 1 — vector addition
    ("1 2 3 + 1", r#"Root
  ExprStmt
    BinExpr
      VectorExpr
        LiteralExpr
          Integer "1"
        LiteralExpr
          Integer "2"
        LiteralExpr
          Integer "3"
      Plus "+"
      LiteralExpr
        Integer "1""#),
    // vector_indexed: 1 2 3 4 f — vector indexed/applied with f
    ("1 2 3 4 f", r#"Root
  ExprStmt
    ApplyExpr
      VectorExpr
        LiteralExpr
          Integer "1"
        LiteralExpr
          Integer "2"
        LiteralExpr
          Integer "3"
        LiteralExpr
          Integer "4"
      IdentExpr
        Ident "f""#),
    // vector_with_negative_elements: 1 2 3 -23 — space before minus, no space after → -23 is a negative literal
    ("1 2 3 -23", r#"Root
  ExprStmt
    VectorExpr
      LiteralExpr
        Integer "1"
      LiteralExpr
        Integer "2"
      LiteralExpr
        Integer "3"
      LiteralExpr
        Integer "-23""#),
    // vector_negative_floats
    ("1.0 -2.5 3.0", r#"Root
  ExprStmt
    VectorExpr
      LiteralExpr
        Float "1.0"
      LiteralExpr
        Float "-2.5"
      LiteralExpr
        Float "3.0""#),
    // negative_literal_after_paren: (-23) — after LParen → merge into single Integer "-23" token
    ("(-23)", r#"Root
  ExprStmt
    ParenExpr
      LParen "("
      ExprStmt
        LiteralExpr
          Integer "-23"
      RParen ")""#),
    // func_applied_to_single_arg_not_vector: f x — still ApplyExpr, not VectorExpr
    ("f x", r#"Root
  ExprStmt
    ApplyExpr
      IdentExpr
        Ident "f"
      IdentExpr
        Ident "x""#),
];
