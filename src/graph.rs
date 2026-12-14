//! Levels and edges. The store keeps raw facts (parts with their spans, the names each part calls, the
//! import specs of each file, the modules manifests declare); this file turns them into edges when asked,
//! so an edit to one file never leaves a stale edge behind in another.
//!
//! Levels: module (a manifest's directory) > unit (a file, or any part that holds other parts) > part.
//! Edges: `contains` (the nesting above), `imports` (file to file), `calls` (part to part), `tests`
//! (a test part's call to a part that is not a test). Every `imports`, `calls` and `tests` edge says how it
//! was found: `exact` (a name resolved inside the same file, or through an import that resolved to one file)
//! or `by-name` (several parts share the name, or the receiver's type is unknown without a type checker).

use crate::store::Store;
use anyhow::Result;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fmt::Write;

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct Edge {
    pub kind: &'static str,
    pub from: String,
    pub to: String,
    pub how: &'static str,
}

struct File {
    path: String,
    imports: Vec<String>,
}

struct Part {
    file: usize,
    fam: &'static str,
    kind: String,
    name: String,
    qname: String,
    start: i64,
    end: i64,
    /// Byte span: containment is decided on bytes, two parts on one line are not nested by line numbers.
    sb: i64,
    eb: i64,
    /// Innermost part whose span holds this one.
    parent: Option<usize>,
    calls: Vec<(String, String)>,
}

struct Module {
    dir: String,
    name: String,
    kind: String,
}

/// One repo, loaded whole: edges need the whole repo even when the answer is limited to a path prefix.
struct Repo {
    files: Vec<File>,
    parts: Vec<Part>,
    modules: Vec<Module>,
}

impl Repo {
    /// The files of a repo with their import specs, and each file id's index.
    fn load_files(store: &Store, repo: &str) -> Result<(Vec<File>, HashMap<i64, usize>)> {
        let mut files: Vec<File> = Vec::new();
        let mut at: HashMap<i64, usize> = HashMap::new();
        let mut st = store
            .conn
            .prepare("SELECT id, path FROM files WHERE repo = ?1 ORDER BY path")?;
        for r in st.query_map([repo], |r| {
            Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?))
        })? {
            let (id, path) = r?;
            at.insert(id, files.len());
            files.push(File {
                path,
                imports: Vec::new(),
            });
        }
        let mut st = store.conn.prepare(
            "SELECT i.file_id, i.spec FROM imports i JOIN files f ON f.id = i.file_id WHERE f.repo = ?1 ORDER BY i.rowid",
        )?;
        for r in st.query_map([repo], |r| {
            Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?))
        })? {
            let (fid, spec) = r?;
            if let Some(&i) = at.get(&fid) {
                files[i].imports.push(spec);
            }
        }
        Ok((files, at))
    }

    fn load_modules(store: &Store, repo: &str) -> Result<Vec<Module>> {
        let mut modules = Vec::new();
        let mut st = store
            .conn
            .prepare("SELECT dir, name, kind FROM modules WHERE repo = ?1 ORDER BY dir")?;
        for r in st.query_map([repo], |r| {
            Ok(Module {
                dir: r.get(0)?,
                name: r.get(1)?,
                kind: r.get(2)?,
            })
        })? {
            modules.push(r?);
        }
        Ok(modules)
    }

    fn load(store: &Store, repo: &str) -> Result<Repo> {
        let (files, at) = Repo::load_files(store, repo)?;
        let mut parts: Vec<Part> = Vec::new();
        let mut by_id: HashMap<i64, usize> = HashMap::new();
        let mut st = store.conn.prepare(
            "SELECT p.id, p.file_id, p.kind, p.name, p.qname, p.start_line, p.end_line, p.start_byte, p.end_byte, p.lang
             FROM parts p JOIN files f ON f.id = p.file_id WHERE f.repo = ?1
             ORDER BY f.path, p.start_byte, p.end_byte DESC, p.id",
        )?;
        for r in st.query_map([repo], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, i64>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, String>(3)?,
                r.get::<_, String>(4)?,
                r.get::<_, i64>(5)?,
                r.get::<_, i64>(6)?,
                r.get::<_, i64>(7)?,
                r.get::<_, i64>(8)?,
                r.get::<_, String>(9)?,
            ))
        })? {
            let (id, fid, kind, name, qname, start, end, sb, eb, lang) = r?;
            let Some(&file) = at.get(&fid) else { continue };
            by_id.insert(id, parts.len());
            parts.push(Part {
                file,
                fam: family(&lang),
                kind,
                name,
                qname,
                start,
                end,
                sb,
                eb,
                parent: None,
                calls: Vec::new(),
            });
        }
        // Parents: parts are in (file, start, end desc) order, so a stack of open spans finds the innermost holder.
        let mut open: Vec<usize> = Vec::new();
        for i in 0..parts.len() {
            while open.last().is_some_and(|&o| {
                parts[o].file != parts[i].file
                    || !(parts[o].sb <= parts[i].sb && parts[i].eb <= parts[o].eb)
            }) {
                open.pop();
            }
            parts[i].parent = open.last().copied();
            open.push(i);
        }
        let mut st = store.conn.prepare(
            "SELECT r.part_id, r.name, r.recv FROM refs r JOIN parts p ON p.id = r.part_id
             JOIN files f ON f.id = p.file_id WHERE f.repo = ?1 ORDER BY r.rowid",
        )?;
        for r in st.query_map([repo], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
            ))
        })? {
            let (pid, name, recv) = r?;
            if let Some(&i) = by_id.get(&pid) {
                parts[i].calls.push((name, recv));
            }
        }
        let modules = Repo::load_modules(store, repo)?;
        Ok(Repo {
            files,
            parts,
            modules,
        })
    }

    /// Index of the module a file belongs to: the one with the longest directory that holds it.
    fn module_of(&self, path: &str) -> Option<usize> {
        self.modules
            .iter()
            .enumerate()
            .filter(|(_, m)| m.dir.is_empty() || path.starts_with(&format!("{}/", m.dir)))
            .max_by_key(|(_, m)| m.dir.len())
            .map(|(i, _)| i)
    }
}

fn dir_of(path: &str) -> &str {
    path.rsplit_once('/').map_or("", |(d, _)| d)
}

fn join(dir: &str, rest: &str) -> String {
    if dir.is_empty() {
        rest.to_string()
    } else {
        format!("{dir}/{rest}")
    }
}

/// `a/./b/../c` -> `a/c`; None when it climbs out of the repo.
fn normalize(path: &str) -> Option<String> {
    let mut out: Vec<&str> = Vec::new();
    for seg in path.split('/') {
        match seg {
            "" | "." => {}
            ".." => {
                out.pop()?;
            }
            s => out.push(s),
        }
    }
    Some(out.join("/"))
}

type Found = Vec<(String, &'static str)>;

/// Lookups built once per repo so resolving an import never scans every file.
struct Ctx<'a> {
    repo: &'a Repo,
    paths: HashSet<&'a str>,
    dirs: HashSet<String>,
    /// Every `/`-suffix of a python module path without its extension (`a/b/c`, `b/c`, `c`) to the files.
    py: HashMap<String, Vec<&'a str>>,
    /// Directories by last segment, for go import paths.
    dirs_by_leaf: HashMap<String, Vec<String>>,
    file_module: Vec<Option<usize>>,
}

impl<'a> Ctx<'a> {
    fn new(repo: &'a Repo) -> Ctx<'a> {
        let paths: HashSet<&str> = repo.files.iter().map(|f| f.path.as_str()).collect();
        let mut dirs: HashSet<String> = HashSet::new();
        let mut py: HashMap<String, Vec<&str>> = HashMap::new();
        for f in &repo.files {
            let mut d = dir_of(&f.path);
            while !d.is_empty() {
                dirs.insert(d.to_string());
                d = dir_of(d);
            }
            if let Some(m) = f.path.strip_suffix(".py") {
                let mut rest = m.strip_suffix("/__init__").unwrap_or(m);
                loop {
                    py.entry(rest.to_string())
                        .or_default()
                        .push(f.path.as_str());
                    match rest.split_once('/') {
                        Some((_, tail)) => rest = tail,
                        None => break,
                    }
                }
            }
        }
        let mut dirs_by_leaf: HashMap<String, Vec<String>> = HashMap::new();
        for d in &dirs {
            let leaf = d.rsplit('/').next().unwrap_or(d);
            dirs_by_leaf
                .entry(leaf.to_string())
                .or_default()
                .push(d.clone());
        }
        let file_module = repo.files.iter().map(|f| repo.module_of(&f.path)).collect();
        Ctx {
            repo,
            paths,
            dirs,
            py,
            dirs_by_leaf,
            file_module,
        }
    }

    fn module(&self, path: &str) -> Option<&Module> {
        let i = self
            .repo
            .files
            .binary_search_by(|f| f.path.as_str().cmp(path))
            .ok()?;
        self.file_module[i].map(|m| &self.repo.modules[m])
    }
}

/// Is this Rust file the root of a crate (lib, main, a bin, test, example or bench target)? Its `mod x;` lives beside it.
fn rust_crate_root(path: &str) -> bool {
    let leaf = path.rsplit('/').next().unwrap_or(path);
    let dir = dir_of(path);
    let last = dir.rsplit('/').next().unwrap_or(dir);
    matches!(leaf, "lib.rs" | "main.rs" | "build.rs")
        || matches!(last, "tests" | "examples" | "benches")
        || (last == "bin" && dir_of(dir).ends_with("src"))
}

/// Directory where the child modules of a Rust file live.
fn rust_child_dir(path: &str) -> String {
    let leaf = path.rsplit('/').next().unwrap_or(path);
    if leaf == "mod.rs" || rust_crate_root(path) {
        dir_of(path).to_string()
    } else {
        path.strip_suffix(".rs").unwrap_or(path).to_string()
    }
}

/// Directory of the root module a `crate::` path starts from, for the file it is written in.
fn rust_crate_dir(path: &str, module_dir: &str) -> String {
    let dir = dir_of(path);
    if rust_crate_root(path) {
        return dir.to_string();
    }
    // Inside a multi-file bin (`src/bin/x/..`) or a test/example/bench directory: that directory's root.
    for (i, seg) in dir.split('/').enumerate() {
        if matches!(seg, "tests" | "examples" | "benches") {
            return dir.split('/').take(i + 1).collect::<Vec<_>>().join("/");
        }
    }
    join(module_dir, "src")
}

/// Files an import spec names, as repo paths (a trailing `/` names a directory), each with how it was found.
/// `exact` only where the path names one file under the language's own rules; a suffix match is a guess.
fn resolve_import(cx: &Ctx, from: &str, spec: &str) -> Found {
    let Some((lang, s)) = spec.split_once(':') else {
        return Vec::new();
    };
    let (paths, repo) = (&cx.paths, cx.repo);
    let first = |cands: Vec<String>| -> Found {
        cands
            .into_iter()
            .find(|c| paths.contains(c.as_str()) && c != from)
            .map(|c| vec![(c, "exact")])
            .unwrap_or_default()
    };
    let module = cx.module(from);
    let module_dir = module.map_or("", |m| m.dir.as_str());
    match lang {
        "ts" if s.starts_with('.') => {
            let Some(base) = normalize(&join(dir_of(from), s)) else {
                return Vec::new();
            };
            let stem = base
                .strip_suffix(".js")
                .or_else(|| base.strip_suffix(".jsx"))
                .or_else(|| base.strip_suffix(".mjs"))
                .unwrap_or(&base)
                .to_string();
            let exts = ["ts", "tsx", "js", "jsx", "mjs", "cjs"];
            let mut c = vec![base.clone()];
            for e in exts {
                c.push(format!("{stem}.{e}"));
            }
            for e in exts {
                c.push(format!("{base}/index.{e}"));
            }
            first(c)
        }
        "py" => {
            let dots = s.chars().take_while(|c| *c == '.').count();
            let rel = s[dots..].replace('.', "/");
            if dots > 0 {
                let mut base = dir_of(from).to_string();
                for _ in 1..dots {
                    base = dir_of(&base).to_string();
                }
                let p = join(&base, &rel);
                return first(vec![format!("{p}.py"), format!("{p}/__init__.py")]);
            }
            // Absolute: exact from the importer's own package root (its pyproject directory) or the repo root;
            // a file found only by suffix may be shadowing a library of the same name, so it is a guess.
            let own = join(module_dir, &rel);
            let direct = first(vec![
                format!("{own}.py"),
                format!("{own}/__init__.py"),
                format!("{rel}.py"),
                format!("{rel}/__init__.py"),
            ]);
            if !direct.is_empty() {
                return direct;
            }
            let mut out: Found = cx
                .py
                .get(&rel)
                .map(|v| {
                    v.iter()
                        .filter(|p| **p != from)
                        .map(|p| (p.to_string(), "by-name"))
                        .collect()
                })
                .unwrap_or_default();
            out.sort();
            out
        }
        "mod" => {
            let d = rust_child_dir(from);
            first(vec![
                format!("{}.rs", join(&d, s)),
                format!("{}/mod.rs", join(&d, s)),
            ])
        }
        "use" => {
            let segs: Vec<&str> = s.split("::").collect();
            let (mut cur, rest): (String, &[&str]) = match segs[0] {
                "crate" => (rust_crate_dir(from, module_dir), &segs[1..]),
                "self" => (rust_child_dir(from), &segs[1..]),
                "super" => {
                    if rust_crate_root(from) {
                        return Vec::new();
                    }
                    // Each further `super` climbs one more module.
                    let mut up = 1;
                    while segs.get(up) == Some(&"super") {
                        up += 1;
                    }
                    let mut d = rust_child_dir(from);
                    for _ in 0..up {
                        d = dir_of(&d).to_string();
                    }
                    (d, &segs[up..])
                }
                other => {
                    // `use brickyard::x`: another module of this repo, by its crate name.
                    let Some(m) = repo
                        .modules
                        .iter()
                        .find(|m| m.kind == "cargo" && m.name.replace('-', "_") == other)
                    else {
                        return Vec::new();
                    };
                    (join(&m.dir, "src"), &segs[1..])
                }
            };
            let mut found: Option<String> = None;
            for seg in rest {
                let file = join(&cur, &format!("{seg}.rs"));
                let modrs = join(&cur, &format!("{seg}/mod.rs"));
                let hit = [file, modrs]
                    .into_iter()
                    .find(|c| paths.contains(c.as_str()));
                let next = join(&cur, seg);
                if let Some(h) = hit {
                    found = Some(h);
                } else if !cx.dirs.contains(&next) {
                    break;
                }
                cur = next;
            }
            found
                .filter(|f| f != from)
                .map(|f| vec![(f, "exact")])
                .unwrap_or_default()
        }
        "go" => {
            // The longest repo directory whose path ends the import path: a package by suffix, so by-name.
            let leaf = s.rsplit('/').next().unwrap_or(s);
            cx.dirs_by_leaf
                .get(leaf)
                .into_iter()
                .flatten()
                .filter(|d| s == d.as_str() || s.ends_with(&format!("/{d}")))
                .max_by_key(|d| d.len())
                .filter(|d| d.as_str() != dir_of(from))
                .map(|d| vec![(format!("{d}/"), "by-name")])
                .unwrap_or_default()
        }
        _ => Vec::new(),
    }
}

/// Calls do not cross languages: a Rust `run()` never reaches a Python `run`. TypeScript and JavaScript call each other.
pub fn family(lang: &str) -> &'static str {
    match lang {
        "rust" => "rust",
        "python" => "python",
        "typescript" | "javascript" => "js",
        "go" => "go",
        "csharp" => "csharp",
        "shell" => "shell",
        "kotlin" => "kotlin",
        _ => "other",
    }
}

pub fn is_test(path: &str, name: &str, qname: &str) -> bool {
    let mut segs = path.split('/');
    let leaf = segs.next_back().unwrap_or(path);
    let stem = leaf.split('.').next().unwrap_or(leaf);
    segs.any(|s| matches!(s, "tests" | "test" | "__tests__" | "spec" | "specs"))
        || stem.starts_with("test_")
        || stem.ends_with("_test")
        || stem.ends_with("Tests")
        || stem.ends_with("Test")
        || leaf.contains(".test.")
        || leaf.contains(".spec.")
        || qname.split('.').any(|s| s == "tests")
        || name.starts_with("test_")
        || name
            .strip_prefix("Test")
            .is_some_and(|r| r.chars().next().is_some_and(char::is_uppercase))
}

/// Imports, calls and tests edges of one repo.
pub fn edges(store: &Store, repo: &str) -> Result<Vec<Edge>> {
    Ok(edges_of(&Repo::load(store, repo)?))
}

pub fn is_container(kind: &str) -> bool {
    matches!(
        kind,
        "impl" | "class" | "struct" | "trait" | "interface" | "record" | "enum"
    )
}

/// The import edges of a repo and, per file, the files it imports (with how each was resolved).
fn import_links(r: &Repo) -> (BTreeSet<Edge>, Vec<Vec<(usize, &'static str)>>) {
    let cx = Ctx::new(r);
    let file_at: HashMap<&str, usize> = r
        .files
        .iter()
        .enumerate()
        .map(|(i, f)| (f.path.as_str(), i))
        .collect();
    let mut out: BTreeSet<Edge> = BTreeSet::new();
    // file -> files it imports (with how)
    let mut imported: Vec<Vec<(usize, &'static str)>> = vec![Vec::new(); r.files.len()];
    for (i, f) in r.files.iter().enumerate() {
        for spec in &f.imports {
            for (to, how) in resolve_import(&cx, &f.path, spec) {
                out.insert(Edge {
                    kind: "imports",
                    from: f.path.clone(),
                    to: to.clone(),
                    how,
                });
                if let Some(&j) = file_at.get(to.as_str()) {
                    imported[i].push((j, how));
                } else if let Some(dir) = to.strip_suffix('/') {
                    // A go package: the files directly in the directory.
                    for (j, g) in r.files.iter().enumerate() {
                        if dir_of(&g.path) == dir {
                            imported[i].push((j, how));
                        }
                    }
                }
            }
        }
    }
    (out, imported)
}

/// A repo's files and modules without its parts: enough to say which files a file imports.
pub struct Sight {
    repo: Repo,
    imported: std::cell::OnceCell<Vec<Vec<(usize, &'static str)>>>,
}

impl Sight {
    pub fn load(store: &Store, repo: &str) -> Result<Sight> {
        let (files, _) = Repo::load_files(store, repo)?;
        Ok(Sight {
            repo: Repo {
                files,
                parts: Vec::new(),
                modules: Repo::load_modules(store, repo)?,
            },
            imported: std::cell::OnceCell::new(),
        })
    }

    /// How `from` imports `to` (both repo-relative paths), if it does.
    pub fn imports(&self, from: &str, to: &str) -> Option<&'static str> {
        let files = &self.repo.files;
        let f = files.binary_search_by(|x| x.path.as_str().cmp(from)).ok()?;
        let t = files.binary_search_by(|x| x.path.as_str().cmp(to)).ok()?;
        let links = self.imported.get_or_init(|| import_links(&self.repo).1);
        links[f].iter().find(|(j, _)| *j == t).map(|(_, how)| *how)
    }
}

fn edges_of(r: &Repo) -> Vec<Edge> {
    let (mut out, imported) = import_links(r);
    let mut by_name: HashMap<&str, Vec<usize>> = HashMap::new();
    for (i, p) in r.parts.iter().enumerate() {
        if !matches!(p.kind.as_str(), "impl" | "mod") {
            by_name.entry(p.name.as_str()).or_default().push(i);
        }
    }
    // A name shared by more parts than sqrt(parts) says nothing about which one is meant (same rule as find's depth).
    let too_common = (r.parts.len() as f64).sqrt().ceil() as usize;
    let id = |i: usize| format!("{}::{}", r.files[r.parts[i].file].path, r.parts[i].qname);
    let is_member = |i: usize| {
        r.parts[i]
            .parent
            .is_some_and(|p| is_container(&r.parts[p].kind))
    };
    let test_part: Vec<bool> = r
        .parts
        .iter()
        .map(|p| is_test(&r.files[p.file].path, &p.name, &p.qname))
        .collect();
    for (si, sp) in r.parts.iter().enumerate() {
        let fam = sp.fam;
        for (name, recv) in &sp.calls {
            let Some(all) = by_name.get(name.as_str()) else {
                continue;
            };
            // Same language only. A bare `f()` never reaches a method (except in C#, where a class's own methods
            // are in scope); `self.f()` only reaches methods; `x.f()` could be either.
            let cands: Vec<usize> = all
                .iter()
                .copied()
                .filter(|&c| r.parts[c].fam == fam)
                .filter(|&c| match recv.as_str() {
                    "bare" => fam == "csharp" || !is_member(c),
                    "self" => is_member(c),
                    _ => true,
                })
                .collect();
            if cands.is_empty() {
                continue;
            }
            let near: Vec<usize> = match recv.as_str() {
                "bare" => cands
                    .iter()
                    .copied()
                    .filter(|&c| r.parts[c].file == sp.file)
                    .collect(),
                "self" => cands
                    .iter()
                    .copied()
                    .filter(|&c| sp.parent.is_some() && r.parts[c].parent == sp.parent)
                    .collect(),
                _ => Vec::new(),
            };
            let targets: Vec<(usize, &'static str)> = if near.len() == 1 {
                vec![(near[0], "exact")]
            } else if near.len() > 1 {
                near.iter().map(|&c| (c, "by-name")).collect()
            } else {
                let via: Vec<(usize, &'static str)> = if recv == "bare" {
                    cands
                        .iter()
                        .filter_map(|&c| {
                            imported[sp.file]
                                .iter()
                                .find(|(f, _)| *f == r.parts[c].file)
                                .map(|(_, how)| (c, *how))
                        })
                        .collect()
                } else {
                    Vec::new()
                };
                if via.len() == 1 {
                    via
                } else if !via.is_empty() {
                    via.iter().map(|&(c, _)| (c, "by-name")).collect()
                } else {
                    cands
                        .iter()
                        .filter(|&&c| c != si)
                        .map(|&c| (c, "by-name"))
                        .collect()
                }
            };
            if targets.len() > too_common && targets.iter().all(|t| t.1 == "by-name") {
                continue;
            }
            for (ti, how) in targets {
                out.insert(Edge {
                    kind: "calls",
                    from: id(si),
                    to: id(ti),
                    how,
                });
                if test_part[si] && !test_part[ti] {
                    out.insert(Edge {
                        kind: "tests",
                        from: id(si),
                        to: id(ti),
                        how,
                    });
                }
            }
        }
    }
    out.into_iter().collect()
}

/// `map`: modules, units and edges of one repo (or a path prefix of it); a workspace store without a target
/// lists its repos.
pub fn map(store: &Store, target: Option<&str>) -> Result<String> {
    let single = store.roots.len() == 1 && store.roots[0].name.is_empty();
    let (repos, prefix): (Vec<String>, String) = match target {
        None if single => (vec![String::new()], String::new()),
        None => return repo_list(store),
        Some(t) => match split_target(store, t) {
            (Some(r), prefix) => (vec![r], prefix),
            (None, prefix) => (store.roots.iter().map(|r| r.name.clone()).collect(), prefix),
        },
    };
    let mut out = String::new();
    for repo in repos {
        let r = Repo::load(store, &repo)?;
        let mut body = String::new();
        render(&r, &prefix, &mut body)?;
        if body.is_empty() {
            continue;
        }
        if !repo.is_empty() {
            writeln!(out, "repo {repo}")?;
        }
        out.push_str(&body);
    }
    if out.is_empty() {
        return Ok(format!("nothing under {}\n", target.unwrap_or(".")));
    }
    Ok(out)
}

fn repo_list(store: &Store) -> Result<String> {
    let mut out = String::new();
    for root in &store.roots {
        let count = |sql: &str| -> Result<i64> {
            Ok(store.conn.query_row(sql, [&root.name], |r| r.get(0))?)
        };
        let files = count("SELECT count(*) FROM files WHERE repo = ?1")?;
        let parts = count(
            "SELECT count(*) FROM parts p JOIN files f ON f.id = p.file_id WHERE f.repo = ?1",
        )?;
        let modules = count("SELECT count(*) FROM modules WHERE repo = ?1")?;
        let why = if files == 0 {
            "  no file of a supported language"
        } else {
            ""
        };
        writeln!(
            out,
            "repo {} files {files} parts {parts} modules {modules}{why}",
            root.name
        )?;
    }
    Ok(out)
}

/// A target as `map` and `dups` read it: `repo`, `repo:path/prefix` or a path prefix over every repo.
pub fn split_target(store: &Store, t: &str) -> (Option<String>, String) {
    let (head, tail) = t.split_once(':').unwrap_or((t, ""));
    match store
        .roots
        .iter()
        .find(|r| r.name == head && !head.is_empty())
    {
        Some(r) => (Some(r.name.clone()), tail.trim_matches('/').to_string()),
        None => (None, t.trim_matches('/').to_string()),
    }
}

pub fn in_scope(path: &str, prefix: &str) -> bool {
    prefix.is_empty() || path == prefix || path.starts_with(&format!("{prefix}/"))
}

fn render(r: &Repo, prefix: &str, out: &mut String) -> Result<()> {
    // Parts per file, in source order (outer before inner).
    let mut per_file: Vec<Vec<usize>> = vec![Vec::new(); r.files.len()];
    for (i, p) in r.parts.iter().enumerate() {
        per_file[p.file].push(i);
    }
    let mut by_module: BTreeMap<Option<usize>, Vec<usize>> = BTreeMap::new();
    for (i, f) in r.files.iter().enumerate() {
        if per_file[i].is_empty() || !in_scope(&f.path, prefix) {
            continue;
        }
        by_module.entry(r.module_of(&f.path)).or_default().push(i);
    }
    for (m, files) in &by_module {
        let parts: usize = files.iter().map(|&f| per_file[f].len()).sum();
        match m {
            Some(m) => {
                let m = &r.modules[*m];
                let dir = if m.dir.is_empty() { "." } else { &m.dir };
                writeln!(
                    out,
                    "module {} {} {}  files {}, parts {}",
                    m.name,
                    m.kind,
                    dir,
                    files.len(),
                    parts
                )?;
            }
            None => writeln!(out, "module (none)  files {}, parts {}", files.len(), parts)?,
        }
        for &f in files {
            let ps = &per_file[f];
            let lines = ps.iter().map(|&p| r.parts[p].end).max().unwrap_or(0);
            writeln!(
                out,
                "  unit {}  parts {}, lines {}",
                r.files[f].path,
                ps.len(),
                lines
            )?;
            // A part is a unit when another part sits inside its span; depth = enclosing units.
            let mut open: Vec<usize> = Vec::new();
            for (k, &p) in ps.iter().enumerate() {
                let part = &r.parts[p];
                while open
                    .last()
                    .is_some_and(|&o| !(r.parts[o].sb <= part.sb && part.eb <= r.parts[o].eb))
                {
                    open.pop();
                }
                let holds = ps[k + 1..]
                    .iter()
                    .take_while(|&&q| part.sb <= r.parts[q].sb && r.parts[q].eb <= part.eb)
                    .count();
                if holds > 0 {
                    writeln!(
                        out,
                        "  {}unit {} {} {}-{}  parts {}",
                        "  ".repeat(open.len() + 1),
                        part.qname,
                        part.kind,
                        part.start,
                        part.end,
                        holds
                    )?;
                    open.push(p);
                }
            }
        }
    }
    let shown: HashSet<&str> = by_module
        .values()
        .flatten()
        .map(|&f| r.files[f].path.as_str())
        .collect();
    for e in edges_of(r) {
        let file = e.from.split("::").next().unwrap_or(&e.from);
        if shown.contains(file) {
            writeln!(out, "{} {} -> {} [{}]", e.kind, e.from, e.to, e.how)?;
        }
    }
    Ok(())
}
