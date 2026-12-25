//! Who calls or uses a name, and what imports a module: the question behind grepping for `name(` and `import`.

use crate::lookup::place;
use crate::parse::{self, Lang};
use crate::store::{Store, base_repo};
use crate::{graph, query, text};
use anyhow::Result;
use rayon::prelude::*;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fmt::Write;
use std::path::{Path, PathBuf};

/// One part (or a file's top level) that mentions the name.
struct Caller {
    repo: String,
    path: String,
    /// `path::qname`, as graph edges write it; None at top level.
    id: Option<String>,
    qname: String,
    test: bool,
    calls: bool,
    /// The line shown, and how many more of the part's lines mention the name.
    line: usize,
    text: String,
    at: usize,
    more: usize,
}

/// A line that is only a comment names things without using them.
fn comment(lang: Lang, line: &str) -> bool {
    let line = line.trim_start();
    match lang {
        Lang::Python => line.starts_with('#'),
        _ => ["//", "/*", "* ", "*/"].iter().any(|m| line.starts_with(m)),
    }
}

/// Where `word` stands as a whole identifier in `line`.
fn word_at(line: &str, word: &str) -> Option<usize> {
    let ident = |c: char| c.is_alphanumeric() || c == '_' || c == '$';
    line.match_indices(word).map(|(i, _)| i).find(|&i| {
        !line[..i].chars().next_back().is_some_and(ident)
            && !line[i + word.len()..].chars().next().is_some_and(ident)
    })
}

struct Source {
    repo: String,
    path: String,
    full: PathBuf,
}

fn mentions(
    source: &Source,
    word: &str,
    declared: &HashSet<(String, String, usize)>,
) -> Vec<Caller> {
    let Ok(bytes) = std::fs::read(&source.full) else {
        return Vec::new();
    };
    let content = String::from_utf8_lossy(&bytes);
    if !content.contains(word) {
        return Vec::new();
    }
    let Some(lang) = Lang::from_path(&source.path) else {
        return Vec::new();
    };
    let parts = parse::parse_file(lang, &bytes).parts;
    // Keyed by the part around the line (None: top level), in source order.
    let mut found: BTreeMap<Option<usize>, Caller> = BTreeMap::new();
    for (i, line) in content.lines().enumerate() {
        let number = i + 1;
        let Some(at) = word_at(line, word).filter(|_| !comment(lang, line)) else {
            continue;
        };
        if declared.contains(&(source.repo.clone(), source.path.clone(), number)) {
            continue;
        }
        let around = parts
            .iter()
            .enumerate()
            .filter(|(_, p)| p.start_line <= number && number <= p.end_line)
            .min_by_key(|(_, p)| (p.end_line - p.start_line, usize::MAX - p.start_byte))
            .map(|(k, _)| k);
        let part = around.map(|k| &parts[k]);
        let call = line[at + word.len()..].trim_start().starts_with('(');
        match found.get_mut(&around) {
            Some(c) => {
                c.more += 1;
                // Show the line that calls, not the one that merely names.
                if call && !c.text[c.at + word.len()..].trim_start().starts_with('(') {
                    (c.line, c.text, c.at) = (number, line.to_string(), at);
                }
            }
            None => {
                let qname = part.map_or(String::new(), |p| p.qname.clone());
                found.insert(
                    around,
                    Caller {
                        repo: source.repo.clone(),
                        path: source.path.clone(),
                        id: part.map(|p| format!("{}::{}", source.path, p.qname)),
                        test: graph::is_test(&source.path, part.map_or("", |p| &p.name), &qname),
                        qname,
                        calls: part.map_or(call, |p| p.calls.iter().any(|c| c.name == word)),
                        line: number,
                        text: line.to_string(),
                        at,
                        more: 0,
                    },
                );
            }
        }
    }
    found.into_values().collect()
}

/// Indexed source files that are a module called `name`: by path, end of path or file stem.
fn modules<'a>(files: &'a [(String, String)], name: &str) -> Vec<&'a (String, String)> {
    let tail = format!("/{name}");
    files
        .iter()
        .filter(|(_, p)| {
            let leaf = p.rsplit('/').next().unwrap_or(p);
            p == name || p.ends_with(&tail) || leaf.split('.').next() == Some(name)
        })
        .collect()
}

/// `here` is the caller's directory: when its repo defines the name, only that repo is answered.
pub fn callers(
    store: &Store,
    name: &str,
    repo: Option<&str>,
    here: Option<&Path>,
    all: bool,
) -> Result<String> {
    let name = name.trim().trim_end_matches("()");
    let (named_repo, rest) = query::split_repo(store, name);
    let repo = repo.map(str::to_string).or(named_repo);
    let standing = here
        .and_then(|d| crate::lookup::inside_root(store, d))
        .map(|(r, _)| r);
    let visible = |r: &str| match &repo {
        Some(wanted) => r == wanted,
        None => !r.contains('@') || standing.as_deref() == Some(r),
    };
    let mut st = store
        .conn
        .prepare("SELECT repo, path FROM files ORDER BY 1, 2")?;
    let files: Vec<(String, String)> = st
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<rusqlite::Result<_>>()?;
    drop(st);
    let files: Vec<(String, String)> = files.into_iter().filter(|(r, _)| visible(r)).collect();

    let module_like = Lang::from_path(rest).is_some() || rest.contains('/');
    let mut defs: Vec<query::Hit> = query::parts_at(store, rest)?
        .into_iter()
        .map(|d| d.0)
        .filter(|h| visible(&h.repo))
        .collect();
    let word = if module_like {
        let leaf = rest.rsplit('/').next().unwrap_or(rest);
        leaf.split('.').next().unwrap_or(leaf).to_string()
    } else {
        match defs.first() {
            Some(d) if rest.contains(':') => d.name.clone(),
            _ => rest.rsplit(['.', ':']).next().unwrap_or(rest).to_string(),
        }
    };
    if word.is_empty() {
        anyhow::bail!("give a part or module name");
    }
    let mut mods = modules(&files, rest);

    let mine = here
        .and_then(|d| store.repo_at(d))
        .filter(|r| !r.is_empty());
    let local = |r: &str| mine.is_some_and(|m| base_repo(r) == m);
    let mut others: BTreeSet<String> = BTreeSet::new();
    if repo.is_none() && (defs.iter().any(|d| local(&d.repo)) || mods.iter().any(|(r, _)| local(r)))
    {
        others.extend(defs.iter().map(|d| d.repo.clone()).filter(|r| !local(r)));
        defs.retain(|d| local(&d.repo));
        mods.retain(|(r, _)| local(r));
    }
    // Repos searched: those that define the name; with no definition, the caller's repo or every one.
    let mut scope: BTreeSet<String> = defs
        .iter()
        .map(|d| d.repo.clone())
        .chain(mods.iter().map(|(r, _)| r.clone()))
        .collect();
    if scope.is_empty() {
        scope = files.iter().map(|(r, _)| r.clone()).collect();
        if scope.iter().any(|r| local(r)) {
            scope.retain(|r| local(r));
        }
    }
    let families: HashSet<&str> = defs
        .iter()
        .map(|d| graph::family(&d.path))
        .chain(mods.iter().map(|(_, p)| graph::family(p)))
        .collect();
    let sources: Vec<Source> = files
        .iter()
        .filter(|(r, p)| {
            scope.contains(r) && (families.is_empty() || families.contains(graph::family(p)))
        })
        .map(|(r, p)| Source {
            full: store.abs(r, p),
            repo: r.clone(),
            path: p.clone(),
        })
        .collect();
    let declared: HashSet<(String, String, usize)> = defs
        .iter()
        .map(|d| (d.repo.clone(), d.path.clone(), d.start_line as usize))
        .collect();
    let mut found: Vec<Caller> = sources
        .par_iter()
        .flat_map_iter(|s| mentions(s, &word, &declared))
        .collect();

    let def_ids: HashSet<(&str, String)> = defs
        .iter()
        .map(|d| (d.repo.as_str(), format!("{}::{}", d.path, d.qname)))
        .collect();
    // Per (repo, caller): the best mark among its edges to a definition; None when its edge of that name goes
    // to another part.
    let mut marks: HashMap<(String, String), Option<&'static str>> = HashMap::new();
    let mut imports: Vec<(String, String, String)> = Vec::new();
    let suffix = format!("::{word}");
    let member = format!(".{word}");
    for r in &scope {
        for e in graph::edges(store, r)? {
            if e.kind == "imports" {
                imports.push((r.clone(), e.from, e.to));
            } else if def_ids.contains(&(r.as_str(), e.to.clone())) {
                let mark = marks.entry((r.clone(), e.from)).or_default();
                if *mark != Some("exact") {
                    *mark = Some(e.how);
                }
            } else if e.how == "exact" && (e.to.ends_with(&suffix) || e.to.ends_with(&member)) {
                marks.entry((r.clone(), e.from)).or_default();
            }
        }
    }
    let mut elsewhere = 0;
    let mut ranked: Vec<(u8, Caller)> = Vec::new();
    for c in found.drain(..) {
        let mark =
            c.id.as_ref()
                .and_then(|id| marks.get(&(c.repo.clone(), id.clone())));
        let rank = match mark {
            Some(Some("exact")) => 0,
            Some(Some(_)) => 1,
            Some(None) if !defs.is_empty() => {
                elsewhere += 1;
                continue;
            }
            _ if c.calls => 1,
            _ => 2,
        };
        ranked.push((rank, c));
    }
    // An import line says nothing more once the same file's own callers are listed.
    let listed: HashSet<(String, String)> = ranked
        .iter()
        .filter(|(_, c)| c.id.is_some())
        .map(|(_, c)| (c.repo.clone(), c.path.clone()))
        .collect();
    ranked.retain(|(rank, c)| {
        *rank < 2 || c.id.is_some() || !listed.contains(&(c.repo.clone(), c.path.clone()))
    });
    ranked.sort_by(|(a, x), (b, y)| {
        (a, x.test, &x.repo, &x.path, x.line).cmp(&(b, y.test, &y.repo, &y.path, y.line))
    });

    let depth = query::depth(store)?;
    let budget = if all { usize::MAX } else { depth };
    let mut out = String::new();
    if defs.is_empty() && mods.is_empty() {
        writeln!(
            out,
            "no indexed part or module is named {name}; uses of {word}:"
        )?;
    }
    for d in defs.iter().take(budget) {
        writeln!(
            out,
            "defines {}:{}-{} {} {}",
            place(&d.repo, &d.path),
            d.start_line,
            d.end_line,
            d.kind,
            d.qname
        )?;
    }
    if defs.len() > budget {
        writeln!(out, "  {} more definitions left out", defs.len() - budget)?;
    }
    // Who imports the module asked for, or the files that define the part.
    let targets: BTreeSet<(&str, &str)> = if defs.is_empty() || module_like {
        mods.iter().map(|(r, p)| (r.as_str(), p.as_str())).collect()
    } else {
        defs.iter()
            .map(|d| (d.repo.as_str(), d.path.as_str()))
            .collect()
    };
    for (repo, path) in &targets {
        let dir = path.rsplit_once('/').map_or("", |d| d.0);
        let package = (graph::family(path) == "go").then(|| format!("{dir}/"));
        let by: BTreeSet<&str> = imports
            .iter()
            .filter(|(r, _, to)| r == repo && (to == path || Some(to) == package.as_ref()))
            .map(|(_, from, _)| from.as_str())
            .collect();
        if by.is_empty() {
            continue;
        }
        let (tests, code): (Vec<&str>, Vec<&str>) =
            by.into_iter().partition(|p| graph::is_test(p, "", ""));
        for (label, list) in [("tests importing", tests), ("imported by", code)] {
            if list.is_empty() {
                continue;
            }
            let shown: Vec<&str> = list.iter().copied().take(budget).collect();
            write!(out, "{label} {}: {}", place(repo, path), shown.join(", "))?;
            if list.len() > budget {
                write!(out, " ({} more left out)", list.len() - budget)?;
            }
            out.push('\n');
        }
    }
    if ranked.is_empty() {
        writeln!(out, "no other indexed source line calls or uses {word}")?;
    }
    let exact = ranked.iter().filter(|(r, _)| *r == 0).count();
    let shown = exact.max(budget.min(ranked.len()));
    let width = if all {
        usize::MAX
    } else {
        text::width(
            ranked.iter().take(shown).map(|(_, c)| c.text.as_str()),
            depth,
        )
    };
    for (rank, c) in ranked.iter().take(shown) {
        let mark = ["exact", "by-name", "by-name use"][*rank as usize];
        let test = if c.test { ", test" } else { "" };
        let holder = if c.qname.is_empty() {
            "top level"
        } else {
            &c.qname
        };
        let more = if c.more > 0 {
            format!("  (+{} lines)", c.more)
        } else {
            String::new()
        };
        writeln!(
            out,
            "[{mark}{test}] {}:{} {holder}: {}{more}",
            place(&c.repo, &c.path),
            c.line,
            text::window(&c.text, c.at, width)
        )?;
    }
    if ranked.len() > shown {
        writeln!(
            out,
            "left out: {} more callers (--all prints them)",
            ranked.len() - shown
        )?;
    }
    if elsewhere > 0 {
        writeln!(
            out,
            "not listed: {elsewhere} parts that call another {word}, imported by name"
        )?;
    }
    if !others.is_empty() {
        let names: Vec<&str> = others.iter().map(String::as_str).collect();
        writeln!(
            out,
            "{word} is also defined in {}: --repo NAME answers for one",
            names.join(", ")
        )?;
    }
    Ok(out)
}
