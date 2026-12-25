//! Literal text in the current content of every indexed file: what a chain of greps does, answered with the
//! enclosing part. Every file is read, so a match inside a longer word or outside any part cannot be missed.

use crate::lookup::{inside_root, place};
use crate::parse::{self, Lang};
use crate::query;
use crate::store::{Store, base_repo, could_not_read};
use anyhow::{Result, bail};
use rayon::prelude::*;
use std::collections::{BTreeMap, HashSet};
use std::fmt::Write;
use std::path::{Path, PathBuf};

#[derive(Default)]
pub struct Search {
    /// Alternatives: a line holding any of them matches.
    pub literals: Vec<String>,
    pub repo: Option<String>,
    /// A file, a directory or a file name.
    pub path: Option<String>,
    pub ignore_case: bool,
    /// Print every match.
    pub all: bool,
}

struct Line {
    number: usize,
    text: String,
    /// Which literals it holds, and the byte where the first of them starts.
    holds: Vec<usize>,
    at: usize,
    /// (start, end, `kind qname`) of the innermost part around it.
    part: Option<(usize, usize, String)>,
}

struct Matched {
    repo: String,
    path: String,
    test: bool,
    lines: Vec<Line>,
}

/// Every indexed file as (repo, path): source, package manifests and design files.
pub(crate) fn indexed_files(store: &Store) -> Result<Vec<(String, String)>> {
    let mut st = store.conn.prepare(
        "SELECT repo, path FROM files UNION SELECT repo, path FROM manifests
         UNION SELECT repo, path FROM design_files ORDER BY 1, 2",
    )?;
    let rows = st.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

fn matching(path: &Path, needles: &[String], ignore_case: bool) -> std::io::Result<Vec<Line>> {
    let bytes = match std::fs::read(path) {
        Ok(bytes) => bytes,
        // Indexed and since removed: nothing in it to miss.
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(e),
    };
    let content = String::from_utf8_lossy(&bytes);
    let fold = |s: &str| {
        if ignore_case {
            s.to_lowercase()
        } else {
            s.to_string()
        }
    };
    let whole = fold(&content);
    if !needles.iter().any(|n| whole.contains(n.as_str())) {
        return Ok(Vec::new());
    }
    Ok(content
        .lines()
        .enumerate()
        .filter_map(|(i, text)| {
            let folded = fold(text);
            let found: Vec<(usize, usize)> = needles
                .iter()
                .enumerate()
                .filter_map(|(k, n)| Some((k, folded.find(n.as_str())?)))
                .collect();
            let at = found.iter().map(|f| f.1).min()?;
            Some(Line {
                number: i + 1,
                text: text.to_string(),
                holds: found.iter().map(|f| f.0).collect(),
                at,
                part: None,
            })
        })
        .collect())
}

fn attribute(path: &Path, lines: &mut [Line]) {
    let Some(lang) = path.to_str().and_then(Lang::from_path) else {
        return;
    };
    let Ok(src) = std::fs::read(path) else {
        return;
    };
    let parts = parse::parse_file(lang, &src).parts;
    for line in lines {
        line.part = parts
            .iter()
            .filter(|p| p.start_line <= line.number && line.number <= p.end_line)
            .min_by_key(|p| (p.end_line - p.start_line, usize::MAX - p.start_byte))
            .map(|p| (p.start_line, p.end_line, format!("{} {}", p.kind, p.qname)));
    }
}

/// The part of a long line around the match, `width` characters of it.
pub(crate) fn window(text: &str, at: usize, width: usize) -> String {
    let text = text.trim_end();
    let indent = text.len() - text.trim_start().len();
    let text = text.trim_start();
    let total = text.chars().count();
    if total <= width {
        return text.to_string();
    }
    let at = at.saturating_sub(indent).min(text.len());
    let at = text.char_indices().take_while(|(i, _)| *i < at).count();
    let from = at.saturating_sub(width / 2).min(total - width);
    let cut: String = text.chars().skip(from).take(width).collect();
    let lead = if from > 0 { "…" } else { "" };
    let tail = if from + width < total { "…" } else { "" };
    format!("{lead}{cut}{tail}")
}

/// Line width past which a line is windowed: the outlier fence (Q3 + 1.5 IQR) of the lengths printed, so only
/// minified or generated text is cut, and never below `floor`.
pub(crate) fn width<'a>(lines: impl Iterator<Item = &'a str>, floor: usize) -> usize {
    let mut lengths: Vec<usize> = lines.map(|l| l.trim().chars().count()).collect();
    lengths.sort_unstable();
    let n = lengths.len();
    if n == 0 {
        return floor;
    }
    let (low, high) = (lengths[n / 4], lengths[n * 3 / 4]);
    (high + (high - low) * 3 / 2).max(floor)
}

/// The repo and path prefix (or end) `--path` names.
fn path_filter(store: &Store, path: &str) -> (Option<String>, String) {
    match inside_root(store, Path::new(path)) {
        Some((repo, rel)) => (Some(repo), rel),
        None => (
            None,
            path.trim_start_matches("./")
                .trim_end_matches('/')
                .to_string(),
        ),
    }
}

fn path_matches(path: &str, wanted: &str) -> bool {
    wanted.is_empty()
        || path == wanted
        || path.starts_with(&format!("{wanted}/"))
        || path.ends_with(&format!("/{wanted}"))
}

/// `here` is the caller's directory: its repo is reported first and alone when it has a match.
pub fn search(store: &Store, q: &Search, here: Option<&Path>) -> Result<String> {
    if q.literals.iter().all(|l| l.is_empty()) {
        bail!("give at least one literal to search for");
    }
    let needles: Vec<String> = q
        .literals
        .iter()
        .filter(|l| !l.is_empty())
        .map(|l| {
            if q.ignore_case {
                l.to_lowercase()
            } else {
                l.clone()
            }
        })
        .collect();
    let mine = here
        .and_then(|d| store.repo_at(d))
        .filter(|r| !r.is_empty())
        .map(str::to_string);
    let standing = here
        .and_then(|d| inside_root(store, d))
        .map(|(repo, _)| repo);
    let mut files = indexed_files(store)?;
    if let Some(repo) = &q.repo {
        if !store.roots.iter().any(|r| &r.name == repo) {
            let names: Vec<&str> = store.roots.iter().map(|r| r.name.as_str()).collect();
            bail!("no repo {repo}; repos: {}", names.join(", "));
        }
        files.retain(|(r, _)| r == repo);
    } else {
        files.retain(|(r, _)| !r.contains('@') || standing.as_deref() == Some(r.as_str()));
    }
    if let Some(path) = &q.path {
        let (repo, wanted) = path_filter(store, path);
        files.retain(|(r, p)| repo.as_ref().is_none_or(|x| x == r) && path_matches(p, &wanted));
    }
    let searched = files.len();
    // The store's connection cannot cross threads, so paths are resolved first.
    let files: Vec<(String, String, PathBuf)> = files
        .into_iter()
        .map(|(repo, path)| {
            let full = store.abs(&repo, &path);
            (repo, path, full)
        })
        .collect();
    // What the refresh was refused, inside the paths asked for.
    let asked = q.path.as_deref().map(|p| path_filter(store, p));
    let mut unread: Vec<(String, String)> = store
        .refused
        .iter()
        .filter(|(r, _)| match &q.repo {
            Some(wanted) => r == wanted,
            None => !r.contains('@') || standing.as_deref() == Some(r.as_str()),
        })
        .filter(|(r, p)| {
            asked.as_ref().is_none_or(|(repo, wanted)| {
                repo.as_ref().is_none_or(|x| x == r)
                    && (p.is_empty()
                        || path_matches(p, wanted)
                        || wanted.starts_with(&format!("{p}/")))
            })
        })
        .cloned()
        .collect();
    let read: Vec<(String, String, std::io::Result<Vec<Line>>)> = files
        .into_par_iter()
        .map(|(repo, path, full)| {
            let lines = matching(&full, &needles, q.ignore_case);
            (repo, path, lines)
        })
        .collect();
    let mut found: Vec<Matched> = Vec::new();
    let mut searched = searched;
    for (repo, path, lines) in read {
        match lines {
            Err(_) => {
                searched -= 1;
                unread.push((repo, path));
            }
            Ok(lines) if !lines.is_empty() => found.push(Matched {
                test: crate::graph::is_test(&path, "", ""),
                repo,
                path,
                lines,
            }),
            Ok(_) => {}
        }
    }
    let missed = could_not_read(unread.iter().map(|(r, p)| (r.as_str(), p.as_str())));

    let mut out = String::new();
    let mut elsewhere: BTreeMap<String, usize> = BTreeMap::new();
    if q.repo.is_none()
        && q.path.is_none()
        && let Some(mine) = &mine
    {
        let local = |f: &Matched| base_repo(&f.repo) == mine;
        if found.iter().any(local) {
            for f in found.iter().filter(|f| !local(f)) {
                *elsewhere.entry(f.repo.clone()).or_default() += f.lines.len();
            }
            found.retain(local);
        } else if !found.is_empty() {
            let part = match unread.iter().any(|(r, _)| base_repo(r) == mine) {
                true => "'s readable files",
                false => "",
            };
            writeln!(out, "no match in {mine}{part}; matches in other repos:")?;
        }
    }
    let quoted: Vec<String> = q.literals.iter().map(|l| format!("{l:?}")).collect();
    let quoted = quoted.join(", ");
    if found.is_empty() {
        writeln!(
            out,
            "no match for {quoted} in {searched} indexed files (source, package manifests, design files). Each argument is one literal: pass alternatives as separate arguments."
        )?;
        out.push_str(&missed);
        return Ok(out);
    }
    found.sort_by_cached_key(|f| {
        let distinct: HashSet<usize> = f.lines.iter().flat_map(|l| l.holds.clone()).collect();
        (
            f.test,
            usize::MAX - distinct.len(),
            f.repo.clone(),
            f.path.clone(),
        )
    });

    let depth = query::depth(store)?;
    let budget = if q.all { usize::MAX } else { depth };
    let total: usize = found.iter().map(|f| f.lines.len()).sum();
    // Each literal has its own budget, so a common one cannot crowd out a rare one.
    let mut used = vec![0usize; needles.len()];
    let (mut cut_lines, mut cut_files) = (0, 0);
    for f in &mut found {
        let before = f.lines.len();
        f.lines.retain(|l| {
            let keep = l.holds.iter().any(|&k| used[k] < budget);
            if keep {
                for &k in &l.holds {
                    used[k] += 1;
                }
            }
            keep
        });
        cut_lines += before - f.lines.len();
        cut_files += usize::from(f.lines.is_empty());
    }
    found.retain(|f| !f.lines.is_empty());
    for f in &mut found {
        attribute(&store.abs(&f.repo, &f.path), &mut f.lines);
    }
    let width = if q.all {
        usize::MAX
    } else {
        width(
            found
                .iter()
                .flat_map(|f| f.lines.iter().map(|l| l.text.as_str())),
            depth,
        )
    };
    writeln!(out, "{total} matching lines for {quoted}")?;
    for f in &found {
        writeln!(out, "{}", place(&f.repo, &f.path))?;
        let mut current = None;
        for line in &f.lines {
            if current.as_ref() != Some(&line.part) {
                match &line.part {
                    Some((start, end, name)) => writeln!(out, "  {start}-{end} {name}")?,
                    None => writeln!(out, "  outside parts")?,
                }
                current = Some(line.part.clone());
            }
            writeln!(
                out,
                "    {}: {}",
                line.number,
                window(&line.text, line.at, width)
            )?;
        }
    }
    if cut_lines > 0 {
        writeln!(
            out,
            "left out: {cut_lines} matching lines ({cut_files} more files); --all prints them, --repo or --path narrows"
        )?;
    }
    if !elsewhere.is_empty() {
        let n: usize = elsewhere.values().sum();
        let names: Vec<&str> = elsewhere.keys().map(String::as_str).collect();
        writeln!(
            out,
            "also {n} matching lines in other repos ({}): --repo NAME shows them",
            names.join(", ")
        )?;
    }
    out.push_str(&missed);
    Ok(out)
}
