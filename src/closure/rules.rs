//! Per-language facts from `rules.toml`.

use serde::Deserialize;
use std::collections::BTreeMap;
use std::sync::LazyLock;

#[derive(Deserialize)]
pub(crate) struct Rules {
    pub rust: Rust,
    pub python: Python,
    pub typescript: TypeScript,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Rust {
    pub prelude: String,
    pub macros: String,
    pub attributes: String,
    pub std_traits: String,
    /// Traits of well-known crates and the methods that need them in scope.
    pub crate_traits: BTreeMap<String, Vec<String>>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Python {
    pub builtins: String,
    pub stdlib: String,
    pub fixtures: String,
    /// Module names whose package is called something else.
    pub import_names: BTreeMap<String, String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct TypeScript {
    pub globals: String,
    pub node_builtins: String,
}

pub(crate) fn get() -> &'static Rules {
    static RULES: LazyLock<Rules> = LazyLock::new(|| {
        toml::from_str(include_str!("rules.toml")).expect("rules.toml is part of the build")
    });
    &RULES
}
