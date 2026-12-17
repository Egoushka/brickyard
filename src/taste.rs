//! Structured taste ledger v1: authored seed in `workspace/taste/`, queryable and renderable without a code index.

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::path::{Path, PathBuf};

pub const SCHEMA: &str = "brickyard.taste.v1";
pub const DEFAULT_LEDGER: &str = "workspace/taste/taste.toml";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize, clap::ValueEnum)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    Like,
    Dislike,
    Rule,
}

impl Kind {
    pub fn as_str(self) -> &'static str {
        match self {
            Kind::Like => "like",
            Kind::Dislike => "dislike",
            Kind::Rule => "rule",
        }
    }
}

impl std::fmt::Display for Kind {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize, clap::ValueEnum)]
#[serde(rename_all = "kebab-case")]
pub enum Precedence {
    OwnerVerdict,
    StandingRule,
}

impl Precedence {
    pub fn as_str(self) -> &'static str {
        match self {
            Precedence::OwnerVerdict => "owner-verdict",
            Precedence::StandingRule => "standing-rule",
        }
    }
}

impl std::fmt::Display for Precedence {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize, clap::ValueEnum)]
#[serde(rename_all = "lowercase")]
pub enum Scope {
    Global,
    Project,
}

impl Scope {
    pub fn as_str(self) -> &'static str {
        match self {
            Scope::Global => "global",
            Scope::Project => "project",
        }
    }
}

impl std::fmt::Display for Scope {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq, Eq)]
pub struct Media {
    pub sha256: String,
    pub kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_path: Option<String>,
}

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq, Eq)]
pub struct Check {
    pub result: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
}

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq, Eq)]
pub struct Entry {
    pub id: String,
    pub kind: Kind,
    pub precedence: Precedence,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub date: Option<String>,
    pub scope: Scope,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub surface: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub object: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub media: Vec<Media>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub quotes: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub check: Option<Check>,
    pub verdict: String,
    pub source: String,
}

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq, Eq)]
pub struct Ledger {
    pub schema: String,
    pub title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub preface: String,
    #[serde(default, rename = "entry")]
    pub entries: Vec<Entry>,
}

impl Ledger {
    pub fn validate(&self) -> Result<()> {
        if self.schema != SCHEMA {
            bail!("taste schema is {:?}, expected {SCHEMA:?}", self.schema);
        }
        if self.title.trim().is_empty() {
            bail!("taste ledger title is empty");
        }
        let mut ids = HashSet::new();
        for entry in &self.entries {
            if entry.id.trim().is_empty() {
                bail!("taste entry has an empty id");
            }
            if !ids.insert(entry.id.as_str()) {
                bail!("duplicate taste id {:?}", entry.id);
            }
            if entry.verdict.trim().is_empty() {
                bail!("taste entry {:?} has an empty verdict", entry.id);
            }
            if entry.source.trim().is_empty() {
                bail!("taste entry {:?} has an empty source", entry.id);
            }
            if let Some(date) = &entry.date
                && !valid_date(date)
            {
                bail!(
                    "taste entry {:?} has invalid date {:?} (expected YYYY-MM-DD)",
                    entry.id,
                    date
                );
            }
            if entry.scope == Scope::Project
                && entry.project.is_none()
                && entry.surface.is_none()
                && entry.object.is_none()
            {
                bail!(
                    "project-scope taste entry {:?} needs project, surface or object",
                    entry.id
                );
            }
            for media in &entry.media {
                if media.sha256.len() != 64
                    || !media
                        .sha256
                        .bytes()
                        .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
                {
                    bail!(
                        "taste entry {:?} has invalid media sha256 {:?} (expected 64 lowercase hex)",
                        entry.id,
                        media.sha256
                    );
                }
                if media.kind.trim().is_empty() {
                    bail!("taste entry {:?} has media with empty kind", entry.id);
                }
            }
            if let Some(check) = &entry.check
                && !matches!(check.result.as_str(), "pass" | "fail" | "n/a")
            {
                bail!(
                    "taste entry {:?} has invalid check result {:?} (expected pass, fail or n/a)",
                    entry.id,
                    check.result
                );
            }
        }
        Ok(())
    }
}

fn valid_date(s: &str) -> bool {
    let b = s.as_bytes();
    b.len() == 10
        && b[4] == b'-'
        && b[7] == b'-'
        && b.iter()
            .enumerate()
            .all(|(i, c)| i == 4 || i == 7 || c.is_ascii_digit())
}

/// Load and validate a taste ledger from disk.
pub fn load(path: &Path) -> Result<Ledger> {
    let text = std::fs::read_to_string(path)
        .with_context(|| format!("read taste ledger {}", path.display()))?;
    let ledger: Ledger =
        toml::from_str(&text).with_context(|| format!("parse taste ledger {}", path.display()))?;
    ledger
        .validate()
        .with_context(|| format!("validate taste ledger {}", path.display()))?;
    Ok(ledger)
}

/// Find the taste ledger: explicit path, then `$BRICKYARD_TASTE_LEDGER`, then `workspace/taste/taste.toml`
/// in the current directory or above it.
pub fn resolve_ledger(explicit: Option<&Path>) -> Result<PathBuf> {
    if let Some(path) = explicit {
        return Ok(path.to_path_buf());
    }
    if let Some(path) = std::env::var_os("BRICKYARD_TASTE_LEDGER")
        && !path.is_empty()
    {
        return Ok(PathBuf::from(path));
    }
    let cwd = std::env::current_dir()?;
    for dir in cwd.ancestors() {
        let candidate = dir.join(DEFAULT_LEDGER);
        if candidate.is_file() {
            return Ok(candidate);
        }
    }
    bail!(
        "taste ledger not found: pass --ledger PATH, set BRICKYARD_TASTE_LEDGER, or run from a checkout \
         with {DEFAULT_LEDGER}"
    )
}

#[derive(Debug, Default, Clone)]
pub struct Filter {
    pub query: String,
    pub kind: Option<Kind>,
    pub precedence: Option<Precedence>,
    pub scope: Option<Scope>,
    pub project: Option<String>,
    pub limit: Option<usize>,
}

fn haystack(entry: &Entry) -> String {
    let mut text = String::new();
    for part in [
        entry.id.as_str(),
        entry.kind.as_str(),
        entry.precedence.as_str(),
        entry.date.as_deref().unwrap_or(""),
        entry.scope.as_str(),
        entry.project.as_deref().unwrap_or(""),
        entry.surface.as_deref().unwrap_or(""),
        entry.object.as_deref().unwrap_or(""),
        entry.verdict.as_str(),
        entry.source.as_str(),
    ] {
        text.push_str(part);
        text.push('\n');
    }
    for quote in &entry.quotes {
        text.push_str(quote);
        text.push('\n');
    }
    for media in &entry.media {
        text.push_str(&media.sha256);
        text.push('\n');
        text.push_str(&media.kind);
        text.push('\n');
        if let Some(label) = &media.label {
            text.push_str(label);
            text.push('\n');
        }
        if let Some(path) = &media.source_path {
            text.push_str(path);
            text.push('\n');
        }
    }
    if let Some(check) = &entry.check {
        text.push_str(&check.result);
        text.push('\n');
        if let Some(note) = &check.note {
            text.push_str(note);
            text.push('\n');
        }
    }
    text.to_lowercase()
}

/// Query entries by filters and words. All query tokens must appear (case-insensitive); source order is kept.
pub fn search<'a>(ledger: &'a Ledger, filter: &Filter) -> Vec<&'a Entry> {
    let tokens: Vec<String> = filter
        .query
        .split_whitespace()
        .map(str::to_lowercase)
        .collect();
    let project = filter.project.as_deref();
    let limit = filter.limit.unwrap_or(usize::MAX);
    ledger
        .entries
        .iter()
        .filter(|entry| {
            filter.kind.is_none_or(|kind| entry.kind == kind)
                && filter
                    .precedence
                    .is_none_or(|precedence| entry.precedence == precedence)
                && filter.scope.is_none_or(|scope| entry.scope == scope)
                && project.is_none_or(|project| {
                    entry
                        .project
                        .as_deref()
                        .is_some_and(|p| p.eq_ignore_ascii_case(project))
                })
        })
        .filter(|entry| {
            if tokens.is_empty() {
                return true;
            }
            let text = haystack(entry);
            tokens.iter().all(|token| text.contains(token))
        })
        .take(limit)
        .collect()
}

pub fn get<'a>(ledger: &'a Ledger, id: &str) -> Result<&'a Entry> {
    ledger
        .entries
        .iter()
        .find(|entry| entry.id == id)
        .with_context(|| format!("no taste entry with id {id:?}"))
}

fn place(entry: &Entry) -> String {
    let mut parts = Vec::new();
    if let Some(project) = &entry.project {
        parts.push(project.clone());
    }
    if let Some(surface) = &entry.surface {
        parts.push(surface.clone());
    }
    if parts.is_empty() {
        entry.scope.to_string()
    } else {
        parts.join(" / ")
    }
}

/// One line per entry for the CLI, in source order.
pub fn lines(entries: &[&Entry]) -> String {
    entries
        .iter()
        .map(|entry| {
            let media = if entry.media.is_empty() {
                String::new()
            } else {
                let hashes: Vec<&str> = entry.media.iter().map(|m| m.sha256.as_str()).collect();
                format!("  media:{}", hashes.join(","))
            };
            format!(
                "{}  {}  {}  {}{}  {}",
                entry.id,
                entry.kind,
                entry.date.as_deref().unwrap_or("-"),
                place(entry),
                media,
                entry.verdict
            )
        })
        .collect::<Vec<_>>()
        .join("\n")
        + if entries.is_empty() { "" } else { "\n" }
}

pub fn format_entry(entry: &Entry) -> String {
    let mut out = String::new();
    out.push_str(&format!("id: {}\n", entry.id));
    out.push_str(&format!("kind: {}\n", entry.kind));
    out.push_str(&format!("precedence: {}\n", entry.precedence));
    out.push_str(&format!("date: {}\n", entry.date.as_deref().unwrap_or("-")));
    out.push_str(&format!("scope: {}\n", entry.scope));
    if let Some(project) = &entry.project {
        out.push_str(&format!("project: {project}\n"));
    }
    if let Some(surface) = &entry.surface {
        out.push_str(&format!("surface: {surface}\n"));
    }
    if let Some(object) = &entry.object {
        out.push_str(&format!("object: {object}\n"));
    }
    if !entry.media.is_empty() {
        out.push_str("media:\n");
        for media in &entry.media {
            out.push_str(&format!(
                "  {}  {}  {}{}\n",
                media.sha256,
                media.kind,
                media.label.as_deref().unwrap_or("-"),
                media
                    .source_path
                    .as_deref()
                    .map(|p| format!("  {p}"))
                    .unwrap_or_default()
            ));
        }
    }
    if !entry.quotes.is_empty() {
        out.push_str("quotes:\n");
        for quote in &entry.quotes {
            out.push_str(&format!("  - {quote}\n"));
        }
    }
    if let Some(check) = &entry.check {
        out.push_str(&format!("check: {}", check.result));
        if let Some(note) = &check.note {
            out.push_str(&format!(" ({note})"));
        }
        if let Some(source) = &check.source {
            out.push_str(&format!(" [{source}]"));
        }
        out.push('\n');
    }
    out.push_str(&format!("verdict: {}\n", entry.verdict));
    out.push_str(&format!("source: {}\n", entry.source));
    out
}

/// Render the ledger as markdown for humans: the same three sections and exact verdict text as the seed.
pub fn render(ledger: &Ledger) -> String {
    let mut out = format!("# {}\n\n", ledger.title);
    if !ledger.preface.is_empty() {
        out.push_str(&ledger.preface);
        out.push_str("\n\n");
    }
    let sections = [
        (Kind::Like, "Likes"),
        (Kind::Dislike, "Dislikes"),
        (Kind::Rule, "Standing rules derived from the above"),
    ];
    for (kind, heading) in sections {
        out.push_str(&format!("## {heading}\n\n"));
        for entry in ledger.entries.iter().filter(|entry| entry.kind == kind) {
            out.push_str("- ");
            out.push_str(&entry.verdict);
            out.push('\n');
        }
        out.push('\n');
    }
    let mut rendered = out.trim_end().to_string();
    rendered.push('\n');
    rendered
}
