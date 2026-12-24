//! `textDocument/definition`: where the name under the cursor is defined.

use crate::document::Document;
use crate::workspace_index::WorkspaceIndex;
use tower_lsp_server::ls_types::{Location, Position, Range, Uri};

/// The nearest definition in this file of what the name reads
/// ([`WorkspaceIndex::target`]), else its definitions elsewhere in the
/// workspace.
pub fn goto_definition(
    doc: &Document,
    pos: Position,
    uri: &Uri,
    workspace: &WorkspaceIndex,
) -> Option<Vec<Location>> {
    let name = doc.bindings().name_at(doc.offset_of(pos))?;
    let (symbol, _) = workspace.target(doc, name);
    let defs = workspace.definitions(doc, &symbol, name.range.start());
    let locations: Vec<Location> = (defs.into_iter())
        .map(|(u, d, off)| {
            let p = d.position_of(off as usize);
            Location::new(u.unwrap_or(uri).clone(), Range::new(p, p))
        })
        .collect();
    (!locations.is_empty()).then_some(locations)
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use crate::workspace_index::tests::{doc, markers, uri};

    /// Same-file definition offset for the identifier at byte `cursor`.
    fn definition(src: &str, cursor: usize) -> Option<usize> {
        let d = doc(src);
        let resp = goto_definition(
            &d,
            d.position_of(cursor),
            &uri("x.q"),
            &WorkspaceIndex::default(),
        );
        resp.map(|locs| d.offset_of(locs[0].range.start))
    }

    /// Scoping cases: `«` marks the cursor, `»` the expected definition
    /// (absent = unresolved). Markers are removed before parsing.
    #[rustfmt::skip]
    const CASES: &[&str] = &[
        "fn:99;\nf:{[»fn] «fn+1}",                          // param beats global
        "fn:99;\nf:{»x:42; «x+fn}",                         // local beats global
        "»fn:99;\nbar:«fn",                                 // top level
        "»t:([]a:1 2);\ndelete from `«t",                   // a query changes a table, and defines none
        "\\d .n\n`»s?`a\n\\d .\n«s",                        // an enumeration's list is a root name
        "u:».Q.en[`:db;t]; «sym",                           // ...defined unspelled
        "load »`:db/s; «s",
        "\\d .ns\nx:1;»a::2\n\\d .\n«.ns.a",                    // only a line-start `a::` is root
        "\\d .ns\n»a::2\n\\d .\n«a",
        "\\d .ns\nc::3\n\r»b:2\n\\d .\n«.ns.b",               // a `\r` starts a line, out of the view's
        "\\d .ns\nc::3\n\r »b:2\n\\d .\n«.ns.b",
        "\\d .ns\nk)c::3\n\r»b:2\n\\d .\n«.ns.b",
        "»b:1\n\\d .ns\nb:10\na::«b+1",                      // a view's body reads the root
        "k)a:1;»b::2\nc:«b",                                // a `k)` line assigns as q does
        "\\d .ns\nk)»a:1\n\\d .\n«.ns.a",
        "\\d .ns\nk)»c::3\n\\d .\n«c",                       // ...a view in the root
        "k)\\d .ns\n»a:1\n\\d .\n«.ns.a",                    // ...and `\d` a command
        "k)»aj:1\nk)«aj",                                    // ...most of q's words too
        "\\d .q\nk)»aj:{x}\n\\d .\n«.q.aj",
        "k){»count:x;«count}",
        "k)k)»d:4\nx:«d",                                    // ...as does a `k)` line in one
        "»c:1\nk)/ c:2\nx:«c",                               // ...and `/` a comment
        "k)/\n»b:2\nx:«b",                                   // ...but opens no block comment
        "k)\\\n»b:2\nx:«b",                                  // ...nor ends the script
        "f:{x}; ».z.pg:{f x}; «.z.pg 1",                    // a q handler the script sets
        "\\d .n\n»f:{x}\n\\d .\n`«.n.f[2]",                      // an applied qualified symbol
        "»f:{x}\n\\d .n\ng:{`«..f 2}",                          // ...`..` is the root
        "».n.f:{x}; @[`«.n.f;2]",
        "».n.f:{x}; value(`«.n.f;2)",
        "».n.f:{x}; @[value;`«.n.f;0]",                     // ...through a trap
        "f:{[fn] g:{[»fn] «fn+1}; fn}",                     // inner param shadows outer
        "»a:100;\nf:{[a] g:{«a+1}; g[]}",                   // no closures: global, not outer param
        "f:{[a] g:{«a+1}; g[]}",                            // ...and outer param not visible
        "f:{[x] fn:99; x};\ng:{[y] «fn+y}",                 // other function's local
        "a:1;\n»a:2;\n«a",                                  // last definition before use
        "«a;\n»a:1",                                        // forward reference
        "f:{[x] x+«y}",                                     // undefined
        "f:{[(»a;b);c] «a+c}",                               // a pattern's names are parameters
        "f:{[»a:`long] «a}",                                 // ...with a type check
        "f:{[([k:»a]v:b)] «a}",
        "»g:1;\nf:{[a:«g] a}",                              // the check reads globals
        "a:1;\nf:{[»a b] «a}",                              // an item slot amends the global
        "f:{[».x.q:`j] 1};\n«.x.q",                         // a dotted slot with a check assigns it
        "([a;»b]):d;\n«b",                                   // a dictionary pattern names its entries
        "([k:»a]v:b):kt;\n«a",                               // ...a keyed table's, by value
        "([k:a]v:b):kt;\n«k",                               // ...not by key
        "»a:100;\nselect r:{«a+x} each a from t",           // a lambda in qSQL: a global, not a column
        "select r:{[»p] «p+1} each a from t",               // ...and its own parameters
        "»a:100;\nselect by {«a+x} b from t",               // ...in every clause
        "»a:100;\nselect from t where {«a<x} b",
        "»a:100;\nupdate c:{«a+x} b from t",
        "»a:100;\nselect c:{select «a from x} each b from t", // a query inside reads its own clauses
        "»tm:{x};\nupdate t:«tm ts from f",                // a clause reads a global, unless a column
        "»a:100;\nselect «a from t",
        "»g:1;\nselect n:count i by «g from t",
        "f:{[»k] select from t where a<«k}",                 // ...a parameter
        "f:{»h:7; select b:a+«h from t}",                    // ...a local
        "»tm:{x};\nf:{[ts] update t:«tm ts from f}",
        "f:»{select b:a+«x from t}",                         // ...an implicit x, always a parameter
        "»y:1;\nf:{select from t where a<«y}",               // ...a y only clauses read: the global
        "f:»{r:select from t where a<«y; y}",                // ...a y the lambda reads elsewhere
        "»a:1;\nselect b:a from t;\nselect from t where «a", // a query's own column names nothing
        "»a:1;\nselect[2;>«a] from t",                      // an order reads like a clause
        "f:{[»k] select[>«k] from t}",
        "a:1;\ndelete «a from t",                           // `delete`'s columns are columns
        "»b:01b;\nselect from t\nwhere «b",                  // a column-0 `where` is a new statement
        "»b:5;\nf:{select a:b:c from t; «b}",                // an inner `b:` in a column assigns nothing
        "»b:5;\nf:{update a:(b:c) from t where d:e; «b}",
        "f:{select[»k:1] from t; «k}",                        // a limit's count is ordinary code
        "»a:1;\nf:{select from t where c in exec c from a:t; «a}", // a query in a clause declares nothing
        "f:{»n:1; select from t where c in exec c from select[«n] from t}", // ...and reads like one
        "»m:1;\nselect[«m;>c] from t",
        "`a`b set 1 2;\n«a",                               // a vector names no table
        "`a`b upsert ([]c:1);\n«a",                        // ...for any verb
        "@[`»f;0;:;1];\n«f",                               // functional amend defines
        "@[`.;`»f;:;1];\n«f",                              // ...a namespace's entry
        "\\d .ns\n@[`.;`»f;:;1]\n\\d .\n«f",              // ...the root's, under `\d`
        "@[`.ns;`a`»b;:;1 2];\n«.ns.b",
        "@[`».ns;k;:;1];\n«.ns",                           // ...or the namespace, by a computed key
        "@[`f;;:;1];\n«f",                                 // a projection amends nothing
        "@[`f`g;0;neg];\n«f",                              // ...nor does a list of names
        "(@)[`»f;0;neg];\n«f",
        "@[(`»f);0;neg];\n«f",
        "set[`a`b;1 2];\n«a",                              // ...or call
        "»year:2026;\nyear+«year",                          // not reserved: q assigns it
        "f:{[»year] «year+1}",                              // ...so it can be a parameter
        "set[;1]`»t;\n«t",                                // a projection given its name
        "set[;1]@`»t;\n«t",
        "upsert[`»t](1;2);\n«t",
        ".Q.trp[set[`»t];1;{0}];\n«t",
        "insert[`»t]each 1 2;\n«t",                       // ...or applied where its value goes
        "f:upsert[`»t;];\n«t",
        "$[c;set[`»t;];0]1;\n«t",
        "`a`»t set'1 2;\n«t",                              // an iterator applies it to each item
        "set'[`a`»t;x];\n«t",
        "@[`.;;:;]'[`a`»t;f x];\n«t",
        "`»t set 1;\nset'[();`t];\n«t",
        "`»t set 1;\nset `t;\n«t",                       // an error, as `set` is infix
        "`»t set 1;\nset@`t;\n«t",
        "`»t set 1;\nset[`t;1;2];\n«t",                  // ...or given too many
        "@[`.;`»t;:;]1;\n«t",
        "(set)[`»t;1];\n«t",                               // parenthesised `set` assigns
        "set[;`t];\n«t",                                   // `t` is set's second argument
        "d:([(a:1);b:2]);\n«a",                            // an entry, not a variable
        "init:{».app.cfg:1};\nuse:«.app.cfg",               // dotted assign in lambda is global
        "init:{»counter::5};\nuse:«counter",                // `::` in lambda is global
        "»{0=count «x}",                                    // implicit x
        "{»x:42; «x+1}",                                    // local shadows implicit x
        "{[p] (»a;b;c):p; «a+b+c}",                         // list-pattern binding
        "\\d .cache\n»trackperf:{[id] id}\nadd:{«trackperf[1]}\n\\d .",
        "\\d .cache\n»trackperf:{[id] id}\n\\d .\nuse:«.cache.trackperf",
        "\\d .ns\n\\d\n»a:1\n\\d .\n«.ns.a",                     // a bare `\d` only shows the namespace
        "\\d .ns\nsystem \"d\"\n»a:1\n\\d .\n«.ns.a",            // ...as does `system "d"`
        "\\d .ns\n\\d   \n»a:1\n\\d .\n«.ns.a",                  // ...with trailing blanks
        "\\d .ns\nsystem \"d \"\n»a:1\n\\d .\n«.ns.a",
        "»a:1\n\\d.ns\n«a",                                     // `\d.ns` is a shell command
        "\\d\t.ns\n»a:1\n\\d .\n«.ns.a",                        // a tab is a blank too
        "»a:1\nsystem \"d.ns\"\n«a",
        "\\d .ns\n@[system;\"d foo\";{x}]\n»a:1\n\\d .\n«.ns.a",  // an error: a namespace starts with a dot
        // ...however `system` is applied to its one argument
        "system[\"d .ns\"]\n»a:1\n\\d .\n«.ns.a",
        "(system)[(\"d .ns\")]\n»a:1\n\\d .\n«.ns.a",
        "(system)@\"d .ns\"\n»a:1\n\\d .\n«.ns.a",
        "@[system;\"d .ns\"]\n»a:1\n\\d .\n«.ns.a",
        "@[(system);\"d .ns\";{x}]\n»a:1\n\\d .\n«.ns.a",     // a trap applies it too
        "»err:{x}\n@[system;\"d .ns\";«err]",                   // ...after reading its handler
        "»err:{x}\n@[system;\"d .ns\";{«err x}]",
        ".Q.trpd[{[a;b]system \"d .ns\"};(0;1);{0}]\n»a:1\n\\d .\n«.ns.a",
        "»a:1\n.Q.trp[{[a;b]system \"d .ns\"};0;{0}]\n«a",     // a projection
        "r: /c\n @[ /c\n system;\"d .ns\"]\n»a:1\n\\d .\n«.ns.a",
        "\\d .ns\nsystem[\"d .\"]\n»a:1\n«a",
        "»a:1\nsystem[\"d .ns\";]\n@[system;\"d .ns\";]\n«a",  // projections
        "@[system;;0]\"d .ns\"\n»a:1\n\\d .\n«.ns.a",      // ...given the rest run
        "{[x;y]system \"d .ns\"}[1]2\n»a:1\n\\d .\n«.ns.a",
        "»a:1\n.[{[x;y]system \"d .ns\"};(;1);{0}]\n«a",      // an error: `(;1)` is no list
        "»b:1\n\\d .ns\nb:2\n;{b}[]\n\\d .\n«b",              // a line may start with a `;`
        "\\d .ns\n»b:2\n;{«b}[]",
        "\\d .ns\nv::{x}\n»a:1\n\\d .\n«.ns.a",                // a view's line leaves the namespace alone
        "r:select a from {system \"d .ns\";x}[t] where a<`»h set 1;\n\\d .\n«.ns.h",  // `from` runs before `where`
        "r:select[1;>`»h set 1] a+{system \"d .ns\"}[] from t;\n\\d .\n«h",
        "{[x;y]system \"d .ns\"}[1]\n»a:1\n\\d .\n«a",          // a projection runs nothing
        "(»a:1;system \"d .ns\");\n«a",                        // q runs a list right to left
        "(system \"d .ns\";»a:1);\n\\d .\n«a",
        "»r:system \"d .ns\"\n«r",
        "»b:1\nsystem \"d .ns\";{«b}[]",                       // a line's lambdas compile before it runs
        "f:{system \"d .ns\"; «b};\n»b:1",                     // ...and their bodies run when called
        "{system \"d .ns\"}[]\n»a:1\n\\d .\n«.ns.a",
        "system . enlist \"d .ns\"\n»a:1\n\\d .\n«.ns.a",
        ".[system;enlist \"d .ns\"]\n»a:1\n\\d .\n«.ns.a",
        ".[(system);(enlist[\"d .ns\"]);{x}]\n»a:1\n\\d .\n«.ns.a",
        "»a:1\n@[show;\"d .ns\"]\n.[system;\"d .ns\";{x}]\n«a",  // `.` takes a list
        "»a:1\n.[system;(\"d .ns\";1);{x}]\n«a",              // of one argument
        ".[set;(`»t;1)];\n«t", ".[set;(`»t;1);{x}];\n«t",        // `.` gives `set` both arguments
        ".[upsert;enlist[`»t;1]];\n«t",
        ".Q.trpd[set;(`»t;1);{0}];\n«t", ".[@;(`»t;();:;1)];\n«t", // ...by any trap, or an amend applied
        ".Q.trp[system;\"d .ns\";{0}]\n»a:1\n\\d .\n«.ns.a",
        "»a:1\nsystem[1] \"d .ns\"\n«a",                      // only `system` itself runs a command
        "system \"d .foo\\t\"\n»a:1\n\\d .\n«.foo.a",           // a string's escapes are decoded
        "\\d .ns x\n»a:1\n\\d .\n«.ns.a",                       // `\d` takes only the first word
        "\\d .ns /c\n»a:1\n\\d .\n«.ns.a",
        "\\d .ns\n x\na:1\n\\d .\n«.ns.a",                    // q joins ` x` to `\d`: the namespace is `.ns\n`
        "\\d .ns\n x\n»a:1\n«a\n\\d .",                       // ...where `a` is defined
        "\\d .ns\r\n x\r\na:1\r\n\\d .\r\n«.ns.a",          // ...with CRLF too, as q drops the `\r`
        "\\d .ns\rb:2\n»a:1\n\\d .\n«.ns.a",                 // a bare `\r` is a blank
        "\\d\r.ns\n»a:1\n\\d .\n«.ns.a",                     // ...after `d` too
        "f:{[path] »a,:raze 1 2 3; «a}",                    // `,:` on a non-local amends a global
        "f:{a,:1 2; »a,:3 4; «a}",                          // ...last amend before use
        "f:{a:0; »a,:1; «a}",                               // `,:` on a local stays local
        "f:{[a] »a::5; «a}",                                // `::` on a param assigns the param
        "»g:1\nf:{[x] if[x in «g;:()]; g,:enlist x}",       // `,:` amends an existing global
        "init:{»n+::1};\nuse:«n",                           // `+::` in lambda is global
        "init:{op::+};\nuse:«op",                           // `op::+` composes: no definition
        "t:([]f:enlist {»loc:1; «loc})",                    // a lambda in a table keeps its locals
        // Dot notation reads a global's column
        "»t:([]age:1 2);\n«t.age",
        "\\d .ns\n»u:([]c:3 4)\nr:«u.c",
        "».ns.t:([]a:1 2);\n«.ns.t.a",
        "»a.b:([]c:1 2);\n«a.b.c",                          // the longest defined prefix
        "»d.x:1;\n«d.x",                                    // a defined member is itself
        "»t:([]a:1 2);\nf:{t:0; «t.a}",                     // only globals: not the local `t`
        "f:{t:([]a:1 2); «t.a}",
        "«missing.age",
    ];

    #[test]
    fn scoping_cases() {
        for case in CASES {
            let (src, cursor, defs) = markers(case);
            assert_eq!(
                definition(&src, cursor),
                defs.first().copied(),
                "case {case:?}"
            );
        }
    }

    /// Wide-stack thread: rowan's `GreenNode` drops recursively and
    /// dbmaint.q nests deep enough to overflow the default 2 MB test
    /// thread stack on teardown — not a logic issue.
    #[test]
    fn dbmaint_fn_resolves_to_lambda_param() {
        std::thread::Builder::new()
            .stack_size(8 * 1024 * 1024)
            .spawn(|| {
                let src = include_str!("../../parser/tests/data/real_q/dbmaint.q");
                let cursor = src.find("newVal:fn ").unwrap() + "newVal:".len();
                let lambda_open = src.find("fn1Col:{[").unwrap();
                let param = src[lambda_open..].find("fn]").unwrap() + lambda_open;
                assert_eq!(definition(src, cursor), Some(param));
            })
            .unwrap()
            .join()
            .unwrap();
    }

    #[test]
    fn cross_file_definition_is_namespace_qualified() {
        use crate::workspace_index::tests::index;
        // `f` inside `\d .ns` is `.ns.f`, defined in b.q — not root `f`.
        let idx = index(&[("b.q", "\\d .ns\nf:{x}\n\\d ."), ("c.q", "f:0")]);
        let src = "\\d .ns\nuse:f 1";
        let d = doc(src);
        let pos = d.position_of(src.find("f 1").unwrap());
        let locs = goto_definition(&d, pos, &uri("a.q"), &idx).unwrap();
        assert_eq!(
            locs.iter().map(|l| &l.uri).collect::<Vec<_>>(),
            [&uri("b.q")]
        );
        // `t.c` reads `t`, defined in b.q.
        let idx = index(&[("b.q", "t:([]c:1 2)")]);
        let d = doc("t.c");
        let locs = goto_definition(&d, Position::new(0, 0), &uri("a.q"), &idx).unwrap();
        assert_eq!(
            locs.iter().map(|l| &l.uri).collect::<Vec<_>>(),
            [&uri("b.q")]
        );
    }
}
