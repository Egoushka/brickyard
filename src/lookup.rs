//! Questions that otherwise take a chain of searches and ranged reads: what a file holds, and what `show` is
//! asked for.

use crate::parse::{self, Lang};
use crate::query::{self, Shown};
use crate::store::{Store, could_not_read};
use anyhow::{Context, Result, bail};
use std::borrow::Cow;
use std::fmt::Write;
use std::path::Path;

/// Every indexed source file as (repo, path).
fn source_files(store: &Store) -> Result<Vec<(String, String)>> {
    let mut st = store
        .conn
        .prepare("SELECT repo, path FROM files ORDER BY repo, path")?;
    let rows = st.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

/// The root that holds an existing file or directory, and the path inside it.
pub(crate) fn inside_root(store: &Store, path: &Path) -> Option<(String, String)> {
    let path = path.canonicalize().ok()?;
    store
        .roots
        .iter()
        .filter_map(|r| {
            let root = r.path.canonicalize().ok()?;
            let rel = path.strip_prefix(&root).ok()?;
            let rel = rel.to_string_lossy().replace('\\', "/");
            Some((root.components().count(), r.name.clone(), rel))
        })
        .max_by_key(|(depth, ..)| *depth)
        .map(|(_, repo, rel)| (repo, rel))
}

/// Indexed source files a target names: `[repo:]path`, where the path is absolute, relative to the current
/// directory, repo-relative or the end of one. A worktree's copy answers only when named or when nothing else does.
pub fn files_named(store: &Store, at: &str) -> Result<Vec<(String, String)>> {
    if Lang::from_path(at).is_none() {
        return Ok(Vec::new());
    }
    let (repo, path) = query::split_repo(store, at);
    let all = source_files(store)?;
    if repo.is_none()
        && let Some(found) = inside_root(store, Path::new(path))
        && all.contains(&found)
    {
        return Ok(vec![found]);
    }
    let path = path.trim_start_matches("./");
    let tail = format!("/{path}");
    let pick = |exact: bool| -> Vec<(String, String)> {
        all.iter()
            .filter(|(r, _)| repo.as_ref().is_none_or(|x| x == r))
            .filter(|(_, p)| if exact { p == path } else { p.ends_with(&tail) })
            .cloned()
            .collect()
    };
    let mut hits = pick(true);
    if hits.is_empty() {
        hits = pick(false);
    }
    if repo.is_none() && hits.iter().any(|(r, _)| !r.contains('@')) {
        hits.retain(|(r, _)| !r.contains('@'));
    }
    Ok(hits)
}

pub(crate) fn place(repo: &str, path: &str) -> String {
    if repo.is_empty() {
        path.to_string()
    } else {
        format!("{repo}:{path}")
    }
}

/// A file's parts and constants in source order, nested ones indented: what a reader pages through a file to learn.
pub fn outline(store: &Store, repo: &str, path: &str) -> Result<String> {
    let lang = Lang::from_path(path).with_context(|| format!("no parser for {path}"))?;
    let src = std::fs::read(store.abs(repo, path))
        .with_context(|| format!("read {}", place(repo, path)))?;
    let parsed = parse::parse_file(lang, &src);
    let lines: Vec<&[u8]> = src.split(|&b| b == b'\n').collect();
    let constants = parse::constants(lang, &src);
    // (start byte, end byte, first line, last line, text, holds others)
    let mut rows: Vec<(usize, usize, usize, usize, Cow<str>, bool)> = parsed
        .parts
        .iter()
        .map(|p| {
            // A function held by a variable has only the name for a signature; its first line has the arguments.
            let sig = match lines.get(p.start_line - 1) {
                Some(line) if p.sig == p.name => {
                    Cow::Owned(String::from_utf8_lossy(line).trim().to_string())
                }
                _ => Cow::Borrowed(p.sig.as_str()),
            };
            (
                p.start_byte,
                p.end_byte,
                p.start_line,
                p.end_line,
                sig,
                true,
            )
        })
        .chain(constants.iter().map(|c| {
            let text = Cow::Borrowed(c.text.as_str());
            (
                c.start_byte,
                c.end_byte,
                c.start_line,
                c.end_line,
                text,
                false,
            )
        }))
        .collect();
    rows.sort_by_key(|r| (r.0, std::cmp::Reverse(r.1)));
    let mut out = format!(
        "{}  lines {}, parts {}, constants {}\n",
        place(repo, path),
        String::from_utf8_lossy(&src).lines().count(),
        parsed.parts.len(),
        constants.len()
    );
    let mut open: Vec<usize> = Vec::new();
    for (start, end, first, last, text, holds) in rows {
        while open.last().is_some_and(|&e| start >= e) {
            open.pop();
        }
        let indent = "  ".repeat(open.len() + 1);
        writeln!(out, "{indent}{first}-{last} {text}")?;
        if holds {
            open.push(end);
        }
    }
    Ok(out)
}

fn several_files(at: &str, files: &[(String, String)]) -> String {
    let mut out = format!("{} files match {at}; name one in full\n", files.len());
    for (repo, path) in files {
        out.push_str(&format!("  {}\n", place(repo, path)));
    }
    out
}

/// `path:line` with the path written any of the ways a file target may be, as the index writes it.
fn indexed_line(store: &Store, at: &str) -> Result<String> {
    let Some((path, line)) = at.rsplit_once(':') else {
        return Ok(at.to_string());
    };
    if line.parse::<usize>().is_err() {
        return Ok(at.to_string());
    }
    Ok(match files_named(store, path)?.as_slice() {
        [(repo, path)] => format!("{}:{line}", place(repo, path)),
        _ => at.to_string(),
    })
}

/// `show` for one or more targets: a file's outline, or the source of a part.
pub fn show(store: &Store, targets: &[String], findings: bool) -> Result<String> {
    let mut answers = Vec::new();
    for at in targets {
        answers.push(match files_named(store, at)?.as_slice() {
            [] => {
                let mut answer = query::show_with(store, &indexed_line(store, at)?, findings)?;
                // A miss is not "no such part" while something could not be looked in.
                if answer.starts_with("no part at ") {
                    answer.push_str(&unread(store));
                }
                answer
            }
            [(repo, path)] => outline(store, repo, path)?,
            many => several_files(at, many),
        });
    }
    Ok(answers.join("\n"))
}

fn unread(store: &Store) -> String {
    could_not_read(store.refused.iter().map(|(r, p)| (r.as_str(), p.as_str())))
}

/// `show` as data. A file target lists its parts, without source.
pub fn show_parts(store: &Store, targets: &[String]) -> Result<Vec<Shown>> {
    let mut all = Vec::new();
    for at in targets {
        let files = files_named(store, at)?;
        if files.is_empty() {
            let hits = query::show_parts(store, &indexed_line(store, at)?)?;
            if hits.is_empty() && !store.refused.is_empty() {
                bail!("no part at {at}; {}", unread(store).trim_end());
            }
            all.extend(hits);
        }
        for (repo, path) in files {
            let mut hits: Vec<_> = query::repo_hits(store, &repo)?
                .into_values()
                .filter(|h| h.path == path)
                .collect();
            hits.sort_by_key(|h| (h.start_line, h.end_line));
            all.extend(hits.into_iter().map(|part| Shown {
                part,
                stale: false,
                source: None,
                open_findings: Vec::new(),
            }));
        }
    }
    Ok(all)
}
