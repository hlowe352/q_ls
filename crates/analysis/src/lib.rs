//! What q code means, beyond its syntax tree, for any tool reading q: the
//! [`binder`] gives each name its meaning, [`application`] lists the calls
//! an expression makes, [`builtins`] knows q's own words, and [`syntax`]
//! holds the tree queries they share. It holds no opinion and no editor
//! protocol: the language server (`q-ls`) and the linter build on it.

pub mod application;
pub mod binder;
pub mod builtins;
pub mod syntax;
