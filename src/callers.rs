//! Who calls or uses a name, and what imports a module: the question behind grepping for `name(` and `import`.

use crate::fresh::Answer;
use crate::lookup::place;
use crate::parse::{self, Lang};
use crate::store::{Root, Store, base_repo, could_not_read, hidden};
use crate::{budget, git, graph, query, text};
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
        Some(Lang::Added(def)) => def.comments.iter().any(|m| line.starts_with(m.as_str())),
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
) -> std::io::Result<Vec<Caller>> {
    let bytes = match std::fs::read(&source.full) {
        Ok(bytes) => bytes,
        // Gone since it was listed: nothing in it to miss.
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(e),
    };
    let content = String::from_utf8_lossy(&bytes);
    if text::binary(&bytes) || !content.contains(word) {
        return Ok(Vec::new());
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
    let mut found: Vec<Caller> = found.into_values().collect();
    if text::secret_at(&source.full, &source.path) {
        for c in &mut found {
            (c.text, c.at) = (text::WITHHELD.into(), 0);
        }
    }
    Ok(found)
}

/// Every text file of a root that holds the word, indexed or not, and the paths in it that could not be read.
fn holders(root: &Root, left_out: &[PathBuf], word: &str) -> (Vec<Source>, Vec<String>) {
    // An empty path names the root itself.
    let whole = || (Vec::new(), vec![String::new()]);
    if !root.path.is_dir() {
        return whole();
    }
    let own = |rel: &str| {
        let full = root.path.join(rel);
        !left_out.iter().any(|d| full.starts_with(d))
    };
    let literal = [word.to_string()];
    let listed = git::checkout(&root.path)
        .then(|| git::holding(&root.path, &literal, false, None))
        .flatten();
    let (files, mut unread) = match listed {
        Some((mut files, refused)) => {
            // A new dot file git does not ignore may hold a secret nobody meant to show; a tracked one is code.
            if files.iter().any(|f| hidden(f)) {
                let Some(tracked) = git::tracked(&root.path) else {
                    return whole();
                };
                let tracked: HashSet<String> = tracked.into_iter().collect();
                files.retain(|f| !hidden(f) || tracked.contains(f) || text::secret(f));
            }
            (files, refused)
        }
        None => walked(&root.path),
    };
    unread.retain(|rel| own(rel));
    let sources = files
        .into_iter()
        .filter(|rel| own(rel))
        .map(|rel| Source {
            full: root.path.join(&rel),
            repo: root.name.clone(),
            path: rel,
        })
        .collect();
    (sources, unread)
}

/// Without git: the text files under a root, and the paths refused while looking.
fn walked(root: &Path) -> (Vec<String>, Vec<String>) {
    let (listed, mut unread) = text::walked(root);
    let mut files = Vec::new();
    for rel in listed {
        match std::fs::read(root.join(&rel)) {
            Ok(bytes) if !bytes.contains(&0) => files.push(rel),
            Ok(_) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(_) => unread.push(rel),
        }
    }
    (files, unread)
}

/// Whether the file is no longer what was indexed, so that line numbers taken from the index are off.
fn changed(store: &Store, repo: &str, path: &str) -> bool {
    let indexed: rusqlite::Result<String> = store.conn.query_row(
        "SELECT hash FROM files WHERE repo = ?1 AND path = ?2",
        [repo, path],
        |r| r.get(0),
    );
    indexed.is_ok_and(|indexed| {
        match std::fs::read(store.abs(repo, path)) {
            Ok(src) => blake3::hash(&src).to_hex()[..32] != indexed,
            // A file that cannot be read is named as such, not as changed.
            Err(e) => e.kind() == std::io::ErrorKind::NotFound,
        }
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

const MARKS: [&str; 4] = ["exact", "by-name", "by-name use", "by-name mention"];

fn line(rank: u8, c: &Caller, width: usize) -> String {
    let mark = MARKS[rank as usize];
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
    format!(
        "[{mark}{test}] {}:{} {holder}: {}{more}\n",
        place(&c.repo, &c.path),
        c.line,
        text::window(&c.text, c.at, width)
    )
}

/// `here` is the caller's directory: when its repo defines the name, only that repo is answered.
pub fn callers(
    store: &Store,
    name: &str,
    repo: Option<&str>,
    here: Option<&Path>,
    all: bool,
) -> Result<String> {
    Ok(answer(store, name, repo, here, all)?.text)
}

/// `callers`, and what it leaned on in the index.
pub fn answer(
    store: &Store,
    name: &str,
    repo: Option<&str>,
    here: Option<&Path>,
    all: bool,
) -> Result<Answer> {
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
    let read: Vec<(&str, _)> = roots
        .par_iter()
        .map(|(r, left_out)| (r.name.as_str(), holders(r, left_out, &word)))
        .collect();
    let read_roots = read.len();
    let mut unread: Vec<(String, String)> = store
        .refused
        .iter()
        .filter(|(r, _)| visible(r))
        .cloned()
        .collect();
    let mut sources: Vec<Source> = Vec::new();
    for (repo, (held, refused)) in read {
        sources.extend(held);
        unread.extend(refused.into_iter().map(|rel| (repo.to_string(), rel)));
    }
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
    let mentioned: Vec<(&Source, std::io::Result<Vec<Caller>>)> = sources
        .par_iter()
        .map(|s| (s, mentions(s, &word, &declared)))
        .collect();
    let mut found: Vec<Caller> = Vec::new();
    for (source, callers) in mentioned {
        match callers {
            Ok(callers) => found.extend(callers),
            Err(_) => unread.push((source.repo.clone(), source.path.clone())),
        }
    }
    let in_part: HashSet<&str> = unread.iter().map(|(r, _)| r.as_str()).collect();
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
        for e in graph::edges_naming(store, r, &word)? {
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
            !local(&c.repo),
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
    let width = if all {
        usize::MAX
    } else {
        text::width(ranked.iter().map(|(_, c)| c.text.as_str()), depth)
    };
    let lines: Vec<String> = ranked
        .iter()
        .map(|(rank, c)| line(*rank, c, width))
        .collect();
    let mut definitions: Vec<(&str, String)> = Vec::new();
    for d in &defs {
        let at = place(&d.repo, &d.path);
        definitions.push((
            d.repo.as_str(),
            if stale.contains(&(d.repo.as_str(), d.path.as_str())) {
                format!(
                    "defines {at} {} {}: file changed after it was indexed; run a refresh\n",
                    d.kind, d.qname
                )
            } else {
                format!(
                    "defines {at}:{}-{} {} {}\n",
                    d.start_line, d.end_line, d.kind, d.qname
                )
            },
        ));
    }
    // Who imports the module asked for, or the files that define the part.
    let targets: BTreeSet<(&str, &str)> = if defs.is_empty() || module_like {
        mods.iter().map(|(r, p)| (r.as_str(), p.as_str())).collect()
    } else {
        defs.iter()
            .map(|d| (d.repo.as_str(), d.path.as_str()))
            .collect()
    };
    let mut importing: Vec<(&str, String, Vec<&str>)> = Vec::new();
    for (repo, path) in &targets {
        let dir = path.rsplit_once('/').map_or("", |d| d.0);
        let package = (graph::family(path) == "go").then(|| format!("{dir}/"));
        let by: BTreeSet<&str> = imports
            .iter()
            .filter(|(r, _, to)| r == repo && (to == path || Some(to) == package.as_ref()))
            .map(|(_, from, _)| from.as_str())
            .collect();
        let (tests, code): (Vec<&str>, Vec<&str>) =
            by.into_iter().partition(|p| graph::is_test(p, "", ""));
        for (label, list) in [("tests importing", tests), ("imported by", code)] {
            if !list.is_empty() {
                importing.push((repo, format!("{label} {}: ", place(repo, path)), list));
            }
        }
    }
    let whole: usize = definitions.iter().map(|d| d.1.len()).sum::<usize>()
        + importing
            .iter()
            .map(|(_, label, list)| label.len() + list.iter().map(|p| p.len() + 2).sum::<usize>())
            .sum::<usize>()
        + lines.iter().map(String::len).sum::<usize>();
    // A long answer: a quarter for what defines and imports, a quarter for the totals, the rest for lines.
    let cut = !all && whole > budget::ANSWER;
    let quarter = budget::ANSWER / 4;
    let head = if cut { quarter } else { usize::MAX };
    let mut command = format!("callers {}", budget::quoted(name));
    if let Some(one) = &repo {
        let _ = write!(command, " --repo {}", budget::quoted(one));
    }

    let mut out = String::new();
    if defs.is_empty() && mods.is_empty() {
        writeln!(
            out,
            "no indexed part or module is named {name}; uses of {word}:"
        )?;
    }
    let printed = definitions
        .iter()
        .take_while(|(_, text)| {
            let fits = out.len().saturating_add(text.len()) <= head;
            if fits {
                out.push_str(text);
            }
            fits
        })
        .count();
    if printed < definitions.len() {
        let mut names: BTreeSet<&str> = definitions[printed..].iter().map(|d| d.0).collect();
        names.remove("");
        writeln!(
            out,
            "  {} more definitions in {}: `{command} --all` prints them",
            definitions.len() - printed,
            names.into_iter().collect::<Vec<_>>().join(", ")
        )?;
    }
    let mut unnamed = 0;
    let mut importers: Vec<(String, String)> = Vec::new();
    for (repo, label, list) in &importing {
        let mut named = Vec::new();
        let mut used = out.len() + label.len();
        for p in list {
            used = used.saturating_add(p.len() + 2);
            if used > head {
                break;
            }
            named.push(*p);
        }
        if named.is_empty() {
            unnamed += list.len();
            continue;
        }
        let more = match list.len() - named.len() {
            0 => String::new(),
            n => format!(" (+{n}: --all prints them)"),
        };
        writeln!(out, "{label}{}{more}", named.join(", "))?;
        importers.extend(named.iter().map(|p| (repo.to_string(), p.to_string())));
    }
    if unnamed > 0 {
        writeln!(
            out,
            "{unnamed} more importing files: `{command} --all` prints them"
        )?;
    }
    if ranked.is_empty() && theirs == 0 {
        let looked_in = match in_part.is_empty() {
            true => "what was searched",
            false => "the files that could be read",
        };
        writeln!(out, "no other line calls or uses {word} in {looked_in}")?;
    }
    let mut shown = lines.len();
    if cut {
        let mut by_mark = [0usize; 4];
        let mut counts = budget::Counts::new();
        for (rank, c) in &ranked {
            by_mark[*rank as usize] += 1;
            *counts
                .entry(c.repo.clone())
                .or_default()
                .entry(c.path.clone())
                .or_default() += 1;
        }
        let marks: Vec<String> = MARKS
            .iter()
            .zip(by_mark)
            .filter(|(_, n)| *n > 0)
            .map(|(mark, n)| format!("{mark} {n}"))
            .collect();
        writeln!(out, "{} callers: {}", ranked.len(), marks.join(", "))?;
        out.push_str(&budget::totals(&counts, mine, quarter));
        shown = 0;
        for text in &lines {
            // At least one line, however long what came before it.
            if shown > 0 && out.len() + text.len() > budget::ANSWER {
                break;
            }
            out.push_str(text);
            shown += 1;
        }
        let mut left = budget::Counts::new();
        for (_, c) in &ranked[shown..] {
            *left
                .entry(c.repo.clone())
                .or_default()
                .entry(c.path.clone())
                .or_default() += 1;
        }
        if !left.is_empty() {
            out.push_str(&budget::rest(&left, mine, &command, repo.is_none()));
        }
    } else {
        out.extend(lines.iter().map(String::as_str));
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
        Some(one) => {
            let part = match in_part.is_empty() {
                true => "only",
                false => "only, in part",
            };
            writeln!(
                out,
                "searched: {one} {part} ({what}); other repos were not: drop --repo"
            )?
        }
        None => {
            let copies = store.roots.iter().filter(|r| !visible(&r.name)).count();
            let among = match (read_roots.saturating_sub(in_part.len()), in_part.len()) {
                (1, 0) => String::new(),
                (full, 0) => format!("{full} repos, "),
                (full, part) => format!("{full} repos in full and {part} in part, "),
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
    out.push_str(&could_not_read(
        unread.iter().map(|(r, p)| (r.as_str(), p.as_str())),
    ));
    // Marks come from the edges of the definitions and of the files listed; an answer about a module may name
    // nothing but it and the files that import it.
    let used = defs
        .iter()
        .map(|d| (d.repo.clone(), d.path.clone()))
        .chain(ranked.iter().map(|(_, c)| (c.repo.clone(), c.path.clone())))
        .chain(mods.iter().map(|&m| m.clone()))
        .chain(importers)
        .collect();
    Ok(Answer {
        text: out,
        used,
        missed: defs.is_empty() && mods.is_empty(),
    })
}
