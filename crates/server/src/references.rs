//! `textDocument/references` — find all references to the symbol under
//! the cursor.
//!
//! "Same symbol" is the binder's: rebindings in one scope (`a:1; a:2; a`)
//! are one symbol; the same spelling in another scope is another symbol.
//! A name a qSQL clause reads is listed, though a column of the table by
//! that name, which only the table knows, would read instead.

use tower_lsp_server::ls_types::{Location, Position, Uri};

use crate::document::Document;
use crate::workspace_index::WorkspaceIndex;

/// Every name reading what the name under the cursor reads
/// ([`WorkspaceIndex::target`]), as the part that spells it (the `t` of
/// `t.c`): [`WorkspaceIndex::reads`].
pub fn find_references(
    doc: &Document,
    pos: Position,
    include_declaration: bool,
    uri: &Uri,
    workspace: &WorkspaceIndex,
) -> Vec<Location> {
    let Some(name) = doc.bindings().name_at(doc.offset_of(pos)) else {
        return Vec::new();
    };
    let (symbol, _) = workspace.target(doc, name);
    workspace
        .reads(uri, doc, &symbol)
        .filter(|(_, _, n, _)| include_declaration || !n.is_def())
        .map(|(u, d, _, range)| Location::new(u.clone(), d.range_of(range)))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::workspace_index::tests::{doc, index, markers, uri};
    use tower_lsp_server::ls_types::Range;

    /// Start offsets of single-file references from byte `cursor`.
    fn refs(src: &str, cursor: usize, include_decl: bool) -> Vec<usize> {
        let d = doc(src);
        let idx = WorkspaceIndex::default();
        find_references(&d, d.position_of(cursor), include_decl, &uri("x.q"), &idx)
            .into_iter()
            .map(|loc| d.offset_of(loc.range.start))
            .collect()
    }

    /// Cross-file references from `cursor` in `src` (file `a.q`), with the
    /// workspace holding `others`; returns the URIs of the hits.
    fn cross_refs(src: &str, cursor: usize, others: &[(&str, &str)]) -> Vec<Uri> {
        let d = doc(src);
        let idx = index(others);
        find_references(&d, d.position_of(cursor), true, &uri("a.q"), &idx)
            .into_iter()
            .map(|l| l.uri)
            .collect()
    }

    /// Single-file cases: `«` marks the cursor and `»` each expected
    /// reference (declarations included). The set must match exactly.
    #[rustfmt::skip]
    const CASES: &[&str] = &[
        "«»x:1; y:»x+»x; z:»x",
        "x:99; f:{[«»x] »x+1}; y:x",                        // param scope excludes outer x
        "f:{»a:1; »a:2; «»a}",                              // rebindings are one symbol
        "»a:1; «»a:2; »a",
        "a:1«; b:2;",                                       // not on an identifier
        // Tables named by backtick symbols in upsert / from clauses
        "\\d .cache\n«»cache:1\n\\d .\n`».cache.cache upsert 2",
        "\\d .cache\n«»cache:1\n\\d .\ndelete from `».cache.cache where 1b",
        "\\d .cache\n«»cache:1\n\\d .\nupdate x:now from `».cache.cache where 1b",
        "\\d .cache\n«»cache:1\n\\d .\ndrop:{delete from `».cache.cache where id in x}",
        "\\d .cache\n«»cache:1\n\\d .\nr:select id from ».cache.cache where 1b",
        // A qualified symbol q applies reads the global it names
        "«».n.f:{x}; `».n.f[2]; `».n.f 2; (`».n.f)@2; `».n.f . 2; @[`».n.f;2]; .[`».n.f;2]",
        "«».n.f:{x}; value `».n.f; get(`».n.f); value(`».n.f;2); value[`».n.f]; value@(`».n.f;2)",
        "«».n.f:{x}; eval(`».n.f;2); reval[(`».n.f;2)]; value[(`».n.f)]",
        "«».n.f:{x}; @[value;`».n.f]; @ /c\n [value;`».n.f]; @[eval;(`».n.f;2)]; (value)@`».n.f; .[value;enlist`».n.f]",
        "«».n.f:{x}; value enlist[`».n.f;2]; @[get;enlist[`».n.f;2];0]; value(value;`».n.f); value`».n.f`x; (value)@enlist[`».n.f;2]",
        "«».n.f:{x}; eval`».n.f`».n.f; eval(`g;`».n.f); reval enlist[`».n.f;2]; eval(g;(1;`.n.f)); eval(#:;`».n.f); eval(:;`.n.f;1); eval enlist[+:;`.n.f;1]; reval((::);`.n.f;1)",
        // ...but not in a projection of a list, nor alone in one
        "«».n.f:{x}; value(`.n.f;); eval(`.n.f;); value(`.n.f;1;); value enlist`.n.f; eval enlist`.n.f; value(;`.n.f)",
        // ...through a trap too
        "«».n.f:{x}; @[value;`».n.f;0]; @[get;(`».n.f);{x}]; .[eval;enlist`».n.f;`e]; `».n.f 2",
        "«».n.f:{x}; @[value;(`».n.f;2);0]; .[reval;enlist(`».n.f;2);0]",
        "«».n.a:@[value;`».n.a;10]",
        "«».n.f:{x}; .Q.trp[value;`».n.f;{0}]; .Q.trp[`».n.f;2;{0}]; .Q.trpd[value;enlist(`».n.f;2);{0}]",
        // ...and one way to apply applying another
        "«».n.f:{x}; .[@;(value;`».n.f;0)]; .[.;(value;enlist`».n.f;0)]; .Q.trpd[.Q.trp;(`».n.f;2;{0});{0}]; .[@;enlist[`».n.f;2]]",
        "«».n.f:{x}; @[value;;0]`».n.f; @[value;`».n.f;]0; @[;`».n.f;0]value; @[;;0][value]`».n.f; @[`».n.f;]2; @[value;;0](`».n.f;2)",
        "«».n.f:{x}; @[@[value;;0];`».n.f]; .Q.trp[value;;{0}]`».n.f; .[;enlist`».n.f;0]value; .[@[;;0];(value;`».n.f)]",
        "«».n.f:{x}; (0;1;(value) . enlist `».n.f); .Q.trp[g;0;{[e;b](value) . enlist `».n.f}]; $[0;1;(value) . (enlist `».n.f)]",
        "«».n.f:{x}; .[value;enlist . enlist `».n.f]; .[value;.[enlist;enlist`».n.f]]",
        // ...or an iterator, which applies it to each item
        "«».n.f:{x}; value each`a`».n.f; @[value;;0]each`».n.f`a; value each((`a;1);(`b;2);(`».n.f;3)); value'[enlist`».n.f]; value' `».n.f; @'[`».n.f;2]; @[value';`a`».n.f;0]; @[;;0]'[(value;count);`».n.f`.n.f]",
        "«».n.f:{x}; `».n.f each 1 2; `».n.f@'1 2; `».n.f'[1 2]; each[`».n.f;1 2]",
        // ...which applies its function to a symbol that is data
        "«».n.f:{x}; @[count;`.n.f;0]; .[value;(`.n.f;2);0]; @[value;(2;`.n.f);0]; @[{x};0;`.n.f]",
        // ...not one it passes as data
        "«».n.f:{x}; (`.n.f;`); g[`.n.f]; `.n.f`.n.g 2; value(2;`.n.f); `.n.f+2",
        "«».n.f:{x}; value[`d] `.n.f; value[`d](`.n.f;`x)",
        // ...an unqualified one in the namespace current there, as for `upsert`
        "«»f:{x}; `»f[2]; value `»f; @[value;`»f;0]; `»f@2; `»f . (2;3); `»f each 1 2; `f`g; (`f;2); g`f",
        "f:1\n\\d .n\n«»f:@[value;`»f;1]\ng:{`»f 0}\n\\d .\nvalue`».n.f; value`f",
        // A function that takes a table by name, however it is applied
        "«»t:x; `a xasc`»t; xdesc[`a;`»t]; `a xkey`»t; 1!`»t; 0!(`»t); (`a xasc)`»t; (`a xasc)each`u`»t; (`a xasc/:)`u`»t; xasc[`a]each`u`»t; .[xasc;(`a;`»t)]",
        "«»t:x; cols`»t; meta[`»t]; keys`»t; key`»t; fkeys`»t; cols@`»t; @[cols;`»t;0]; cols each`u`»t; save`»t; rsave`»t; `:d dsave`»t; save`u`»t; save(`u;`»t); save enlist`»t; `:d dsave`»t`u; .Q.v`»t; .Q.V`»t",
        "«»t:x; ?[`»t;();0b;()]; ?[`»t;c;b;a;1]; ?[`»t;c;b;a;1;o]; ![`»t;c;0b;`a]; ?[;();0b;()]each`u`»t",
        "\\d .n\n«»t:x; f:{cols`»t}; ?[`»t;();0b;()]; cols`..t\n\\d .\nt:1; meta`».n.t; .Q.dpft[`:d;p;`s;`t]",
        "«»t:x; .Q.dpft[`:d;p;`s;`»t]; .Q.dpt[`:d;p;`»t]; .Q.dpfts[`:d;p;`t;`»t;`s]; .Q.dpts[`:d;p;`»t;`s]; .Q.dpft[`:d;p;`s]`»t; .Q.dpt[`:d;p]`»t",
        "«»f:0 1; (`»f@)0; (`»f .)enlist 0; `»f over 0 1; `»f scan 0 1; `»f/[0 1]; over[`»f;0 1]",
        "«»t:x; select from[`»t]; {exec a from y:`»t}; select from[`t;u]; update a:5 from ([`t]); select from[`t;]",
        "«».n.f:0 1; (`».n.f@)0; `».n.f over 0 1",
        // ...not one that takes the symbol as data
        "«»t:x; count`t; type`t; `t xasc u; `t xkey u; cols`t`t; xasc[`t;u]; `a`b!`t; n!`t; `t xcol u; first`t; -8!`t; -3!`t; 0N!`t",
        // An enumeration reads its list, one in the root whatever `\d` says
        "`«»s?`a; `»s$`a; (`»s)$`a; $[`»s;`a]; $[`»s;]`a; $[`»s]`a; (`»s$)each`a`b; f:`»s$; .[$;(`»s;`a)]; `»..s$`a",
        "«»s:`a`b; `»s$/:`a`b; `»s$\\:`a`b; `»s$'`a`b; `»s`u$`a`b; `u`»s$'`a`b; $[`u`»s;`a`b]; select `»s$c from t",
        "«»s:`a`b; `»s!0 1; (`»s)!0 1; ![`»s;0 1]; (`»s!)0 1; `»s!/:(0 1;1 0); .[!;(`»s;0 1)]; `u`»s!'0 1",
        "«»s:`a`b; (`»s$')`a`b; f:`»s$'; (`u`»s$')`a`b; (`»s$/:)each x; (`»s!')0 1; f:$[`»s]; @[x;i;$[`»s]]; f:![`»s]; f:?[`»s]; (`»s?')x",
        "«»s:`a`b; (`»s;`u)$`a; enlist[`»s]$`a; enlist[`u;`»s]$'`a`b; $[(`»s;`u);`a]; (`s;)$`a; ((`s;1);`u)$`a",
        "\\d .n\ns:1\nf:{`»s$x}\n`»s$`a\n\\d .\n«»s:`a; `»s$`a",
        "«».n.s:`a; `».n.s$`a",
        // ...but a type's name is a cast, and a symbol keys a dictionary
        "«»int:`a; `int$2.5; `int`int2$1 2",
        "«»s:`a; `s`u!0 1; `s!([a:1]); `s!`a`b!1 2; `s!(`a`b!1 2); `s!d:([a:1]); `s!([k:1 2]v:3 4); `»s$[1b;2;3]; `a$`s; x!`s",
        // Qualified and bare forms are the same symbol
        "\\d .cache\n»cache:1\nf:{exec size from »cache}\n\\d .\nshow «».cache.cache",
        "\\d .cache\n«»cache:1\nf:{if[1b; exec size from »cache; 0]}",
        "\\d .cache\n«»cache:1\nevict:{[r] r:select lastaccess,id from »cache; r}",
        // `from` expressions are code; a clause reads a name unless the
        // table has that column, which only the table knows
        "«»f:{x}\nselect from »f[1]",
        "«»id:0j\nselect from `a xasc select »id from t",
        "«»id:0j\nselect date,»id from t",
        "«»id:0j\n$[1b; update lastaccess:now from t where »id=1; 0]",
        "«»tm:{x}\nupdate t:»tm ts from f; »tm 0",
        "f:{[«»k] select from t where a<»k; delete k from t}",
        // Symbols that are data, and table column definitions, are not refs
        "«»id:0j\nr`id",
        "«»id:0j\nr:`id",
        "\\d .cache\n«»id:0j\ncache:([id:`u#`long$()] size:`long$())\nuse:»id",
        // A column read `t.c` is a reference to `t`, from either name
        "«»t:([]age:1 2); »t.age+»t.age; »t",
        "»t:([]age:1 2); «»t.age; »t",
        "\\d .ns\n»u:([]c:3 4)\n\\d .\n«».ns.u.c",
    ];

    #[test]
    fn single_file_cases() {
        for case in CASES {
            let (src, cursor, want) = markers(case);
            assert_eq!(refs(&src, cursor, true), want, "case {case:?}");
        }
    }

    #[test]
    fn excludes_declaration_when_asked() {
        let src = "x:1; y:x+x";
        let cursor = src.find("x:1").unwrap();
        let r = refs(src, cursor, false);
        // Only the two uses, not the def.
        assert_eq!(r.len(), 2);
        assert!(r.iter().all(|&o| o != src.find("x:1").unwrap()));
    }

    #[test]
    fn cross_file_global_refs_found() {
        let uris = cross_refs("foo:1", 0, &[("b.q", "foo+2")]);
        assert!(uris.contains(&uri("b.q")), "ref in b.q: {uris:?}");
        // A column read in another file refers to `t`, as its `t`.
        let idx = index(&[("a.q", "t:([]c:1)"), ("b.q", "t.c")]);
        let d = idx.get(&uri("a.q")).unwrap();
        let locs = find_references(d, Position::new(0, 0), false, &uri("a.q"), &idx);
        let b = Range::new(Position::new(0, 0), Position::new(0, 1));
        assert_eq!(locs, [Location::new(uri("b.q"), b)]);
    }

    #[test]
    fn lambda_param_not_found_cross_file() {
        // Cursor on param `x`; a.q has a global `x:99`, b.q its own `x:77`.
        let src = "x:99\nf:{[x] x+1}";
        let d = doc(src);
        let idx = index(&[("b.q", "x:77")]);
        let pos = d.position_of(src.find("{[x]").unwrap() + 2);
        let locs = find_references(&d, pos, true, &uri("a.q"), &idx);
        assert!(locs.iter().all(|l| l.uri == uri("a.q")), "{locs:?}");
        let global_x = src.find("x:99").unwrap();
        assert!(
            locs.iter().all(|l| d.offset_of(l.range.start) != global_x),
            "global x:99 must not appear in param refs: {locs:?}"
        );
    }

    #[test]
    fn lambda_local_not_found_cross_file() {
        let src = "f:{x:42; x}";
        let uris = cross_refs(src, src.find("x:42").unwrap(), &[("b.q", "g:{x:99; x}")]);
        assert!(uris.iter().all(|u| *u == uri("a.q")), "{uris:?}");
    }

    /// Regression: `minus` (assigned inside `$[...]`) and `loc` in aoc.q's
    /// q1b lambda must find their refs from the def and the use.
    #[test]
    fn aoc_lambda_local_refs() {
        let src = include_str!("../../parser/tests/data/real_q/aoc.q");
        let def = src.find("minus:").unwrap();
        let usage = src.find("not minus").unwrap() + "not ".len();
        assert!(refs(src, def, true).len() >= 2);
        assert!(refs(src, usage, true).len() >= 2);
        assert_ne!(refs(src, def, false), [0usize; 0]);
        assert_ne!(refs(src, src.find("loc:").unwrap(), false), [0usize; 0]);
    }
}
