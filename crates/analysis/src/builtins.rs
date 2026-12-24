//! q's built-in names, with the docs completion and hover show.
//!
//! [`BUILTINS`] holds exactly the names q reserves
//! ([`q_parser::RESERVED`]) plus the qSQL words `from` and `by`; a test
//! keeps the two in step. [`is_builtin`] also matches a built-in namespace
//! (`.q`, `.Q`, `.h`, `.j`, `.z`, `.m`) and its members.

use q_parser::ast::is_plain_in_k;
use q_parser::{SyntaxToken, is_builtin_infix, is_reserved, is_reserved_in_k};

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

/// The fewest and the most arguments that `word` runs with, if it is a
/// function of q's own: a word q reserves, unless code replaces that in `.q`,
/// an operator, or a function of `.Q` that traps or takes a table by name.
/// Fewer project it, and more are an error, but with a slot empty only once
/// the projection that makes is called, unless the function is written in q.
/// `None` for a word that is no function: a control word, `select` and the
/// like, or `csv`.
#[must_use]
pub fn rank(word: &str) -> Option<(usize, usize)> {
    const ANY: usize = usize::MAX;
    Some(match word {
        "do" | "if" | "while" | "select" | "exec" | "update" | "delete" | "csv" => return None,
        // q takes more of `lsq` and `mmu`, whatever they mean.
        ":" | "$" | "lsq" | "mmu" => (2, ANY),
        "?" => (2, 6),
        "!" | "@" | "." => (2, 4),
        // The rest of these iterate, so given an empty list call nothing.
        "enlist" | "fills" | "load" | "maxs" | "mins" | "prds" | "raze" | "rload" | "rsave"
        | "save" | "sums" => (1, ANY),
        // Given two, they start from the first.
        "deltas" | "differ" | "prev" | "ratios" => (1, 2),
        "aj" | "aj0" | "ajf" | "ajf0" | "ej" | "ssr" | ".Q.trp" | ".Q.trpd" | ".Q.dpt"
        | ".Q.ens" => (3, 3),
        "wj" | "wj1" | ".Q.dpft" | ".Q.dpts" => (4, 4),
        "ww" | ".Q.dpfts" => (5, 5),
        "<=" | ">=" | "<>" => (2, 2),
        _ if is_builtin_infix(word) || OPERATORS.iter().any(|(op, _)| *op == word) => (2, 2),
        _ if is_reserved(word) => (1, 1),
        _ => return None,
    })
}

/// The documented members of q's built-in namespaces `.Q`, `.h`, `.j` and
/// `.z`, which completion offers. `.Q`'s HDB members (`.Q.pf`, `.Q.pv`)
/// exist once a database is loaded, and `.z`'s callbacks (`.z.pg`) once a
/// script sets them. Sorted.
pub const BUILTIN_MEMBERS: &[&str] = &[
    ".Q.A",
    ".Q.D",
    ".Q.K",
    ".Q.M",
    ".Q.MAP",
    ".Q.P",
    ".Q.PD",
    ".Q.PV",
    ".Q.V",
    ".Q.a",
    ".Q.addmonths",
    ".Q.addr",
    ".Q.an",
    ".Q.atob",
    ".Q.b6",
    ".Q.bt",
    ".Q.btoa",
    ".Q.bv",
    ".Q.bvi",
    ".Q.chk",
    ".Q.cn",
    ".Q.dd",
    ".Q.def",
    ".Q.dpft",
    ".Q.dpfts",
    ".Q.dpt",
    ".Q.dpts",
    ".Q.dsftg",
    ".Q.en",
    ".Q.ens",
    ".Q.f",
    ".Q.fc",
    ".Q.ff",
    ".Q.fk",
    ".Q.fmt",
    ".Q.fpn",
    ".Q.fps",
    ".Q.fs",
    ".Q.fsn",
    ".Q.ft",
    ".Q.fu",
    ".Q.gc",
    ".Q.gz",
    ".Q.hdpf",
    ".Q.hg",
    ".Q.host",
    ".Q.hp",
    ".Q.id",
    ".Q.ind",
    ".Q.j10",
    ".Q.j12",
    ".Q.k",
    ".Q.l",
    ".Q.ld",
    ".Q.lo",
    ".Q.n",
    ".Q.nA",
    ".Q.opt",
    ".Q.par",
    ".Q.pd",
    ".Q.pf",
    ".Q.pn",
    ".Q.prf0",
    ".Q.pt",
    ".Q.pv",
    ".Q.qp",
    ".Q.qt",
    ".Q.res",
    ".Q.s",
    ".Q.s1",
    ".Q.sbt",
    ".Q.sha1",
    ".Q.trp",
    ".Q.ts",
    ".Q.ty",
    ".Q.u",
    ".Q.v",
    ".Q.view",
    ".Q.vp",
    ".Q.w",
    ".Q.x10",
    ".Q.x12",
    ".h.HOME",
    ".h.br",
    ".h.c0",
    ".h.c1",
    ".h.cd",
    ".h.code",
    ".h.d",
    ".h.ed",
    ".h.edsn",
    ".h.fram",
    ".h.ha",
    ".h.hb",
    ".h.hc",
    ".h.he",
    ".h.hn",
    ".h.hp",
    ".h.hr",
    ".h.ht",
    ".h.hta",
    ".h.htac",
    ".h.htc",
    ".h.html",
    ".h.http",
    ".h.hu",
    ".h.hug",
    ".h.hy",
    ".h.iso8601",
    ".h.jx",
    ".h.logo",
    ".h.nbr",
    ".h.pre",
    ".h.sa",
    ".h.sb",
    ".h.sc",
    ".h.td",
    ".h.text",
    ".h.tx",
    ".h.ty",
    ".h.uh",
    ".h.val",
    ".h.xd",
    ".h.xmp",
    ".h.xs",
    ".h.xt",
    ".j.j",
    ".j.jd",
    ".j.k",
    ".z.D",
    ".z.H",
    ".z.K",
    ".z.N",
    ".z.P",
    ".z.T",
    ".z.W",
    ".z.X",
    ".z.Z",
    ".z.a",
    ".z.ac",
    ".z.b",
    ".z.bm",
    ".z.c",
    ".z.d",
    ".z.e",
    ".z.ex",
    ".z.exit",
    ".z.ey",
    ".z.f",
    ".z.h",
    ".z.i",
    ".z.k",
    ".z.l",
    ".z.n",
    ".z.o",
    ".z.p",
    ".z.pc",
    ".z.pd",
    ".z.pg",
    ".z.ph",
    ".z.pi",
    ".z.pm",
    ".z.po",
    ".z.pp",
    ".z.pq",
    ".z.ps",
    ".z.pw",
    ".z.q",
    ".z.r",
    ".z.s",
    ".z.t",
    ".z.ts",
    ".z.u",
    ".z.vs",
    ".z.w",
    ".z.wc",
    ".z.wo",
    ".z.ws",
    ".z.x",
    ".z.z",
    ".z.zd",
];

/// Top-level namespace prefixes that are q built-ins. A reference like
/// `.q.foo`, `.Q.dd`, `.z.s` etc is always treated as resolved.
const BUILTIN_NS: &[&str] = &[".q", ".Q", ".h", ".j", ".z", ".m"];

/// True if `name` is a q built-in (verb, keyword, reserved word, or
/// member of a built-in namespace).
#[must_use]
pub fn is_builtin(name: &str) -> bool {
    lookup_doc(name).is_some() || in_builtin_namespace(name)
}

/// True if `name` is a built-in namespace or one of its members (`.q`,
/// `.q.til`, `.z.pg`). q defines them, but a script may assign them too.
#[must_use]
pub fn in_builtin_namespace(name: &str) -> bool {
    BUILTIN_NS.iter().any(|ns| {
        name.strip_prefix(ns)
            .is_some_and(|rest| rest.is_empty() || rest.starts_with('.'))
    })
}

/// The word of q's that the global `name` is: `count` for `.q.count`, which
/// a `k)` line under `\d .q` spells `count`. `.q` holds none of the words k
/// reserves.
#[must_use]
pub fn word_in_q(name: &str) -> Option<&str> {
    let word = name.strip_prefix(".q.")?;
    (is_reserved(word) && !is_reserved_in_k(word)).then_some(word)
}

/// Is `token` a word that is q's own where it stands: `count`, but not on a
/// `k)` line, where it is [a plain name](is_plain_in_k)?
#[must_use]
pub fn is_own_word(token: &SyntaxToken) -> bool {
    lookup_doc(token.text()).is_some() && !is_plain_in_k(token)
}

/// Doc string for a built-in, if one is registered.
#[must_use]
pub fn lookup_doc(name: &str) -> Option<&'static str> {
    let i = BUILTINS.binary_search_by_key(&name, |(n, _)| n).ok()?;
    Some(BUILTINS[i].1)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fmt::Write;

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
        assert!(
            BUILTIN_MEMBERS.is_sorted(),
            "BUILTIN_MEMBERS must stay sorted"
        );
        assert!(BUILTIN_MEMBERS.iter().all(|m| in_builtin_namespace(m)));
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

    /// q oracle: q defines each listed `.Q`, `.h` and `.j` member, except
    /// `.Q`'s, which loading a database defines.
    #[test]
    fn q_defines_the_members() {
        const HDB: &[&str] = &[
            ".Q.D", ".Q.P", ".Q.PD", ".Q.PV", ".Q.pd", ".Q.pf", ".Q.pn", ".Q.pv", ".Q.u", ".Q.vp",
        ];
        let Some(q) = q_test_support::q_bin() else {
            return;
        };
        let members: Vec<_> = BUILTIN_MEMBERS
            .iter()
            .filter(|m| !m.starts_with(".z.") && !HDB.contains(m))
            .copied()
            .collect();
        let members = format!("`{}", members.join("`"));
        let script = format!("-1 each string m where not @[{{get x;1b}};;0b] each m:{members};");
        let undefined = q_test_support::run_q(&q, &script).unwrap();
        assert!(undefined.is_empty(), "{undefined}");
    }

    /// q oracle: more arguments than [`rank`] says are an error, fewer a
    /// projection, and a function written in q has as many parameters. With a
    /// slot empty, more are an error by the time it is filled.
    #[test]
    fn ranks_match_q() {
        let Some(q) = q_test_support::q_bin() else {
            return;
        };
        let operators = OPERATORS.iter().map(|(op, _)| *op);
        let words = (q_parser::RESERVED.iter().copied()).chain(operators);
        let words = words.chain(["<=", ">=", "<>", ".Q.trp", ".Q.trpd", ".Q.dpt"]);
        let words = words.chain([".Q.ens", ".Q.dpft", ".Q.dpts", ".Q.dpfts"]);
        let mut script = String::from(
            "error:{[f;args]any(\"rank\";\"nyi\")~\\:@[{value x;\"\"};f,\"[\",(\";\"sv args),\"]\";{x}]}\n\
             rejects:{[f;n]error[f;n#enlist enlist\"1\"]and error[f;enlist[enlist\"1\"],(n-1)#enlist\"()\"]}\n\
             t:{[f;least;most]\n\
             \x20 g:value\"(\",f,\")\";\n\
             \x20 if[most<8;if[not all rejects[f]each most _1+til 8;-1 f,\" takes more than \",string most]];\n\
             \x20 if[most<8;if[not error[f,\"[\",(\";\"sv most#enlist enlist\"1\"),\";]\";enlist enlist\"1\"];-1 f,\" runs once filled\"]];\n\
             \x20 if[least>1;if[not 104h=type value f,\"[\",((least-2)#\";\"),\"1]\";-1 f,\" takes fewer than \",string least]];\n\
             \x20 if[100h=type g;if[not most=count value[g]1;-1 f,\" has other than \",string most]];}\n",
        );
        for word in words {
            if let Some((least, most)) = rank(word) {
                let word = q_test_support::qstr(word);
                writeln!(script, "t[{word};{least};{}];", most.min(9)).unwrap();
            }
        }
        let wrong = q_test_support::run_q(&q, &script).unwrap();
        assert!(wrong.is_empty(), "{wrong}");
    }

    #[test]
    fn lookup_doc_returns_doc() {
        assert_eq!(lookup_doc("count"), Some("Count elements"));
        assert_eq!(lookup_doc("nope_not_a_builtin"), None);
    }
}
