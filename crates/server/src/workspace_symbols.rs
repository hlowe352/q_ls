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
    use serde_json::{Value, json};

    /// The symbols found for `query`, as a client receives them, sorted.
    fn found(idx: &WorkspaceIndex, query: &str) -> Vec<Value> {
        let mut found: Vec<Value> = workspace_symbols(idx, query)
            .iter()
            .map(|s| serde_json::to_value(s).unwrap())
            .collect();
        found.sort_by_key(ToString::to_string);
        found
    }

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
            let idx = index(&[("a.q", &src)]);
            let mut sites: Vec<(usize, char)> = found(&idx, query)
                .iter()
                .map(|s| {
                    let start = serde_json::from_value(s["location"]["range"]["start"].clone());
                    let kind = if s["kind"] == json!(SymbolKind::FUNCTION) {
                        'F'
                    } else {
                        'V'
                    };
                    (d.offset_of(start.unwrap()), kind)
                })
                .collect();
            sites.sort_unstable();
            let (sites, found_kinds): (Vec<usize>, String) = sites.into_iter().unzip();
            assert_eq!((sites, found_kinds.as_str()), (want, kinds), "{case}");
        }
    }

    #[test]
    fn definitions_in_every_file() {
        let idx = index(&[("a.q", "f:1"), ("b.q", "f:2; g:3")]);
        let files: Vec<Value> = found(&idx, "f")
            .iter()
            .map(|s| s["location"]["uri"].clone())
            .collect();
        assert_eq!(files, [uri("a.q").as_str(), uri("b.q").as_str()]);
    }
}
