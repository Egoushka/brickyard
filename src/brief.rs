//! The first answer of `map`: folders with their file and part counts, and the command for the rest. A map that
//! fits is printed whole; `--all` (MCP `all`) and `--json` keep everything.

use crate::store::Store;
use anyhow::Result;
use std::collections::BTreeMap;
use std::fmt::Write;

/// Characters a first answer holds. On two public repos of 82 and 254 files `map` printed 344,569 and 1,335,712
/// characters. 10,000 is the target for a first answer: what a person or an agent reads before choosing where to
/// look.
pub const FIRST: usize = 10_000;

/// Room left for the closing lines that say what was not printed.
const TAIL: usize = 300;

/// `map`: the whole map while it fits, else folders with their file and part counts, one level below the target.
pub fn map(store: &Store, target: Option<&str>, all: bool) -> Result<String> {
    let full = crate::graph::map(store, target)?;
    if all || full.len() <= FIRST {
        return Ok(full);
    }
    let one_file = match target {
        Some(t) => crate::lookup::files_named(store, t)?.len() == 1,
        None => false,
    };
    match crate::graph::map_scope(store, target) {
        Some((repos, prefix)) if !one_file => folders(store, &repos, &prefix),
        _ => Ok(clipped(&full, target)),
    }
}

/// The lines that fit, for a map that has no folders to summarise (one file, or a long list of repos).
fn clipped(full: &str, target: Option<&str>) -> String {
    let mut out = String::new();
    let mut lines = full.split_inclusive('\n');
    let mut left = 0;
    for line in lines.by_ref() {
        if out.len() + line.len() > FIRST - TAIL {
            left = 1;
            break;
        }
        out.push_str(line);
    }
    left += lines.count();
    let at = target.map(|t| format!(" {}", crate::budget::quoted(t)));
    let _ = writeln!(
        out,
        "not printed: {left} lines. `brickyard map{} --all` (MCP `all`) prints everything",
        at.unwrap_or_default()
    );
    out
}

#[derive(Default)]
struct Size {
    files: usize,
    parts: usize,
}

fn folders(store: &Store, repos: &[String], prefix: &str) -> Result<String> {
    let mut out = String::new();
    let mut skipped = 0;
    for repo in repos {
        let mut st = store.conn.prepare(
            "SELECT f.path, count(p.id) FROM files f JOIN parts p ON p.file_id = f.id
             WHERE f.repo = ?1 GROUP BY f.id ORDER BY f.path",
        )?;
        let mut files = Vec::new();
        for row in st.query_map([repo], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)? as usize))
        })? {
            let (path, parts) = row?;
            let inside =
                prefix.is_empty() || path == prefix || path.starts_with(&format!("{prefix}/"));
            if inside {
                files.push((path, parts));
            }
        }
        if files.is_empty() {
            continue;
        }
        if out.len() >= FIRST - TAIL * 2 {
            skipped += 1;
            continue;
        }
        let modules: i64 = store.conn.query_row(
            "SELECT count(*) FROM modules WHERE repo = ?1",
            [repo],
            |r| r.get(0),
        )?;
        let parts: usize = files.iter().map(|f| f.1).sum();
        let name = if repo.is_empty() {
            String::new()
        } else {
            format!("repo {repo}: ")
        };
        let _ = writeln!(
            out,
            "{name}files {}, parts {parts}, modules {modules}",
            files.len()
        );
        level(&files, prefix, &mut out);
    }
    if skipped > 0 {
        let _ = writeln!(out, "not printed: {skipped} repos; `map REPO` opens one");
    }
    let at = if repos.iter().any(|r| !r.is_empty()) {
        "REPO:PATH"
    } else {
        "PATH"
    };
    let _ = writeln!(
        out,
        "deeper: `brickyard map {at}` opens a folder or file listed here; `brickyard map --all` (MCP `all`) prints every module, unit and edge"
    );
    Ok(out)
}

/// The folders and files directly under `prefix`, most parts first. A chain of folders that holds nothing else is
/// followed, so the first level shown is the first one with a choice in it.
fn level(files: &[(String, usize)], prefix: &str, out: &mut String) {
    let mut base = if prefix.is_empty() {
        String::new()
    } else {
        format!("{prefix}/")
    };
    let (dirs, mut here) = loop {
        let mut dirs: BTreeMap<&str, Size> = BTreeMap::new();
        let mut here: Vec<(&str, usize)> = Vec::new();
        for (path, parts) in files {
            let rest = path.strip_prefix(&base).unwrap_or(path);
            match rest.split_once('/') {
                Some((dir, _)) => {
                    let size = dirs.entry(dir).or_default();
                    size.files += 1;
                    size.parts += parts;
                }
                None => here.push((path.as_str(), *parts)),
            }
        }
        let only = dirs.keys().next().map(|d| d.to_string());
        match only {
            Some(only) if dirs.len() == 1 && here.is_empty() => {
                base = format!("{base}{only}/");
            }
            _ => break (dirs, here),
        }
    };
    let mut dirs: Vec<_> = dirs.into_iter().collect();
    dirs.sort_by_key(|(name, size)| (usize::MAX - size.parts, *name));
    here.sort_by_key(|(path, parts)| (usize::MAX - *parts, *path));
    let rows = dirs
        .iter()
        .map(|(dir, s)| format!("  {base}{dir}/  files {}, parts {}\n", s.files, s.parts))
        .chain(
            here.iter()
                .map(|(path, parts)| format!("  {path}  parts {parts}\n")),
        );
    let total = dirs.len() + here.len();
    let mut shown = 0;
    for row in rows {
        if out.len() + row.len() > FIRST - TAIL {
            break;
        }
        out.push_str(&row);
        shown += 1;
    }
    if shown < total {
        let _ = writeln!(out, "  +{} more folders and files", total - shown);
    }
}
