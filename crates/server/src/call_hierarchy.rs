//! `textDocument/prepareCallHierarchy`, `callHierarchy/incomingCalls` and
//! `callHierarchy/outgoingCalls`.
//!
//! q has no call syntax distinct from other uses (`f x`, `f[x]`, `f each x`
//! and passing `f` as a value all read `f`), so a call is any read of a
//! global defined as a function ([`Bindings::function`]). A read belongs to
//! the function enclosing it ([`Bindings::caller`]), else to its script's
//! top level, which is an item of its own (a file).
//!
//! [`Bindings::function`]: crate::binder::Bindings::function
//! [`Bindings::caller`]: crate::binder::Bindings::caller

use std::collections::BTreeMap;

use q_parser::{TextRange, TextSize};
use smol_str::SmolStr;
use tower_lsp_server::ls_types::{
    CallHierarchyIncomingCall, CallHierarchyItem, CallHierarchyOutgoingCall, Position, Range,
    SymbolKind, Uri,
};

use crate::binder::{Name, Symbol};
use crate::document::Document;
use crate::workspace_index::WorkspaceIndex;

/// The function the name under the cursor defines, if it gives a whole
/// value; else each definition that makes a function of the global it
/// reads (changing part of `f` reads it).
pub fn prepare(
    doc: &Document,
    pos: Position,
    uri: &Uri,
    workspace: &WorkspaceIndex,
) -> Vec<CallHierarchyItem> {
    let bindings = doc.bindings();
    let Some(name) = bindings.name_at(doc.offset_of(pos)) else {
        return Vec::new();
    };
    let def = name.range.start().into();
    if bindings.assigns(def) {
        return function_item(uri, doc, def).into_iter().collect();
    }
    match workspace.target(doc, name) {
        (Symbol::Global(q), _) => functions(workspace, &q),
        (Symbol::Local { .. }, _) => Vec::new(),
    }
}

/// The reads of `item`'s global anywhere in the workspace, grouped by the
/// function or script top level each is in. A script has no callers.
pub fn incoming(
    item: &CallHierarchyItem,
    workspace: &WorkspaceIndex,
) -> Vec<CallHierarchyIncomingCall> {
    let Some((doc, Some(function))) = resolve(item, workspace) else {
        return Vec::new();
    };
    // Ordered, so callers come in the same order each time.
    let mut by_caller: BTreeMap<(&Uri, Option<u32>), Vec<Range>> = BTreeMap::new();
    let reads = workspace.reads(&item.uri, doc, &function.name.symbol);
    for (uri, d, _, range) in reads.filter(|(_, _, n, _)| !n.is_def()) {
        let caller = d.bindings().caller(range.start().into());
        let ranges = by_caller.entry((uri, caller)).or_default();
        ranges.push(d.range_of(range));
    }
    by_caller
        .into_iter()
        .filter_map(|((uri, caller), from_ranges)| {
            let d = workspace.get(uri)?;
            let from = match caller {
                Some(def) => function_item(uri, d, def)?,
                None => script_item(uri, d),
            };
            Some(CallHierarchyIncomingCall { from, from_ranges })
        })
        .collect()
}

/// The reads of global functions in `item`'s own code: its lambda's, less
/// any global function defined inside it, or a script's top level. Each
/// definition making a function of a global read is a callee.
pub fn outgoing(
    item: &CallHierarchyItem,
    workspace: &WorkspaceIndex,
) -> Vec<CallHierarchyOutgoingCall> {
    let Some((doc, scope)) = resolve(item, workspace) else {
        return Vec::new();
    };
    let bindings = doc.bindings();
    let lambda = scope.map(|f| f.lambda);
    let names = bindings.names();
    let names = match lambda {
        Some(l) => {
            let inside = |end| names.partition_point(|n| n.range.start() < end);
            &names[inside(l.start())..inside(l.end())]
        }
        None => names,
    };
    let mut by_callee: BTreeMap<SmolStr, Vec<Range>> = BTreeMap::new();
    for name in names.iter().filter(|n| !n.is_def()) {
        let caller = bindings.caller(name.range.start().into());
        if caller.and_then(|c| bindings.function(c)) != lambda {
            continue;
        }
        if let (Symbol::Global(q), range) = workspace.target(doc, name) {
            by_callee.entry(q).or_default().push(doc.range_of(range));
        }
    }
    by_callee
        .into_iter()
        .flat_map(|(q, from_ranges)| {
            functions(workspace, &q)
                .into_iter()
                .map(move |to| CallHierarchyOutgoingCall {
                    to,
                    from_ranges: from_ranges.clone(),
                })
        })
        .collect()
}

/// An item for each definition in the workspace making a function of the
/// global `qualified`.
fn functions(workspace: &WorkspaceIndex, qualified: &str) -> Vec<CallHierarchyItem> {
    let sites = workspace.resolve_global(qualified).into_iter().flatten();
    sites
        .filter_map(|(uri, def)| function_item(uri, workspace.get(uri)?, *def))
        .collect()
}

/// A global definition that makes a function.
struct Function<'a> {
    name: &'a Name,
    qualified: &'a str,
    lambda: TextRange,
}

impl<'a> Function<'a> {
    /// The definition at `def` in `doc`, if it gives a global a function.
    fn at(doc: &'a Document, def: u32) -> Option<Self> {
        let bindings = doc.bindings();
        let lambda = bindings.function(def)?;
        let name = bindings
            .name_at(def as usize)
            .filter(|n| n.range.start() == def.into())?;
        let Symbol::Global(qualified) = &name.symbol else {
            return None;
        };
        Some(Self {
            name,
            qualified,
            lambda,
        })
    }
}

/// The function the global definition at `def` makes, if it makes one,
/// named by its qualified name and spanning the name and its lambda.
fn function_item(uri: &Uri, doc: &Document, def: u32) -> Option<CallHierarchyItem> {
    let Function {
        name,
        qualified,
        lambda,
    } = Function::at(doc, def)?;
    Some(CallHierarchyItem {
        name: qualified.to_string(),
        kind: SymbolKind::FUNCTION,
        tags: None,
        detail: None,
        uri: uri.clone(),
        range: doc.range_of(name.range.cover(lambda)),
        selection_range: doc.range_of(name.range),
        data: None,
    })
}

/// The top level of the script `uri`, named by its file name.
fn script_item(uri: &Uri, doc: &Document) -> CallHierarchyItem {
    let file = uri
        .to_file_path()
        .and_then(|p| Some(p.file_name()?.to_string_lossy().into_owned()));
    let all = TextRange::up_to(TextSize::of(doc.text()));
    CallHierarchyItem {
        name: file.unwrap_or_else(|| uri.to_string()),
        kind: SymbolKind::FILE,
        tags: None,
        detail: None,
        uri: uri.clone(),
        range: doc.range_of(all),
        selection_range: doc.range_of(TextRange::empty(0.into())),
        data: None,
    }
}

/// The document `item` is in, with the function it is (`None` for a
/// script's top level). `None` when the document no longer has it.
fn resolve<'a>(
    item: &CallHierarchyItem,
    workspace: &'a WorkspaceIndex,
) -> Option<(&'a Document, Option<Function<'a>>)> {
    let doc = workspace.get(&item.uri)?;
    if item.kind == SymbolKind::FILE {
        return Some((doc, None));
    }
    let def = u32::try_from(doc.offset_of(item.selection_range.start)).ok()?;
    Some((doc, Some(Function::at(doc, def)?)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::workspace_index::tests::{index, markers, uri};

    /// The workspace of `src` as `a.q`, the items prepared at `cursor`.
    fn prepared(src: &str, cursor: usize) -> (WorkspaceIndex, Vec<CallHierarchyItem>) {
        let idx = index(&[("a.q", src)]);
        let a = uri("a.q");
        let d = idx.get(&a).unwrap();
        let items = prepare(d, d.position_of(cursor), &a, &idx);
        (idx, items)
    }

    /// Each range's start offset in `a.q`, sorted, with its item's name.
    fn sites<'a>(
        idx: &WorkspaceIndex,
        calls: impl Iterator<Item = (&'a CallHierarchyItem, &'a [Range])>,
    ) -> (Vec<usize>, String) {
        let d = idx.get(&uri("a.q")).unwrap();
        let mut sites: Vec<(usize, &str)> = calls
            .flat_map(|(item, ranges)| {
                ranges
                    .iter()
                    .map(|r| (d.offset_of(r.start), item.name.as_str()))
            })
            .collect();
        sites.sort_unstable();
        let names: Vec<&str> = sites.iter().map(|&(_, n)| n).collect();
        let mut offsets: Vec<usize> = sites.iter().map(|&(o, _)| o).collect();
        offsets.dedup();
        (offsets, names.join(" "))
    }

    #[test]
    fn prepare_finds_the_function() {
        // `«` marks the cursor and `»` each item's name.
        #[rustfmt::skip]
        let cases = [
            "»f:{x}; «f 1",
            "»f:{x}; »f:{y}; a:1; «f",          // each definition that makes one
            "f:{x}; «»f:{y}",                   // the one at the cursor
            "»f:{x}/; «f",                      // through an iterator
            "\\d .ns\n»f:{x}\n\\d .\n«.ns.f",
            "»f:{x}; «f[1]:2",                  // changing it reads it
            "f:{x}; «f:1",                      // giving it a value doesn't
            "a:1; «a",                          // not a function
            "f:{g:{x}; «g 1}",                  // a local isn't a global
            "f:{x}; «",
        ];
        for case in cases {
            let (src, cursor, want) = markers(case);
            let (idx, items) = prepared(&src, cursor);
            let d = idx.get(&uri("a.q")).unwrap();
            let mut got: Vec<usize> = items
                .iter()
                .map(|i| d.offset_of(i.selection_range.start))
                .collect();
            got.sort_unstable();
            assert_eq!(got, want, "{case}");
        }
    }

    #[test]
    fn incoming_calls_by_caller() {
        // `«` marks the function, `»` each call, and the callers are named
        // in the order of their calls (`a.q`: the top level).
        #[rustfmt::skip]
        let cases = [
            ("«f:{x}; g:{»f x}; »f 1; h:{{»f x} each y}", "g a.q h"),
            ("«f:{$[x;»f x-1;0]}", "f"),
            ("«f:{x}; g:{l:{»f x}; l 1}", "g"),
            ("«f:{x}; h:k:{»f x}", "h"),
            ("«f:{x}; g:{k::{»f x}; »f}", "k g"),
            ("\\d .ns\n«f:{x}\ng:{»f 1}\n\\d .\n».ns.f 2", ".ns.g a.q"),
            ("«f:{x}; f:1; g:{f:2; f}", ""),
            ("«f:{x}; g:{f[1]:2; f+:1; f::{y}}", ""),  // changing it isn't a call
        ];
        for (case, callers) in cases {
            let (src, cursor, want) = markers(case);
            let (idx, items) = prepared(&src, cursor);
            let calls = incoming(&items[0], &idx);
            let got = sites(
                &idx,
                calls.iter().map(|c| (&c.from, c.from_ranges.as_slice())),
            );
            assert_eq!(got, (want, callers.to_string()), "{case}");
        }
    }

    #[test]
    fn outgoing_calls_by_callee() {
        // `«` marks the function, `»` each call, and the callees are named
        // in the order of their calls.
        #[rustfmt::skip]
        let cases = [
            ("f:{x}; h:1; «g:{»f h; »f 2; l:{x}; l 1}", "f f"),
            ("f:{x}; «g:{k::{f x}; »k 1}", "k"),
            ("f:{x}; f:{y}; «g:{»f 1}", "f f"),
            ("f:{x}; «g:h:{»f 1}", "f"),
            ("t:([]c:1); f:{x}; «g:{t.c; »f.c}", "f"),
            ("«g:{x}", ""),
            ("f:{x}; «g:{f[1]:2; f+:1}", ""),
        ];
        for (case, callees) in cases {
            let (src, cursor, want) = markers(case);
            let (idx, items) = prepared(&src, cursor);
            let calls = outgoing(&items[0], &idx);
            let got = sites(
                &idx,
                calls.iter().map(|c| (&c.to, c.from_ranges.as_slice())),
            );
            assert_eq!(got, (want, callees.to_string()), "{case}");
        }
    }

    #[test]
    fn a_script_calls_from_its_top_level() {
        let (src, _, want) = markers("f:{x}; »f 1; h:{f x}; {»f x} each 1");
        let idx = index(&[("a.q", &src)]);
        let a = uri("a.q");
        let script = script_item(&a, idx.get(&a).unwrap());
        assert_eq!(script.name, "a.q");
        let spaced = "file:///my%20file.q".parse().unwrap();
        assert_eq!(script_item(&spaced, idx.get(&a).unwrap()).name, "my file.q");
        let calls = outgoing(&script, &idx);
        let got = sites(
            &idx,
            calls.iter().map(|c| (&c.to, c.from_ranges.as_slice())),
        );
        assert_eq!(got, (want, "f f".to_string()));
        assert_eq!(incoming(&script, &idx), []);
    }

    #[test]
    fn calls_across_files() {
        let idx = index(&[("a.q", "f:{x}"), ("b.q", "g:{f x}; f 1")]);
        let (a, b) = (uri("a.q"), uri("b.q"));
        let items = prepare(idx.get(&b).unwrap(), Position::new(0, 3), &b, &idx);
        assert_eq!((items.len(), &items[0].uri), (1, &a));
        let mut callers: Vec<(String, Uri)> = incoming(&items[0], &idx)
            .into_iter()
            .map(|c| (c.from.name, c.from.uri))
            .collect();
        callers.sort_by_key(|(n, _)| n.clone());
        assert_eq!(
            callers,
            [("b.q".into(), b.clone()), ("g".into(), b.clone())]
        );
        let g = prepare(idx.get(&b).unwrap(), Position::new(0, 0), &b, &idx);
        let called: Vec<Uri> = outgoing(&g[0], &idx)
            .into_iter()
            .map(|c| c.to.uri)
            .collect();
        assert_eq!(called, [a]);
    }

    #[test]
    fn a_stale_item_has_no_calls() {
        let idx = index(&[("a.q", "f:{x}; f 1")]);
        let a = uri("a.q");
        let mut item = prepare(idx.get(&a).unwrap(), Position::new(0, 0), &a, &idx).remove(0);
        item.selection_range = Range::new(Position::new(0, 3), Position::new(0, 4));
        assert_eq!(
            (incoming(&item, &idx), outgoing(&item, &idx)),
            (vec![], vec![])
        );
        // Nor does one naming a local function.
        let idx = index(&[("a.q", "f:{g:{x}; g 1}")]);
        assert_eq!(
            (incoming(&item, &idx), outgoing(&item, &idx)),
            (vec![], vec![])
        );
    }
}
