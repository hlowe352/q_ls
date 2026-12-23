//! `.q-lint.toml`: each file takes the nearest one above it. Its `[rules]`
//! table sets a built-in rule's level by id (`unused-local = "off"`); a
//! rule it doesn't name keeps its default. Each `[[rule]]` adds a rule
//! written as a q pattern ([`patterns`](crate::patterns)), and `[layout]`
//! sets the layout rule ([`layout`](crate::layout)).

use std::collections::HashMap;

use serde::Deserialize;

use crate::layout::Layout;
use crate::patterns::{Pattern, RawPattern};
use crate::rules::{Rule, rule};

/// How a finding is reported, or `Off` to skip the rule.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Level {
    Off,
    Hint,
    Warning,
    Error,
}

#[derive(Debug, Default)]
pub struct Config {
    rules: HashMap<String, Level>,
    /// The `[layout]` rule, if set.
    pub(crate) layout: Option<Layout>,
    /// The pattern rules, in config order, those that are off included.
    pub patterns: Vec<Pattern>,
}

/// A config as its TOML writes it.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Raw {
    #[serde(default)]
    rules: HashMap<String, Level>,
    layout: Option<Layout>,
    #[serde(default, rename = "rule")]
    patterns: Vec<RawPattern>,
}

impl Config {
    /// The config `text` holds.
    ///
    /// # Errors
    ///
    /// When it isn't TOML of this shape, sets a rule there isn't, or has a
    /// pattern rule that doesn't compile or reuses an id.
    pub fn parse(text: &str) -> Result<Self, String> {
        let raw: Raw = toml::from_str(text).map_err(|e| e.to_string())?;
        if let Some(id) = raw.rules.keys().find(|id| rule(id).is_none()) {
            return Err(format!("no rule `{id}`"));
        }
        let mut patterns: Vec<Pattern> = Vec::new();
        for raw in raw.patterns {
            let pattern = Pattern::compile(raw)?;
            if own_rule(&pattern.id) || patterns.iter().any(|p| p.id == pattern.id) {
                return Err(format!("rule `{}` is defined twice", pattern.id));
            }
            patterns.push(pattern);
        }
        Ok(Config {
            rules: raw.rules,
            layout: raw.layout.filter(|l| l.level != Level::Off),
            patterns,
        })
    }

    /// Is `id` a rule's, built-in, pattern or `layout`, on or off?
    pub(crate) fn has_rule(&self, id: &str) -> bool {
        own_rule(id) || self.patterns.iter().any(|p| p.id == id)
    }

    /// The level built-in rule `rule` reports at, `None` when off.
    pub(crate) fn level(&self, rule: &Rule) -> Option<Level> {
        let level = self.rules.get(rule.id).copied().unwrap_or(rule.level);
        (level != Level::Off).then_some(level)
    }
}

/// Is `id` a rule's that no pattern defines: built-in, or `layout`?
fn own_rule(id: &str) -> bool {
    id == "layout" || rule(id).is_some()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn levels() {
        let config =
            Config::parse("[rules]\nunused-local = \"off\"\nunreachable = \"error\"").unwrap();
        let level = |config: &Config, id| config.level(rule(id).unwrap());
        assert_eq!(level(&config, "unused-local"), None);
        assert_eq!(level(&config, "unreachable"), Some(Level::Error));
        assert_eq!(level(&config, "repeated-param"), Some(Level::Error));
        assert_eq!(
            level(&Config::default(), "unused-local"),
            Some(Level::Warning)
        );
    }

    #[test]
    fn rejects() {
        for (text, error) in [
            ("[rules]\nnope = \"off\"", "no rule `nope`"),
            ("[rules]\nunreachable = \"loud\"", "unknown variant `loud`"),
            (
                "[[rule]]\nid = \"layout\"\nmessage = \"m\"\npattern = \"1\"",
                "rule `layout` is defined twice",
            ),
            ("colour = 1", "unknown field `colour`"),
        ] {
            let got = Config::parse(text).unwrap_err();
            assert!(got.contains(error), "{text}: {got}");
        }
    }
}
