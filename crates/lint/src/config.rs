//! `.q-lint.toml`: each file takes the nearest one above it. Its `[rules]`
//! table sets a built-in rule's level by id (`unused-local = "off"`); a
//! rule it doesn't name keeps its default.

use std::collections::HashMap;

use serde::Deserialize;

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

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    #[serde(default)]
    rules: HashMap<String, Level>,
}

impl Config {
    /// The config `text` holds.
    ///
    /// # Errors
    ///
    /// When it isn't TOML of this shape, or names a rule there isn't.
    pub fn parse(text: &str) -> Result<Self, String> {
        let config: Self = toml::from_str(text).map_err(|e| e.to_string())?;
        let unknown = config.rules.keys().find(|id| rule(id).is_none());
        match unknown {
            Some(id) => Err(format!("no rule `{id}`")),
            None => Ok(config),
        }
    }

    /// The level built-in rule `rule` reports at, `None` when off.
    pub(crate) fn level(&self, rule: &Rule) -> Option<Level> {
        let level = self.rules.get(rule.id).copied().unwrap_or(rule.level);
        (level != Level::Off).then_some(level)
    }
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
        assert_eq!(level(&config, "repeated-param"), Some(Level::Warning));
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
            ("colour = 1", "unknown field `colour`"),
        ] {
            let got = Config::parse(text).unwrap_err();
            assert!(got.contains(error), "{text}: {got}");
        }
    }
}
