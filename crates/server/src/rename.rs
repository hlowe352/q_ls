//! `textDocument/rename` and `textDocument/prepareRename`.
//!
//! Renames every name [`crate::references::find_references`] finds, unless
//! that changes what the code means. Only a table knows its columns: a
//! name a qSQL clause reads, renamed to one of the table's columns, reads
//! that column instead.

use std::collections::HashMap;

use q_parser::{TextRange, TextSize};
use tower_lsp_server::ls_types::{Position, PrepareRenameResponse, TextEdit, Uri, WorkspaceEdit};

use crate::binder::Symbol;
use crate::builtins::in_builtin_namespace;
use crate::document::Document;
use crate::workspace_index::WorkspaceIndex;

/// The range and text of what the name under the cursor reads: `t` of
/// `t.c`.
pub fn prepare_rename(
    doc: &Document,
    pos: Position,
    workspace: &WorkspaceIndex,
) -> Option<PrepareRenameResponse> {
    let name = doc.bindings().name_at(doc.offset_of(pos))?;
    let (_, range) = workspace.target(doc, name);
    Some(PrepareRenameResponse::RangeWithPlaceholder {
        range: doc.range_of(range),
        placeholder: doc.text()[range].to_string(),
    })
}

/// Rename every occurrence of what the name at `pos` reads, if there is
/// a name there. Each occurrence keeps its own namespace prefix: renaming
/// `cache` in `\d .cache` to `tbl` rewrites `.cache.cache` as
/// `.cache.tbl`. A rename that would change what the code means is an
/// error saying why ([`check`]).
pub fn rename(
    doc: &Document,
    pos: Position,
    new_name: &str,
    uri: &Uri,
    workspace: &WorkspaceIndex,
) -> Result<Option<WorkspaceEdit>, String> {
    let Some(name) = doc.bindings().name_at(doc.offset_of(pos)) else {
        return Ok(None);
    };
    let (symbol, spelled) = workspace.target(doc, name);
    let old = doc.text()[spelled].rsplit('.').next().unwrap_or_default();
    let sites: Vec<Site> = workspace
        .reads(uri, doc, &symbol)
        .map(|(uri, doc, _, range)| {
            let prefix = doc.text()[range].strip_suffix(old).unwrap_or_default();
            Site {
                uri,
                doc,
                range,
                text: format!("{prefix}{new_name}"),
            }
        })
        .collect();
    check(&symbol, &sites, workspace).map_err(|why| format!("renaming to `{new_name}` {why}"))?;
    let mut changes: HashMap<Uri, Vec<TextEdit>> = HashMap::new();
    for site in sites {
        changes.entry(site.uri.clone()).or_default().push(TextEdit {
            range: site.doc.range_of(site.range),
            new_text: site.text,
        });
    }
    Ok(Some(WorkspaceEdit {
        changes: Some(changes),
        ..Default::default()
    }))
}

/// A name a rename rewrites: `range` of `doc` (at `uri`) becomes `text`.
struct Site<'a> {
    uri: &'a Uri,
    doc: &'a Document,
    range: TextRange,
    text: String,
}

/// Why renaming `symbol` at `sites` would change what the code means, as
/// the binder reads the renamed text: it must add no error, each site
/// must read one symbol, local where `symbol` is, outside q's own
/// namespaces (`.z.pg` handles a request), the same argument if a
/// parameter (`{x+1}` to `{y+1}` takes another), and that no other name
/// reads. The first site is the cursor's.
fn check(symbol: &Symbol, sites: &[Site], workspace: &WorkspaceIndex) -> Result<(), &'static str> {
    // The workspace with each renamed file re-bound, and each site's range
    // there. `WorkspaceIndex::reads` yields sites file by file, in order.
    let mut after = workspace.clone();
    let mut renamed = Vec::new();
    for here in sites.chunk_by(|a, b| a.uri == b.uri) {
        let (uri, doc) = (here[0].uri, here[0].doc);
        let (mut text, mut last) = (String::new(), 0);
        for site in here {
            text.push_str(&doc.text()[last..site.range.start().into()]);
            let start = TextSize::of(text.as_str());
            text.push_str(&site.text);
            renamed.push((uri, TextRange::new(start, TextSize::of(text.as_str()))));
            last = site.range.end().into();
        }
        text.push_str(&doc.text()[last..]);
        let edited = Document::new(text, doc.version());
        if edited.parse().errors.len() > doc.parse().errors.len() {
            return Err("makes the code an error");
        }
        after.insert(uri.clone(), edited);
    }
    let read = |(u, range): &(&Uri, TextRange)| {
        let d = after.get(u)?;
        let (read, spelled) = after.target(d, d.bindings().name_at(range.start().into())?);
        (spelled == *range).then_some(read)
    };
    let local = |s: &Symbol| matches!(s, Symbol::Local { .. });
    let new = read(&renamed[0])
        .filter(|n| {
            local(n) == local(symbol) && renamed.iter().all(|s| read(s).as_ref() == Some(n))
        })
        .ok_or("doesn't name one thing at every site")?;
    let builtin = |s: &Symbol| matches!(s, Symbol::Global(q) if in_builtin_namespace(q));
    if builtin(symbol) || builtin(&new) {
        return Err("touches a namespace q defines");
    }
    let unspelled = |s: &Symbol| {
        let mut sites = workspace.sites(s);
        sites.any(|(_, d, at)| !d.bindings().spells(at))
    };
    if unspelled(symbol) || unspelled(&new) {
        return Err("touches a name that q takes from a file or a function");
    }
    let nested = |a: &str, b: &str| a.strip_prefix(b).is_some_and(|r| r.starts_with('.'));
    let (uri, doc) = (sites[0].uri, sites[0].doc);
    // Where `.a` has a value, `.a.x` reads it, unless `.a.x` is defined too.
    let holds = |g: &str| {
        let mut names = (workspace.files()).flat_map(|(_, d)| {
            d.bindings()
                .names()
                .iter()
                .map(move |n| workspace.target(d, n).0)
        });
        names.any(|s| matches!(s, Symbol::Global(name) if nested(&name, g)))
    };
    if matches!(symbol, Symbol::Global(g) if holds(g)) {
        return Err("leaves the names in that namespace behind");
    }
    let renamed_doc = after.get(uri).expect("re-bound above");
    if renamed_doc.bindings().implicit(&new) != doc.bindings().implicit(symbol) {
        return Err("changes which argument a parameter is");
    }
    // `b.c` is member `c` of `b`'s value, so a global defined on either
    // side of the new name's dots is in use too (`b:5; b.c:1` signals).
    let collides = |g: &str| {
        matches!(&new, Symbol::Global(n) if nested(g, n) || nested(n, g))
            && !matches!(symbol, Symbol::Global(o) if o == g)
    };
    if after.reads(uri, renamed_doc, &new).count() != renamed.len()
        || workspace.all_idents().any(collides)
    {
        return Err("makes these sites read a name already in use");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::workspace_index::tests::{doc, index, markers, uri};
    use tower_lsp_server::ls_types::{Range, TextDocumentContentChangeEvent};

    /// The text of `case` after renaming the name at `«` to `new_name`, or
    /// why it is refused.
    fn renamed(case: &str, new_name: &str) -> Result<String, String> {
        let (src, cursor, _) = markers(case);
        let ws = index(&[("x.q", &src)]);
        let d = ws.get(&uri("x.q")).unwrap();
        let at = d.position_of(cursor);
        let edit = rename(d, at, new_name, &uri("x.q"), &ws)?;
        let mut edits = edit.unwrap().changes.unwrap().remove(&uri("x.q")).unwrap();
        // Last first, so each range is still where it was.
        edits.sort_by_key(|e| std::cmp::Reverse(e.range.start));
        let changes = edits.into_iter().map(|e| TextDocumentContentChangeEvent {
            range: Some(e.range),
            range_length: None,
            text: e.new_text,
        });
        Ok(d.with_changes(changes.collect(), 1).text().to_string())
    }

    /// Each site is rewritten in its own shape: a symbol keeps its tick, a
    /// dotted name its namespace.
    #[rustfmt::skip]
    const RENAMED: &[(&str, &str, &str)] = &[
        ("«foo:1; bar:foo+foo", "tbl", "tbl:1; bar:tbl+tbl"),
        ("\\d .cache\n«cache:1\nf:{`.cache.cache upsert (1;2)}", "tbl",
         "\\d .cache\ntbl:1\nf:{`.cache.tbl upsert (1;2)}"),
        ("\\d .cache\n«cache:1\n\\d .\nshow .cache.cache", "tbl",
         "\\d .cache\ntbl:1\n\\d .\nshow .cache.tbl"),
        ("«.n.a:@[value;`.n.a;10]", "b", ".n.b:@[value;`.n.b;10]"),
        ("«t:([]a:2 1)\n`a xasc`t\ncols`t\n![`t;();0b;`a]", "u", "u:([]a:2 1)\n`a xasc`u\ncols`u\n![`u;();0b;`a]"),
        ("`«s?`a`b\ne:`s$`a\ncount s", "dom", "`dom?`a`b\ne:`dom$`a\ncount dom"),
        ("f:{«a:1; a}", "b", "f:{b:1; b}"),
        ("f:{[«k] select from t where a<k}", "j", "f:{[j] select from t where a<j}"),
        ("f:{[«x] x+1}", "y", "f:{[y] y+1}"),          // a signature fixes the rank
        ("«a:1; a", "a.b", "a.b:1; a.b"),              // only the renamed name is gone
        (".ns.b:2; «a:1; a", ".ns.x", ".ns.b:2; .ns.x:1; .ns.x"), // a sibling
        ("«a:1; f:{b:1; b}; a", "b", "b:1; f:{b:1; b}; b"), // another lambda's local
        ("«foo:1", ".ns.x", ".ns.x:1"),                // a global may move
        ("«.a:([x:1]); .a.x", "b", ".b:([x:1]); .b.x"), // a dictionary
        ("\\d .ns\nt:([]a:1)\n\\d .\n«.ns.t.a", "v",     // a column read renames its table
         "\\d .ns\nv:([]a:1)\n\\d .\n.ns.v.a"),
    ];

    const PARAMETER: &str = "changes which argument a parameter is";
    const IN_USE: &str = "makes these sites read a name already in use";
    const NOT_ONE: &str = "doesn't name one thing at every site";
    const ERROR: &str = "makes the code an error";
    const BUILTIN: &str = "touches a namespace q defines";
    const NAMESPACE: &str = "leaves the names in that namespace behind";
    const UNSPELLED: &str = "touches a name that q takes from a file or a function";

    /// A rename that changes what the code means is refused, with why.
    #[rustfmt::skip]
    const REFUSED: &[(&str, &str, &str)] = &[
        // An implicit parameter is the argument at its position.
        ("f:{«x+1}", "y", PARAMETER),
        ("f:{«x+z}", "y", PARAMETER),                 // the rank stays 3
        ("f:{«a:1; a}", "z", PARAMETER),
        ("f:{«a:y; a}", "x", PARAMETER),
        // The new name already names something the sites would read.
        ("f:{a:1; «b:2; a+b}", "a", IN_USE),
        ("«a:1; b:2; a+b", "b", IN_USE),
        ("«a:1; b", "b", IN_USE),                     // even an unresolved one
        ("«k:5; select from t where a<k", "a", IN_USE), // ...or a query's
        // `b.c` is member `c` of `b`'s value.
        ("b:5; «a:1; a", "b.c", IN_USE),
        ("t:([]c:1); «a:1; a", "t.c", IN_USE),
        ("b.c:1; «a:1; b.c", "b", IN_USE),
        (".ns.b:2; «a:1; a", ".ns", IN_USE),
        ("\\d .ns\nb:1\n\\d .\n«a:1; a", ".ns.b.c", IN_USE),
        // `{z::1}` has rank 3, and `{x::7}` sets the parameter.
        ("«a:0; f:{a::1}", "z", NOT_ONE),
        ("«a:0; f:{a::1}", "x", NOT_ONE),
        // The sites would not read one thing.
        ("«a:1; f:{b:2; a+b}", "b", NOT_ONE),
        ("f:{«a:1; a}", "g.h", NOT_ONE),              // a local made global
        ("\\d .c\n«c:1\n\\d .\n.c.c", ".ns.x", NOT_ONE), // `.ns.x`, `.c..ns.x`
        ("«s:`a; `s$`a", "int", NOT_ONE),             // `` `int$ `` is a cast
        // The renamed text is an error.
        ("f:{«a:1; a}", "select", ERROR),
        ("f:{«a:1; a}", "count", ERROR),
        ("«foo:1", "1bad", ERROR),
        ("«foo:1", "with space", NOT_ONE),
        ("«foo:1", "", ERROR),
        ("«foo:1", ".z.p", ERROR),                    // read-only in q
        // q's own namespaces' names mean what q makes them.
        ("«foo:{x}", ".z.pg", BUILTIN),
        ("u:.Q.en[`:db;t]; «sym", "s", UNSPELLED),        // the function still makes `sym`
        ("load`:db/s; «s", "r", UNSPELLED),
        ("load`:db/s; «a:1", "s", UNSPELLED),
        ("«.z.pg:{x}", "pg", BUILTIN),
        (".a.x:1; key «.a", "b", NAMESPACE),
        ("\\d .a\nx:1\n\\d .\nkey`«.a", "b", NAMESPACE),
        (".a.b.x:1; key`«.a.b", "c", NAMESPACE),
        ("key «.a; .a.x", "b", NAMESPACE),              // defined out of sight
        ("«.a:``x!(::;1); .a.y:2; key .a", "b", NAMESPACE), // with a value too
        (".a.x:1; .a[`x]:2; «.a", "b", NAMESPACE),
        ("«.a:``x!(::;1)\n\\d .a\nx", "b", NAMESPACE),
    ];

    #[test]
    fn rewrites_each_site_in_its_shape() {
        for &(case, new_name, want) in RENAMED {
            assert_eq!(
                renamed(case, new_name).as_deref(),
                Ok(want),
                "{case} to {new_name}"
            );
        }
    }

    #[test]
    fn refuses_a_change_of_meaning() {
        for &(case, new_name, why) in REFUSED {
            let got = renamed(case, new_name);
            assert!(
                got.as_ref().is_err_and(|e| e.contains(why)),
                "{case} to {new_name}: {got:?}"
            );
        }
    }

    /// From a column read `.ns.t.a`, prepare covers only the table: the
    /// `.ns.t` (renamed in `RENAMED`).
    #[test]
    fn prepare_covers_a_column_reads_table() {
        let src = "\\d .ns\nt:([]a:1)\n\\d .\n.ns.t.a";
        let cursor = src.find(".ns.t.a").unwrap();
        let d = doc(src);
        let resp = prepare_rename(&d, d.position_of(cursor), &WorkspaceIndex::default());
        let Some(PrepareRenameResponse::RangeWithPlaceholder { range, placeholder }) = resp else {
            panic!("expected RangeWithPlaceholder: {resp:?}");
        };
        assert_eq!(
            (placeholder.as_str(), range),
            (
                ".ns.t",
                Range::new(Position::new(3, 0), Position::new(3, 5))
            )
        );
    }

    /// A builtin is no name: nothing to rename.
    #[test]
    fn builtins_are_not_renamed() {
        let builtin = doc("count x");
        let none = WorkspaceIndex::default();
        assert!(prepare_rename(&builtin, Position::new(0, 0), &none).is_none());
        let edit = rename(&builtin, Position::new(0, 0), "tally", &uri("x.q"), &none);
        assert_eq!(edit, Ok(None));
    }

    #[test]
    fn prepare_returns_identifier_range() {
        let d = doc("foo:1; foo+1");
        let resp =
            prepare_rename(&d, d.position_of(8), &WorkspaceIndex::default()).expect("prepare ok");
        let PrepareRenameResponse::RangeWithPlaceholder { range, placeholder } = resp else {
            panic!("expected RangeWithPlaceholder");
        };
        assert_eq!(placeholder, "foo");
        assert_eq!(range, Range::new(Position::new(0, 7), Position::new(0, 10)));
    }

    /// Renaming from the definition rewrites uses in other files. (From a
    /// use site is covered end-to-end in tests/lsp.rs.)
    #[test]
    fn rewrites_uses_in_other_files() {
        let (a, b) = (uri("a.q"), uri("b.q"));
        let idx = index(&[("b.q", "sharedFn 99")]);
        let edit = rename(
            &doc("sharedFn:{x+1}"),
            Position::new(0, 0),
            "newFn",
            &a,
            &idx,
        )
        .unwrap();
        let changes = edit.unwrap().changes.unwrap();
        assert_eq!(changes[&a][0].new_text, "newFn");
        assert_eq!(changes[&b][0].new_text, "newFn");

        // ...and is refused where another file's name would read it.
        let idx = index(&[("b.q", "sharedFn 99; newFn 1")]);
        let edit = rename(
            &doc("sharedFn:{x+1}"),
            Position::new(0, 0),
            "newFn",
            &a,
            &idx,
        );
        assert!(edit.is_err_and(|e| e.contains(IN_USE)));
    }
}
