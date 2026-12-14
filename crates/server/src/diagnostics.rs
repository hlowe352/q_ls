use crate::binder::{Role, Symbol};
use crate::builtins::in_builtin_namespace;
use crate::config::Config;
use crate::document::Document;
use crate::syntax::{first_token, lambda_at};
use crate::workspace_index::WorkspaceIndex;
use q_parser::SyntaxKind;
use q_parser::ast::{Call, Lambda, compile_order, slots, unparen};
use std::collections::{HashMap, HashSet};
use tower_lsp_server::ls_types::{Diagnostic, DiagnosticSeverity, DiagnosticTag, Range};

/// Every diagnostic on `doc`, reading the other files of `workspace`.
pub fn compute_diagnostics(
    doc: &Document,
    workspace: &WorkspaceIndex,
    config: &Config,
) -> Vec<Diagnostic> {
    syntax_diagnostics(doc)
        .chain(unresolved_reference_warnings(doc, workspace, config))
        .chain(dictionary_dot_warnings(doc, workspace))
        .chain(node_diagnostics(doc, workspace))
        .chain(unassigned_local_errors(doc))
        .chain(unused_local_hints(doc))
        .chain(repeated_param_warnings(doc))
        .collect()
}

/// The parser's errors and warnings on `doc`, which read no other file.
pub fn syntax_diagnostics(doc: &Document) -> impl Iterator<Item = Diagnostic> + '_ {
    let parse = doc.parse();
    let errors = parse.errors.iter().map(|e| (e, DiagnosticSeverity::ERROR));
    let warnings = parse
        .warnings
        .iter()
        .map(|e| (e, DiagnosticSeverity::WARNING));
    errors
        .chain(warnings)
        .map(|(e, severity)| diagnostic(doc, e.offset, e.len, severity, e.message.clone()))
}

/// A hint tagged unnecessary, which editors fade: code that does nothing.
fn faded(doc: &Document, offset: usize, len: usize, message: String) -> Diagnostic {
    Diagnostic {
        tags: Some(vec![DiagnosticTag::UNNECESSARY]),
        ..diagnostic(doc, offset, len, DiagnosticSeverity::HINT, message)
    }
}

fn diagnostic(
    doc: &Document,
    offset: usize,
    len: usize,
    severity: DiagnosticSeverity,
    message: String,
) -> Diagnostic {
    Diagnostic {
        range: Range::new(doc.position_of(offset), doc.position_of(offset + len)),
        severity: Some(severity),
        source: Some("q-ls".into()),
        message,
        ..Default::default()
    }
}

/// Warn on uses of a global whose target ([`Name::target`](crate::binder::Name::target): `t` of `t.c`)
/// is defined neither in this file nor in the workspace nor by the config's
/// `suppress_unresolved`, which names globals defined at run time (`.ns.a`
/// for a bare `a` under `\d .ns`). A name spelled in a built-in
/// namespace (`.z.s`) is q's. A name is also defined when
/// it is a prefix of one at a dot (`.u` and `ab` are namespaces once `.u.x`
/// or `ab.b` exist). A name in a qSQL clause may be the table's column, so
/// it is never unresolved.
fn unresolved_reference_warnings<'a>(
    doc: &'a Document,
    workspace: &'a WorkspaceIndex,
    config: &'a Config,
) -> impl Iterator<Item = Diagnostic> + 'a {
    let bindings = doc.bindings();
    bindings.names().iter().filter_map(move |name| {
        let Symbol::Global(qualified) = &name.symbol else {
            return None;
        };
        if name.role == Role::Column {
            return None;
        }
        let text = &doc.text()[name.range];
        let defined =
            |q: &str| workspace.is_defined(doc, q) || config.suppress_unresolved.contains(q);
        let resolved = name.is_def()
            || in_builtin_namespace(text)
            || matches!(name.target(defined).0, Symbol::Global(t) if defined(&t))
            || {
                let member = format!("{qualified}.");
                let mut names = bindings
                    .globals()
                    .map(|(n, _)| n)
                    .chain(workspace.all_idents())
                    .chain(config.suppress_unresolved.iter().map(String::as_str));
                names.any(|n| n.starts_with(&member))
            };
        (!resolved).then(|| {
            // An implicit parameter's name, in a lambda that names its own.
            let signed = matches!(text.split('.').next(), Some("x" | "y" | "z"))
                && lambda_at(&doc.parse().syntax(), name.range.start().into())
                    .is_some_and(|l| l.param_slots().is_some());
            let why = if signed {
                ": a lambda with a signature takes only the parameters it names"
            } else {
                ""
            };
            diagnostic(
                doc,
                name.range.start().into(),
                text.len(),
                DiagnosticSeverity::WARNING,
                format!("unresolved reference `{text}`{why}"),
            )
        })
    })
}

/// Warn on `d.k` where every definition of the global `d` it reads holds a
/// value q's dot notation certainly signals on (see `binder::Dot`): it
/// reads only tables and namespaces (not `d:([a:1])`, `d:1!t`, `d:5`), and
/// assigns (`d.k:v`) only into namespaces (not `d:([]a:1 2)` either).
/// Every definition counts, wherever it is, so `d.k:1; d:5` warns though
/// `d` is still a namespace when `d.k:1` runs. In a qSQL clause `d` may be
/// a column (`s.name`, through a foreign key), so a clause never warns.
fn dictionary_dot_warnings<'a>(
    doc: &'a Document,
    workspace: &'a WorkspaceIndex,
) -> impl Iterator<Item = Diagnostic> + 'a {
    let bindings = doc.bindings();
    bindings.names().iter().filter_map(move |name| {
        if name.role == Role::Column {
            return None;
        }
        let assigning = name.is_def();
        let (target, spelled) = if assigning {
            workspace.head(doc, name)?
        } else {
            workspace.target(doc, name)
        };
        if !matches!(target, Symbol::Global(_)) || target == name.symbol {
            return None;
        }
        let signals = (workspace.every_definition(doc, &target))
            .all(|(d, off)| d.bindings().dot(off).signals(assigning));
        let shown = &doc.text()[spelled];
        signals.then(|| {
            let message = if assigning {
                format!("`{shown}` is not a namespace: dot notation assigns only into namespaces")
            } else {
                format!("`{shown}` is neither a table nor a namespace: dot notation reads only tables and namespaces")
            };
            diagnostic(
                doc,
                name.range.start().into(),
                name.range.len().into(),
                DiagnosticSeverity::WARNING,
                message,
            )
        })
    })
}

/// The diagnostics a single node shows, in one walk of the tree, which
/// costs as much as all the checks on it: a call's [rank](rank_warning)
/// and a lambda's [unreachable statements](unreachable_hint).
fn node_diagnostics<'a>(
    doc: &'a Document,
    workspace: &'a WorkspaceIndex,
) -> impl Iterator<Item = Diagnostic> + 'a {
    doc.parse()
        .syntax()
        .descendants()
        .filter_map(move |node| match node.kind() {
            SyntaxKind::Lambda => unreachable_hint(doc, &Lambda::cast(node)?),
            _ => rank_warning(doc, workspace, &Call::cast(node)?),
        })
}

/// Warn on a call with more arguments than its function takes, as q
/// signals `'rank`: `{x}[1;2]`, or `f[1;2;3]` where every definition of `f`
/// (in the workspace, for a global) assigns a lambda of lower rank
/// (`f:{x+y}`). Argument slots count as q counts them (`f[]` is one,
/// `f[1;]` two); a function from anything but a lambda is unknown. Only
/// definitions the binder sees count: one by functional amend
/// (`` @[`.;`f;:;g] ``) or `value "f:…"` goes unseen, and a callee in a
/// qSQL clause may be the table's column.
fn rank_warning(doc: &Document, workspace: &WorkspaceIndex, call: &Call) -> Option<Diagnostic> {
    let bindings = doc.bindings();
    let rank = if let Some(lambda) = call.callee().and_then(Lambda::cast) {
        bindings.rank(lambda.syntax().text_range().start().into())?
    } else {
        let token = call.callee_name()?;
        let name = bindings
            .name_at(token.text_range().start().into())
            .filter(|n| n.range == token.text_range() && n.role == Role::Use)?;
        // `d.f` reading into a defined `d` calls a member, not `d`.
        let symbol = Some(workspace.target(doc, name).0).filter(|s| *s == name.symbol)?;
        // Every definition must assign a lambda; the highest rank counts.
        let ranks: Option<Vec<usize>> = (workspace.every_definition(doc, &symbol))
            .map(|(d, off)| d.bindings().def_rank(off))
            .collect();
        ranks?.into_iter().max()?
    };
    let list = call.arg_list()?;
    let args = slots(&list).len();
    (args > rank).then(|| {
        let s = if rank == 1 { "" } else { "s" };
        diagnostic(
            doc,
            list.text_range().start().into(),
            list.text_range().len().into(),
            DiagnosticSeverity::WARNING,
            format!("takes {rank} argument{s}, given {args}: q signals 'rank"),
        )
    })
}

/// q compiles code in order ([`compile_order`]) and rejects a lambda
/// (`'a`, when the statement holding it runs) on reaching a use of a local
/// before any `a:`: a read (`{a:a+1}`, `{b:a; a:1}`) or an amend
/// (`{a+:1; a:2}`), even on a path that never runs (`{if[0b; b:a]; a:1}`).
/// Parameters, implicit ones included, are assigned from the start.
fn unassigned_local_errors(doc: &Document) -> impl Iterator<Item = Diagnostic> + '_ {
    let bindings = doc.bindings();
    let mut assigned = HashSet::new();
    compile_order(&doc.parse().syntax())
        .filter(|n| n.kind() == SyntaxKind::IdentExpr)
        .filter_map(move |n| {
            let name = bindings.name_at(first_token(&n)?.text_range().start().into())?;
            if !matches!(name.symbol, Symbol::Local { .. }) {
                return None;
            }
            if matches!(name.role, Role::Param | Role::Declare) {
                assigned.insert(&name.symbol);
                return None;
            }
            (!assigned.contains(&name.symbol) && bindings.implicit(&name.symbol).is_none()).then(
                || {
                    let text = &doc.text()[name.range];
                    diagnostic(
                        doc,
                        name.range.start().into(),
                        text.len(),
                        DiagnosticSeverity::ERROR,
                        format!("local `{text}` is used before it is assigned: q signals '{text}"),
                    )
                },
            )
        })
}

/// A faded hint on each `a:` that assigns a local its lambda never uses.
/// A [functional query](Call::is_functional_query) its lambda applies
/// reads that lambda's locals by any symbol in its parse trees, computed
/// or passed in (`` ?[t;enlist(=;`c;`$"a");0b;()] `` reads the local `a`),
/// so such a lambda gets none. Parameters, implicit ones included, are
/// left alone: a caller passes them.
fn unused_local_hints(doc: &Document) -> impl Iterator<Item = Diagnostic> + '_ {
    let bindings = doc.bindings();
    let names = bindings.names();
    let used: HashSet<&Symbol> = (names.iter())
        .filter(|n| n.role != Role::Declare && matches!(n.symbol, Symbol::Local { .. }))
        .map(|n| &n.symbol)
        .collect();
    let root = doc.parse().syntax();
    // Whether each lambda, by start, applies a query of its own.
    let mut querying = HashMap::new();
    names.iter().filter_map(move |name| {
        let Symbol::Local { lambda, name: text } = &name.symbol else {
            return None;
        };
        if name.role != Role::Declare
            || used.contains(&name.symbol)
            || bindings.implicit(&name.symbol).is_some()
        {
            return None;
        }
        let queries = *querying.entry(*lambda).or_insert_with(|| {
            lambda_at(&root, *lambda).is_some_and(|l| {
                let calls = l.syntax().descendants().filter_map(Call::cast);
                calls.filter(Call::is_functional_query).any(|c| {
                    let own = c.syntax().ancestors().find_map(Lambda::cast);
                    own.is_some_and(|o| o.syntax() == l.syntax())
                })
            })
        });
        if queries {
            return None;
        }
        Some(faded(
            doc,
            name.range.start().into(),
            text.len(),
            format!("local `{text}` is never used"),
        ))
    })
}

/// A warning on each parameter its signature names again (`{[a;b;a]}`,
/// `{[(a;b);a]}`): q binds the name to one of the arguments and drops the
/// other.
fn repeated_param_warnings(doc: &Document) -> impl Iterator<Item = Diagnostic> + '_ {
    let mut seen = HashSet::new();
    let names = doc.bindings().names().iter();
    names
        .filter(move |n| n.role == Role::Param && !seen.insert(&n.symbol))
        .map(move |n| {
            let text = &doc.text()[n.range];
            diagnostic(
                doc,
                n.range.start().into(),
                text.len(),
                DiagnosticSeverity::WARNING,
                format!("parameter `{text}` is named twice: q drops one of its arguments"),
            )
        })
}

/// A faded hint over a lambda's statements after one that returns (`:x`)
/// or signals (`'e`), which q never runs: `{:1; 2}`.
fn unreachable_hint(doc: &Document, lambda: &Lambda) -> Option<Diagnostic> {
    let mut stmts = (lambda.syntax().children()).filter(|c| c.kind() == SyntaxKind::ExprStmt);
    let exit = stmts.find_map(|s| {
        let kind = unparen(&s.first_child()?).kind();
        matches!(kind, SyntaxKind::ReturnExpr | SyntaxKind::SignalExpr).then_some(kind)
    })?;
    let start = first_token(&stmts.next()?)?.text_range().start();
    let end = lambda.syntax().children().last()?.text_range().end();
    let how = if exit == SyntaxKind::ReturnExpr {
        "returns"
    } else {
        "signals"
    };
    Some(faded(
        doc,
        start.into(),
        (end - start).into(),
        format!("unreachable: the lambda {how} before this"),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Names flagged as unresolved in `src`, in source order.
    fn unresolved(src: &str) -> Vec<String> {
        unresolved_with(src, &Config::default())
    }

    /// Names flagged as unresolved in `src` under `config`, in source order.
    fn unresolved_with(src: &str, config: &Config) -> Vec<String> {
        let doc = Document::new(src.to_string(), 0);
        let diags = compute_diagnostics(&doc, &WorkspaceIndex::default(), config);
        diags
            .into_iter()
            .filter_map(|d| {
                let name = d.message.strip_prefix("unresolved reference `")?;
                Some(name.split('`').next()?.to_string())
            })
            .collect()
    }

    /// `(source, exact unresolved names)`. Cross-file resolution and
    /// loading the config are covered end-to-end in tests/lsp.rs.
    #[rustfmt::skip]
    const UNRESOLVED: &[(&str, &[&str])] = &[
        ("f:{[x] x+y}", &["y"]),
        ("f:{[a] x}", &["x"]), ("f:{z}", &[]),              // implicit only without a signature
        ("t:([]a:1); select .nope.b from t", &[".nope.b"]),  // `.` starts no column
        ("`.nope.f[]; `.nope.f; `nope[]", &[".nope.f"]),        // only an applied qualified symbol
        ("f:{[x] count x}", &[]),                           // builtin
        ("f:{[t;q] aj0[`time;t;q]}", &[]),                  // reserved builtin
        ("f:{[x] x+1}", &[]),                               // param
        ("f:1; f", &[]),                                    // top-level def
        ("newName: 42", &[]),                               // assignment LHS is a def
        ("f:{t:1; g:{t+1}; g[]}", &["t"]),                  // no closures
        ("select sym, px from t", &["t"]),                  // a clause may read columns; `t` is a name
        ("f:{select from t where a<y}", &["t"]),             // ...a global or a column
        ("t:([]sym:`a;px:1); select sym, px from t", &[]),
        ("evict:{[r] select lastaccess,id,size from cache}", &["cache"]),
        (".q.id .Q.dd .z.s .q .z", &[]),                    // builtin namespaces
        ("\\d .z\nfoo", &["foo"]),                            // ...only spelled out
        (".u.x:1; show .u", &[]),                           // a namespace with members
        ("ab.b:1; show ab", &[]),
        (".qux", &[".qux"]),                                // not the builtin `.q`
        ("show .u", &[".u"]),
        ("t:([]age:1 2); t.age", &[]),                      // a column of global `t`
        ("\\d .ns\nu:([]c:3 4)\nu.c", &[]),
        ("missing.age", &["missing.age"]),
        (".ns:1\n\\d .ns\nr:u", &["u"]),                  // reads only a prefix it spells, not `.ns`
        ("([]zz+1)", &["zz"]),                              // a use inside a table
        ("x:1 2; ([]x+1)", &[]),
        (".ns.t:([]a:1 2); .ns.t.a", &[]),                   // fully qualified
        ("\\d .ns\nt:([]a:1 2)\n\\d .\n.ns.t.a", &[]),
        ("use:.app.cfg", &[".app.cfg"]),
        (".app.cfg:1; use:.app.cfg", &[]),
        ("system \"d .test\"\nval:42\nshow .test.val", &[]),
        ("\\d .cache\ncache:1\n\\d .\nshow .cache.cache", &[]),
        ("\\d .foo\nval:42\n\\d .\nshow val", &["val"]),    // back at root: `val` is `.foo.val`
        ("\\d .cache\ncache:([id:`u#`long$()] )\nfuncs:(`u#`long$())!()\n\\d .\nuse:.cache.cache", &[]),
        ("loadf:loadf0[0b]   /load a file if it hasn't been loaded", &["loadf0"]), // not comment words
    ];

    /// `(suppress_unresolved, source, exact unresolved names)`. An entry
    /// names a global: under `\d .ns` a bare `a` is `.ns.a`, never root `a`.
    #[rustfmt::skip]
    const SUPPRESSED: &[(&[&str], &str, &[&str])] = &[
        (&["a"], "a", &[]),
        (&[".ns.a"], ".ns.a", &[]),
        (&[".ns.a"], "\\d .ns\na", &[]),
        (&[".ns.a"], "\\d .ns\nf:{a}", &[]),
        (&["a"], "\\d .ns\na", &["a"]),                      // root `a` is another name
        (&[".ns.a"], "a", &["a"]),
        (&["t"], "t.c", &[]),                                // a suppressed global is defined
        (&[".ns.t"], "\\d .ns\nt.c", &[]),
        (&[".ns.x"], "key .ns", &[]),                        // ...and makes its namespace
        (&["t"], "u.c", &["u.c"]),
    ];

    /// Dot notation on a global defined only as a keyed table or a
    /// dictionary of atoms signals in q 4.1; on a table or namespace it reads.
    #[rustfmt::skip]
    const DICT_DOT: &[(&str, &[&str])] = &[
        ("d:([a:1;b:2]); d.a", &["d.a"]),
        ("k:([k:1 2] v:3 4); k.v", &["k.v"]),
        ("`d set ([a:1]); d.a", &["d.a"]),
        ("\\d .ns\nd:([a:1])\nd.a", &["d.a"]),
        ("t:([]a:1 2); t.a", &[]),
        ("d:([a:1]); d:([]a:1 2); d.a", &[]),               // not only a dictionary
        ("d:get`:f; d.a", &[]),                             // value unknown
        ("d:([a:1]); @[`.;`d;:;([]a:1 2)]; d.a", &[]),      // functional amend replaces it
        ("d:([a:1]); @[`d;`a;:;1 2]; d.a", &[]),            // ...or changes it
        ("d:([a:1]); @[`.;`d;:;([b:1])]; d.a", &["d.a"]),   // ...with another dictionary
        ("d.x:1; d.x", &[]),                                // namespace member
        ("([a:1;b:2])", &[]),                               // keys are not names
        ("d:([a:1 2;b:3 4]); d.a", &[]),                    // general list: q reads
        ("d:`a`b!1 2; d.a", &["d.a"]),
        ("d:`a`b!(1;0N); d.a", &["d.a"]),
        ("d:`a`b!(1;0n); d.a", &[]),                        // mixed types
        ("d:([a:1;b:2i]); d.a", &[]),
        ("d:([a:1;b:1+1]); d.a", &[]),                      // computed: unknown
        ("d:([a:1]); d.a", &["d.a"]),
        ("k:1!t; k.a", &["k.a"]),
        ("k:0!t; k.a", &[]),
        ("k:(1)!t; k.a", &["k.a"]),
        ("k:(1!t); k.a", &["k.a"]),
        ("d:(([x:1;y:2])); d.x", &["d.x"]),
        ("(b):([x:1;y:2]); b.x", &["b.x"]),
        ("k:`a xkey t; k.a", &[]),                          // xkey not tracked
        ("k:select a by b from t; k.a", &["k.a"]),
        ("e:exec a by b from t; e.a", &[]),                 // keys and values unknown
        ("d:5; select d.a from t", &[]),                    // in a clause `d` may be a column
        ("`d set `a`b!1 2; d.a", &["d.a"]),
        ("set[`d;`a`b!1 2]; d.a", &["d.a"]),
        ("`t upsert ([a:5;b:6]); t.a", &[]),                // a row, not t's value
        ("`t insert ([a:5;b:6]); t.a", &[]),
        ("t,:([a:5;b:6]); t.a", &[]),
        ("n[`k]:([a:5;b:6]); n.x", &[]),
        ("f:{d::([a:1])}; d.a", &["d.a"]),                  // `::` replaces the global
        ("d:e:([a:1;b:2]); d.a", &["d.a"]),                 // a chained assignment passes its value on
        ("d:(e:([a:1;b:2])); d.a", &["d.a"]),
        ("(d;e):(([a:1;b:2]);1); d.a", &["d.a"]),           // a pattern name gets its item
        ("b:5; b.c", &["b.c"]),                             // a literal is neither
        ("s:\"ab\"; s.x", &["s.x"]),
        ("n:`a`b; n.x", &["n.x"]),
        ("l:{x}; l.x", &["l.x"]),
        // Assigning reads the same way, but a table signals too.
        ("t:([]c:1 2); t.c:1", &["t.c"]),
        ("t:([]c:1 2); t.c+:1", &["t.c"]),
        ("t:([]c:1 2); `t.c set 1", &["t.c"]),
        ("b:5; `b.c set 1", &["b.c"]),
        ("t:([]c:1 2); {t.c:1}[]", &["t.c"]),
        ("\\d .ns\nt:([]c:1 2)\nt.c:1", &["t.c"]),
        (".a.b:5; .a.b.c:1", &[".a.b.c"]),                  // a dotted head
        ("d.a:1; d.a.b:2", &["d.a.b"]),
        ("{b:5; b.c:1}[]", &[]),                            // a local is no head
        ("b:5; b.c:1", &["b.c"]),
        ("d:([a:1;b:2]); d.a:5", &["d.a"]),
        ("k:([k:1 2]v:3 4); k.v:1", &["k.v"]),
        ("s:select from t; s.c:1", &["s.c"]),
        ("e:`a`b!(1;`x); e.c:1", &[]),                     // a namespace takes it
        ("h:`a`b!(1 2;3 4); h.a:5", &[]),
        ("x.y:1", &[]),                                     // no head: a new namespace
        ("t:get`:t; t.c:1", &[]),                           // unknown
    ];

    /// The text each diagnostic on `doc` whose message holds `message` covers.
    fn flagged<'a>(doc: &'a Document, workspace: &WorkspaceIndex, message: &str) -> Vec<&'a str> {
        compute_diagnostics(doc, workspace, &Config::default())
            .iter()
            .filter(|d| d.message.contains(message))
            .map(|d| &doc.text()[doc.offset_of(d.range.start)..doc.offset_of(d.range.end)])
            .collect()
    }

    /// The text of each dot-notation warning on `doc`.
    fn dot_warnings<'a>(doc: &'a Document, workspace: &WorkspaceIndex) -> Vec<&'a str> {
        flagged(doc, workspace, "dot notation ")
    }

    #[test]
    fn dictionary_dot() {
        for (src, warns) in DICT_DOT {
            let doc = Document::new((*src).to_string(), 0);
            let flagged = dot_warnings(&doc, &WorkspaceIndex::default());
            assert_eq!(flagged, *warns, "source {src:?}");
        }
    }

    /// Every definition counts, in any file: `d` warns only if the other
    /// file's definition signals too.
    #[test]
    fn dictionary_dot_across_files() {
        use crate::workspace_index::tests::{index, uri};
        for (other, here, warns) in [
            ("d:([a:1;b:2])", "d:([a:1]); d.a", &["d.a"][..]),
            ("d:([]a:1 2)", "d:([a:1]); d.a", &[]),
            ("d:([]a:1 2)", "d.a:1", &["d.a"]),
        ] {
            let workspace = index(&[("a.q", other), ("b.q", here)]);
            let doc = workspace.get(&uri("b.q")).expect("b.q");
            assert_eq!(dot_warnings(doc, &workspace), warns, "other file {other:?}");
        }
    }

    /// `(source, exact argument lists flagged for too many arguments)`,
    /// each checked against q 4.1 (`'rank`).
    #[rustfmt::skip]
    const RANK: &[(&str, &[&str])] = &[
        ("f:{x}; f[1;2]", &["[1;2]"]),
        ("f:{x+y}; f[1;2]", &[]),
        ("f:{x}; @[`.;`f;:;{x+y}]; f[1;2]", &[]),           // functional amend replaces it
        ("f:{x}; .[`f;();:;{x+y}]; f[1;2]", &[]),
        ("f:{x}; @[`f;0;:;1]; f[1;2]", &[]),                // ...or changes it
        ("f:{x}; .[`f;();:;{x}]; f[1;2]", &["[1;2]"]),     // ...with another of rank 1
        ("f:{x}; @[`.; `f; :; {x}]; f[1;2]", &["[1;2]"]),
        ("@[`.ns;`f;:;{x}]; .ns.f[1;2]", &["[1;2]"]),
        ("f:{x}; @[f;1;{x}]; f[1;2]", &["[1;2]"]),          // a trap changes nothing
        ("f:{z}; f[1;2;3;4]", &["[1;2;3;4]"]),              // implicit: the highest of x, y, z
        ("f:{[a;b]a}; f[1;;3]", &["[1;;3]"]),                // an empty slot is an argument
        ("f:{x}; f[1;]", &["[1;]"]),
        ("f:{[]1}; f[]", &[]),                               // `[]` is one slot either side
        ("f:{[]1}; f[1;2]", &["[1;2]"]),
        ("f:{[a;b;c]a}; f[1;2]", &[]),                       // fewer is a projection
        ("{x}[1;2]", &["[1;2]"]),                            // a lambda called directly
        ("({x})[1;2]", &["[1;2]"]),
        ("f:({x}); f[1;2]", &["[1;2]"]),
        ("f:{{y}x}; f[1;2]", &["[1;2]"]),                    // a nested lambda's y isn't f's
        ("f:{select from t where y>0}; f[1;2]", &["[1;2]"]), // nor is a column
        ("f:{z:1}; f[1;2;3]", &[]),                          // an assigned z is a parameter
        ("`f set {x}; f[1;2]", &["[1;2]"]),
        ("g:{f:{x}; f[1;2]}", &["[1;2]"]),                   // a local
        ("f:{x}; g:{f[1;2]}", &["[1;2]"]),
        ("\\d .ns\nf:{x}\n\\d .\n.ns.f[1;2]", &["[1;2]"]),
        ("f:{x}; f:1 2; f[1;2]", &[]),                       // every definition must be a lambda
        ("f:{x}[1]; f[1;2]", &[]),                           // a projection's rank is unknown
        ("f[1;2]", &[]),                                     // undefined
        ("f:{x}; f'[1;2]", &[]),                             // derived functions aren't tracked
        ("d:{x}; d.f[1;2]", &[]),                            // a member of d, not d
        ("f:{x}; (f)[1;2]", &["[1;2]"]),
        ("f:g:{x}; f[1;2]", &["[1;2]"]),                     // a chained assignment passes its value on
        ("f:(g:{x}); f[1;2]", &["[1;2]"]),
        ("f:g+:{x}; f[1;2]", &[]),                           // ...a compound one computes
        ("{if[not 100h=type x; x:{x}]; x[1;2]}", &[]),      // x is also the parameter
        ("f:{select from y}; f[1;2]", &[]),                  // a table's name is no column
        ("f:{exec y from t}; f[1;2]", &["[1;2]"]),           // a column is no parameter
        ("f:{x}; select b:f[a;c] from t", &[]),              // a callee in a clause may be a column
        ("f:{[(a;b);c] a}; f[1;2;3]", &["[1;2;3]"]),         // a pattern is one slot
        ("f:{[(a;b);c] a}; f[1;2]", &[]),
        ("g:{[f:{x}] f[1;2]}", &[]),                         // f is the argument, {x} its check
        ("(f;g):({x};{y+z}); f[1;2]; g[1;2]", &["[1;2]"]),   // a pattern name gets its item
        ("((f;h);g):(({x};1);{y}); f[1;2]", &["[1;2]"]),
        ("(f:`j;g):(1;{x}); g[1;2]", &["[1;2]"]),
        ("(f;g):({x};{y};{z}); f[1;2]", &[]),                // another length: q signals 'length
    ];

    /// `(source, the text of each return warning)`: a return outside a
    /// lambda on a path q may skip. One q always runs is a parse error
    /// (`RETURNS` in q-parser's `tests/snapshots/expressions.rs`).
    #[rustfmt::skip]
    const RETURN_WARNINGS: &[(&str, &[&str])] = &[
        ("if[0b;:2]", &[":2"]), ("$[0b;:2;3]", &[":2"]), ("$[1b;3;:2]", &[":2"]),
        ("do[0;:1]", &[":1"]), ("while[0b;:1]", &[":1"]),
        ("if[1b;if[0b;:1]]", &[":1"]),
        ("a::(:1)", &[":1"]), ("a::1+(:1)", &[":1"]),                 // a view's body
        ("a.b::(:1)", &[":1"]), ("a:: (:1)", &[":1"]),
        ("/ c\na::1;:2", &[":2"]), ("x:1 / c\na::1;:2", &[":2"]),      // past a comment
        ("a::1;:2", &[":2"]),
        ("a::(:1)\n ;:2", &[":1", ":2"]), ("a::1\n ;b::(:1)", &[":1"]),  // an indented line continues it
        ("a::(:1)\n  ;b:2;:3", &[":1", ":3"]), ("a::1;if[1b;:2]", &[":2"]),             // ...to the line's end
        ("x:1;a::(:1)", &[]), ("(a)::(:1)", &[]), ("b:a::(:1)", &[]),  // no view: an error
        ("\\d .ns\na::(:1)\n\\d .", &[":1"]),
        ("{[]if[0b;:1]}[]", &[]), ("{:1}[]", &[]), ("{d::(:1)}", &[]),  // in a lambda
        (":1", &[]), ("$[0b;:1]", &[]), (".ns.f::(:1)", &[]),          // always run: an error
        ("e[0]::(:1)", &[]),
        ("if[0b;x+ :y]", &[]),                                         // the parser's
    ];

    #[test]
    fn return_warnings() {
        for (src, want) in RETURN_WARNINGS {
            let doc = Document::new((*src).to_string(), 0);
            let got = flagged(
                &doc,
                &WorkspaceIndex::default(),
                "a return outside a lambda",
            );
            assert_eq!(got, *want, "source {src:?}");
        }
    }

    /// `(source, the text of each warning on a word with the type letter
    /// `s`)`: q runs the literal it ends as names, not a symbol.
    #[rustfmt::skip]
    const NAME_WORDS: &[(&str, &[&str])] = &[
        ("1s", &["1s"]), ("x -1s", &["-1s"]), ("x-1s", &["1s"]), ("1 2s", &["1 2s"]),
        ("(1s;2s)", &["1s", "2s"]), ("f[1h 2s]", &["1h 2s"]),
        ("1s 2c", &[]), ("1c", &[]), ("`1", &[]),                     // a char vector, a symbol
    ];

    #[test]
    fn name_word_warnings() {
        for (src, want) in NAME_WORDS {
            let doc = Document::new((*src).to_string(), 0);
            let got = flagged(&doc, &WorkspaceIndex::default(), "type letter `s`");
            assert_eq!(got, *want, "source {src:?}");
        }
    }

    /// `(source, the text of each local used before it is assigned)`, each
    /// checked against q 4.1: q signals `'a` defining the lambda, or not.
    #[rustfmt::skip]
    const UNASSIGNED: &[(&str, &[&str])] = &[
        ("a:10; {a:a+1}", &["a"]),                           // not the global
        ("{b:a;a:1;b}", &["a"]), ("{a+a:1}", &[]),              // right to left
        ("{f[a;a:1]}", &[]), ("{f[a:1;a]}", &["a"]),            // arguments too
        ("{(a;a:1)}", &[]), ("{(a:1;a)}", &["a"]),
        ("{`a`b!(a:1;a)}", &["a"]), ("{f[a:1][a]}", &["a"]), ("{(a:1)a}", &["a"]),
        ("{a:1 f/a}", &["a"]), ("{.[f;(a:1;a)]}", &["a"]),
        ("{if[1b;a:1;b:a]}", &[]), ("{if[1b;b:a;a:1]}", &["a"]), // a control word: left to right
        ("{if[a:1;a]}", &[]), ("{$[1b;b:a;a:1]}", &["a"]), ("{$[a:1;a;0]}", &[]),
        ("{do[2;b:a;a:1]}", &["a"]), ("{while[0b;a:1;b:a]}", &[]),
        ("{$[1b;[a:1;a];0]}", &[]), ("{$[1b;[b:a;a:1];0]}", &["a"]), // a block too
        ("{if[1b;[b:a;a:1]]}", &["a"]), ("{1+[a:1;a]}", &["a"]),   // ...not arguments
        ("{$[a:1;a]}", &["a"]),                                // two arguments: a cast
        ("{if'[a;a:1]}", &[]), ("{if'[a:1;a]}", &["a"]),        // ...and a derived one
        ("{if[x;b:a];a:1}", &["a"]), ("{if[x;a:1];a}", &[]),    // compiled, if never run
        ("{a:$[x;a;1]}", &["a"]),
        ("{i:0; while[i<2; s:$[i;s+1;0]; i+:1]; s}", &["s"]),
        ("{a+:1;a:2}", &["a"]), ("{a[0]:1;a:2}", &["a"]),       // an amend uses it
        ("{a::1;a:2}", &["a"]),
        ("{(a;b):(b;1); a}", &["b"]),                          // a pattern assigns each
        ("{([]c:a); a:1}", &["a"]), ("{select from a; a:t}", &["a"]),
        ("{select[a] from t; a:1}", &["a"]),
        ("{select from t where c=a; a:1}", &[]),               // a clause reads nothing yet
        ("{select c by a from t; a:1}", &[]), ("{exec a from t; a:1}", &[]),
        ("{select from t where c in exec c from a;a:1}", &[]), // ...even a query in one
        ("{select from t where c in select[a] from t;a:1}", &[]),
        ("{select from t where c in exec c from a:t;a}", &[]),   // ...nor declares
        ("{select[1;>a] from t; a:1}", &[]), ("{update c:a from t; a:1}", &[]),
        ("{exec c from select from a;a:1}", &["a"]), ("{update c:1 from a; a:1}", &["a"]),
        ("{select from t where {b:a;a:1} c}", &["a"]),         // a lambda in one compiles
        ("{select {b:a;a:1}c from t}", &["a"]),
        ("{y; y:1}", &[]), ("{z:z}", &[]), ("{[b] a:b}", &[]),  // parameters
        ("{f:{a}; a:1}", &[]), ("{a:1; {a}}", &[]),             // a nested lambda's own
        ("{a}", &[]), ("{a+:1}", &[]), ("{a::a}", &[]),         // globals
        ("{c:a.b; a:1}", &[]),
        ("{b:a;a:1}; {b:c;c:1}", &["a", "c"]),
    ];

    #[test]
    fn unassigned_locals() {
        for (src, want) in UNASSIGNED {
            let doc = Document::new((*src).to_string(), 0);
            let got = flagged(&doc, &WorkspaceIndex::default(), "before it is assigned");
            assert_eq!(got, *want, "source {src:?}");
        }
        // q signals only '{: a lambda it can't close never compiles.
        let doc = Document::new("f:{b:a;a:1".to_string(), 0);
        let got = flagged(&doc, &WorkspaceIndex::default(), "before it is assigned");
        assert_eq!(got, Vec::<&str>::new());
    }

    /// `(source, the text of each local assignment never used)`.
    #[rustfmt::skip]
    const UNUSED: &[(&str, &[&str])] = &[
        ("{a:1;2}", &["a"]), ("{a:1;a}", &[]), ("{a:1; a:2}", &["a", "a"]),
        ("{(a;b):1 2; a}", &["b"]),                              // each name of a pattern
        ("{a:1;a+:1}", &[]), ("{a:1;a[0]:2}", &[]),              // an amend uses it
        ("{b:1; select from t where c=b}", &[]),                 // a clause may read it
        ("{a:t; select from u where c in exec c from a}", &[]),
        ("{b:1; ?[t;enlist(=;`c;`b);0b;()]}", &[]),              // ...and a query by any symbol
        ("{e:5; w:enlist(=;`d;`e); ?[t;w;0b;()]}", &[]),
        ("{e:5; ?[t;enlist(=;`d;`$\"e\");0b;()]}", &[]),
        ("{e:5; ?[t;enlist parse\"d=e\";0b;()]}", &[]),
        ("{[w] e:5; ![t;w;0b;`symbol$()]}", &[]),
        ("{e:5; g`e}", &["e"]), ("{e:5; eval(+;`e;1)}", &["e"]), // ...that it applies itself
        ("{e:5; {?[t;x;0b;()]}w}", &["e"]), ("{e:5; ?[t;x;y]}", &["e"]),
        ("{a:1; {a}}", &["a"]),                                  // a nested lambda's is a global
        ("{x:1}", &[]), ("{[a] a:1}", &[]), ("{[a;b] a}", &[]), // parameters
        ("a:1", &[]), ("{a::1}", &[]), ("{.a.b:1}", &[]),         // globals
    ];

    #[test]
    fn unused_locals() {
        for (src, want) in UNUSED {
            let doc = Document::new((*src).to_string(), 0);
            let got = flagged(&doc, &WorkspaceIndex::default(), "is never used");
            assert_eq!(got, *want, "source {src:?}");
        }
        let doc = Document::new("{a:1;2}".to_string(), 0);
        let hint = compute_diagnostics(&doc, &WorkspaceIndex::default(), &Config::default());
        assert_eq!(hint[0].severity, Some(DiagnosticSeverity::HINT));
        assert_eq!(hint[0].tags, Some(vec![DiagnosticTag::UNNECESSARY]));
    }

    /// `(source, the text of each repeated parameter)`, each checked
    /// against q 4.1, which keeps one of the arguments.
    #[rustfmt::skip]
    const REPEATED: &[(&str, &[&str])] = &[
        ("{[a;a] a}", &["a"]), ("{[a;b;a;a] a}", &["a", "a"]),
        ("{[(a;b);a] a}", &["a"]), ("{[a;(a;b)] a}", &["a"]), ("{[(a;a)] a}", &["a"]),
        ("{[x;x] x}", &["x"]), ("{[a;b] {[a] a}}", &[]),      // each lambda its own
        ("{[a;.b.c;.b.c] a}", &[".b.c"]),                  // a dotted name alone is one too
        ("{x+x}", &[]), ("{[a] a:1; a}", &[]),
    ];

    #[test]
    fn repeated_params() {
        for (src, want) in REPEATED {
            let doc = Document::new((*src).to_string(), 0);
            let got = flagged(&doc, &WorkspaceIndex::default(), "is named twice");
            assert_eq!(got, *want, "source {src:?}");
        }
        let doc = Document::new("f:{[a] x}; g:{y}; h:{[a] y.b}".to_string(), 0);
        let messages: Vec<_> =
            compute_diagnostics(&doc, &WorkspaceIndex::default(), &Config::default())
                .into_iter()
                .map(|d| d.message)
                .collect();
        assert_eq!(
            messages,
            [
                "unresolved reference `x`: a lambda with a signature takes only the parameters it names",
                "unresolved reference `y.b`: a lambda with a signature takes only the parameters it names",
            ]
        );
    }

    /// `(source, the text each unreachable hint covers)`.
    #[rustfmt::skip]
    const UNREACHABLE: &[(&str, &[&str])] = &[
        ("{:1; 2}", &["2"]), ("{:1; 2; 3}", &["2; 3"]), ("{'`e; 2}", &["2"]),
        ("{a:1; :a; b:2;\n c}", &["b:2;\n c"]),
        ("{:1;}", &[]), ("{:1}", &[]), ("{1; 2}", &[]),
        ("{(:1); 2}", &["2"]), ("{(('`e)); 2}", &["2"]),      // parentheses change nothing
        ("{if[x; :1]; 2}", &[]), ("{$[x; :1; 2]; 3}", &[]),     // a path q may skip
        ("{a:(:1); 2}", &[]),                                   // q returns, but only a statement's own is read
        ("{f:{:1; 2}; 3}", &["2"]),
    ];

    #[test]
    fn unreachable() {
        for (src, want) in UNREACHABLE {
            let doc = Document::new((*src).to_string(), 0);
            let got = flagged(&doc, &WorkspaceIndex::default(), "unreachable: ");
            assert_eq!(got, *want, "source {src:?}");
        }
    }

    /// q 4.1 defines each `UNASSIGNED` source, or signals `'a` for the
    /// first local flagged in it.
    #[test]
    fn unassigned_locals_match_q() {
        let Some(q) = q_test_support::q_bin() else {
            eprintln!("skipping: no q binary (set Q_BIN)");
            return;
        };
        let defines = |(src, _): &(&str, &[&str])| {
            let s = q_test_support::qstr(src);
            format!("-1 @[{{value x;\"ok\"}};{s};{{\"'\",x}}];")
        };
        let lines: Vec<String> = UNASSIGNED.iter().map(defines).collect();
        let script = format!("a:10;t:([]c:1 2);f:{{x}};x:0b\n{}", lines.join("\n"));
        let stdout = q_test_support::run_q(&q, &script).unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(stdout.lines().count(), UNASSIGNED.len(), "{stdout}");
        for ((src, flagged), got) in UNASSIGNED.iter().zip(stdout.lines()) {
            let want = flagged.first().map_or("ok".into(), |n| format!("'{n}"));
            assert_eq!(got, want, "source {src:?}");
        }
    }

    /// The text of each rank warning on `doc`.
    fn rank_flagged<'a>(doc: &'a Document, workspace: &WorkspaceIndex) -> Vec<&'a str> {
        flagged(doc, workspace, "'rank")
    }

    #[test]
    fn rank() {
        for (src, warns) in RANK {
            let doc = Document::new((*src).to_string(), 0);
            assert_eq!(
                rank_flagged(&doc, &WorkspaceIndex::default()),
                *warns,
                "source {src:?}"
            );
        }
        let doc = Document::new("f:{x+y}; f[1;2;3]".to_string(), 0);
        let messages: Vec<_> =
            compute_diagnostics(&doc, &WorkspaceIndex::default(), &Config::default())
                .into_iter()
                .map(|d| d.message)
                .filter(|m| m.contains("'rank"))
                .collect();
        assert_eq!(messages, ["takes 2 arguments, given 3: q signals 'rank"]);
    }

    /// Every definition counts, in any file: the highest rank decides.
    #[test]
    fn rank_across_files() {
        use crate::workspace_index::tests::{index, uri};
        for (other, warns) in [("f:{x+y}", &["[1;2;3]"][..]), ("f:{z}", &[]), ("f:1", &[])] {
            let workspace = index(&[("a.q", other), ("b.q", "f:{x}; f[1;2;3]")]);
            let doc = workspace.get(&uri("b.q")).expect("b.q");
            assert_eq!(rank_flagged(doc, &workspace), warns, "other file {other:?}");
        }
    }

    #[test]
    fn unresolved_references() {
        for (src, want) in UNRESOLVED {
            assert_eq!(unresolved(src), *want, "source {src:?}");
        }
    }

    #[test]
    fn suppressed_unresolved() {
        for (names, src, want) in SUPPRESSED {
            let config = Config {
                suppress_unresolved: names.iter().map(ToString::to_string).collect(),
            };
            assert_eq!(unresolved_with(src, &config), *want, "{names:?} on {src:?}");
        }
    }

    /// dbmaint.q is real q: it must produce no unresolved-name false
    /// positives. Wide stack: rowan's recursive `Drop` overflows the default
    /// 2 MB test thread on this file.
    #[test]
    fn unresolved_dbmaint_noise_floor() {
        std::thread::Builder::new()
            .stack_size(8 * 1024 * 1024)
            .spawn(|| {
                let src = include_str!("../../parser/tests/data/real_q/dbmaint.q");
                assert_eq!(unresolved(src), Vec::<String>::new());
            })
            .unwrap()
            .join()
            .unwrap();
    }
}
