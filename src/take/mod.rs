//! `take`: a part and all it needs, copied into another project of the same language, with the tests that reach it,
//! the packages it uses, its licence texts and a record of where it came from. Nothing is written until every
//! check has passed, and nothing from the source is ever run.

mod licence;
mod python;
mod rust;
#[cfg(test)]
mod tests;
mod ts;
mod write;

use crate::closure::{Closure, Family, ItemId, LEFT_OUT, Package, Project, Unresolved, not_secret};
use crate::packages;
use crate::references::References;
use crate::store::Store;
use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::path::{Path, PathBuf};

/// The record of what was taken, in the folder it was taken into.
pub const ORIGINS: &str = "brickyard-origins.toml";

/// Where parts come from. Code from a reference repo is someone else's: it is placed and parsed, never run.
pub enum Origin<'a> {
    Workspace(&'a Store),
    References(&'a References),
}

impl<'a> Origin<'a> {
    pub(crate) fn store(&self) -> &'a Store {
        match self {
            Origin::Workspace(store) => store,
            Origin::References(references) => references.store(),
        }
    }
}

/// What to do about a part of the owner's own code that sits in a package others can depend on.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum Own {
    Copy,
    Depend,
}

/// One input and the output it should give.
#[derive(Debug, Clone, Default, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Example {
    pub input: String,
    pub output: String,
}

/// Whether a piece gave the wanted output of an example. Nothing runs examples yet, so every piece is `NotRun`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Proof {
    Proven,
    LooksClose,
    #[default]
    NotRun,
}

#[derive(Debug, Clone)]
pub struct Options {
    pub into: PathBuf,
    pub dry_run: bool,
    pub allow_copyleft: bool,
    /// Write although some names cannot be resolved; the report lists them.
    pub allow_unresolved: bool,
    /// Names the closure stops at: reported as unresolved, to be provided by the target.
    pub without: Vec<String>,
    pub tests: bool,
    pub own: Option<Own>,
    pub example: Option<Example>,
}

impl Options {
    pub fn into(into: impl Into<PathBuf>) -> Options {
        Options {
            into: into.into(),
            dry_run: false,
            allow_copyleft: false,
            allow_unresolved: false,
            without: Vec::new(),
            tests: true,
            own: None,
            example: None,
        }
    }
}

#[derive(Debug, Default, Serialize)]
pub struct Report {
    pub into: String,
    pub language: String,
    pub written: bool,
    pub pieces: Vec<PieceReport>,
    /// Target path and the source file it came from (empty for a file take generated).
    pub files: Vec<(String, String)>,
    /// What changes in files that are edited and not owned: the manifest and the module list of the target.
    pub edited: Vec<Edited>,
    pub packages: Vec<Package>,
    pub tests: Vec<String>,
    /// Tests that reach the part and were left behind, and why.
    pub tests_left: Vec<(String, String)>,
    pub unresolved: Vec<Unresolved>,
    pub assumed: Vec<String>,
    pub ties: Vec<String>,
    /// Helpers that pull others in: leaving one out (`--without`) removes this much.
    pub cuts: Vec<Cut>,
    pub notes: Vec<String>,
    /// Why nothing may be written.
    pub refused: Vec<String>,
    /// The part for another language, when the target does not speak this one.
    pub brief: Option<String>,
}

#[derive(Debug, Default, Serialize)]
pub struct PieceReport {
    pub repo: String,
    pub commit: String,
    pub licence: String,
    pub roots: Vec<String>,
    pub files: usize,
    pub items: usize,
    pub lines: usize,
    /// How code in the target names what was taken.
    pub imports: Vec<String>,
    pub placed: Vec<Placed>,
    pub proof: Proof,
}

#[derive(Debug, Serialize)]
pub struct Edited {
    pub path: String,
    pub added: Vec<String>,
    pub removed: Vec<String>,
}

#[derive(Debug, Serialize)]
pub struct Cut {
    pub name: String,
    pub lines: usize,
    pub items: usize,
}

/// What one source repo contributes.
pub(crate) struct Bundle<'a> {
    pub project: Project<'a>,
    pub repo: String,
    pub root_dir: PathBuf,
    pub roots: Vec<ItemId>,
    /// Everything taken: the parts and the tests that came with them.
    pub all: Closure,
    /// What the parts alone need, to tell test packages from the rest.
    pub runtime: Closure,
    pub tests: Vec<ItemId>,
    pub left: Vec<(String, String)>,
    pub source: String,
    pub commit: String,
    pub modified: bool,
    pub licence: String,
    /// Licence and notice files of the source, relative to its root.
    pub texts: BTreeSet<String>,
    pub family: Family,
    pub notes: Vec<String>,
    pub refused: Vec<String>,
}

impl Bundle<'_> {
    pub(crate) fn path(&self, item: ItemId) -> &str {
        self.project.sources[self.project.items[item].file].real_path()
    }

    /// Source files that give something, inline test modules counted with the file around them.
    pub(crate) fn source_files(&self) -> BTreeSet<String> {
        self.all
            .items
            .iter()
            .map(|&i| self.path(i).to_string())
            .chain(
                self.all
                    .imports
                    .iter()
                    .map(|&(f, _)| self.project.sources[f].real_path().to_string()),
            )
            .collect()
    }

    pub(crate) fn source_hash(&self, path: &str) -> String {
        std::fs::read(self.root_dir.join(path)).map_or_else(
            |_| String::new(),
            |b| blake3::hash(&b).to_hex()[..32].to_string(),
        )
    }

    /// Packages of the whole piece; those only tests use are marked.
    pub(crate) fn packages(&self) -> Vec<Package> {
        self.all
            .packages
            .values()
            .map(|p| {
                let mut p = p.clone();
                p.dev |= !self.runtime.packages.contains_key(&p.name);
                p
            })
            .collect()
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub(crate) struct Origins {
    #[serde(default)]
    pub piece: Vec<Record>,
}

impl Origins {
    /// Whether an earlier take wrote this path.
    pub(crate) fn wrote(&self, to: &str) -> bool {
        self.piece.iter().flat_map(|r| &r.files).any(|f| f.to == to)
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub(crate) struct Record {
    pub repo: String,
    pub source: String,
    pub commit: String,
    /// The source files differed from that commit.
    pub modified: bool,
    pub licence: String,
    pub mode: Option<Own>,
    /// Folder names under `taken` this record owns.
    #[serde(default)]
    pub slugs: Vec<String>,
    #[serde(default)]
    pub roots: Vec<RootRef>,
    #[serde(default)]
    pub files: Vec<Written>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct RootRef {
    pub path: String,
    pub name: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub(crate) struct Written {
    pub to: String,
    /// Source file, empty for a file take generated.
    pub from: String,
    pub source_hash: String,
    pub hash: String,
}

fn hash(text: &str) -> String {
    blake3::hash(text.as_bytes()).to_hex()[..32].to_string()
}

pub(crate) fn read_origins(into: &Path) -> Result<Origins> {
    match std::fs::read_to_string(into.join(ORIGINS)) {
        Ok(text) => toml::from_str(&text).with_context(|| format!("read {ORIGINS}")),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Origins::default()),
        Err(e) => Err(e).with_context(|| format!("read {ORIGINS}")),
    }
}

/// The target as the placement sees it.
pub(crate) struct Layout {
    pub into: PathBuf,
    pub family: Family,
    /// No manifest of this language is there yet.
    pub new_project: bool,
    /// The name the target's code imports itself by (Rust).
    pub crate_name: String,
}

/// A root as the target's code reaches it.
#[derive(Debug, Clone, Serialize)]
pub struct Placed {
    pub name: String,
    /// The source file it was taken from.
    pub source: String,
    /// `crate::taken::..` in Rust, a dotted module in Python, the file in TypeScript.
    pub module: String,
    pub file: String,
    pub kind: String,
}

impl Placed {
    fn statement(&self, family: Family) -> String {
        match family {
            Family::Rust => format!("{}::{}", self.module, self.name),
            Family::Python => format!("from {} import {}", self.module, self.name),
            Family::TypeScript => format!("import {{ {} }} from {}", self.name, self.file),
        }
    }
}

#[derive(Default)]
pub(crate) struct Placement {
    /// Target path to content and the source file it came from.
    pub files: BTreeMap<String, (String, String)>,
    /// Slugs each repo was placed under.
    pub slugs: BTreeMap<String, Vec<String>>,
    /// Which planned files each repo owns.
    pub owner: BTreeMap<String, String>,
    /// Where each root landed, per repo.
    pub placed: BTreeMap<String, Vec<Placed>>,
    /// An edit of a file the target already had: path to new text.
    pub edits: BTreeMap<String, String>,
    pub notes: Vec<String>,
}

impl Placement {
    pub(crate) fn add(&mut self, repo: &str, to: String, from: &str, content: String) {
        self.owner.insert(to.clone(), repo.to_string());
        self.files.insert(to, (content, from.to_string()));
    }

    pub(crate) fn slug(&mut self, repo: &str, slug: &str) {
        let slugs = self.slugs.entry(repo.to_string()).or_default();
        if !slugs.iter().any(|s| s == slug) {
            slugs.push(slug.to_string());
        }
    }
}

/// A folder name under `taken` for one source package that no other repo already uses.
pub(crate) fn free_slug(origins: &Origins, repo: &str, package: &str) -> String {
    let taken = |s: &str| {
        origins
            .piece
            .iter()
            .any(|r| r.repo != repo && r.slugs.iter().any(|x| x == s))
    };
    let first = packages::identifier(if package.is_empty() { repo } else { package });
    if !taken(&first) {
        return first;
    }
    let both = packages::identifier(&format!("{repo}_{first}"));
    let mut slug = both.clone();
    let mut n = 1;
    while taken(&slug) {
        n += 1;
        slug = format!("{both}_{n}");
    }
    slug
}

/// Source text of `start..end` with the replacements inside it applied; each is `(position, length, text)`.
pub(crate) fn splice(
    text: &str,
    start: usize,
    end: usize,
    edits: &[(usize, usize, String)],
) -> String {
    let mut edits: Vec<&(usize, usize, String)> = edits
        .iter()
        .filter(|(at, len, _)| *at >= start && at + len <= end)
        .collect();
    edits.sort_by_key(|e| e.0);
    let mut out = String::new();
    let mut from = start;
    for (at, len, new) in edits {
        if *at < from {
            continue;
        }
        out.push_str(&text[from..*at]);
        out.push_str(new);
        from = at + len;
    }
    out.push_str(&text[from..end]);
    out
}

/// The languages a folder already holds a project of; empty when it holds none.
fn languages_of(into: &Path) -> Vec<Family> {
    let has = |name: &str| into.join(name).is_file();
    let mut out = Vec::new();
    if has("Cargo.toml") {
        out.push(Family::Rust);
    }
    if has("pyproject.toml") || has("setup.py") || has("requirements.txt") {
        out.push(Family::Python);
    }
    if has("package.json") || has("tsconfig.json") || has("deno.json") {
        out.push(Family::TypeScript);
    }
    if out.is_empty() {
        for dir in [into.to_path_buf(), into.join("src")] {
            let Ok(read) = std::fs::read_dir(dir) else {
                continue;
            };
            for entry in read.filter_map(Result::ok) {
                if let Some(family) = entry.file_name().to_str().and_then(Family::of)
                    && !out.contains(&family)
                {
                    out.push(family);
                }
            }
        }
    }
    out
}

/// The part a name or `repo:path:line` stands for, as an item of its repo.
fn locate(store: &Store, at: &str) -> Result<(String, String, usize, String)> {
    let mut hits = crate::query::parts_at(store, at)?;
    anyhow::ensure!(!hits.is_empty(), "no part matches {at}");
    if hits.len() > 1 {
        let all: Vec<String> = hits
            .iter()
            .map(|(h, _, _)| {
                let repo = if h.repo.is_empty() {
                    String::new()
                } else {
                    format!("{}:", h.repo)
                };
                format!(
                    "  {repo}{}:{}  {} {}",
                    h.path, h.start_line, h.kind, h.qname
                )
            })
            .collect();
        anyhow::bail!(
            "{at} names {} parts; give one as repo:path:line:\n{}",
            all.len(),
            all.join("\n")
        );
    }
    let (hit, _, _) = hits.remove(0);
    Ok((hit.repo, hit.path, hit.start_line as usize, hit.name))
}

struct Wanted {
    path: String,
    line: usize,
    name: String,
}

/// Each repo's closure: the parts asked for, those already recorded in the target, and the tests that reach them.
pub(crate) fn gather<'a>(
    origin: &Origin<'a>,
    parts: &[String],
    options: &Options,
    origins: &Origins,
) -> Result<Vec<Bundle<'a>>> {
    let store = origin.store();
    let mut wanted: Vec<(String, Vec<Wanted>)> = Vec::new();
    for at in parts {
        let (repo, path, line, name) = locate(store, at)?;
        let want = Wanted { path, line, name };
        match wanted.iter_mut().find(|(r, _)| *r == repo) {
            Some((_, list)) => list.push(want),
            None => wanted.push((repo, vec![want])),
        }
    }
    anyhow::ensure!(!wanted.is_empty(), "name at least one part to take");
    let mut bundles = Vec::new();
    for (repo, list) in wanted {
        bundles.push(bundle(origin, &repo, &list, options, origins)?);
    }
    let families: BTreeSet<Family> = bundles.iter().map(|b| b.family).collect();
    anyhow::ensure!(
        families.len() == 1,
        "the parts are in more than one language; take them one language at a time"
    );
    Ok(bundles)
}

fn bundle<'a>(
    origin: &Origin<'a>,
    repo: &str,
    wanted: &[Wanted],
    options: &Options,
    origins: &Origins,
) -> Result<Bundle<'a>> {
    let store = origin.store();
    let root_dir = store
        .roots
        .iter()
        .find(|r| r.name == repo)
        .map_or(&store.root, |r| &r.path)
        .clone();
    // A store of one folder gives its repo no name; the record and the folders under `taken` need one.
    let name = if repo.is_empty() {
        root_dir
            .canonicalize()
            .ok()
            .and_then(|d| Some(d.file_name()?.to_string_lossy().into_owned()))
            .unwrap_or_else(|| "source".to_string())
    } else {
        repo.to_string()
    };
    let mut project = Project::open(store, repo)?;
    project.without = options.without.iter().cloned().collect();
    let mut notes = Vec::new();
    let mut roots = Vec::new();
    let mut family = None;
    for w in wanted {
        let of = Family::of(&w.path).with_context(|| {
            format!(
                "{}: no closure rules for this language; Rust, Python, TypeScript and JavaScript have them",
                w.path
            )
        })?;
        anyhow::ensure!(
            *family.get_or_insert(of) == of,
            "the parts are in more than one language; take them one language at a time"
        );
        not_secret(&root_dir, &w.path)?;
        let Some(item) = project.item_at(&w.path, w.line) else {
            let broken = project
                .file(&w.path)
                .and_then(|f| project.sources[f].broken);
            match broken {
                Some(line) => anyhow::bail!(
                    "{} does not parse (line {line}), so {} cannot be taken from it",
                    w.path,
                    w.name
                ),
                None => anyhow::bail!(
                    "{}:{} is not a top-level item of its file; take what contains it",
                    w.path,
                    w.line
                ),
            }
        };
        let it = &project.items[item];
        if !it.names.contains(&w.name) {
            let text = &project.sources[it.file].text[it.start..it.end];
            anyhow::ensure!(
                text.contains(&w.name),
                "{}:{} no longer holds {}; run `brickyard refresh`",
                w.path,
                w.line,
                w.name
            );
            notes.push(format!(
                "{} comes with {}, which holds it",
                w.name,
                it.label()
            ));
        }
        if !roots.contains(&item) {
            roots.push(item);
        }
    }
    let family = family.context("no part to take")?;

    // What the target already holds from this repo stays: its files are written again as one piece.
    let recorded = origins
        .piece
        .iter()
        .find(|r| r.repo == name && r.mode != Some(Own::Depend));
    for root in recorded.into_iter().flat_map(|r| &r.roots) {
        match by_name(&mut project, root) {
            Some(item) if !roots.contains(&item) => roots.push(item),
            Some(_) => {}
            None => notes.push(format!(
                "{} is no longer in {}; what was taken for it is not renewed",
                root.name, root.path
            )),
        }
    }

    let runtime = project.closure(&roots);
    let (mut tests, mut left) = (Vec::new(), Vec::new());
    if options.tests {
        let cases = project.tests_of(&roots);
        // A test file that does not parse may hold tests nothing here can see.
        for source in &project.sources {
            let path = source.real_path();
            if let Some(line) = source.broken
                && !runtime.broken.contains_key(path)
                && crate::graph::is_test(path, "", "")
            {
                left.push((
                    path.to_string(),
                    format!("it does not parse (line {line}), so its tests are not known"),
                ));
            }
        }
        for case in cases {
            let alone = project.closure(&[case]);
            let name = format!(
                "{}::{}",
                project.sources[project.items[case].file].real_path(),
                project.items[case].label()
            );
            let lost = alone
                .unresolved
                .keys()
                .find(|k| !runtime.unresolved.contains_key(*k));
            let reads = alone
                .items
                .iter()
                .filter(|i| !runtime.items.contains(*i))
                .find_map(|&i| project.items[i].ties.iter().next().cloned());
            match (lost, reads) {
                (Some((missing, _)), _) => {
                    left.push((name, format!("it uses {missing}, which cannot be resolved")))
                }
                (None, Some(tie)) => left.push((name, format!("it {tie}"))),
                (None, None) => tests.push(case),
            }
        }
    }
    let with_tests: Vec<ItemId> = roots.iter().chain(&tests).copied().collect();
    let all = project.closure(&with_tests);

    let mut bundle = Bundle {
        project,
        repo: name,
        root_dir,
        roots,
        all,
        runtime,
        tests,
        left,
        source: String::new(),
        commit: String::new(),
        modified: false,
        licence: String::new(),
        texts: BTreeSet::new(),
        family,
        notes,
        refused: Vec::new(),
    };
    provenance(origin, &mut bundle, options)?;
    for (path, line) in &bundle.runtime.broken {
        bundle.refused.push(format!(
            "{}: {path} does not parse (line {line}), so what the piece needs from it cannot be known",
            bundle.repo
        ));
    }
    Ok(bundle)
}

fn by_name(project: &mut Project, root: &RootRef) -> Option<ItemId> {
    let file = project.file(&root.path)?;
    project.sources[file]
        .items
        .iter()
        .copied()
        .find(|&i| project.items[i].label() == root.name)
}

/// Commit, address and licence of what a bundle holds.
fn provenance(origin: &Origin, bundle: &mut Bundle, options: &Options) -> Result<()> {
    let files = bundle.source_files();
    match origin {
        Origin::Workspace(_) => {
            let paths: Vec<&str> = files.iter().map(String::as_str).collect();
            bundle.commit = crate::git::head(&bundle.root_dir).unwrap_or_default();
            bundle.source = crate::git::remote(&bundle.root_dir).unwrap_or_default();
            bundle.modified = crate::git::changed(&bundle.root_dir, &paths);
        }
        Origin::References(references) => {
            (bundle.source, bundle.commit) = references.provenance(&bundle.repo)?;
        }
    }
    // Before any of it is read: the files of the piece, and the manifests over them.
    for path in &files {
        not_secret(&bundle.root_dir, path)?;
        let mut dir = path.as_str();
        while !dir.is_empty() {
            dir = dir.rsplit_once('/').map_or("", |(d, _)| d);
            for name in ["Cargo.toml", "pyproject.toml", "package.json"] {
                not_secret(&bundle.root_dir, &crate::closure::join(dir, name))?;
            }
        }
    }
    for path in &bundle.project.secrets {
        bundle.notes.push(format!(
            "{}: {path} was not read: it is marked as holding secrets",
            bundle.repo
        ));
    }
    let mut labels = BTreeSet::new();
    let mut unknown = Vec::new();
    let mut copyleft = Vec::new();
    for path in &files {
        let label = match origin {
            Origin::Workspace(_) => licence::of(&bundle.root_dir, path),
            Origin::References(references) => references.licence_of(&bundle.repo, path)?,
        };
        match licence::verdict(&label) {
            licence::Verdict::Permissive => {}
            licence::Verdict::Copyleft => copyleft.push(format!("{path} is {label}")),
            licence::Verdict::Refused => unknown.push(if label.is_empty() {
                format!("{path} has no licence file, header or manifest field")
            } else {
                format!("{path} is under `{label}`, which is not a licence that lets it be copied")
            }),
        }
        if !label.is_empty() {
            labels.insert(label);
        }
        bundle.texts.extend(licence::texts(&bundle.root_dir, path));
    }
    bundle.licence = labels.into_iter().collect::<Vec<_>>().join("; ");
    let repo = &bundle.repo;
    if let Some(first) = unknown.first() {
        bundle.refused.push(format!(
            "{repo}: {first} ({} of {} files); without a licence nothing may be copied",
            unknown.len(),
            files.len()
        ));
    }
    if let Some(first) = copyleft.first() {
        if options.allow_copyleft {
            bundle.notes.push(format!(
                "COPYLEFT: {repo} {first}. The project that holds this code takes on those terms."
            ));
        } else {
            bundle.refused.push(format!(
                "{repo}: {first}; copyleft code is taken only with --allow-copyleft"
            ));
        }
    }
    Ok(())
}

/// The dependency that would replace a copy, when the parts are public in a package others can depend on.
fn dependency(bundle: &mut Bundle) -> Option<Package> {
    if bundle
        .roots
        .iter()
        .any(|&r| bundle.project.items[r].private)
    {
        return None;
    }
    let path = bundle.path(*bundle.roots.first()?).to_string();
    let kind = match bundle.family {
        Family::Rust => "cargo",
        Family::Python => "python",
        Family::TypeScript => "npm",
    };
    let dir = bundle.project.package_dir(&path, kind);
    // Every part must sit in the same package.
    let same = bundle.roots.clone().into_iter().all(|r| {
        let at = bundle.path(r).to_string();
        bundle.project.package_dir(&at, kind) == dir
    });
    if !same {
        return None;
    }
    let at = bundle.root_dir.join(&dir);
    let read = |name: &str| std::fs::read_to_string(at.join(name)).ok();
    let name = match bundle.family {
        Family::Rust => {
            if !at.join("src/lib.rs").is_file() {
                return None;
            }
            packages::crate_name(&at)?
        }
        Family::Python => {
            let doc: toml::Table = read("pyproject.toml")?.parse().ok()?;
            doc.get("project")?.get("name")?.as_str()?.to_string()
        }
        Family::TypeScript => {
            let doc: serde_json::Value = serde_json::from_str(&read("package.json")?).ok()?;
            doc["name"].as_str()?.to_string()
        }
    };
    // `git@host:owner/repo` is not an address the package tools read.
    let url = (!bundle.source.is_empty()).then(|| match bundle.source.split_once(':') {
        Some((host, rest)) if !bundle.source.contains("://") => format!("ssh://{host}/{rest}"),
        _ => bundle.source.clone(),
    });
    let commit = bundle.commit.clone();
    let requirement = match (bundle.family, url.filter(|_| !commit.is_empty())) {
        (Family::Rust, Some(url)) => format!("{{ git = \"{url}\", rev = \"{commit}\" }}"),
        (Family::Rust, None) => format!("{{ path = \"{}\" }}", at.display()),
        (Family::Python, Some(url)) if dir.is_empty() => format!("{name} @ git+{url}@{commit}"),
        (Family::Python, Some(url)) => format!("{name} @ git+{url}@{commit}#subdirectory={dir}"),
        (Family::Python, None) => format!("{name} @ file://{}", at.display()),
        (Family::TypeScript, Some(url)) if dir.is_empty() => format!("git+{url}#{commit}"),
        (Family::TypeScript, _) => format!("file:{}", at.display()),
    };
    Some(Package {
        name,
        requirement,
        locked: None,
        dev: false,
    })
}

fn report_of(bundles: &mut [Bundle], options: &Options) -> Report {
    let mut report = Report {
        into: options.into.display().to_string(),
        language: bundles.first().map_or("", |b| b.family.name()).to_string(),
        ..Report::default()
    };
    let mut packages: BTreeMap<String, Package> = BTreeMap::new();
    let mut assumed = BTreeSet::new();
    let mut ties = BTreeSet::new();
    for b in bundles.iter_mut() {
        let piece = b.project.describe(&b.roots, &b.all);
        report.pieces.push(PieceReport {
            repo: b.repo.clone(),
            commit: b.commit.clone(),
            licence: b.licence.clone(),
            roots: b
                .roots
                .iter()
                .map(|&r| {
                    format!(
                        "{}:{} {}",
                        b.path(r),
                        b.project.items[r].line,
                        b.project.items[r].label()
                    )
                })
                .collect(),
            files: b.source_files().len(),
            items: b.all.items.len(),
            lines: b.project.lines(&b.all.items),
            imports: Vec::new(),
            placed: Vec::new(),
            proof: Proof::NotRun,
        });
        for p in b.packages() {
            packages.entry(p.name.clone()).or_insert(p);
        }
        report.unresolved.extend(piece.unresolved);
        assumed.extend(piece.assumed);
        ties.extend(piece.ties);
        report.notes.extend(b.notes.iter().cloned());
        report.refused.extend(b.refused.iter().cloned());
        report.tests.extend(
            b.tests
                .iter()
                .map(|&t| format!("{}::{}", b.path(t), b.project.items[t].label())),
        );
        report.tests_left.extend(b.left.iter().cloned());
        let cuts = b.project.cuts(&b.roots, &b.runtime);
        report
            .cuts
            .extend(cuts.into_iter().filter(|(_, _, items)| *items > 1).map(
                |(item, lines, items)| Cut {
                    name: b.project.items[item].label(),
                    lines,
                    items,
                },
            ));
        if b.modified {
            report.notes.push(format!(
                "{}: the source files differ from commit {}; the record says so",
                b.repo, b.commit
            ));
        }
    }
    report.packages = packages.into_values().collect();
    report.assumed = assumed.into_iter().collect();
    report.ties = ties.into_iter().collect();
    if options.example.is_some() {
        report
            .notes
            .push("the example was not run: running examples is not built yet".into());
    }
    report
}

/// The part, its helpers, packages and tests as text, for writing the same job in another language.
fn brief(bundles: &mut [Bundle]) -> String {
    let mut out = String::new();
    for b in bundles.iter_mut() {
        let _ = writeln!(
            out,
            "# Port from {} ({}, licence: {})",
            b.repo,
            b.family.name(),
            b.licence
        );
        let items: Vec<ItemId> = b.all.items.iter().copied().collect();
        for (title, pick) in [("Part", 0), ("Needs", 1), ("Tests it must pass", 2)] {
            let mut wrote = false;
            for &i in &items {
                let group = if b.roots.contains(&i) {
                    0
                } else if b.project.items[i].test {
                    2
                } else {
                    1
                };
                if group != pick {
                    continue;
                }
                if !wrote {
                    let _ = writeln!(out, "\n## {title}");
                    wrote = true;
                }
                let it = &b.project.items[i];
                let _ = writeln!(
                    out,
                    "\n{}:{} {}\n```\n{}\n```",
                    b.path(i),
                    it.line,
                    it.label(),
                    &b.project.sources[it.file].text[it.start..it.end]
                );
            }
        }
        let packages = b.packages();
        if !packages.is_empty() {
            let _ = writeln!(out, "\n## Packages to replace");
            for p in packages {
                let _ = writeln!(out, "- {} {}", p.name, p.requirement);
            }
        }
        if !b.all.unresolved.is_empty() {
            let _ = writeln!(out, "\n## Names not found");
            for ((name, _), (line, why, _)) in &b.all.unresolved {
                let _ = writeln!(out, "- {name} (line {line}): {why}");
            }
        }
    }
    out
}

/// `take` as the command line and the MCP server both answer it.
pub fn answer(origin: Origin, parts: &[String], options: &Options, json: bool) -> Result<String> {
    let report = take(origin, parts, options)?;
    Ok(if json {
        serde_json::to_string_pretty(&report)? + "\n"
    } else {
        report.to_string()
    })
}

/// What take reads in a target before it knows what it will write there.
const TARGET_READS: [&str; 10] = [
    ORIGINS,
    "Cargo.toml",
    "pyproject.toml",
    "requirements.txt",
    "setup.py",
    "package.json",
    "tsconfig.json",
    "deno.json",
    "src/lib.rs",
    "src/main.rs",
];

/// Takes the parts into `options.into`. With `dry_run`, or when something forbids it, nothing is written.
pub fn take(origin: Origin, parts: &[String], options: &Options) -> Result<Report> {
    for rel in TARGET_READS {
        not_secret(&options.into, rel)?;
    }
    let origins = read_origins(&options.into)?;
    let mut bundles = gather(&origin, parts, options, &origins)?;
    let mut report = report_of(&mut bundles, options);
    let family = bundles[0].family;
    let there = languages_of(&options.into);
    if !there.is_empty() && !there.contains(&family) {
        report.notes.push(format!(
            "the target holds no {} project: here is a porting brief instead, and nothing was written",
            family.name()
        ));
        if report.refused.is_empty() {
            report.brief = Some(brief(&mut bundles));
        }
        return Ok(report);
    }

    // A copy of one's own code is a second copy. Say so, and offer the dependency where one is possible.
    if let Origin::Workspace(_) = origin {
        for (b, piece) in bundles.iter_mut().zip(&report.pieces) {
            let offer = dependency(b);
            match (options.own, offer) {
                (Some(Own::Depend), None) => report.refused.push(format!(
                    "{}: it cannot be depended on (no package, or the parts are private to it); use --copy",
                    b.repo
                )),
                (Some(Own::Depend), Some(_)) => {}
                (own, offer) => {
                    report.notes.push(format!(
                        "this makes a second copy of {} lines that already live in {}",
                        piece.lines, b.repo
                    ));
                    if let Some(p) = offer {
                        let line = format!("{} = {}", p.name, p.requirement);
                        if own.is_none() {
                            report.refused.push(format!(
                                "{}: it can be depended on instead ({line}); choose --depend or --copy",
                                b.repo
                            ));
                        } else {
                            report.notes.push(format!("the dependency would be: {line}"));
                        }
                    }
                }
            }
        }
    } else if options.own == Some(Own::Depend) {
        report
            .refused
            .push("--depend is for your own repos; code from references is copied".into());
    }

    let depend = options.own == Some(Own::Depend);
    if !depend && !options.allow_unresolved {
        let names: Vec<String> = report
            .unresolved
            .iter()
            .filter(|u| u.why != LEFT_OUT)
            .map(|u| format!("{} ({}:{}: {})", u.name, u.path, u.line, u.why))
            .collect();
        if !names.is_empty() {
            report.refused.push(format!(
                "cannot resolve {}; --allow-unresolved writes the piece anyway",
                names.join(", ")
            ));
        }
    }

    let layout = layout(&options.into, family)?;
    let mut placement = if depend || !report.refused.is_empty() && !options.dry_run {
        Placement::default()
    } else {
        place(&layout, &mut bundles, &origins)?
    };
    for (piece, b) in report.pieces.iter_mut().zip(&bundles) {
        piece.placed = placement.placed.get(&b.repo).cloned().unwrap_or_default();
        piece.imports = piece.placed.iter().map(|p| p.statement(b.family)).collect();
    }
    if depend {
        report.packages = bundles.iter_mut().filter_map(dependency).collect();
        report.tests.clear();
        report.cuts.clear();
    }
    report.notes.append(&mut placement.notes);
    if !report.refused.is_empty() {
        if options.dry_run {
            report.files = listed(&placement);
            return Ok(report);
        }
        anyhow::bail!("nothing was written:\n{}", report.refused.join("\n"));
    }
    finish(&layout, placement, &bundles, origins, &mut report, options)?;
    Ok(report)
}

fn listed(placement: &Placement) -> Vec<(String, String)> {
    placement
        .files
        .iter()
        .map(|(to, (_, from))| (to.clone(), from.clone()))
        .collect()
}

pub(crate) fn layout(into: &Path, family: Family) -> Result<Layout> {
    let manifest = match family {
        Family::Rust => &["Cargo.toml"][..],
        Family::Python => &["pyproject.toml", "requirements.txt", "setup.py"],
        Family::TypeScript => &["package.json"],
    };
    let new_project = !manifest.iter().any(|m| into.join(m).is_file());
    if family == Family::Rust && !new_project {
        std::fs::read_to_string(into.join("Cargo.toml"))?
            .parse::<toml::Table>()
            .context("the target's Cargo.toml does not parse; nothing was written")?;
    }
    let dir_name = into
        .file_name()
        .and_then(|n| n.to_str())
        .map_or_else(|| "app".to_string(), packages::identifier);
    let crate_name = if family == Family::Rust && !new_project {
        packages::crate_name(into)
            .context("the target's Cargo.toml has no [package]; point --into at a package")?
            .replace('-', "_")
    } else {
        dir_name
    };
    Ok(Layout {
        into: into.to_path_buf(),
        family,
        new_project,
        crate_name,
    })
}

pub(crate) fn place(
    layout: &Layout,
    bundles: &mut [Bundle],
    origins: &Origins,
) -> Result<Placement> {
    match layout.family {
        Family::Rust => rust::place(layout, bundles, origins),
        Family::Python => python::place(layout, bundles, origins),
        Family::TypeScript => ts::place(layout, bundles, origins),
    }
}

/// The target's manifest with the packages added, and notes on what has to be done by hand.
fn manifest(
    layout: &Layout,
    wanted: &[Package],
    bundles: &[Bundle],
    notes: &mut Vec<String>,
) -> Result<Option<(String, String)>> {
    let read = |name: &str| std::fs::read_to_string(layout.into.join(name)).ok();
    let (name, have) = match layout.family {
        Family::Rust => (
            "Cargo.toml",
            read("Cargo.toml").unwrap_or_else(|| rust::scaffold(layout, bundles)),
        ),
        Family::Python => match (read("pyproject.toml"), read("requirements.txt")) {
            (Some(text), _) => ("pyproject.toml", text),
            (None, Some(text)) => {
                let mut out = text.clone();
                for p in wanted {
                    let have = text
                        .lines()
                        .any(|l| packages::requirement_name(l).eq_ignore_ascii_case(&p.name));
                    if !have {
                        if !out.is_empty() && !out.ends_with('\n') {
                            out.push('\n');
                        }
                        out.push_str(&p.requirement);
                        out.push('\n');
                    }
                }
                return Ok((out != text).then(|| ("requirements.txt".to_string(), out)));
            }
            (None, None) => ("pyproject.toml", python::scaffold(layout)),
        },
        Family::TypeScript => (
            "package.json",
            read("package.json").unwrap_or_else(|| ts::scaffold(layout, wanted)),
        ),
    };
    let added = match layout.family {
        Family::Rust => packages::add_cargo(&have, wanted)?,
        Family::Python => packages::add_python(&have, wanted)?,
        Family::TypeScript => packages::add_npm(&have, wanted)?,
    };
    notes.extend(added.notes);
    Ok(match added.text {
        Some(text) => Some((name.to_string(), text)),
        None if layout.new_project => Some((name.to_string(), have)),
        None => None,
    })
}

/// Checks every planned file against what is there, then writes files, manifest, licence texts and records.
pub(crate) fn finish(
    layout: &Layout,
    mut placement: Placement,
    bundles: &[Bundle],
    mut origins: Origins,
    report: &mut Report,
    options: &Options,
) -> Result<()> {
    // Licence and notice texts travel under the slug of what they cover.
    for b in bundles {
        if options.own == Some(Own::Depend) {
            continue;
        }
        let slug = placement
            .slugs
            .get(&b.repo)
            .and_then(|s| s.first().cloned())
            .unwrap_or_else(|| packages::identifier(&b.repo));
        for text in &b.texts {
            let content = std::fs::read_to_string(b.root_dir.join(text))
                .with_context(|| format!("read {}:{text}", b.repo))?;
            placement.add(&b.repo, format!("licences/{slug}/{text}"), text, content);
        }
    }

    let into = &options.into;
    for to in placement.files.keys().chain(placement.edits.keys()) {
        not_secret(into, to)?;
    }
    let mut clashes = Vec::new();
    for (to, (content, from)) in &placement.files {
        let Ok(have) = std::fs::read_to_string(into.join(to)) else {
            if into.join(to).symlink_metadata().is_ok() {
                clashes.push(format!("{to} exists and is not a text file"));
            }
            continue;
        };
        if have == *content {
            continue;
        }
        let owner = placement.owner.get(to).map_or("", String::as_str);
        // A record speaks for a copied file only when it is that repo's. A file take generated, such as a module
        // list, is shared by every piece that lists it as generated.
        let records: Vec<&Written> = origins
            .piece
            .iter()
            .filter(|r| from.is_empty() || r.repo == owner)
            .flat_map(|r| &r.files)
            .filter(|f| f.to == *to && f.from.is_empty() == from.is_empty())
            .collect();
        if records.iter().any(|f| f.hash == hash(&have)) {
        } else if records.is_empty() {
            clashes.push(format!("{to} exists and take did not write it"));
        } else {
            clashes.push(format!("{to} was edited after take wrote it"));
        }
    }
    anyhow::ensure!(
        clashes.is_empty(),
        "name clash, nothing was written:\n{}",
        clashes.join("\n")
    );
    // A file that is edited has to be one that can be read as what it is.
    for to in placement.edits.keys() {
        let (Ok(have), Some(lang)) = (
            std::fs::read_to_string(into.join(to)),
            crate::parse::Lang::from_path(to),
        ) else {
            continue;
        };
        let line = crate::parse::syntax_tree(lang, have.as_bytes())
            .and_then(|t| crate::parse::error_line(t.root_node()));
        if let Some(line) = line {
            anyhow::bail!(
                "{to} does not parse (line {}); nothing was written",
                line + 1
            );
        }
    }

    let mut wanted = report.packages.clone();
    if layout.family == Family::Python
        && !report.tests.is_empty()
        && !wanted.iter().any(|p| p.name == "pytest")
    {
        wanted.push(Package {
            name: "pytest".into(),
            requirement: "pytest".into(),
            locked: None,
            dev: true,
        });
    }
    let manifest =
        manifest(layout, &wanted, bundles, &mut report.notes).context("nothing was written")?;
    report.files = listed(&placement);
    report.edited = placement
        .edits
        .iter()
        .chain(manifest.iter().map(|(name, text)| (name, text)))
        .map(|(to, text)| {
            let old = std::fs::read_to_string(into.join(to)).unwrap_or_default();
            let (removed, added) = write::changed(&old, text);
            Edited {
                path: to.clone(),
                added,
                removed,
            }
        })
        .collect();
    if options.dry_run {
        return Ok(());
    }

    let before = origins.clone();
    for record in records(&placement, bundles, options) {
        match origins
            .piece
            .iter_mut()
            .find(|r| r.repo == record.repo && r.mode == record.mode)
        {
            Some(old) => {
                let stale: Vec<&str> = old
                    .files
                    .iter()
                    .filter(|f| !placement.files.contains_key(&f.to))
                    .map(|f| f.to.as_str())
                    .collect();
                if !stale.is_empty() {
                    report.notes.push(format!(
                        "no longer part of the piece, left in place: {}",
                        stale.join(", ")
                    ));
                }
                *old = record;
            }
            None => origins.piece.push(record),
        }
    }

    // The record goes first and owns both what is there and what comes, so a run that stops anywhere between can be
    // run again. The manifest goes last: until it is there, the next run sees the same target.
    let during = toml::to_string_pretty(&both(before, &origins))?;
    let after = toml::to_string_pretty(&origins)?;
    let mut steps: Vec<(&str, &str)> = vec![(ORIGINS, &during)];
    steps.extend(
        placement
            .files
            .iter()
            .map(|(to, (content, _))| (to.as_str(), content.as_str())),
    );
    steps.extend(
        placement
            .edits
            .iter()
            .map(|(to, text)| (to.as_str(), text.as_str())),
    );
    if during != after {
        steps.push((ORIGINS, &after));
    }
    if let Some((name, text)) = &manifest {
        steps.push((name, text));
    }
    write::write(into, &steps)?;
    report.written = true;
    Ok(())
}

/// What each bundle is recorded as.
fn records(placement: &Placement, bundles: &[Bundle], options: &Options) -> Vec<Record> {
    bundles
        .iter()
        .map(|b| Record {
            repo: b.repo.clone(),
            source: b.source.clone(),
            commit: b.commit.clone(),
            modified: b.modified,
            licence: b.licence.clone(),
            mode: Some(options.own.unwrap_or(Own::Copy)),
            slugs: placement.slugs.get(&b.repo).cloned().unwrap_or_default(),
            roots: b
                .roots
                .iter()
                .map(|&r| RootRef {
                    path: b.path(r).to_string(),
                    name: b.project.items[r].label(),
                })
                .collect(),
            files: placement
                .files
                .iter()
                .filter(|(to, _)| placement.owner.get(*to) == Some(&b.repo))
                .map(|(to, (content, from))| Written {
                    to: to.clone(),
                    from: from.clone(),
                    source_hash: if from.is_empty() {
                        String::new()
                    } else {
                        b.source_hash(from)
                    },
                    hash: hash(content),
                })
                .collect(),
        })
        .collect()
}

/// `new`, still owning every file and slug `old` had.
fn both(old: Origins, new: &Origins) -> Origins {
    let mut out = Origins {
        piece: new.piece.clone(),
    };
    for was in old.piece {
        let Some(now) = out
            .piece
            .iter_mut()
            .find(|r| r.repo == was.repo && r.mode == was.mode)
        else {
            out.piece.push(was);
            continue;
        };
        for file in was.files {
            if !now
                .files
                .iter()
                .any(|f| f.to == file.to && f.hash == file.hash)
            {
                now.files.push(file);
            }
        }
        for slug in was.slugs {
            if !now.slugs.contains(&slug) {
                now.slugs.push(slug);
            }
        }
    }
    out
}

impl std::fmt::Display for Report {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if let Some(brief) = &self.brief {
            for note in &self.notes {
                writeln!(f, "note: {note}")?;
            }
            return write!(f, "\n{brief}");
        }
        for r in &self.refused {
            writeln!(f, "refused: {r}")?;
        }
        for p in &self.pieces {
            let commit = p.commit.get(..12).unwrap_or(&p.commit);
            writeln!(
                f,
                "{} @ {commit}: {} lines in {} items from {} files, licence {}",
                p.repo, p.lines, p.items, p.files, p.licence
            )?;
            for r in &p.roots {
                writeln!(f, "  took {r}")?;
            }
            for i in &p.imports {
                writeln!(f, "  use as {i}")?;
            }
        }
        for p in &self.packages {
            let locked = p
                .locked
                .as_ref()
                .map_or(String::new(), |v| format!(" (locked {v})"));
            let dev = if p.dev { " [tests]" } else { "" };
            writeln!(f, "package: {} {}{locked}{dev}", p.name, p.requirement)?;
        }
        for t in &self.tests {
            writeln!(f, "test: {t}")?;
        }
        for (t, why) in &self.tests_left {
            writeln!(f, "test left behind: {t}: {why}")?;
        }
        for u in &self.unresolved {
            writeln!(
                f,
                "unresolved: {} at {}:{}: {}",
                u.name, u.path, u.line, u.why
            )?;
        }
        for a in &self.assumed {
            writeln!(f, "assumed: {a}")?;
        }
        for t in &self.ties {
            writeln!(f, "tie: the piece {t}")?;
        }
        for c in &self.cuts {
            writeln!(
                f,
                "cut: --without {} drops {} lines in {} items",
                c.name, c.lines, c.items
            )?;
        }
        for (to, from) in &self.files {
            if from.is_empty() {
                writeln!(f, "file: {to}")?;
            } else {
                writeln!(f, "file: {to}  <- {from}")?;
            }
        }
        for e in &self.edited {
            writeln!(f, "edit: {}", e.path)?;
            for line in &e.removed {
                writeln!(f, "  - {line}")?;
            }
            for line in &e.added {
                writeln!(f, "  + {line}")?;
            }
        }
        for note in &self.notes {
            writeln!(f, "note: {note}")?;
        }
        writeln!(
            f,
            "{}",
            if self.written {
                format!("written into {}", self.into)
            } else {
                "nothing was written".to_string()
            }
        )
    }
}
