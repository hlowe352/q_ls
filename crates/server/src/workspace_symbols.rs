//! `workspace/symbol`: the globals defined anywhere in the workspace.

use tower_lsp_server::ls_types::{Location, OneOf, SymbolKind, WorkspaceSymbol};

use crate::workspace_index::WorkspaceIndex;

/// Each definition giving a whole value ([`Bindings::assigns`]) to a global
/// whose qualified name (`.ns.f`) [`matches`] `query`: a function if it
/// makes one ([`Bindings::function`]), else a variable.
///
/// [`Bindings::assigns`]: crate::binder::Bindings::assigns
/// [`Bindings::function`]: crate::binder::Bindings::function
pub fn workspace_symbols(workspace: &WorkspaceIndex, query: &str) -> Vec<WorkspaceSymbol> {
    workspace
        .all_idents()
        .filter(|name| matches(query, name))
        .flat_map(|name| {
            let sites = workspace.resolve_global(name).into_iter().flatten();
            sites.filter_map(move |(uri, def)| {
                let doc = workspace.get(uri)?;
                let bindings = doc.bindings();
                if !bindings.assigns(*def) {
                    return None;
                }
                let range = bindings.name_at(*def as usize)?.range;
                Some(WorkspaceSymbol {
                    name: name.to_string(),
                    kind: if bindings.function(*def).is_some() {
                        SymbolKind::FUNCTION
                    } else {
                        SymbolKind::VARIABLE
                    },
                    tags: None,
                    container_name: None,
                    location: OneOf::Left(Location::new(uri.clone(), doc.range_of(range))),
                    data: None,
                })
            })
        })
        .collect()
}

/// Do `query`'s characters appear in `name` in order, ignoring case? The
/// LSP spec's relaxed match: clients score and rank the results.
fn matches(query: &str, name: &str) -> bool {
    let mut name = name.chars().map(|c| c.to_ascii_lowercase());
    query
        .chars()
        .all(|q| name.any(|c| c == q.to_ascii_lowercase()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::workspace_index::tests::{doc, index, markers, uri};

    #[test]
    fn definitions_matching_the_query() {
        // `»` marks each symbol found, and the kinds are theirs in order.
        #[rustfmt::skip]
        let cases = [
            // Case is ignored; locals and parameters aren't symbols.
            ("»helper:{x+1}; »Help:2; f:{[help] local:help}", "help", "FV"),
            // The query's characters in order.
            ("»hlp:1; »h_e_l_p:2; ».u.hl.p:{x}; pleh:3", "hlp", "VVF"),
            // Qualified under `\d`; changing part of a value defines nothing.
            ("\\d .ns\n»help:{x}/\n\\d .\n`».ns.helped set 1; .ns.help[1]:2; .ns.help+:1", "ns.help", "FV"),
            ("»a:1; »f:{»a::{x}}; `t insert 1", "", "VFF"),
        ];
        for (case, query, kinds) in cases {
            let (src, _, want) = markers(case);
            let d = doc(&src);
            let mut idx = WorkspaceIndex::default();
            idx.insert(uri("a.q"), doc(&src));
            let mut found: Vec<(usize, char)> = workspace_symbols(&idx, query)
                .into_iter()
                .map(|s| {
                    let OneOf::Left(at) = s.location else {
                        unreachable!("every symbol has a range")
                    };
                    let kind = if s.kind == SymbolKind::FUNCTION {
                        'F'
                    } else {
                        'V'
                    };
                    (d.offset_of(at.range.start), kind)
                })
                .collect();
            found.sort_unstable();
            let (sites, found_kinds): (Vec<usize>, String) = found.into_iter().unzip();
            assert_eq!((sites, found_kinds.as_str()), (want, kinds), "{case}");
        }
    }

    #[test]
    fn definitions_in_every_file() {
        let idx = index(&[("a.q", "f:1"), ("b.q", "f:2; g:3")]);
        let mut files: Vec<String> = workspace_symbols(&idx, "f")
            .into_iter()
            .filter_map(|s| match s.location {
                OneOf::Left(at) => Some(at.uri.to_string()),
                OneOf::Right(_) => None,
            })
            .collect();
        files.sort();
        assert_eq!(files, [uri("a.q").to_string(), uri("b.q").to_string()]);
    }
}
