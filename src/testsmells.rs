//! What an agent should see before it writes a test: the tests that already call the code, and the ways a new
//! test wastes time or proves nothing. The list is the definition agent-checks refuses from; nothing here
//! matches it again. Findings themselves arrive through `findings import`.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::Result;
use serde::Deserialize;

use crate::codex::Scope;
use crate::graph;
use crate::parse::Lang;
use crate::store::Store;

/// Where the definition is, when no indexed repo carries it.
pub const FILE_ENV: &str = "BRICKYARD_TEST_SMELLS";
const IN_REPO: &str = "src/agent_checks/data/test-smells.toml";

#[derive(Debug, Deserialize)]
pub struct Smell {
    pub id: String,
    pub summary: String,
    pub message: String,
    #[serde(default)]
    pub severity: String,
}

#[derive(Deserialize)]
struct Definition {
    smell: Vec<Smell>,
}

/// The smells, or none when no definition is found or it does not parse: advice never stops a query.
pub fn smells(store: &Store) -> Vec<Smell> {
    let named = std::env::var_os(FILE_ENV).map(PathBuf::from);
    let text = match named {
        Some(p) => std::fs::read_to_string(p).ok(),
        None => store.roots.iter().find_map(|r| landed(&r.path)),
    };
    text.and_then(|t| toml::from_str::<Definition>(&t).ok())
        .map(|d| d.smell)
        .unwrap_or_default()
}

/// The definition as landed: the checkout itself may sit on an older branch.
fn landed(root: &Path) -> Option<String> {
    if !root.join("src/agent_checks").is_dir() {
        return None;
    }
    let out = Command::new("git")
        .arg("-C")
        .arg(root)
        .args(["show", &format!("origin/main:{IN_REPO}")])
        .output()
        .ok()?;
    if out.status.success() {
        return String::from_utf8(out.stdout).ok();
    }
    std::fs::read_to_string(root.join(IN_REPO)).ok()
}

/// The section `rules` adds; empty without a definition.
pub fn rules_text(smells: &[Smell]) -> String {
    let mut out = String::new();
    if smells.is_empty() {
        return out;
    }
    let _ = writeln!(
        out,
        "new tests ({}), checked by agent-checks:",
        smells.len()
    );
    for s in smells {
        let does = if s.severity == "error" {
            "refused"
        } else {
            "warned"
        };
        let _ = writeln!(
            out,
            "  {} [{does}]: {} — next: {}",
            s.id, s.summary, s.message
        );
    }
    out
}

/// Test file -> the tests in it that call code of these files.
pub fn tests_of(store: &Store, scopes: &[Scope]) -> Result<BTreeMap<String, Vec<String>>> {
    let mut out: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for root in &store.roots {
        if !scopes.iter().any(|s| s.in_repo(&root.name)) {
            continue;
        }
        let into_scope = |kind: &str, _: &str, to: &str| {
            kind == "tests"
                && to
                    .split_once("::")
                    .is_some_and(|(path, _)| scopes.iter().any(|s| s.matches(&root.name, path)))
        };
        for e in graph::edges_where(store, &root.name, into_scope)? {
            let (Some((test, name)), Some((path, _))) =
                (e.from.split_once("::"), e.to.split_once("::"))
            else {
                continue;
            };
            if scopes.iter().any(|s| s.matches(&root.name, path)) {
                out.entry(crate::codex::display(&root.name, test))
                    .or_default()
                    .push(name.to_string());
            }
        }
    }
    for names in out.values_mut() {
        names.sort();
        names.dedup();
    }
    Ok(out)
}

/// How a test would write this file: its base name, or with its folder when the name has no extension
/// (`bin/tool`). Documents are left out: tests that mention one seldom depend on it.
fn named_as(path: &str) -> Option<String> {
    let (dir, leaf) = path.rsplit_once('/').unwrap_or(("", path));
    if leaf.ends_with(".md") || leaf.ends_with(".txt") {
        return None;
    }
    if leaf.trim_start_matches('.').contains('.') || dir.is_empty() {
        return Some(leaf.to_string());
    }
    let folder = dir.rsplit('/').next().unwrap_or(dir);
    Some(format!("{folder}/{leaf}"))
}

/// Which of `wanted` a text holds as a whole path segment, or as a folder and its file.
fn names_held(text: &str, wanted: &BTreeSet<String>) -> BTreeSet<String> {
    let mut held = BTreeSet::new();
    let path_char = |c: char| c.is_alphanumeric() || matches!(c, '_' | '.' | '-' | '/');
    for word in text.split(|c| !path_char(c)) {
        let mut folder = "";
        for segment in word.split('/') {
            let segment = segment.trim_end_matches('.');
            if wanted.contains(segment) {
                held.insert(segment.to_string());
            }
            if !folder.is_empty() {
                let pair = format!("{folder}/{segment}");
                if wanted.contains(&pair) {
                    held.insert(pair);
                }
            }
            folder = segment;
        }
    }
    held
}

/// Test file -> the names of these files it holds. A test that reads a data file, starts a script as a process
/// or loads it by path makes no call an edge could record, and a shell test has no parts at all.
pub fn tests_naming(store: &Store, scopes: &[Scope]) -> BTreeMap<String, Vec<String>> {
    let mut out = BTreeMap::new();
    for root in &store.roots {
        if !scopes.iter().any(|s| s.in_repo(&root.name)) {
            continue;
        }
        let (files, _) = crate::text::root_files(&root.path);
        let in_scope = |f: &str| scopes.iter().any(|s| s.matches(&root.name, f));
        let wanted: BTreeSet<String> = files
            .iter()
            .filter(|f| in_scope(f))
            .filter_map(|f| named_as(f))
            .collect();
        if wanted.is_empty() {
            continue;
        }
        let runs = |f: &str| Lang::from_path(f).is_some() || f.ends_with(".sh");
        for test in files
            .iter()
            .filter(|f| runs(f) && graph::is_test(f, "", "") && !in_scope(f))
        {
            let Ok(text) = std::fs::read_to_string(root.path.join(test)) else {
                continue;
            };
            let held = names_held(&text, &wanted);
            if !held.is_empty() {
                out.insert(
                    crate::codex::display(&root.name, test),
                    held.into_iter().collect(),
                );
            }
        }
    }
    out
}

/// The section `context` adds.
pub fn context_text(store: &Store, scopes: &[Scope]) -> Result<String> {
    let mut out = String::new();
    let tests = tests_of(store, scopes)?;
    let mut named = tests_naming(store, scopes);
    named.retain(|path, _| !tests.contains_key(path));
    if !tests.is_empty() {
        let _ = writeln!(out, "tests of this code (extend one before adding a file):");
        for (path, names) in tests {
            let _ = writeln!(out, "  {path}: {}", names.join(", "));
        }
    }
    if !named.is_empty() {
        let _ = writeln!(
            out,
            "tests that name these files (they read or run them; run these too):"
        );
        for (path, names) in named {
            let _ = writeln!(out, "  {path}: {}", names.join(", "));
        }
    }
    let smells = smells(store);
    if !smells.is_empty() {
        let ids: Vec<&str> = smells.iter().map(|s| s.id.as_str()).collect();
        let _ = writeln!(
            out,
            "a new test must not be: {} (brickyard rules)",
            ids.join(", ")
        );
    }
    Ok(out)
}
