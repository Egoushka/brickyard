//! The first answer of `map`: the whole map while it fits one page, else folders with their file and part counts
//! and the command for the rest. `map --all` and `--json` write everything as it is made; MCP `page` returns one
//! page of it. None of them holds the whole listing: on 2,000 files it was 140 MB.

use crate::budget::PAGE;
use crate::store::Store;
use anyhow::Result;
use std::collections::BTreeMap;
use std::fmt::Write;
use std::io;

/// Room left for the closing lines that say what was not printed.
const TAIL: usize = 300;

/// Takes what fits and then fails, which stops whatever is writing.
struct Capped {
    kept: Vec<u8>,
    full: bool,
}

impl io::Write for Capped {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let room = PAGE - self.kept.len();
        if buf.len() > room {
            self.full = true;
            self.kept.extend_from_slice(&buf[..room]);
            return Err(io::Error::other("one page is full"));
        }
        self.kept.extend_from_slice(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// `map`: the whole map while it fits, else folders with their file and part counts, one level below the target.
pub fn map(store: &Store, target: Option<&str>) -> Result<String> {
    let mut first = Capped {
        kept: Vec::new(),
        full: false,
    };
    let written = crate::graph::map_to(store, target, &mut first);
    if !first.full {
        written?;
        return Ok(String::from_utf8(first.kept)?);
    }
    let one_file = match target {
        Some(t) => crate::lookup::files_named(store, t)?.len() == 1,
        None => false,
    };
    match crate::graph::map_scope(store, target) {
        Some((repos, prefix)) if !one_file => folders(store, &repos, &prefix),
        _ => Ok(clipped(&first.kept, target)),
    }
}

/// The lines that fit, for a map that has no folders to summarise (one file, or a long list of repos).
fn clipped(start: &[u8], target: Option<&str>) -> String {
    let fits = &start[..start.len().min(PAGE - TAIL)];
    let end = fits.iter().rposition(|&b| b == b'\n').map_or(0, |i| i + 1);
    let mut out = String::from_utf8_lossy(&fits[..end]).into_owned();
    let at = target.map(|t| format!(" {}", crate::budget::quoted(t)));
    let _ = writeln!(
        out,
        "cut here: `brickyard map{} --all` (MCP `page`) has the rest",
        at.unwrap_or_default()
    );
    out
}

/// Page `page` (from 1) of the whole listing, cut between lines. Work stops when the next page begins.
pub fn map_page(store: &Store, target: Option<&str>, page: usize) -> Result<String> {
    let mut pager = Pager {
        wanted: page.max(1),
        at: 1,
        used: 0,
        line: Vec::new(),
        kept: Vec::new(),
        more: false,
    };
    let written = crate::graph::map_to(store, target, &mut pager);
    if !pager.more {
        written?;
        pager.place();
    }
    let Pager {
        wanted,
        at,
        kept,
        more,
        ..
    } = pager;
    let mut out = String::from_utf8_lossy(&kept).into_owned();
    if more {
        let _ = writeln!(out, "page {wanted}; more follows: page {}", wanted + 1);
    } else if wanted > at {
        let _ = writeln!(
            out,
            "page {wanted}: there is no such page, the last is {at}"
        );
    } else if wanted > 1 {
        let _ = writeln!(out, "page {wanted}, the last");
    }
    Ok(out)
}

struct Pager {
    wanted: usize,
    at: usize,
    used: usize,
    line: Vec<u8>,
    kept: Vec<u8>,
    more: bool,
}

impl Pager {
    /// Puts the finished line on its page.
    fn place(&mut self) {
        if self.line.is_empty() {
            return;
        }
        if self.used > 0 && self.used + self.line.len() > PAGE - TAIL {
            self.at += 1;
            self.used = 0;
        }
        self.used += self.line.len();
        if self.at == self.wanted {
            self.kept.extend_from_slice(&self.line);
        }
        self.line.clear();
    }
}

impl io::Write for Pager {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        for part in buf.split_inclusive(|&b| b == b'\n') {
            self.line.extend_from_slice(part);
            if part.ends_with(b"\n") {
                self.place();
                if self.at > self.wanted {
                    self.more = true;
                    return Err(io::Error::other("the page is complete"));
                }
            }
        }
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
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
        if out.len() >= PAGE - TAIL * 2 {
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
        "deeper: `brickyard map {at}` opens a folder or file listed here; `brickyard map --all` (MCP `page`) prints every module, unit and edge"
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
        if out.len() + row.len() > PAGE - TAIL {
            break;
        }
        out.push_str(&row);
        shown += 1;
    }
    if shown < total {
        let _ = writeln!(out, "  +{} more folders and files", total - shown);
    }
}
