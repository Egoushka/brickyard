//! Whether the files of a piece may be copied, and the texts that travel with them. No licence, or one that is not
//! recognised, means no.

use crate::references::{header_licence, is_licence_file, licence_over, note, spdx};
use std::collections::BTreeSet;
use std::io::BufReader;
use std::path::Path;

/// What the licence found over a file allows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Verdict {
    Permissive,
    Copyleft,
    Refused,
}

pub(super) fn verdict(licence: &str) -> Verdict {
    // A warning about a header that disagrees with its folder carries both ids; `note` reads them all.
    let ids = licence
        .replace("by file header", ",")
        .replace("folder", ",");
    if ids.trim().is_empty() {
        return Verdict::Refused;
    }
    // One id nobody can name refuses the file, whatever stands next to it.
    let mut found = Verdict::Permissive;
    for id in ids.split(',').filter(|id| !id.trim().is_empty()) {
        match note(id) {
            None => {}
            Some(why) if why.starts_with("copyleft") => found = Verdict::Copyleft,
            Some(_) => return Verdict::Refused,
        }
    }
    found
}

/// The licence over one file of a checkout: its own header and what the folders above it say, joined as the
/// reference store joins them. Empty when nothing says anything.
pub(super) fn of(root: &Path, path: &str) -> String {
    let header = std::fs::File::open(root.join(path))
        .ok()
        .and_then(|f| header_licence(BufReader::new(f)));
    let folder = folder(root, path);
    if header.is_none() && folder.is_none() {
        return String::new();
    }
    licence_over(header.as_deref(), folder.as_deref()).0
}

/// The nearest licence file above `path`, else the licence field of the nearest manifest.
fn folder(root: &Path, path: &str) -> Option<String> {
    for dir in ancestors(path) {
        let files = entries(&root.join(&dir), is_licence_file);
        let ids: BTreeSet<&str> = files
            .iter()
            .filter(|f| !f.to_ascii_lowercase().starts_with("notice"))
            .filter_map(|f| std::fs::read_to_string(root.join(&dir).join(f)).ok())
            .flat_map(|text| {
                let found = spdx(&text);
                if found.is_empty() {
                    vec!["unknown"]
                } else {
                    found
                }
            })
            .collect();
        if !ids.is_empty() {
            return Some(ids.into_iter().collect::<Vec<_>>().join(", "));
        }
    }
    ancestors(path)
        .into_iter()
        .find_map(|dir| manifest_field(&root.join(dir)))
}

/// Licence and notice files that apply to `path`, relative to the root: those of every folder above it.
pub(super) fn texts(root: &Path, path: &str) -> Vec<String> {
    let notice =
        |name: &str| is_licence_file(name) || name.to_ascii_lowercase().starts_with("notice");
    let mut out = Vec::new();
    for dir in ancestors(path) {
        for name in entries(&root.join(&dir), notice) {
            out.push(if dir.is_empty() {
                name
            } else {
                format!("{dir}/{name}")
            });
        }
    }
    out
}

/// The folders above a file, nearest first, the root (empty) last.
fn ancestors(path: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut dir = path;
    loop {
        dir = dir.rsplit_once('/').map_or("", |(d, _)| d);
        out.push(dir.to_string());
        if dir.is_empty() {
            return out;
        }
    }
}

/// Plain files of one folder that `wanted` picks; a link is not followed, so no text comes from outside.
fn entries(dir: &Path, wanted: impl Fn(&str) -> bool) -> Vec<String> {
    let Ok(read) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut out: Vec<String> = read
        .filter_map(Result::ok)
        .filter(|e| e.file_type().is_ok_and(|t| t.is_file()))
        .filter_map(|e| e.file_name().into_string().ok())
        .filter(|n| wanted(n))
        .collect();
    out.sort();
    out
}

fn manifest_field(dir: &Path) -> Option<String> {
    let read = |name: &str| std::fs::read_to_string(dir.join(name)).ok();
    let toml_at = |name: &str| read(name)?.parse::<toml::Table>().ok();
    if let Some(doc) = toml_at("Cargo.toml") {
        for table in [
            doc.get("package"),
            doc.get("workspace").and_then(|w| w.get("package")),
        ] {
            if let Some(l) = table
                .and_then(|t| t.get("license"))
                .and_then(|l| l.as_str())
            {
                return Some(l.replace('/', " OR "));
            }
        }
    }
    if let Some(doc) = toml_at("pyproject.toml")
        && let Some(l) = doc.get("project").and_then(|p| p.get("license"))
        && let Some(id) = l
            .as_str()
            .or_else(|| l.get("text").and_then(|t| t.as_str()))
    {
        return Some(id.to_string());
    }
    let doc: serde_json::Value = serde_json::from_str(&read("package.json")?).ok()?;
    doc["license"].as_str().map(str::to_string)
}
