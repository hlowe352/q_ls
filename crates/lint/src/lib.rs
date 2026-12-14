//! q-lint: opinions about q code that runs. q-ls reports only code q
//! errors on; a linter reports what a team would rather not write, by
//! rules it can turn off or raise ([`config`]). Each finding names its
//! rule.

pub mod config;
pub mod layout;
pub mod patterns;
mod rules;

use std::collections::HashSet;

use q_analysis::binder::{Bindings, Role, Symbol};
use q_parser::{SyntaxNode, TextRange};

pub use config::{Config, Level};
pub use rules::RULES;

/// A rule's finding: the text it covers, and why.
#[derive(Debug, PartialEq, Eq)]
pub struct Finding {
    pub rule: String,
    pub level: Level,
    pub range: TextRange,
    pub message: String,
}

/// A parsed q file, as the rules read it.
pub struct Source<'a> {
    pub(crate) text: &'a str,
    pub(crate) root: SyntaxNode,
    pub(crate) bindings: Bindings,
    /// The symbols a signature binds.
    pub(crate) params: HashSet<Symbol>,
}

impl<'a> Source<'a> {
    #[must_use]
    pub fn new(text: &'a str) -> Self {
        let root = q_parser::parse(text).syntax();
        let bindings = Bindings::build(&root);
        let params = (bindings.names().iter())
            .filter(|n| n.role == Role::Param)
            .map(|n| n.symbol.clone())
            .collect();
        Source {
            text,
            root,
            bindings,
            params,
        }
    }
}

/// Every finding of the rules `config` leaves on, built-in and pattern, in
/// source order.
#[must_use]
pub fn lint(text: &str, config: &Config) -> Vec<Finding> {
    let source = Source::new(text);
    let built_in = (RULES.iter())
        .filter_map(|rule| Some((rule.id, config.level(rule)?, (rule.check)(&source))));
    let patterns = (config.patterns.iter()).map(|p| (p.id.as_str(), p.level, p.find(&source)));
    let layout = (config.layout.iter()).map(|l| ("layout", l.level, l.check(&source)));
    let mut findings: Vec<Finding> = built_in
        .chain(patterns)
        .chain(layout)
        .flat_map(|(id, level, found)| {
            found.into_iter().map(move |(range, message)| Finding {
                rule: id.to_string(),
                level,
                range,
                message,
            })
        })
        .collect();
    findings.sort_by(|a, b| (a.range.start(), &a.rule).cmp(&(b.range.start(), &b.rule)));
    findings
}
