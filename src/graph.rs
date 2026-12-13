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
    kind: String,
    name: String,
    qname: String,
    start: i64,
    end: i64,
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
    fn load(store: &Store, repo: &str) -> Result<Repo> {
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
            "SELECT p.id, p.file_id, p.kind, p.name, p.qname, p.start_line, p.end_line
             FROM parts p JOIN files f ON f.id = p.file_id WHERE f.repo = ?1
             ORDER BY f.path, p.start_line, p.end_line DESC, p.id",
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
            ))
        })? {
            let (id, fid, kind, name, qname, start, end) = r?;
            let Some(&file) = at.get(&fid) else { continue };
            by_id.insert(id, parts.len());
            parts.push(Part {
                file,
                kind,
                name,
                qname,
                start,
                end,
                calls: Vec::new(),
            });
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

/// Files an import spec names, as repo paths (a trailing `/` names a directory), each with how it was found.
fn resolve_import(
    repo: &Repo,
    paths: &HashSet<&str>,
    dirs: &HashSet<String>,
    from: &str,
    spec: &str,
) -> Found {
    let Some((lang, s)) = spec.split_once(':') else {
        return Vec::new();
    };
    let first = |cands: Vec<String>| -> Found {
        cands
            .into_iter()
            .find(|c| paths.contains(c.as_str()) && c != from)
            .map(|c| vec![(c, "exact")])
            .unwrap_or_default()
    };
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
            let direct = first(vec![format!("{rel}.py"), format!("{rel}/__init__.py")]);
            if !direct.is_empty() {
                return direct;
            }
            let (a, b) = (format!("/{rel}.py"), format!("/{rel}/__init__.py"));
            let found: Vec<&&str> = paths
                .iter()
                .filter(|p| (p.ends_with(&a) || p.ends_with(&b)) && **p != from)
                .collect();
            let how = if found.len() == 1 { "exact" } else { "by-name" };
            let mut out: Found = found.into_iter().map(|p| (p.to_string(), how)).collect();
            out.sort();
            out
        }
        "mod" => {
            let leaf = from.rsplit('/').next().unwrap_or(from);
            let d = if matches!(leaf, "lib.rs" | "main.rs" | "mod.rs") {
                dir_of(from).to_string()
            } else {
                from.strip_suffix(".rs").unwrap_or(from).to_string()
            };
            first(vec![
                format!("{}.rs", join(&d, s)),
                format!("{}/mod.rs", join(&d, s)),
            ])
        }
        "use" => {
            let segs: Vec<&str> = s.split("::").collect();
            let module = repo.module_of(from).map(|i| &repo.modules[i]);
            let src_root = |m: Option<&Module>| join(m.map_or("", |m| m.dir.as_str()), "src");
            let (mut cur, rest): (String, &[&str]) = match segs[0] {
                "crate" => (src_root(module), &segs[1..]),
                "self" => (dir_of(from).to_string(), &segs[1..]),
                "super" => (dir_of(dir_of(from)).to_string(), &segs[1..]),
                other => {
                    // `use brickyard::x`: another module of this repo, by its crate name.
                    let Some(m) = repo
                        .modules
                        .iter()
                        .find(|m| m.kind == "cargo" && m.name.replace('-', "_") == other)
                    else {
                        return Vec::new();
                    };
                    (src_root(Some(m)), &segs[1..])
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
                } else if !dirs.contains(&next) {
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
            dirs.iter()
                .filter(|d| s == d.as_str() || s.ends_with(&format!("/{d}")))
                .max_by_key(|d| d.len())
                .filter(|d| d.as_str() != dir_of(from))
                .map(|d| vec![(format!("{d}/"), "by-name")])
                .unwrap_or_default()
        }
        _ => Vec::new(),
    }
}

/// Calls do not cross languages: a Rust `run()` never reaches a Python `run`.
fn family(path: &str) -> &'static str {
    match path.rsplit('.').next().unwrap_or("") {
        "rs" => "rust",
        "py" => "python",
        "ts" | "tsx" | "js" | "jsx" | "mjs" | "cjs" => "js",
        "go" => "go",
        "cs" => "csharp",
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

fn edges_of(r: &Repo) -> Vec<Edge> {
    let paths: HashSet<&str> = r.files.iter().map(|f| f.path.as_str()).collect();
    let mut dirs: HashSet<String> = HashSet::new();
    for f in &r.files {
        let mut d = dir_of(&f.path);
        while !d.is_empty() {
            dirs.insert(d.to_string());
            d = dir_of(d);
        }
    }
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
            for (to, how) in resolve_import(r, &paths, &dirs, &f.path, spec) {
                out.insert(Edge {
                    kind: "imports",
                    from: f.path.clone(),
                    to: to.clone(),
                    how,
                });
                if let Some(&j) = file_at.get(to.as_str()) {
                    imported[i].push((j, how));
                } else {
                    for (j, g) in r.files.iter().enumerate() {
                        if g.path.starts_with(&to) {
                            imported[i].push((j, how));
                        }
                    }
                }
            }
        }
    }
    let mut by_name: HashMap<&str, Vec<usize>> = HashMap::new();
    for (i, p) in r.parts.iter().enumerate() {
        if !matches!(p.kind.as_str(), "impl" | "mod") {
            by_name.entry(p.name.as_str()).or_default().push(i);
        }
    }
    // A name shared by more parts than sqrt(parts) says nothing about which one is meant (same rule as find's depth).
    let too_common = (r.parts.len() as f64).sqrt().ceil() as usize;
    let id = |i: usize| format!("{}::{}", r.files[r.parts[i].file].path, r.parts[i].qname);
    let test_part: Vec<bool> = r
        .parts
        .iter()
        .map(|p| is_test(&r.files[p.file].path, &p.name, &p.qname))
        .collect();
    for (si, sp) in r.parts.iter().enumerate() {
        for (name, recv) in &sp.calls {
            let Some(all) = by_name.get(name.as_str()) else {
                continue;
            };
            let fam = family(&r.files[sp.file].path);
            let cands: Vec<usize> = all
                .iter()
                .copied()
                .filter(|&c| family(&r.files[r.parts[c].file].path) == fam)
                .collect();
            if cands.is_empty() {
                continue;
            }
            let same: Vec<usize> = cands
                .iter()
                .copied()
                .filter(|&c| r.parts[c].file == sp.file)
                .collect();
            let direct = recv != "member";
            let targets: Vec<(usize, &'static str)> = if direct && same.len() == 1 {
                vec![(same[0], "exact")]
            } else if direct && same.len() > 1 {
                same.iter().map(|&c| (c, "by-name")).collect()
            } else {
                let via: Vec<(usize, &'static str)> = if direct {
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
        Some(t) => {
            let (head, tail) = t.split_once(':').unwrap_or((t, ""));
            if let Some(r) = store
                .roots
                .iter()
                .find(|r| r.name == head && !head.is_empty())
            {
                (vec![r.name.clone()], tail.trim_matches('/').to_string())
            } else {
                let all = store.roots.iter().map(|r| r.name.clone()).collect();
                (all, t.trim_matches('/').to_string())
            }
        }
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
        writeln!(
            out,
            "repo {} files {files} parts {parts} modules {modules}",
            root.name
        )?;
    }
    Ok(out)
}

fn in_scope(path: &str, prefix: &str) -> bool {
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
                while open.last().is_some_and(|&o| {
                    !(r.parts[o].start <= part.start && part.end <= r.parts[o].end)
                }) {
                    open.pop();
                }
                let holds = ps[k + 1..]
                    .iter()
                    .take_while(|&&q| r.parts[q].start <= part.end && r.parts[q].end <= part.end)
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
