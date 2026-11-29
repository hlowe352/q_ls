//! Builtin keyword recognition for q.
//!
//! Lifted from tree-sitter-q `builtin_infix_func` (grammar.js:285-314), plus
//! `cut over prior rotate scan set xgroup` (verified infix in q 4.1).
//! Keep alphabetised for greppability and binary-search correctness.

const BUILTIN_INFIX: &[&str] = &[
    "and", "asof", "bin", "binr", "cor", "cov", "cross", "cut", "div", "dsave", "each", "ema",
    "except", "fby", "ij", "ijf", "in", "insert", "inter", "like", "lj", "ljf", "lsq", "mavg",
    "mcount", "mdev", "mmax", "mmin", "mmu", "mod", "msum", "or", "over", "peach", "pj", "prior",
    "rotate", "scan", "scov", "set", "setenv", "ss", "sublist", "sv", "uj", "ujf", "union",
    "upsert", "vs", "wavg", "within", "wsum", "xasc", "xbar", "xcol", "xcols", "xdesc", "xexp",
    "xgroup", "xkey", "xlog", "xprev", "xrank",
];

/// The names q 4.1 reserves: `key .q` and `.Q.res`, less `from` and `by`.
/// `parse` replaces each by its value, so none can be assigned (`count:1`
/// signals `'assign`) and, but for the control words `do`, `if` and
/// `while`, a select names one `x`.
const RESERVED: &[&str] = &[
    "abs",
    "acos",
    "aj",
    "aj0",
    "ajf",
    "ajf0",
    "all",
    "and",
    "any",
    "asc",
    "asin",
    "asof",
    "atan",
    "attr",
    "avg",
    "avgs",
    "bin",
    "binr",
    "ceiling",
    "cols",
    "cor",
    "cos",
    "count",
    "cov",
    "cross",
    "csv",
    "cut",
    "delete",
    "deltas",
    "desc",
    "dev",
    "differ",
    "distinct",
    "div",
    "do",
    "dsave",
    "each",
    "ej",
    "ema",
    "enlist",
    "eval",
    "except",
    "exec",
    "exit",
    "exp",
    "fby",
    "fills",
    "first",
    "fkeys",
    "flip",
    "floor",
    "get",
    "getenv",
    "group",
    "gtime",
    "hclose",
    "hcount",
    "hdel",
    "hopen",
    "hsym",
    "iasc",
    "idesc",
    "if",
    "ij",
    "ijf",
    "in",
    "insert",
    "inter",
    "inv",
    "key",
    "keys",
    "last",
    "like",
    "lj",
    "ljf",
    "load",
    "log",
    "lower",
    "lsq",
    "ltime",
    "ltrim",
    "mavg",
    "max",
    "maxs",
    "mcount",
    "md5",
    "mdev",
    "med",
    "meta",
    "min",
    "mins",
    "mmax",
    "mmin",
    "mmu",
    "mod",
    "msum",
    "neg",
    "next",
    "not",
    "null",
    "or",
    "over",
    "parse",
    "peach",
    "pj",
    "prd",
    "prds",
    "prev",
    "prior",
    "rand",
    "rank",
    "ratios",
    "raze",
    "read0",
    "read1",
    "reciprocal",
    "reval",
    "reverse",
    "rload",
    "rotate",
    "rsave",
    "rtrim",
    "save",
    "scan",
    "scov",
    "sdev",
    "select",
    "set",
    "setenv",
    "show",
    "signum",
    "sin",
    "sqrt",
    "ss",
    "ssr",
    "string",
    "sublist",
    "sum",
    "sums",
    "sv",
    "svar",
    "system",
    "tables",
    "tan",
    "til",
    "trim",
    "type",
    "uj",
    "ujf",
    "ungroup",
    "union",
    "update",
    "upper",
    "upsert",
    "use",
    "value",
    "var",
    "view",
    "views",
    "vs",
    "wavg",
    "where",
    "while",
    "within",
    "wj",
    "wj1",
    "wsum",
    "ww",
    "xasc",
    "xbar",
    "xcol",
    "xcols",
    "xdesc",
    "xexp",
    "xgroup",
    "xkey",
    "xlog",
    "xprev",
    "xrank",
];

/// True if `text` is a name q reserves ([`RESERVED`]).
#[must_use]
pub fn is_reserved(text: &str) -> bool {
    RESERVED.binary_search(&text).is_ok()
}

/// True if `text` names a builtin q verb that is conventionally used infix.
#[must_use]
pub fn is_builtin_infix(text: &str) -> bool {
    BUILTIN_INFIX.binary_search(&text).is_ok()
}

#[cfg(test)]
mod tests {
    use super::{BUILTIN_INFIX, RESERVED, is_builtin_infix, is_reserved};

    #[test]
    fn table_sorted_and_lookup_works() {
        assert!(BUILTIN_INFIX.is_sorted(), "BUILTIN_INFIX must stay sorted");
        assert!(RESERVED.is_sorted(), "RESERVED must stay sorted");
        let unreserved: Vec<_> = BUILTIN_INFIX.iter().filter(|kw| !is_reserved(kw)).collect();
        assert!(
            unreserved.is_empty(),
            "infix builtins q does not reserve: {unreserved:?}"
        );
        assert!(BUILTIN_INFIX.iter().all(|kw| is_builtin_infix(kw)));
        for s in ["foo", "bar", "select", "from", "where", "by", "x", ""] {
            assert!(!is_builtin_infix(s), "{s} should not be recognised");
        }
    }
}
