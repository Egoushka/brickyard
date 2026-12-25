//! Who calls or uses a name, and what imports a module: the question behind grepping for `name(` and `import`.

use crate::lookup::place;
use crate::parse::{self, Lang};
use crate::store::{Root, Store, base_repo};
use crate::{git, graph, query, text};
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

/// Text written to be read, where `#` opens a heading and not a comment.
fn prose(path: &str) -> bool {
    matches!(
        path.rsplit('.').next(),
        Some("md" | "markdown" | "mdx" | "rst" | "txt" | "adoc")
    )
}

/// A line that is only a comment names things without using them.
fn comment(lang: Option<Lang>, path: &str, line: &str) -> bool {
    let line = line.trim_start();
    match lang {
        Some(Lang::Python) => line.starts_with('#'),
        Some(_) => ["//", "/*", "* ", "*/"].iter().any(|m| line.starts_with(m)),
        None => !prose(path) && (line.starts_with('#') || line.starts_with("//")),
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
    let lang = Lang::from_path(&source.path);
    let parts = lang.map_or_else(Vec::new, |lang| parse::parse_file(lang, &bytes).parts);
    // Keyed by the part around the line (None: top level), in source order.
    let mut found: BTreeMap<Option<usize>, Caller> = BTreeMap::new();
    for (i, line) in content.lines().enumerate() {
        let number = i + 1;
        let Some(at) = word_at(line, word).filter(|_| !comment(lang, &source.path, line)) else {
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
                        calls: part.map_or(lang.is_some() && call, |p| {
                            p.calls.iter().any(|c| c.name == word)
                        }),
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

/// Every text file of a root that holds the word, indexed or not. None when the root cannot be read.
fn holders(root: &Root, left_out: &[PathBuf], word: &str) -> Option<Vec<Source>> {
    if !root.path.is_dir() {
        return None;
    }
    let own = |rel: &str| {
        let full = root.path.join(rel);
        !left_out.iter().any(|d| full.starts_with(d))
    };
    let hidden = |rel: &str| rel.split('/').any(|part| part.starts_with('.'));
    let listed = git::checkout(&root.path)
        .then(|| git::holding(&root.path, word))
        .flatten();
    let files: Vec<String> = match listed {
        Some(mut files) => {
            // A new dot file git does not ignore may hold a secret nobody meant to show; a tracked one is code.
            if files.iter().any(|f| hidden(f)) {
                let tracked: HashSet<String> = git::tracked(&root.path)?.into_iter().collect();
                files.retain(|f| !hidden(f) || tracked.contains(f));
            }
            files
        }
        None => ignore::WalkBuilder::new(&root.path)
            .build()
            .flatten()
            .filter(|e| e.file_type().is_some_and(|t| t.is_file()))
            .filter(|e| std::fs::read(e.path()).is_ok_and(|b| !b.contains(&0)))
            .map(|e| {
                let rel = e.path().strip_prefix(&root.path).unwrap_or(e.path());
                rel.to_string_lossy().replace('\\', "/")
            })
            .collect(),
    };
    Some(
        files
            .into_iter()
            .filter(|rel| own(rel))
            .map(|rel| Source {
                full: root.path.join(&rel),
                repo: root.name.clone(),
                path: rel,
            })
            .collect(),
    )
}

/// Whether the file is no longer what was indexed, so that line numbers taken from the index are off.
fn changed(store: &Store, repo: &str, path: &str) -> bool {
    let indexed: rusqlite::Result<String> = store.conn.query_row(
        "SELECT hash FROM files WHERE repo = ?1 AND path = ?2",
        [repo, path],
        |r| r.get(0),
    );
    indexed.is_ok_and(|indexed| {
        std::fs::read(store.abs(repo, path))
            .map_or(true, |src| blake3::hash(&src).to_hex()[..32] != indexed)
    })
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
    // Where other repos declare their own: a declaration is not a use.
    let mut theirs_declared: Vec<(String, String, usize)> = Vec::new();
    if repo.is_none() && (defs.iter().any(|d| local(&d.repo)) || mods.iter().any(|(r, _)| local(r)))
    {
        others.extend(defs.iter().map(|d| d.repo.clone()).filter(|r| !local(r)));
        theirs_declared.extend(
            defs.iter()
                .filter(|d| !local(&d.repo))
                .map(|d| (d.repo.clone(), d.path.clone(), d.start_line as usize)),
        );
        defs.retain(|d| local(&d.repo));
        mods.retain(|(r, _)| local(r));
    }
    // Repos whose edges mark the uses: those that define the name.
    let scope: BTreeSet<String> = defs
        .iter()
        .map(|d| d.repo.clone())
        .chain(mods.iter().map(|(r, _)| r.clone()))
        .collect();
    let families: HashSet<&str> = defs
        .iter()
        .map(|d| graph::family(&d.path))
        .chain(mods.iter().map(|(_, p)| graph::family(p)))
        .collect();
    // Every repo that mentions the name is read, whether or not it defines it. The store's connection cannot cross
    // threads, so what the roots need of it is taken first.
    let roots: Vec<(&Root, Vec<PathBuf>)> = store
        .roots
        .iter()
        .filter(|r| visible(&r.name))
        .map(|r| (r, store.left_out(r)))
        .collect();
    let read: Vec<(&str, Option<Vec<Source>>)> = roots
        .par_iter()
        .map(|(r, left_out)| (r.name.as_str(), holders(r, left_out, &word)))
        .collect();
    let unread: Vec<&str> = read
        .iter()
        .filter(|(_, s)| s.is_none())
        .map(|(r, _)| *r)
        .collect();
    let searched = read.len() - unread.len();
    let sources: Vec<Source> = read.into_iter().filter_map(|(_, s)| s).flatten().collect();
    // Index line numbers of a changed file are off: what the file declares is read from it again.
    let stale: HashSet<(&str, &str)> = defs
        .iter()
        .filter(|d| changed(store, &d.repo, &d.path))
        .map(|d| (d.repo.as_str(), d.path.as_str()))
        .collect();
    let mut declared: HashSet<(String, String, usize)> = theirs_declared.into_iter().collect();
    for d in &defs {
        let lines: Vec<usize> = if stale.contains(&(d.repo.as_str(), d.path.as_str())) {
            std::fs::read(store.abs(&d.repo, &d.path))
                .ok()
                .zip(Lang::from_path(&d.path))
                .map_or_else(Vec::new, |(src, lang)| {
                    let parts = parse::parse_file(lang, &src).parts;
                    parts
                        .iter()
                        .filter(|p| p.qname == d.qname)
                        .map(|p| p.start_line)
                        .collect()
                })
        } else {
            vec![d.start_line as usize]
        };
        declared.extend(
            lines
                .into_iter()
                .map(|l| (d.repo.clone(), d.path.clone(), l)),
        );
    }
    let mut found: Vec<Caller> = sources
        .par_iter()
        .flat_map_iter(|s| mentions(s, &word, &declared))
        .collect();
    // A repo that defines its own part of this name means that one: its lines are counted, not listed.
    let mut theirs = 0;
    found.retain(|c| {
        let own = others.contains(&c.repo);
        theirs += if own { 1 + c.more } else { 0 };
        !own
    });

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
        // A file of another language, or one no parser reads, can only name the part.
        let foreign = !families.is_empty()
            && (Lang::from_path(&c.path).is_none() || !families.contains(graph::family(&c.path)));
        let rank = match mark {
            _ if foreign => 3,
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
    // Uses in the defining repos come before the same kind of use elsewhere, and code before prose.
    ranked.sort_by_cached_key(|(rank, c)| {
        (
            *rank,
            !scope.contains(&c.repo),
            c.test,
            prose(&c.path),
            c.repo.clone(),
            c.path.clone(),
            c.line,
        )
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
        if stale.contains(&(d.repo.as_str(), d.path.as_str())) {
            writeln!(
                out,
                "defines {} {} {}: file changed after it was indexed; run a refresh",
                place(&d.repo, &d.path),
                d.kind,
                d.qname
            )?;
            continue;
        }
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
    if ranked.is_empty() && theirs == 0 {
        writeln!(
            out,
            "no other line calls or uses {word} in what was searched"
        )?;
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
        let mark = ["exact", "by-name", "by-name use", "by-name mention"][*rank as usize];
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
        let repos: BTreeSet<&str> = ranked[shown..]
            .iter()
            .map(|(_, c)| c.repo.as_str())
            .filter(|r| !r.is_empty())
            .collect();
        let within = match repos.into_iter().collect::<Vec<_>>().join(", ") {
            names if names.is_empty() => names,
            names => format!(" in {names}"),
        };
        writeln!(
            out,
            "left out: {} more callers{within} (--all prints them)",
            ranked.len() - shown
        )?;
    }
    // Under --no-refresh the files shown may have moved on: their lines are current, their marks are not.
    let moved: BTreeSet<String> = ranked
        .iter()
        .take(shown)
        .filter(|(_, c)| changed(store, &c.repo, &c.path))
        .map(|(_, c)| place(&c.repo, &c.path))
        .collect();
    if !moved.is_empty() {
        let names: Vec<&str> = moved.iter().map(String::as_str).collect();
        writeln!(
            out,
            "changed after they were indexed, so exact/by-name may be old; run a refresh: {}",
            names.join(", ")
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
        let skipped = match theirs {
            0 => String::new(),
            n => format!("; {n} lines naming it there are not listed"),
        };
        writeln!(
            out,
            "{word} is also defined in {}: --repo NAME answers for one{skipped}",
            names.join(", ")
        )?;
    }
    let what = "git-tracked and new text files, comments not counted";
    match &repo {
        Some(one) => writeln!(
            out,
            "searched: {one} only ({what}); other repos were not: drop --repo"
        )?,
        None => {
            let copies = store.roots.iter().filter(|r| !visible(&r.name)).count();
            let among = match searched {
                1 => String::new(),
                n => format!("{n} repos, "),
            };
            let also = match copies {
                0 => String::new(),
                n => format!(", {n} worktree copies"),
            };
            writeln!(
                out,
                "searched: {among}{what}; not searched: ignored files{also}"
            )?;
        }
    }
    if !unread.is_empty() {
        writeln!(out, "could not be read: {}", unread.join(", "))?;
    }
    Ok(out)
}
