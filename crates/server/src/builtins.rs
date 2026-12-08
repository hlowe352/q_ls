//! q's built-in names, with the docs completion and hover show.
//!
//! [`BUILTINS`] holds exactly the names q reserves
//! ([`q_parser::RESERVED`]) plus the qSQL words `from` and `by`; a test
//! keeps the two in step. [`is_builtin`] also matches a built-in namespace
//! (`.q`, `.Q`, `.h`, `.j`, `.z`, `.m`) and its members.

/// Every reserved q name, and `from` and `by`, with its doc. Sorted by name
/// (binary search).
pub const BUILTINS: &[(&str, &str)] = &[
    ("abs", "Absolute value"),
    ("acos", "Arc cosine"),
    ("aj", "As-of join"),
    ("aj0", "As-of join, keeping the right table's times"),
    ("ajf", "As-of join; right nulls keep the left value"),
    (
        "ajf0",
        "As-of join, keeping the right table's times; right nulls keep the left value",
    ),
    ("all", "All true"),
    ("and", "Logical AND / minimum"),
    ("any", "Any true"),
    ("asc", "Ascending sort"),
    ("asin", "Arc sine"),
    ("asof", "As-of lookup"),
    ("atan", "Arc tangent"),
    ("attr", "Attributes"),
    ("avg", "Average"),
    ("avgs", "Running averages"),
    ("bin", "Binary search: index of the last item <= y"),
    ("binr", "Binary search: index of the first item >= y"),
    ("by", "qSQL group-by clause"),
    ("ceiling", "Round up"),
    ("cols", "Column names"),
    ("cor", "Correlation"),
    ("cos", "Cosine"),
    ("count", "Count elements"),
    ("cov", "Covariance"),
    ("cross", "Cross product"),
    ("csv", "CSV separator"),
    ("cut", "Cut list"),
    ("delete", "qSQL delete statement"),
    ("deltas", "Differences"),
    ("desc", "Descending sort"),
    ("dev", "Standard deviation"),
    ("differ", "Differ from previous"),
    ("distinct", "Unique elements"),
    ("div", "Integer division"),
    ("do", "Do-loop control word"),
    ("dsave", "Save tables splayed and enumerated"),
    ("each", "Apply to each"),
    ("ej", "Equi-join"),
    ("ema", "Exponential moving average"),
    ("enlist", "Enlist"),
    ("eval", "Evaluate parse tree"),
    ("except", "Set difference"),
    ("exec", "qSQL exec statement"),
    ("exit", "Exit process"),
    ("exp", "Exponential"),
    ("fby", "Filter by"),
    ("fills", "Forward fill nulls"),
    ("first", "First element"),
    ("fkeys", "Foreign keys"),
    ("flip", "Transpose"),
    ("floor", "Round down"),
    ("from", "qSQL from clause"),
    ("get", "Get variable"),
    ("getenv", "Get env variable"),
    ("group", "Group indices"),
    ("gtime", "Greenwich time"),
    ("hclose", "Close handle"),
    ("hcount", "File size"),
    ("hdel", "Delete file"),
    ("hopen", "Open handle"),
    ("hsym", "File symbol"),
    ("iasc", "Indices ascending"),
    ("idesc", "Indices descending"),
    ("if", "If control word"),
    ("ij", "Inner join"),
    ("ijf", "Inner join; right nulls keep the left value"),
    ("in", "Membership"),
    ("insert", "Insert into table"),
    ("inter", "Set intersection"),
    ("inv", "Matrix inverse"),
    ("key", "Keys"),
    ("keys", "Key columns"),
    ("last", "Last element"),
    ("like", "Pattern match"),
    ("lj", "Left join"),
    ("ljf", "Left join; right nulls keep the left value"),
    ("load", "Load script"),
    ("log", "Natural log"),
    ("lower", "Lowercase"),
    ("lsq", "Least squares"),
    ("ltime", "Local time"),
    ("ltrim", "Left trim"),
    ("mavg", "Moving average"),
    ("max", "Maximum"),
    ("maxs", "Running maximums"),
    ("mcount", "Moving count"),
    ("md5", "MD5 hash"),
    ("mdev", "Moving deviation"),
    ("med", "Median"),
    ("meta", "Table metadata"),
    ("min", "Minimum"),
    ("mins", "Running minimums"),
    ("mmax", "Moving maximum"),
    ("mmin", "Moving minimum"),
    ("mmu", "Matrix multiply"),
    ("mod", "Modulo"),
    ("msum", "Moving sum"),
    ("neg", "Negate"),
    ("next", "Next element"),
    ("not", "Logical NOT"),
    ("null", "Is null"),
    ("or", "Logical OR / maximum"),
    ("over", "Reduce"),
    ("parse", "Parse string"),
    ("peach", "Parallel each"),
    ("pj", "Plus join"),
    ("prd", "Product"),
    ("prds", "Running products"),
    ("prev", "Previous element"),
    ("prior", "Apply with prior"),
    ("rand", "Random"),
    ("rank", "Rank"),
    ("ratios", "Ratios"),
    ("raze", "Flatten"),
    ("read0", "Read lines"),
    ("read1", "Read bytes"),
    ("reciprocal", "Reciprocal"),
    ("reval", "Restricted eval"),
    ("reverse", "Reverse"),
    ("rload", "Load a splayed table"),
    ("rotate", "Rotate"),
    ("rsave", "Save a table splayed"),
    ("rtrim", "Right trim"),
    ("save", "Save to file"),
    ("scan", "Accumulate"),
    ("scov", "Sample covariance"),
    ("sdev", "Sample std dev"),
    ("select", "qSQL select statement"),
    ("set", "Set variable"),
    ("setenv", "Set env variable"),
    ("show", "Display"),
    ("signum", "Sign"),
    ("sin", "Sine"),
    ("sqrt", "Square root"),
    ("ss", "String search"),
    ("ssr", "String search replace"),
    ("string", "To string"),
    ("sublist", "Sublist"),
    ("sum", "Sum"),
    ("sums", "Running sums"),
    ("sv", "Scalar from vector"),
    ("svar", "Sample variance"),
    ("system", "System command"),
    ("tables", "List tables"),
    ("tan", "Tangent"),
    ("til", "Range 0..n-1"),
    ("trim", "Trim whitespace"),
    ("type", "Type of value"),
    ("uj", "Union join"),
    ("ujf", "Union join; right nulls keep the left value"),
    ("ungroup", "Ungroup"),
    ("union", "Set union"),
    ("update", "qSQL update statement"),
    ("upper", "Uppercase"),
    ("upsert", "Upsert"),
    ("use", "Import a module's exports"),
    ("value", "Value"),
    ("var", "Variance"),
    ("view", "View definition"),
    ("views", "List views"),
    ("vs", "Vector from scalar"),
    ("wavg", "Weighted average"),
    ("where", "Where / indices"),
    ("while", "While-loop control word"),
    ("within", "Within range"),
    ("wj", "Window join"),
    (
        "wj1",
        "Window join over only the rows inside each window, without the one prevailing at its start",
    ),
    ("wsum", "Weighted sum"),
    ("ww", "Window join worker (behind wj and wj1)"),
    ("xasc", "Sort asc by col"),
    ("xbar", "Round to multiple"),
    ("xcol", "Rename columns"),
    ("xcols", "Reorder columns"),
    ("xdesc", "Sort desc by col"),
    ("xexp", "Power"),
    ("xgroup", "Group by"),
    ("xkey", "Set key columns"),
    ("xlog", "Log base x"),
    ("xprev", "Previous by n"),
    ("xrank", "Bucket rank"),
];

/// Primitive operator docs for hover: `(glyph, "dyadic / monadic")`.
pub const OPERATORS: &[(&str, &str)] = &[
    ("+", "Add (dyadic) / Flip (monadic)"),
    ("-", "Subtract (dyadic) / Negate (monadic)"),
    ("*", "Multiply (dyadic) / First (monadic)"),
    ("%", "Divide (dyadic) / Reciprocal (monadic)"),
    ("!", "Dict/key/enumerate (dyadic) / Til/key (monadic)"),
    ("&", "And/min (dyadic) / Where (monadic)"),
    ("|", "Or/max (dyadic) / Reverse (monadic)"),
    ("^", "Fill (dyadic) / Null (monadic)"),
    ("#", "Take (dyadic) / Count (monadic)"),
    ("_", "Drop/cut (dyadic) / Floor (monadic)"),
    ("~", "Match (dyadic) / Not (monadic)"),
    ("$", "Cast/pad (dyadic) / String (monadic)"),
    ("?", "Find/roll/deal (dyadic) / Distinct (monadic)"),
    ("@", "Apply/index (dyadic) / Type (monadic)"),
    (".", "Apply deep (dyadic) / Value (monadic)"),
    (",", "Join (dyadic) / Enlist (monadic)"),
    ("=", "Equal (dyadic) / Group (monadic)"),
    ("<", "Less than (dyadic) / Iasc (monadic)"),
    (">", "Greater than (dyadic) / Idesc (monadic)"),
    (":", "Assign (dyadic) / Identity (monadic)"),
];

/// Top-level namespace prefixes that are q built-ins. A reference like
/// `.q.foo`, `.Q.dd`, `.z.s` etc is always treated as resolved.
const BUILTIN_NS: &[&str] = &[".q", ".Q", ".h", ".j", ".z", ".m"];

/// True if `name` is a q built-in (verb, keyword, reserved word, or
/// member of a built-in namespace).
pub fn is_builtin(name: &str) -> bool {
    lookup_doc(name).is_some() || in_builtin_namespace(name)
}

/// True if `name` is a built-in namespace or one of its members (`.q`,
/// `.q.til`, `.z.pg`). q defines them, but a script may assign them too.
pub fn in_builtin_namespace(name: &str) -> bool {
    BUILTIN_NS.iter().any(|ns| {
        name.strip_prefix(ns)
            .is_some_and(|rest| rest.is_empty() || rest.starts_with('.'))
    })
}

/// Doc string for a built-in, if one is registered.
pub fn lookup_doc(name: &str) -> Option<&'static str> {
    let i = BUILTINS.binary_search_by_key(&name, |(n, _)| n).ok()?;
    Some(BUILTINS[i].1)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builtins_are_the_reserved_names_and_from_by() {
        assert!(
            BUILTINS.is_sorted_by_key(|(n, _)| *n),
            "BUILTINS must stay sorted"
        );
        let mut expected = [q_parser::RESERVED, &["by", "from"]].concat();
        expected.sort_unstable();
        let names: Vec<_> = BUILTINS.iter().map(|(n, _)| *n).collect();
        assert_eq!(names, expected);
    }

    #[test]
    fn is_builtin_classifies_names() {
        for n in [
            "each",
            "count",
            "select",
            "from",
            "where",
            "by",
            "string",
            "key",
            "keys",
            "cols",
            "type",
            "raze",
            "enlist",
            "if",
            "asin",
            "asof",
            "bin",
            "ema",
            "aj0",
            "use",
            "ww",
            ".q.id",
            ".Q.dd",
            ".z.s",
            ".h.iso8601",
        ] {
            assert!(is_builtin(n), "{n} should be builtin");
        }
        for n in ["foo", "year", "ic", "ij3", ".app.cfg", ".myns.x", "x", ""] {
            assert!(!is_builtin(n), "{n} should not be builtin");
        }
    }

    #[test]
    fn lookup_doc_returns_doc() {
        assert_eq!(lookup_doc("count"), Some("Count elements"));
        assert_eq!(lookup_doc("nope_not_a_builtin"), None);
    }
}
