//! What a part needs to work: the helpers, types and constants it names, the imports that bind them, the
//! packages those come from and the licence over every file involved. This module knows nothing of where the
//! code goes next, so `take` and anything that stores pieces share it.
//!
//! Names are followed, never guessed: a name that no file item, import, language builtin or manifest package
//! explains is reported as unresolved. Without a type checker, a method called on a value of unknown type is
//! matched by name against the types already in the closure; that over-takes and never under-reports.

pub(crate) mod python;
pub(crate) mod rules;
mod rust;
pub(crate) mod ts;

use crate::parse::Lang;
use crate::store::Store;
use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::Path;

pub(crate) type FileId = usize;
pub(crate) type ItemId = usize;

/// Refuses a file whose name, or that of the file a link leads to, says it holds secrets. Asked before a read.
pub(crate) fn not_secret(root: &Path, rel: &str) -> Result<()> {
    anyhow::ensure!(
        !crate::text::secret_at(&root.join(rel), rel),
        "{rel} is marked as holding secrets, or links to a file that is; take neither reads nor writes it"
    );
    Ok(())
}

fn root_of<'a>(store: &'a Store, repo: &str) -> &'a Path {
    store
        .roots
        .iter()
        .find(|r| r.name == repo)
        .map_or(&store.root, |r| &r.path)
}

/// The one place source and manifest text is read, so the store can change where it keeps it.
pub fn source_text(store: &Store, repo: &str, rel: &str) -> Result<String> {
    let root = root_of(store, repo);
    not_secret(root, rel)?;
    let path = root.join(rel);
    // A repo we did not write may link out of itself; nothing outside its folder is part of it.
    let real = path.canonicalize().with_context(|| format!("read {rel}"))?;
    anyhow::ensure!(
        real.starts_with(root.canonicalize()?),
        "{rel} leads outside its repo"
    );
    std::fs::read_to_string(&real).with_context(|| format!("read {rel}"))
}

/// The languages a piece can be computed and placed in.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Family {
    Rust,
    Python,
    TypeScript,
}

/// Why a name `--without` stopped at is unresolved.
pub(crate) const LEFT_OUT: &str = "left out on request";

impl Family {
    pub fn of(path: &str) -> Option<Family> {
        Some(match Lang::from_path(path)? {
            Lang::Rust => Family::Rust,
            Lang::Python => Family::Python,
            Lang::TypeScript | Lang::Tsx | Lang::JavaScript => Family::TypeScript,
            // A language without closure rules has no closure: nothing is guessed for it.
            _ => return None,
        })
    }

    pub fn name(self) -> &'static str {
        match self {
            Family::Rust => "rust",
            Family::Python => "python",
            Family::TypeScript => "typescript",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Kind {
    Fn,
    Type,
    Trait,
    Value,
    Module,
    /// A trait implementation, taken whole with its type or trait.
    Impl,
    /// One member of an inherent impl block.
    Member,
    Statement,
}

impl Kind {
    pub(crate) fn name(self) -> &'static str {
        match self {
            Kind::Fn => "fn",
            Kind::Type => "type",
            Kind::Trait => "trait",
            Kind::Value => "value",
            Kind::Module => "module",
            Kind::Impl => "impl",
            Kind::Member => "method",
            Kind::Statement => "statement",
        }
    }
}

/// A name a piece of code uses that it does not declare itself.
#[derive(Debug, Clone)]
pub(crate) struct Ref {
    /// `a`, `a.b` or `a::b::c` as segments.
    pub path: Vec<String>,
    pub line: usize,
    /// Byte position of the first segment, for rewriting it.
    pub pos: usize,
    /// A guess the parser made (a name inside a string): used when it is defined, never reported.
    pub soft: bool,
}

/// One name an import statement binds.
#[derive(Debug, Clone, Default)]
pub(crate) struct Binding {
    /// The name bound here; empty for a glob.
    pub local: String,
    /// The module as written: `crate::a` (without the last name), `a.b`, `./x`.
    pub module: String,
    /// The name taken from the module; None when the module itself is bound.
    pub name: Option<String>,
    pub glob: bool,
    /// `pub `, `pub(crate) ` or `export ` when the statement passes the name on.
    pub vis: String,
    pub type_only: bool,
    /// Attributes over the statement (`#[cfg(...)]`), kept with it.
    pub attrs: String,
    pub line: usize,
    /// The bytes of the whole statement, to rewrite one that sits inside an item.
    pub span: (usize, usize),
}

#[derive(Debug)]
pub(crate) struct Item {
    pub file: FileId,
    /// Bytes, its doc comment, attributes and decorators included.
    pub start: usize,
    pub end: usize,
    pub line: usize,
    pub end_line: usize,
    /// Names it binds at the top of its file.
    pub names: Vec<String>,
    /// The type an impl block or member belongs to.
    pub owner: Option<String>,
    pub trait_name: Option<String>,
    /// Index of the impl block in its file.
    pub block: Option<usize>,
    pub kind: Kind,
    pub test: bool,
    pub private: bool,
    pub refs: Vec<Ref>,
    /// Method names called on values.
    pub methods: BTreeSet<String>,
    /// Methods a trait declares.
    pub declares: BTreeSet<String>,
    /// Imports written inside the item.
    pub uses: Vec<Binding>,
    /// Names bound inside the item.
    pub locals: BTreeSet<String>,
    /// Type parameters: the only local names a path can start with.
    pub generics: BTreeSet<String>,
    /// Byte positions of `crate` keywords that a new place has to rewrite.
    pub crate_tokens: Vec<usize>,
    /// Things in the body a move can break: data files read by path, environment of the build.
    pub ties: BTreeSet<String>,
}

impl Item {
    pub(crate) fn new(file: FileId, kind: Kind) -> Item {
        Item {
            file,
            start: 0,
            end: 0,
            line: 0,
            end_line: 0,
            names: Vec::new(),
            owner: None,
            trait_name: None,
            block: None,
            kind,
            test: false,
            private: true,
            refs: Vec::new(),
            methods: BTreeSet::new(),
            declares: BTreeSet::new(),
            uses: Vec::new(),
            locals: BTreeSet::new(),
            generics: BTreeSet::new(),
            crate_tokens: Vec::new(),
            ties: BTreeSet::new(),
        }
    }

    pub(crate) fn label(&self) -> String {
        match (&self.owner, &self.trait_name) {
            (Some(o), Some(t)) if self.kind == Kind::Impl => format!("impl {t} for {o}"),
            (Some(o), _) if self.kind == Kind::Member => {
                format!("{o}::{}", self.names.first().map_or("?", String::as_str))
            }
            _ => self
                .names
                .first()
                .cloned()
                .unwrap_or_else(|| "statement".into()),
        }
    }
}

#[derive(Debug, Clone)]
pub(crate) struct ImplBlock {
    /// From the attributes to the opening brace, included.
    pub header: (usize, usize),
}

pub(crate) struct Source {
    pub path: String,
    pub text: String,
    pub items: Vec<ItemId>,
    pub bindings: Vec<Binding>,
    pub blocks: Vec<ImplBlock>,
    /// `mod x;` declarations (Rust).
    pub mods: Vec<String>,
    /// The file an inline `#[cfg(test)]` module sits in.
    pub parent: Option<FileId>,
    /// The attributes and `mod x {` line of that module.
    pub module_head: String,
    /// The line of the first syntax error.
    pub broken: Option<usize>,
}

impl Source {
    pub(crate) fn new(path: &str, text: String) -> Source {
        Source {
            path: path.to_string(),
            text,
            items: Vec::new(),
            bindings: Vec::new(),
            blocks: Vec::new(),
            mods: Vec::new(),
            parent: None,
            module_head: String::new(),
            broken: None,
        }
    }

    /// The path on disk: an inline test module is `file#tests`.
    pub(crate) fn real_path(&self) -> &str {
        self.path.split('#').next().unwrap_or(&self.path)
    }
}

/// An external package a file of the repo depends on, as its manifest states it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Package {
    pub name: String,
    /// The manifest's own requirement: `"1.0"`, `{ version = "1", features = [..] }`, `>=2`, `^3`.
    pub requirement: String,
    /// The version the lockfile holds, when there is one.
    pub locked: Option<String>,
    /// Only tests need it.
    pub dev: bool,
}

/// What one name turned out to be.
#[derive(Debug, Default, Clone)]
pub(crate) struct Resolved {
    pub items: Vec<ItemId>,
    pub imports: Vec<(FileId, usize)>,
    pub package: Option<Package>,
    /// A method wanted of a type that `items` brings.
    pub member: Option<String>,
    pub unresolved: Option<String>,
    /// Taken on the word of a glob import that cannot be looked into.
    pub assumed: Option<String>,
    /// Byte position and replacement prefix of a path into another crate of the same repo.
    pub sibling: Option<(usize, String)>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Unresolved {
    pub name: String,
    pub path: String,
    pub line: usize,
    pub why: String,
}

#[derive(Debug, Default, Clone)]
pub(crate) struct Closure {
    /// What was asked for: a type among them brings all it offers.
    pub roots: BTreeSet<ItemId>,
    pub items: BTreeSet<ItemId>,
    pub imports: BTreeSet<(FileId, usize)>,
    pub packages: BTreeMap<String, Package>,
    /// Which items asked for a package.
    pub needs: BTreeMap<String, BTreeSet<ItemId>>,
    pub unresolved: BTreeMap<(String, FileId), (usize, String, ItemId)>,
    pub assumed: BTreeSet<String>,
    pub edges: BTreeMap<ItemId, BTreeSet<ItemId>>,
    /// Byte position in a file and the crate it names, for paths into another crate of the repo.
    pub siblings: BTreeMap<(FileId, usize), String>,
    /// Files with a syntax error that give to the piece or name something in it, and the line of the first error.
    /// What the piece needs from them may be missing, so a piece with any is not complete.
    pub broken: BTreeMap<String, usize>,
}

/// One repo opened for closures. Files are parsed once, so computing a piece for each exported part costs one
/// read of each file.
pub struct Project<'a> {
    pub(crate) store: &'a Store,
    pub(crate) repo: String,
    pub(crate) sources: Vec<Source>,
    pub(crate) items: Vec<Item>,
    pub(crate) by_path: HashMap<String, Option<FileId>>,
    /// Indexed source files of the repo.
    pub(crate) files: BTreeSet<String>,
    /// (dir, name, kind) of each manifest.
    pub(crate) modules: Vec<(String, String, String)>,
    pub(crate) imports: HashMap<(String, String), Vec<String>>,
    pub(crate) texts: HashMap<String, Option<String>>,
    /// Type name to the impl items that name it, per package directory, built on first need.
    pub(crate) impls: HashMap<String, HashMap<String, Vec<ItemId>>>,
    pub(crate) memo: HashMap<(ItemId, usize), Resolved>,
    /// Names the caller wants left out: they are reported as unresolved, so the closure stops there. Set before
    /// the first piece.
    pub without: BTreeSet<String>,
    /// Files left unread because they hold secrets.
    pub secrets: BTreeSet<String>,
}

impl<'a> Project<'a> {
    pub fn open(store: &'a Store, repo: &str) -> Result<Project<'a>> {
        let files = store
            .conn
            .prepare("SELECT path FROM files WHERE repo=?1")?
            .query_map([repo], |r| r.get(0))?
            .collect::<rusqlite::Result<BTreeSet<String>>>()?;
        let modules = store
            .conn
            .prepare("SELECT dir, name, kind FROM modules WHERE repo=?1 ORDER BY dir, kind")?
            .query_map([repo], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        let imports = crate::graph::import_targets(store, repo)?;
        Ok(Project {
            store,
            repo: repo.to_string(),
            sources: Vec::new(),
            items: Vec::new(),
            by_path: HashMap::new(),
            files,
            modules,
            imports,
            texts: HashMap::new(),
            impls: HashMap::new(),
            memo: HashMap::new(),
            without: BTreeSet::new(),
            secrets: BTreeSet::new(),
        })
    }

    /// The text of any file of the repo, None when there is none.
    pub(crate) fn text(&mut self, rel: &str) -> Option<String> {
        if let Some(t) = self.texts.get(rel) {
            return t.clone();
        }
        let t = source_text(self.store, &self.repo, rel).ok();
        if t.is_none() && not_secret(root_of(self.store, &self.repo), rel).is_err() {
            self.secrets.insert(rel.to_string());
        }
        self.texts.insert(rel.to_string(), t.clone());
        t
    }

    /// Directory of the nearest manifest of `kind` above `path`; the repo root when there is none.
    pub(crate) fn package_dir(&self, path: &str, kind: &str) -> String {
        self.modules
            .iter()
            .filter(|(dir, _, k)| {
                k == kind
                    && (dir.is_empty()
                        || path.strip_prefix(dir).is_some_and(|r| r.starts_with('/')))
            })
            .map(|(dir, _, _)| dir.as_str())
            .max_by_key(|d| d.len())
            .unwrap_or("")
            .to_string()
    }

    /// The parsed source of an indexed file.
    pub(crate) fn file(&mut self, path: &str) -> Option<FileId> {
        if let Some(&f) = self.by_path.get(path) {
            return f;
        }
        let id = self.load(path);
        self.by_path.insert(path.to_string(), id);
        id
    }

    fn load(&mut self, path: &str) -> Option<FileId> {
        if !self.files.contains(path) {
            return None;
        }
        let lang = Lang::from_path(path)?;
        let family = Family::of(path)?;
        let text = self.text(path)?;
        let tree = crate::parse::syntax_tree(lang, text.as_bytes())?;
        let id = self.sources.len();
        let mut source = Source::new(path, text);
        source.broken = crate::parse::error_line(tree.root_node()).map(|row| row + 1);
        self.sources.push(source);
        match family {
            Family::Rust => rust::read(self, id, tree.root_node()),
            Family::Python => python::read(self, id, tree.root_node()),
            Family::TypeScript => ts::read(self, id, tree.root_node()),
        }
        Some(id)
    }

    pub(crate) fn add_item(&mut self, item: Item) -> ItemId {
        let id = self.items.len();
        self.sources[item.file].items.push(id);
        self.items.push(item);
        id
    }

    pub(crate) fn family_of(&self, file: FileId) -> Family {
        Family::of(self.sources[file].real_path()).expect("only supported files are loaded")
    }

    /// The items a part at `path:line` is: the innermost top-level item or impl member around the line.
    pub(crate) fn item_at(&mut self, path: &str, line: usize) -> Option<ItemId> {
        let file = self.file(path)?;
        let around = |p: &Project, f: FileId| {
            p.sources[f]
                .items
                .iter()
                .copied()
                .filter(|&i| p.items[i].line <= line && line <= p.items[i].end_line)
                .min_by_key(|&i| p.items[i].end - p.items[i].start)
        };
        // A part inside an inline test module lives in that module's own source.
        let inner = (0..self.sources.len())
            .filter(|&f| self.sources[f].parent == Some(file))
            .find_map(|f| around(self, f));
        inner.or_else(|| around(self, file))
    }

    fn resolve(&mut self, item: ItemId, r: &Ref) -> Resolved {
        if self.without.contains(&r.path.join("::")) || self.without.contains(&r.path[0]) {
            return Resolved {
                unresolved: Some(LEFT_OUT.into()),
                ..Default::default()
            };
        }
        match self.family_of(self.items[item].file) {
            Family::Rust => rust::resolve(self, item, r),
            Family::Python => python::resolve(self, item, r),
            Family::TypeScript => ts::resolve(self, item, r),
        }
    }

    /// Everything the roots reach. `barred` items are treated as absent, which is how a cut is priced.
    /// The files read so far that do not parse and matter to these items.
    fn broken(&self, items: &BTreeSet<ItemId>) -> BTreeMap<String, usize> {
        let names: BTreeSet<&str> = items
            .iter()
            .flat_map(|&i| self.items[i].names.iter().map(String::as_str))
            .collect();
        self.sources
            .iter()
            .enumerate()
            .filter_map(|(file, source)| {
                let line = source.broken?;
                let matters = items.iter().any(|&i| self.items[i].file == file)
                    || names.iter().any(|n| source.text.contains(n));
                matters.then(|| (source.real_path().to_string(), line))
            })
            .collect()
    }

    pub(crate) fn closure(&mut self, roots: &[ItemId]) -> Closure {
        let mut c = Closure {
            roots: roots.iter().copied().collect(),
            ..Closure::default()
        };
        let mut queue: Vec<ItemId> = roots.to_vec();
        let mut methods: BTreeSet<String> = BTreeSet::new();
        loop {
            while let Some(i) = queue.pop() {
                if !c.items.insert(i) {
                    continue;
                }
                let refs = self.items[i].refs.clone();
                methods.extend(self.items[i].methods.iter().cloned());
                let file = self.items[i].file;
                for (k, r) in refs.iter().enumerate() {
                    // A name means the same in every piece, so it is followed once per repo.
                    let found = match self.memo.get(&(i, k)) {
                        Some(found) => found.clone(),
                        None => {
                            let found = self.resolve(i, r);
                            self.memo.insert((i, k), found.clone());
                            found
                        }
                    };
                    if let Some(why) = found.unresolved {
                        c.unresolved
                            .entry((r.path.join(sep(self.family_of(file))), file))
                            .or_insert((r.line, why, i));
                    }
                    if let Some((pos, name)) = found.sibling {
                        c.siblings.insert((file, pos), name);
                    }
                    c.imports.extend(found.imports);
                    c.assumed.extend(found.assumed);
                    if let Some(p) = found.package {
                        c.needs.entry(p.name.clone()).or_default().insert(i);
                        c.packages.entry(p.name.clone()).or_insert(p);
                    }
                    if let Some(m) = found.member {
                        methods.insert(m);
                    }
                    for j in found.items {
                        if j != i {
                            c.edges.entry(i).or_default().insert(j);
                        }
                        queue.push(j);
                    }
                }
            }
            // Methods are followed once their types and traits are in; each round may name more.
            let more = match self.families(&c) {
                Some(Family::Rust) => rust::follow_methods(self, &mut c, &methods),
                _ => Vec::new(),
            };
            let more: Vec<ItemId> = more.into_iter().filter(|i| !c.items.contains(i)).collect();
            if more.is_empty() {
                c.broken = self.broken(&c.items);
                return c;
            }
            queue.extend(more);
        }
    }

    fn families(&self, c: &Closure) -> Option<Family> {
        c.items.first().map(|&i| self.family_of(self.items[i].file))
    }

    /// Every top-level item of the repo another file can reach, tests left out: `(path, line, name)`.
    pub fn exported(&mut self) -> Vec<(String, usize, String)> {
        let paths: Vec<String> = self.files.iter().cloned().collect();
        let mut out = Vec::new();
        for path in paths {
            if Family::of(&path).is_none() {
                continue;
            }
            let Some(f) = self.file(&path) else {
                continue;
            };
            for &i in &self.sources[f].items {
                let it = &self.items[i];
                let offered = matches!(
                    it.kind,
                    Kind::Fn | Kind::Type | Kind::Trait | Kind::Value | Kind::Module
                );
                if offered
                    && !it.private
                    && !it.test
                    && let Some(name) = it.names.first()
                {
                    out.push((path.clone(), it.line, name.clone()));
                }
            }
        }
        out
    }

    /// The test cases that call or name one of `roots` themselves.
    pub(crate) fn tests_of(&mut self, roots: &[ItemId]) -> Vec<ItemId> {
        let names: Vec<String> = roots
            .iter()
            .flat_map(|&i| self.items[i].names.iter().cloned())
            .collect();
        let Some(&first) = roots.first() else {
            return Vec::new();
        };
        let family = self.family_of(self.items[first].file);
        let paths: Vec<String> = self
            .files
            .iter()
            .filter(|p| Family::of(p) == Some(family))
            .cloned()
            .collect();
        let mut out = Vec::new();
        for path in paths {
            // A file that never writes the name cannot call it, and is not worth parsing.
            if !self
                .text(&path)
                .is_some_and(|t| names.iter().any(|n| t.contains(n.as_str())))
            {
                continue;
            }
            let Some(file) = self.file(&path) else {
                continue;
            };
            let mut items = self.sources[file].items.clone();
            for s in &self.sources {
                if s.parent == Some(file) {
                    items.extend(s.items.iter().copied());
                }
            }
            for i in items {
                if !roots.contains(&i) && self.is_case(i) && self.reaches(i, roots) {
                    out.push(i);
                }
            }
        }
        out
    }

    /// Whether the item is something a test runner starts, not a helper beside it.
    fn is_case(&self, item: ItemId) -> bool {
        let it = &self.items[item];
        if !it.test {
            return false;
        }
        let text = &self.sources[it.file].text[it.start..it.end];
        match self.family_of(it.file) {
            Family::Rust => ["#[test]", "::test]", "::test(", "#[rstest"]
                .iter()
                .any(|a| text.contains(a)),
            Family::Python => it
                .names
                .first()
                .is_some_and(|n| n.starts_with("test") || n.starts_with("Test")),
            Family::TypeScript => ["test(", "it(", "describe("]
                .iter()
                .any(|a| text.contains(a)),
        }
    }

    fn reaches(&mut self, item: ItemId, roots: &[ItemId]) -> bool {
        let refs = self.items[item].refs.clone();
        let mut found = BTreeSet::new();
        for r in &refs {
            found.extend(self.resolve(item, r).items);
        }
        roots.iter().any(|&root| {
            let it = &self.items[root];
            if it.kind != Kind::Member {
                return found.contains(&root);
            }
            // A method is reached by calling its name on something of its type.
            it.names
                .iter()
                .any(|n| self.items[item].methods.contains(n))
                && found.iter().any(|&f| {
                    it.owner
                        .as_ref()
                        .is_some_and(|o| self.items[f].names.contains(o))
                })
        })
    }

    /// The piece that starts at each `(path, line)`: what an index keeps and `take` places.
    pub fn piece(&mut self, roots: &[(&str, usize)]) -> Result<Piece> {
        let ids = roots
            .iter()
            .map(|&(path, line)| {
                anyhow::ensure!(
                    Family::of(path).is_some(),
                    "{path}: pieces are computed for Rust, Python and TypeScript or JavaScript"
                );
                self.item_at(path, line)
                    .with_context(|| format!("no item at {path}:{line}"))
            })
            .collect::<Result<Vec<_>>>()?;
        let c = self.closure(&ids);
        Ok(self.describe(&ids, &c))
    }

    pub(crate) fn describe(&self, roots: &[ItemId], c: &Closure) -> Piece {
        let mut files: BTreeMap<String, PieceFile> = BTreeMap::new();
        for &i in &c.items {
            let item = &self.items[i];
            let path = &self.sources[item.file].path;
            files
                .entry(path.clone())
                .or_insert_with(|| PieceFile {
                    path: path.clone(),
                    imports: Vec::new(),
                    items: Vec::new(),
                })
                .items
                .push(PieceItem {
                    name: item.label(),
                    kind: item.kind.name().to_string(),
                    start_byte: item.start,
                    end_byte: item.end,
                    line: item.line,
                    end_line: item.end_line,
                    private: item.private,
                    test: item.test,
                    root: roots.contains(&i),
                });
        }
        for &(f, b) in &c.imports {
            let path = &self.sources[f].path;
            let entry = files.entry(path.clone()).or_insert_with(|| PieceFile {
                path: path.clone(),
                imports: Vec::new(),
                items: Vec::new(),
            });
            let b = &self.sources[f].bindings[b];
            entry.imports.push(match &b.name {
                _ if b.glob => format!("{} *", b.module),
                Some(n) => format!("{} {n}", b.module),
                None => b.module.clone(),
            });
        }
        for f in files.values_mut() {
            f.items.sort_by_key(|i| i.start_byte);
        }
        Piece {
            files: files.into_values().collect(),
            packages: c.packages.values().cloned().collect(),
            unresolved: c
                .unresolved
                .iter()
                .map(|((name, file), (line, why, _))| Unresolved {
                    name: name.clone(),
                    path: self.sources[*file].real_path().to_string(),
                    line: *line,
                    why: why.clone(),
                })
                .collect(),
            assumed: c.assumed.iter().cloned().collect(),
            broken: c.broken.iter().map(|(p, l)| (p.clone(), *l)).collect(),
            ties: c
                .items
                .iter()
                .flat_map(|&i| self.items[i].ties.iter().cloned())
                .collect::<BTreeSet<_>>()
                .into_iter()
                .collect(),
        }
    }

    pub(crate) fn lines(&self, items: &BTreeSet<ItemId>) -> usize {
        items
            .iter()
            .map(|&i| self.items[i].end_line + 1 - self.items[i].line)
            .sum()
    }

    /// For each item the roots pull in: the lines that would leave the closure with it, itself included. The
    /// biggest are where a piece is best cut.
    pub(crate) fn cuts(&self, roots: &[ItemId], c: &Closure) -> Vec<(ItemId, usize, usize)> {
        let reach = |without: ItemId| {
            let mut seen: BTreeSet<ItemId> = BTreeSet::new();
            let mut queue: Vec<ItemId> = roots.iter().copied().filter(|&r| r != without).collect();
            while let Some(i) = queue.pop() {
                if seen.insert(i) {
                    queue.extend(
                        c.edges
                            .get(&i)
                            .into_iter()
                            .flatten()
                            .copied()
                            .filter(|&j| j != without),
                    );
                }
            }
            seen
        };
        let all = reach(usize::MAX);
        let total = self.lines(&all);
        let mut out: Vec<(ItemId, usize, usize)> = all
            .iter()
            .copied()
            .filter(|i| !roots.contains(i))
            .map(|i| {
                let left = reach(i);
                (i, total - self.lines(&left), all.len() - left.len())
            })
            .collect();
        out.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
        out
    }
}

fn sep(f: Family) -> &'static str {
    match f {
        Family::Rust => "::",
        _ => ".",
    }
}

/// A piece as data: enough to show, price and store it.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Piece {
    pub files: Vec<PieceFile>,
    pub packages: Vec<Package>,
    /// Data files read by path and build environment the code leans on: a move can break them.
    pub ties: Vec<String>,
    pub unresolved: Vec<Unresolved>,
    pub assumed: Vec<String>,
    /// Files that do not parse, with the line of the first error: a piece that lists any is not complete.
    #[serde(default)]
    pub broken: Vec<(String, usize)>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PieceFile {
    /// Repo path; `path#tests` is the file's inline test module.
    pub path: String,
    pub imports: Vec<String>,
    pub items: Vec<PieceItem>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PieceItem {
    pub name: String,
    pub kind: String,
    pub start_byte: usize,
    pub end_byte: usize,
    pub line: usize,
    pub end_line: usize,
    pub private: bool,
    pub test: bool,
    pub root: bool,
}

/// A path as the language writes it, joined to a directory.
pub(crate) fn join(dir: &str, rel: &str) -> String {
    match (dir.is_empty(), rel.is_empty()) {
        (true, _) => rel.to_string(),
        (_, true) => dir.to_string(),
        _ => format!("{dir}/{rel}"),
    }
}

pub(crate) fn dir_of(path: &str) -> &str {
    path.rsplit_once('/').map_or("", |(d, _)| d)
}

/// `a/b/../c` to `a/c`; None when it climbs out of the repo.
pub(crate) fn normalize(path: &str) -> Option<String> {
    let mut out: Vec<&str> = Vec::new();
    for seg in Path::new(path).iter().filter_map(|s| s.to_str()) {
        match seg {
            "." | "" => {}
            ".." => {
                out.pop()?;
            }
            s => out.push(s),
        }
    }
    Some(out.join("/"))
}

pub(crate) fn text_of<'a>(n: tree_sitter::Node, src: &'a str) -> &'a str {
    src.get(n.byte_range()).unwrap_or("")
}

/// The named children of a node.
pub(crate) fn children(n: tree_sitter::Node) -> Vec<tree_sitter::Node> {
    let mut c = n.walk();
    n.named_children(&mut c).collect()
}

/// Every child, punctuation included.
pub(crate) fn tokens(n: tree_sitter::Node) -> Vec<tree_sitter::Node> {
    let mut c = n.walk();
    n.children(&mut c).collect()
}
