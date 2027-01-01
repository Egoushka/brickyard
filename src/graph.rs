//! Levels and edges. The store keeps raw facts (parts with their spans, the names each part calls, the
//! import specs of each file, the modules manifests declare); this file turns them into edges when asked,
//! so an edit to one file never leaves a stale edge behind in another.
//!
//! Levels: module (a manifest's directory) > unit (a file, or any part that holds other parts) > part.
//! Edges: `contains` (the nesting above), `imports` (file to file), `calls` (part to part), `tests`
//! (a test part's call to a part that is not a test). Every `imports`, `calls` and `tests` edge says how it
//! was found: `exact` (a name resolved inside the same file, or through an import that resolved to one file)
//! or `by-name` (several parts share the name, or the receiver's type is unknown without a type checker).

use crate::parse::Lang;
use crate::store::Store;
use anyhow::Result;
use serde::Serialize;
use serde::ser::{Error as _, SerializeSeq, Serializer};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::io::Write;
use std::ops::ControlFlow;

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, serde::Serialize)]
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
    id: i64,
    file: usize,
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
    fn load(store: &Store, repo: &str, calling: Option<&str>) -> Result<Repo> {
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
        let mut parts: Vec<Part> = Vec::new();
        let mut by_id: HashMap<i64, usize> = HashMap::new();
        let mut st = store.conn.prepare(
            "SELECT p.id, p.file_id, p.kind, p.name, p.qname, p.start_line, p.end_line, p.start_byte, p.end_byte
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
            ))
        })? {
            let (id, fid, kind, name, qname, start, end, sb, eb) = r?;
            let Some(&file) = at.get(&fid) else { continue };
            by_id.insert(id, parts.len());
            parts.push(Part {
                id,
                file,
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
             JOIN files f ON f.id = p.file_id WHERE f.repo = ?1 AND (?2 IS NULL OR r.name = ?2)
             ORDER BY r.rowid",
        )?;
        for r in st.query_map(rusqlite::params![repo, calling], |r| {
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
        _ => added_import(cx, from, s),
    }
}

/// An import of an added language. A path that leads from the importer (or the repo's root) to one file is exact;
/// `a.b.C` is looked for as the end of a path, which is a guess.
fn added_import(cx: &Ctx, from: &str, spec: &str) -> Found {
    let ext = from
        .rsplit('/')
        .next()
        .and_then(|leaf| leaf.rsplit_once('.'));
    let ext = ext.map_or("", |e| e.1);
    for base in [dir_of(from), ""] {
        let Some(path) = normalize(&join(base, spec)) else {
            continue;
        };
        for c in [format!("{path}.{ext}"), path] {
            if c != from && cx.paths.contains(c.as_str()) {
                return vec![(c, "exact")];
            }
        }
    }
    if spec.contains('/') || !spec.contains('.') {
        return Vec::new();
    }
    let tail = format!("/{}.{ext}", spec.replace('.', "/"));
    let mut out: Found = cx
        .paths
        .iter()
        .filter(|p| p.ends_with(&tail) && **p != from)
        .map(|p| (p.to_string(), "by-name"))
        .collect();
    out.sort();
    out
}

/// What every import of a repo points at: (importing file, spec) to the files, resolved as `map` resolves them.
pub(crate) fn import_targets(
    store: &Store,
    repo: &str,
) -> Result<HashMap<(String, String), Vec<String>>> {
    // Files, their imports and the manifests are all a resolution reads; loading parts and calls too would
    // cost seconds in a large repo.
    let mut r = Repo {
        files: Vec::new(),
        parts: Vec::new(),
        modules: Vec::new(),
    };
    let mut at: HashMap<String, usize> = HashMap::new();
    let mut st = store.conn.prepare(
        "SELECT f.path, i.spec FROM files f LEFT JOIN imports i ON i.file_id = f.id
         WHERE f.repo = ?1 ORDER BY f.path, i.rowid",
    )?;
    for row in st.query_map([repo], |x| {
        Ok((x.get::<_, String>(0)?, x.get::<_, Option<String>>(1)?))
    })? {
        let (path, spec) = row?;
        let i = *at.entry(path.clone()).or_insert_with(|| {
            r.files.push(File {
                path,
                imports: Vec::new(),
            });
            r.files.len() - 1
        });
        r.files[i].imports.extend(spec);
    }
    let mut st = store
        .conn
        .prepare("SELECT dir, name, kind FROM modules WHERE repo = ?1 ORDER BY dir")?;
    for m in st.query_map([repo], |x| {
        Ok(Module {
            dir: x.get(0)?,
            name: x.get(1)?,
            kind: x.get(2)?,
        })
    })? {
        r.modules.push(m?);
    }
    let cx = Ctx::new(&r);
    let mut out = HashMap::new();
    for f in &r.files {
        for spec in &f.imports {
            let to: Vec<String> = resolve_import(&cx, &f.path, spec)
                .into_iter()
                .map(|(path, _)| path)
                .collect();
            if !to.is_empty() {
                out.insert((f.path.clone(), spec.clone()), to);
            }
        }
    }
    Ok(out)
}

/// Import specs among `specs` for `from` that resolve to `to`.
pub fn resolved_import_specs(
    store: &Store,
    repo: &str,
    from: &str,
    specs: &[String],
    to: &str,
) -> Result<HashSet<String>> {
    let r = Repo::load(store, repo, None)?;
    let cx = Ctx::new(&r);
    Ok(specs
        .iter()
        .filter(|spec| {
            resolve_import(&cx, from, spec)
                .iter()
                .any(|(path, _)| path == to)
        })
        .cloned()
        .collect())
}

/// Run `f` with a lookup from (importing file, TypeScript specifier) to the file of the tree it means.
pub(crate) fn with_ts_resolver<T>(
    store: &Store,
    repo: &str,
    f: impl FnOnce(&dyn Fn(&str, &str) -> Option<String>) -> T,
) -> Result<T> {
    let r = Repo::load(store, repo, None)?;
    let cx = Ctx::new(&r);
    Ok(f(&|from, spec| {
        resolve_import(&cx, from, &format!("ts:{spec}"))
            .into_iter()
            .next()
            .map(|(path, _)| path)
    }))
}

/// Calls do not cross languages: a Rust `run()` never reaches a Python `run`.
pub(crate) fn family(path: &str) -> &'static str {
    match Lang::from_path(path) {
        Some(Lang::TypeScript | Lang::Tsx | Lang::JavaScript) => "js",
        Some(lang) => family_of_lang(lang.name()),
        None => "other",
    }
}

/// Calls do not cross languages: a Rust `run()` never reaches a Python `run`. TypeScript and JavaScript call each
/// other; Bash and shell scripts are one family.
pub fn family_of_lang(lang: &str) -> &'static str {
    match lang {
        "rust" => "rust",
        "python" => "python",
        "typescript" | "javascript" => "js",
        "go" => "go",
        "csharp" => "csharp",
        "shell" | "bash" => "shell",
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
        || stem.starts_with("test-")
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

/// The edges of one repo that `want` (kind, from, to) keeps. There is no way to ask for all of them as a list: on a
/// large repo that list does not fit in memory.
pub fn edges_where(
    store: &Store,
    repo: &str,
    want: impl Fn(&str, &str, &str) -> bool,
) -> Result<Vec<Edge>> {
    Ok(collect(&Repo::load(store, repo, None)?, &KINDS, &want))
}

/// The imports edges of one repo.
pub(crate) fn imports(store: &Store, repo: &str) -> Result<Vec<Edge>> {
    let r = Repo::load(store, repo, None)?;
    Ok(imports_of(&r).0.into_iter().collect())
}

/// Visits the calls and tests edges of one repo, one at a time.
pub(crate) fn each_call(
    store: &Store,
    repo: &str,
    mut visit: impl FnMut(&str, &str, &str, &'static str),
) -> Result<()> {
    let r = Repo::load(store, repo, None)?;
    let _ = visit_edges(&r, &["calls", "tests"], &mut |kind, from, to, how| {
        visit(kind, from, to, how);
        ControlFlow::Continue(())
    });
    Ok(())
}

/// The edges a question about one name needs: every import, and the calls of that name only.
pub(crate) fn edges_naming(store: &Store, repo: &str, name: &str) -> Result<Vec<Edge>> {
    Ok(collect(
        &Repo::load(store, repo, Some(name))?,
        &KINDS,
        &|_, _, _| true,
    ))
}

pub fn is_container(kind: &str) -> bool {
    matches!(
        kind,
        "impl" | "class" | "struct" | "trait" | "interface" | "record" | "enum"
    )
}

/// The imports edges of a repo, and for each file the files it imports.
type Imports = (BTreeSet<Edge>, Vec<Vec<(usize, &'static str)>>);

fn imports_of(r: &Repo) -> Imports {
    let mut out = BTreeSet::new();
    let cx = Ctx::new(r);
    let file_at: HashMap<&str, usize> = r
        .files
        .iter()
        .enumerate()
        .map(|(i, f)| (f.path.as_str(), i))
        .collect();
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
        Ok(Sight {
            repo: Repo {
                files,
                parts: Vec::new(),
                modules,
            },
            imported: std::cell::OnceCell::new(),
        })
    }

    /// How `from` imports `to` (both repo-relative paths), if it does.
    pub fn imports(&self, from: &str, to: &str) -> Option<&'static str> {
        let files = &self.repo.files;
        let f = files.binary_search_by(|x| x.path.as_str().cmp(from)).ok()?;
        let t = files.binary_search_by(|x| x.path.as_str().cmp(to)).ok()?;
        let links = self.imported.get_or_init(|| imports_of(&self.repo).1);
        links[f].iter().find(|(j, _)| *j == t).map(|(_, how)| *how)
    }
}

/// Calls resolved one calling part at a time. A name may be defined by many parts and called from many places, so the
/// edges of a repo grow faster than the repo itself: nothing here holds them all.
struct Calls<'a> {
    r: &'a Repo,
    imported: Vec<Vec<(usize, &'static str)>>,
    by_name: HashMap<&'a str, Vec<usize>>,
    too_common: usize,
}

impl<'a> Calls<'a> {
    fn new(r: &'a Repo, imported: Vec<Vec<(usize, &'static str)>>) -> Calls<'a> {
        let mut by_name: HashMap<&str, Vec<usize>> = HashMap::new();
        for (i, p) in r.parts.iter().enumerate() {
            if !matches!(p.kind.as_str(), "impl" | "mod") {
                by_name.entry(p.name.as_str()).or_default().push(i);
            }
        }
        // A name shared by more parts than sqrt(parts) says nothing about which one is meant (same rule as find's
        // depth).
        let too_common = (r.parts.len() as f64).sqrt().ceil() as usize;
        Calls {
            r,
            imported,
            by_name,
            too_common,
        }
    }

    /// Every part `si` calls, with how it was found; a part named by two calls appears twice.
    fn of(&self, si: usize, visit: &mut dyn FnMut(usize, &'static str)) {
        let Calls {
            r,
            imported,
            by_name,
            too_common,
        } = self;
        let sp = &r.parts[si];
        let is_member = |i: usize| {
            r.parts[i]
                .parent
                .is_some_and(|p| is_container(&r.parts[p].kind))
        };
        let fam = family(&r.files[sp.file].path);
        for (name, recv) in &sp.calls {
            let Some(all) = by_name.get(name.as_str()) else {
                continue;
            };
            // Same language only. A bare `f()` never reaches a method (except in C#, where a class's own methods
            // are in scope); `self.f()` only reaches methods; `x.f()` could be either.
            let cands: Vec<usize> = all
                .iter()
                .copied()
                .filter(|&c| family(&r.files[r.parts[c].file].path) == fam)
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
            if targets.len() > *too_common && targets.iter().all(|t| t.1 == "by-name") {
                continue;
            }
            for (ti, how) in targets {
                visit(ti, how);
            }
        }
    }
}

/// Takes one edge: its kind, both ends and how it was resolved.
type Visit<'a, R> = dyn FnMut(&'static str, &str, &str, &'static str) -> R + 'a;

/// Visits every imports, calls and tests edge of a repo once, in `Edge` order, holding the edges of one caller at a
/// time. `kinds` leaves out the work for edges nobody asked for.
fn visit_edges(
    r: &Repo,
    kinds: &[&str],
    visit: &mut Visit<'_, ControlFlow<()>>,
) -> ControlFlow<()> {
    let (imports, imported) = imports_of(r);
    let calls = Calls::new(r, imported);
    let ids: Vec<String> = r
        .parts
        .iter()
        .map(|p| format!("{}::{}", r.files[p.file].path, p.qname))
        .collect();
    // Callers that share an id (overloads) are one caller.
    let mut callers: Vec<usize> = (0..r.parts.len())
        .filter(|&i| !r.parts[i].calls.is_empty())
        .collect();
    callers.sort_by(|&a, &b| ids[a].cmp(&ids[b]));
    let test_part: Vec<bool> = r
        .parts
        .iter()
        .map(|p| is_test(&r.files[p.file].path, &p.name, &p.qname))
        .collect();
    let emit_calls =
        |kind: &'static str, visit: &mut Visit<'_, ControlFlow<()>>| -> ControlFlow<()> {
            let tests = kind == "tests";
            let mut targets: BTreeSet<(&str, &'static str)> = BTreeSet::new();
            for same in callers.chunk_by(|&a, &b| ids[a] == ids[b]) {
                targets.clear();
                for &si in same {
                    if tests && !test_part[si] {
                        continue;
                    }
                    calls.of(si, &mut |ti, how| {
                        if !(tests && test_part[ti]) {
                            targets.insert((ids[ti].as_str(), how));
                        }
                    });
                }
                for &(to, how) in &targets {
                    visit(kind, &ids[same[0]], to, how)?;
                }
            }
            ControlFlow::Continue(())
        };
    if kinds.contains(&"calls") {
        emit_calls("calls", visit)?;
    }
    if kinds.contains(&"imports") {
        for e in &imports {
            visit(e.kind, &e.from, &e.to, e.how)?;
        }
    }
    if kinds.contains(&"tests") {
        emit_calls("tests", visit)?;
    }
    ControlFlow::Continue(())
}

/// Above this many bytes `map --all` and `--json` ask for `--large`.
const LARGE_MAP: u64 = 50_000_000;

/// Refuses a whole map too large to want by accident, naming its size. The size is added up from the edges without
/// writing them: it takes seconds where printing them takes minutes and gigabytes.
pub fn refuse_large_map(store: &Store, target: Option<&str>, json: bool) -> Result<()> {
    // The text of one file is its outline and imports: its edges are only counted.
    if !json
        && target.is_some_and(|t| crate::lookup::files_named(store, t).is_ok_and(|f| f.len() == 1))
    {
        return Ok(());
    }
    let Some((repos, prefix)) = map_scope(store, target) else {
        return Ok(());
    };
    let (mut edges, mut names) = (0, 0);
    for repo in repos {
        let r = Repo::load(store, &repo, None)?;
        let (more, longer) = edge_totals(&r, &outline(&r, &prefix));
        edges += more;
        names += longer;
    }
    // What one edge takes besides the names of its two ends.
    let bytes = names + edges * if json { 125 } else { 20 };
    if bytes <= LARGE_MAP {
        return Ok(());
    }
    let size = match bytes {
        1_000_000_000.. => format!("{:.1} GB", bytes as f64 / 1e9),
        _ => format!("{} MB", bytes / 1_000_000),
    };
    anyhow::bail!(
        "this map would be about {size} ({edges} edges). `brickyard map PATH` opens one folder or file; add --large to print all of it."
    )
}

/// How many edges leave the shown files, and the bytes of the names at their ends.
fn edge_totals(r: &Repo, modules: &[OutModule]) -> (u64, u64) {
    let shown: HashSet<usize> = modules
        .iter()
        .flat_map(|m| &m.units)
        .map(|u| u.file)
        .collect();
    let (imports, imported) = imports_of(r);
    let calls = Calls::new(r, imported);
    let id_len: Vec<u64> = r
        .parts
        .iter()
        .map(|p| (r.files[p.file].path.len() + 2 + p.qname.len()) as u64)
        .collect();
    let test_part: Vec<bool> = r
        .parts
        .iter()
        .map(|p| is_test(&r.files[p.file].path, &p.name, &p.qname))
        .collect();
    let paths: HashSet<&str> = shown.iter().map(|&f| r.files[f].path.as_str()).collect();
    let (mut edges, mut names) = (0, 0);
    for e in imports.iter().filter(|e| paths.contains(e.from.as_str())) {
        edges += 1;
        names += (e.from.len() + e.to.len()) as u64;
    }
    for (si, part) in r.parts.iter().enumerate() {
        if part.calls.is_empty() || !shown.contains(&part.file) {
            continue;
        }
        calls.of(si, &mut |ti, _| {
            // A test's call into code is listed again as a `tests` edge.
            let times = if test_part[si] && !test_part[ti] {
                2
            } else {
                1
            };
            edges += times;
            names += times * (id_len[si] + id_len[ti]);
        });
    }
    (edges, names)
}

const KINDS: [&str; 3] = ["calls", "imports", "tests"];

/// The edges of a repo that `want` (kind, from, to) keeps.
fn collect(r: &Repo, kinds: &[&str], want: &dyn Fn(&str, &str, &str) -> bool) -> Vec<Edge> {
    let mut out = Vec::new();
    let _ = visit_edges(r, kinds, &mut |kind, from, to, how| {
        if want(kind, from, to) {
            out.push(Edge {
                kind,
                from: from.to_string(),
                to: to.to_string(),
                how,
            });
        }
        ControlFlow::Continue(())
    });
    out
}

/// `map`: modules, units and edges of one repo (or a path prefix of it); a workspace store without a target
/// lists its repos. The listing is written as it is made, so it is never held in memory; a writer that fails
/// stops the work.
pub fn map_to(store: &Store, target: Option<&str>, out: &mut dyn Write) -> Result<()> {
    if let Some(t) = target
        && let [(repo, path)] = crate::lookup::files_named(store, t)?.as_slice()
    {
        return Ok(out.write_all(file_map(store, repo, path)?.as_bytes())?);
    }
    let Some((repos, prefix)) = map_scope(store, target) else {
        for c in repo_counts(store)? {
            writeln!(
                out,
                "repo {} files {} parts {} modules {}",
                c.repo, c.files, c.parts, c.module_count
            )?;
        }
        return Ok(());
    };
    let mut any = false;
    for repo in repos {
        let r = Repo::load(store, &repo, None)?;
        let modules = outline(&r, &prefix);
        if modules.is_empty() {
            continue;
        }
        any = true;
        if !repo.is_empty() {
            writeln!(out, "repo {repo}")?;
        }
        render(&r, &modules, out)?;
    }
    if !any {
        writeln!(out, "nothing under {}", target.unwrap_or("."))?;
    }
    Ok(())
}

/// The whole listing as one string, for a repo known to be small.
pub fn map(store: &Store, target: Option<&str>) -> Result<String> {
    let mut out = Vec::new();
    map_to(store, target, &mut out)?;
    Ok(String::from_utf8(out)?)
}

/// One file: its outline and imports. Call edges are only counted, since matching by name links every `x.read()`
/// to every `read` and one file's edges then run to hundreds of kilobytes.
fn file_map(store: &Store, repo: &str, path: &str) -> Result<String> {
    let mut out = crate::lookup::outline(store, repo, path)?.into_bytes();
    let (mut exact, mut by_name) = (0, 0);
    let from_here = |id: &str| id.split("::").next() == Some(path);
    let r = Repo::load(store, repo, None)?;
    let mut imports = Vec::new();
    let _ = visit_edges(&r, &KINDS, &mut |kind, from, to, how| {
        match kind {
            "imports" if from == path => imports.push(format!("imports {to} [{how}]")),
            "imports" if to == path => imports.push(format!("imported by {from} [{how}]")),
            "calls" if from_here(from) || from_here(to) => {
                if how == "exact" {
                    exact += 1;
                } else {
                    by_name += 1;
                }
            }
            _ => {}
        }
        ControlFlow::Continue(())
    });
    for line in imports {
        writeln!(out, "{line}")?;
    }
    if exact + by_name > 0 {
        writeln!(
            out,
            "call edges from or to this file, not listed: {exact} exact, {by_name} by-name (`callers NAME` lists one part's)"
        )?;
    }
    Ok(String::from_utf8(out)?)
}

/// `map` as data: one object per repo, with modules and edges when a target or a single root is mapped,
/// counts only when it lists the repos of a workspace store. Serializing it writes each edge as it is found.
pub struct MapData<'a> {
    pub store: &'a Store,
    pub target: Option<&'a str>,
}

impl Serialize for MapData<'_> {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        let fail = |e: anyhow::Error| S::Error::custom(format!("{e:#}"));
        let mut seq = s.serialize_seq(None)?;
        let Some((repos, prefix)) = map_scope(self.store, self.target) else {
            for c in repo_counts(self.store).map_err(fail)? {
                seq.serialize_element(&c)?;
            }
            return seq.end();
        };
        for repo in repos {
            let r = Repo::load(self.store, &repo, None).map_err(fail)?;
            let modules = outline(&r, &prefix);
            if modules.is_empty() {
                continue;
            }
            let hits = crate::query::repo_hits(self.store, &repo).map_err(fail)?;
            let units = |m: &OutModule| -> Vec<Value> {
                m.units
                    .iter()
                    .map(|u| {
                        let holders: Vec<Value> = u
                            .holders
                            .iter()
                            .map(|h| {
                                json!({"depth": h.depth, "parts": h.holds, "part": hits.get(&r.parts[h.part].id)})
                            })
                            .collect();
                        json!({"path": r.files[u.file].path, "parts": u.parts, "lines": u.lines, "units": holders})
                    })
                    .collect()
            };
            let mods: Vec<Value> = modules
                .iter()
                .map(|m| {
                    let known = m.module.map(|i| &r.modules[i]);
                    json!({
                        "name": known.map(|k| &k.name),
                        "kind": known.map(|k| &k.kind),
                        "dir": known.map(|k| &k.dir),
                        "files": m.units.len(),
                        "parts": m.parts,
                        "units": units(m),
                    })
                })
                .collect();
            // Keys in the order `serde_json::Value` prints them.
            seq.serialize_element(&RepoData {
                edges: ShownEdges {
                    r: &r,
                    modules: &modules,
                },
                files: modules.iter().map(|m| m.units.len()).sum(),
                module_count: modules.iter().filter(|m| m.module.is_some()).count(),
                modules: mods,
                parts: modules.iter().map(|m| m.parts).sum(),
                repo: &repo,
            })?;
        }
        seq.end()
    }
}

#[derive(Serialize)]
struct RepoData<'a> {
    edges: ShownEdges<'a>,
    files: usize,
    module_count: usize,
    modules: Vec<Value>,
    parts: usize,
    repo: &'a str,
}

struct ShownEdges<'a> {
    r: &'a Repo,
    modules: &'a [OutModule],
}

#[derive(Serialize)]
struct EdgeRef<'a> {
    from: &'a str,
    how: &'static str,
    kind: &'static str,
    to: &'a str,
}

impl Serialize for ShownEdges<'_> {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        let mut seq = s.serialize_seq(None)?;
        shown_edges(self.r, self.modules, &mut |kind, from, to, how| {
            seq.serialize_element(&EdgeRef {
                from,
                how,
                kind,
                to,
            })
        })?;
        seq.end()
    }
}

/// Repos and path prefix a map target names; none means "list the repos of this workspace store".
pub(crate) fn map_scope(store: &Store, target: Option<&str>) -> Option<(Vec<String>, String)> {
    let single = store.roots.len() == 1 && store.roots[0].name.is_empty();
    match target {
        None if single => Some((vec![String::new()], String::new())),
        None => None,
        Some(t) => {
            let (head, tail) = t.split_once(':').unwrap_or((t, ""));
            if let Some(r) = store
                .roots
                .iter()
                .find(|r| r.name == head && !head.is_empty())
            {
                Some((vec![r.name.clone()], tail.trim_matches('/').to_string()))
            } else {
                let all = store.roots.iter().map(|r| r.name.clone()).collect();
                Some((all, t.trim_matches('/').to_string()))
            }
        }
    }
}

#[derive(serde::Serialize)]
struct RepoCount {
    files: i64,
    module_count: i64,
    parts: i64,
    repo: String,
}

fn repo_counts(store: &Store) -> Result<Vec<RepoCount>> {
    let indexed = store.indexed_repos()?;
    let mut out = Vec::new();
    for root in &store.roots {
        if root.lazy && !store.is_activated(&root.name) && !indexed.contains(&root.name) {
            continue;
        }
        let count = |sql: &str| -> Result<i64> {
            Ok(store.conn.query_row(sql, [&root.name], |r| r.get(0))?)
        };
        out.push(RepoCount {
            repo: root.name.clone(),
            files: count("SELECT count(*) FROM files WHERE repo = ?1")?,
            parts: count(
                "SELECT count(*) FROM parts p JOIN files f ON f.id = p.file_id WHERE f.repo = ?1",
            )?,
            module_count: count("SELECT count(*) FROM modules WHERE repo = ?1")?,
        });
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

/// Files with parts, grouped by module; indexes point into the `Repo` it came from.
struct OutModule {
    module: Option<usize>,
    parts: usize,
    units: Vec<OutUnit>,
}

struct OutUnit {
    file: usize,
    parts: usize,
    lines: i64,
    holders: Vec<Holder>,
}

/// A part that is itself a unit: other parts sit inside its span.
struct Holder {
    part: usize,
    /// Enclosing units.
    depth: usize,
    holds: usize,
}

fn outline(r: &Repo, prefix: &str) -> Vec<OutModule> {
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
    by_module
        .into_iter()
        .map(|(module, files)| OutModule {
            module,
            parts: files.iter().map(|&f| per_file[f].len()).sum(),
            units: files
                .into_iter()
                .map(|file| {
                    let ps = &per_file[file];
                    OutUnit {
                        file,
                        parts: ps.len(),
                        lines: ps.iter().map(|&p| r.parts[p].end).max().unwrap_or(0),
                        holders: holders(r, ps),
                    }
                })
                .collect(),
        })
        .collect()
}

fn holders(r: &Repo, ps: &[usize]) -> Vec<Holder> {
    let mut out = Vec::new();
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
            out.push(Holder {
                part: p,
                depth: open.len(),
                holds,
            });
            open.push(p);
        }
    }
    out
}

/// Visits the edges that start in a file of the outline; the first error stops the walk.
fn shown_edges<E>(
    r: &Repo,
    modules: &[OutModule],
    visit: &mut Visit<'_, Result<(), E>>,
) -> Result<(), E> {
    let shown: HashSet<&str> = modules
        .iter()
        .flat_map(|m| &m.units)
        .map(|u| r.files[u.file].path.as_str())
        .collect();
    let mut failed = Ok(());
    let _ = visit_edges(r, &KINDS, &mut |kind, from, to, how| {
        if !shown.contains(from.split("::").next().unwrap_or(from)) {
            return ControlFlow::Continue(());
        }
        match visit(kind, from, to, how) {
            Ok(()) => ControlFlow::Continue(()),
            Err(e) => {
                failed = Err(e);
                ControlFlow::Break(())
            }
        }
    });
    failed
}

fn render(r: &Repo, modules: &[OutModule], out: &mut dyn Write) -> std::io::Result<()> {
    for m in modules {
        let files = m.units.len();
        match m.module.map(|i| &r.modules[i]) {
            Some(k) => {
                let dir = if k.dir.is_empty() { "." } else { &k.dir };
                writeln!(
                    out,
                    "module {} {} {}  files {files}, parts {}",
                    k.name, k.kind, dir, m.parts
                )?;
            }
            None => writeln!(out, "module (none)  files {files}, parts {}", m.parts)?,
        }
        for u in &m.units {
            writeln!(
                out,
                "  unit {}  parts {}, lines {}",
                r.files[u.file].path, u.parts, u.lines
            )?;
            for h in &u.holders {
                let part = &r.parts[h.part];
                writeln!(
                    out,
                    "  {}unit {} {} {}-{}  parts {}",
                    "  ".repeat(h.depth + 1),
                    part.qname,
                    part.kind,
                    part.start,
                    part.end,
                    h.holds
                )?;
            }
        }
    }
    shown_edges(r, modules, &mut |kind, from, to, how| {
        writeln!(out, "{kind} {from} -> {to} [{how}]")
    })
}
