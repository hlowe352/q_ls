//! q-lint: opinions about q code that runs. q-ls reports only code q
//! errors on; a linter reports what a team would rather not write, by
//! rules it can turn off or raise ([`config`]). Each finding names its
//! rule.

pub mod config;
mod rules;

use q_analysis::binder::Bindings;
use q_parser::{SyntaxNode, TextRange};

pub use config::{Config, Level};
pub use rules::RULES;

/// A rule's finding: the text it covers, and why.
#[derive(Debug, PartialEq, Eq)]
pub struct Finding {
    pub rule: &'static str,
    pub level: Level,
    pub range: TextRange,
    pub message: String,
}

/// A parsed q file, as the rules read it.
pub struct Source<'a> {
    pub(crate) text: &'a str,
    pub(crate) root: SyntaxNode,
    pub(crate) bindings: Bindings,
}

impl<'a> Source<'a> {
    #[must_use]
    pub fn new(text: &'a str) -> Self {
        let root = q_parser::parse(text).syntax();
        let bindings = Bindings::build(&root);
        Source {
            text,
            root,
            bindings,
        }
    }
}

/// Every finding of the rules `config` leaves on, in source order.
#[must_use]
pub fn lint(text: &str, config: &Config) -> Vec<Finding> {
    let source = Source::new(text);
    let mut findings: Vec<Finding> = RULES
        .iter()
        .filter_map(|rule| Some((rule, config.level(rule)?)))
        .flat_map(|(rule, level)| {
            (rule.check)(&source)
                .into_iter()
                .map(move |(range, message)| Finding {
                    rule: rule.id,
                    level,
                    range,
                    message,
                })
        })
        .collect();
    findings.sort_by_key(|f| (f.range.start(), f.rule));
    findings
}
