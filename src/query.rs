//! Read side: find, show, dups, stats, eval. Output is one line per part to keep agent context small.

use crate::parse::split_words;
use crate::store::Store;
use anyhow::{Context, Result, bail};
use rusqlite::params_from_iter;
use serde::{Deserialize, Serialize};
use std::fmt::Write;

#[derive(Debug, Clone)]
pub struct Hit {
    /// Repo name in a workspace store; empty in a per-root store.
    pub repo: String,
    pub path: String,
    pub start_line: i64,
    pub end_line: i64,
    pub kind: String,
    pub qname: String,
    pub sig: String,
    pub score: f64,
    pub bytes: i64,
}

impl Hit {
    pub fn line(&self) -> String {
        format!(
            "{}:{}-{} {} {}  {}",
            self.place(),
            self.start_line,
            self.end_line,
            self.kind,
            self.qname,
            self.sig
        )
    }

    /// `repo:path` in a workspace store, `path` in a per-root one.
    pub fn place(&self) -> String {
        if self.repo.is_empty() {
            self.path.clone()
        } else {
            format!("{}:{}", self.repo, self.path)
        }
    }
}

#[derive(Debug, Default, Clone)]
pub struct FindOpts {
    pub kind: Option<String>,
    pub lang: Option<String>,
    pub repo: Option<String>,
    pub limit: Option<usize>,
}

// Words that carry no intent in a natural-language query.
const STOP: &[&str] = &[
    "a",
    "an",
    "the",
    "to",
    "of",
    "and",
    "or",
    "in",
    "on",
    "for",
    "from",
    "by",
    "with",
    "is",
    "are",
    "be",
    "it",
    "this",
    "that",
    "which",
    "what",
    "where",
    "how",
    "do",
    "does",
    "we",
    "i",
    "me",
    "my",
    "our",
    "something",
    "thing",
    "code",
    "function",
    "method",
    "there",
    "any",
    "some",
];

fn part_count(store: &Store) -> Result<usize> {
    Ok(store
        .conn
        .query_row("SELECT count(*) FROM parts", [], |r| r.get::<_, i64>(0))? as usize)
}

/// Candidate depth derived from the corpus: ceil(sqrt(parts)).
pub fn depth(store: &Store) -> Result<usize> {
    Ok(((part_count(store)? as f64).sqrt().ceil() as usize).max(1))
}

/// Index of the last item kept: just before the largest relative drop between neighbours,
/// but only when that drop stands out from this list's other drops; a flat list is kept whole.
pub fn largest_drop(values: &[f64]) -> usize {
    let keep_all = values.len().saturating_sub(1);
    if values.len() < 2 {
        return keep_all;
    }
    let ratios: Vec<f64> = values
        .windows(2)
        .map(|w| w[0] / w[1].max(f64::MIN_POSITIVE))
        .collect();
    let (best, top) = ratios
        .iter()
        .copied()
        .enumerate()
        .fold((0, f64::MIN), |b, (i, r)| if r > b.1 { (i, r) } else { b });
    // "Stands out": beyond the median drop by more than the drops' own median absolute deviation.
    let lower_median = |mut v: Vec<f64>| {
        v.sort_by(f64::total_cmp);
        v[(v.len() - 1) / 2]
    };
    let median = lower_median(ratios.clone());
    let mad = lower_median(ratios.iter().map(|r| (r - median).abs()).collect());
    if top - median > mad { best } else { keep_all }
}

/// Ranked candidates before the cut.
pub fn candidates(store: &Store, query: &str, opts: &FindOpts, n: usize) -> Result<Vec<Hit>> {
    let words: Vec<String> = split_words(query)
        .into_iter()
        .filter(|w| !STOP.contains(&w.as_str()))
        .collect();
    if words.is_empty() {
        bail!("no searchable words in {query:?}");
    }
    let fts = words
        .iter()
        .map(|w| format!("\"{w}\"*"))
        .collect::<Vec<_>>()
        .join(" OR ");
    let mut sql = String::from(
        "SELECT f.path, p.start_line, p.end_line, p.kind, p.qname, p.sig,
                -bm25(parts_fts, 10.0, 3.0, 2.0, 1.0) AS s, p.end_byte - p.start_byte, f.repo
         FROM parts_fts JOIN parts p ON p.id = parts_fts.rowid JOIN files f ON f.id = p.file_id
         WHERE parts_fts MATCH ?1",
    );
    let mut args: Vec<String> = vec![fts];
    if let Some(k) = &opts.kind {
        args.push(k.clone());
        write!(sql, " AND p.kind = ?{}", args.len())?;
    }
    if let Some(l) = &opts.lang {
        args.push(l.clone());
        write!(sql, " AND p.lang = ?{}", args.len())?;
    }
    if let Some(r) = &opts.repo {
        args.push(r.clone());
        write!(sql, " AND f.repo = ?{}", args.len())?;
    }
    write!(sql, " ORDER BY s DESC LIMIT {}", n.min(i64::MAX as usize))?;
    let mut st = store.conn.prepare(&sql)?;
    let rows = st.query_map(params_from_iter(args.iter()), |r| {
        Ok(Hit {
            path: r.get(0)?,
            start_line: r.get(1)?,
            end_line: r.get(2)?,
            kind: r.get(3)?,
            qname: r.get(4)?,
            sig: r.get(5)?,
            score: r.get(6)?,
            bytes: r.get(7)?,
            repo: r.get(8)?,
        })
    })?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

pub fn find(store: &Store, query: &str, opts: &FindOpts) -> Result<Vec<Hit>> {
    let n = match opts.limit {
        Some(l) => l,
        None => depth(store)?,
    };
    let mut hits = candidates(store, query, opts, n)?;
    if opts.limit.is_none() && !hits.is_empty() {
        let scores: Vec<f64> = hits.iter().map(|h| h.score).collect();
        hits.truncate(largest_drop(&scores) + 1);
    }
    Ok(hits)
}

pub fn lines(hits: &[Hit]) -> String {
    if hits.is_empty() {
        return "no match\n".into();
    }
    hits.iter().map(|h| h.line() + "\n").collect()
}

/// Source of one part, addressed by `path:line` or by (qualified) name.
pub fn show(store: &Store, at: &str) -> Result<String> {
    let base = "SELECT f.path, p.start_line, p.end_line, p.kind, p.qname, p.sig, 0.0,
                       p.end_byte - p.start_byte, p.start_byte, p.end_byte, f.repo
                FROM parts p JOIN files f ON f.id = p.file_id";
    // `repo:path:line` or `repo:name` names the repo; the prefix counts only when it is a repo of this store.
    let (repo, at) = match at.split_once(':') {
        Some((r, rest)) if !r.is_empty() && store.roots.iter().any(|x| x.name == r) => {
            (Some(r.to_string()), rest)
        }
        _ => (None, at),
    };
    let by_line = at
        .rsplit_once(':')
        .and_then(|(p, l)| l.parse::<i64>().ok().map(|l| (p, l)));
    let mut st;
    let rows: Vec<(Hit, i64, i64)> = {
        let map = |r: &rusqlite::Row| {
            Ok((
                Hit {
                    path: r.get(0)?,
                    start_line: r.get(1)?,
                    end_line: r.get(2)?,
                    kind: r.get(3)?,
                    qname: r.get(4)?,
                    sig: r.get(5)?,
                    score: r.get(6)?,
                    bytes: r.get(7)?,
                    repo: r.get(10)?,
                },
                r.get(8)?,
                r.get(9)?,
            ))
        };
        match by_line {
            Some((path, line)) => {
                st = store.conn.prepare(&format!(
                    "{base} WHERE f.path = :at AND p.start_line <= :line AND p.end_line >= :line
                       AND (:repo IS NULL OR f.repo = :repo)
                     ORDER BY p.end_line - p.start_line LIMIT 1"
                ))?;
                st.query_map(
                    rusqlite::named_params! {":at": path, ":line": line, ":repo": repo},
                    map,
                )?
                .collect::<rusqlite::Result<_>>()?
            }
            None => {
                st = store.conn.prepare(&format!(
                    "{base} WHERE (p.qname = :at OR p.name = :at OR substr(p.qname, -(length(:at) + 1)) = '.' || :at)
                       AND (:repo IS NULL OR f.repo = :repo)
                     ORDER BY f.repo, f.path, p.start_line"
                ))?;
                st.query_map(rusqlite::named_params! {":at": at, ":repo": repo}, map)?
                    .collect::<rusqlite::Result<_>>()?
            }
        }
    };
    match rows.as_slice() {
        [] => Ok(format!("no part at {at}\n")),
        [(h, a, b)] => {
            let src = std::fs::read(store.abs(&h.repo, &h.path))
                .with_context(|| format!("read {}", h.place()))?;
            let indexed: String = store.conn.query_row(
                "SELECT hash FROM files WHERE repo = ?1 AND path = ?2",
                [&h.repo, &h.path],
                |r| r.get(0),
            )?;
            let span = src.get(*a as usize..*b as usize);
            let (true, Some(span)) = (blake3::hash(&src).to_hex()[..32] == indexed, span) else {
                return Ok(format!(
                    "{} changed since the index; refresh and retry\n",
                    h.place()
                ));
            };
            let body = String::from_utf8_lossy(span);
            let mut out = format!("{}:{}-{}\n{}\n", h.place(), h.start_line, h.end_line, body);
            if let Ok(findings) = crate::codex::open_for_path(store, &h.repo, &h.path) {
                crate::codex::append_findings(&mut out, &findings, "codex open findings");
            }
            Ok(out)
        }
        many => Ok(format!(
            "{} parts named {at}; show one by path:line\n{}",
            many.len(),
            many.iter()
                .map(|(h, ..)| h.line() + "\n")
                .collect::<String>()
        )),
    }
}

pub struct DupGroup {
    pub dup_lines: i64,
    pub members: Vec<Hit>,
}

/// Same-shape parts (renamed-identifier clones), most duplicated lines first.
pub fn dups(store: &Store, all: bool) -> Result<Vec<DupGroup>> {
    let mut st = store.conn.prepare(
        "SELECT p.shash, f.path, p.start_line, p.end_line, p.kind, p.qname, p.sig, p.end_byte - p.start_byte, f.repo
         FROM parts p JOIN files f ON f.id = p.file_id
         WHERE p.shash IN (SELECT shash FROM parts GROUP BY shash HAVING count(*) > 1)
         ORDER BY p.shash, f.repo, f.path, p.start_line",
    )?;
    let rows = st.query_map([], |r| {
        Ok((
            r.get::<_, String>(0)?,
            Hit {
                path: r.get(1)?,
                start_line: r.get(2)?,
                end_line: r.get(3)?,
                kind: r.get(4)?,
                qname: r.get(5)?,
                sig: r.get(6)?,
                score: 0.0,
                bytes: r.get(7)?,
                repo: r.get(8)?,
            },
        ))
    })?;
    let mut groups: Vec<DupGroup> = Vec::new();
    let mut last = String::new();
    for row in rows {
        let (shash, hit) = row?;
        if shash != last || groups.is_empty() {
            groups.push(DupGroup {
                dup_lines: 0,
                members: Vec::new(),
            });
            last = shash;
        }
        groups.last_mut().expect("pushed").members.push(hit);
    }
    for g in &mut groups {
        let sizes: Vec<i64> = g
            .members
            .iter()
            .map(|h| h.end_line - h.start_line + 1)
            .collect();
        g.dup_lines = sizes.iter().sum::<i64>() - sizes.iter().max().copied().unwrap_or(0);
    }
    groups.sort_by_key(|g| std::cmp::Reverse(g.dup_lines));
    if !all && !groups.is_empty() {
        let v: Vec<f64> = groups.iter().map(|g| g.dup_lines as f64).collect();
        groups.truncate(largest_drop(&v) + 1);
    }
    Ok(groups)
}

pub fn dup_lines(groups: &[DupGroup]) -> String {
    if groups.is_empty() {
        return "no same-shape parts\n".into();
    }
    let mut out = String::new();
    for g in groups {
        let _ = writeln!(
            out,
            "{} duplicated lines, {} parts",
            g.dup_lines,
            g.members.len()
        );
        for h in &g.members {
            let _ = writeln!(out, "  {}", h.line());
        }
    }
    out
}

pub fn stats(store: &Store) -> Result<String> {
    let files: i64 = store
        .conn
        .query_row("SELECT count(*) FROM files", [], |r| r.get(0))?;
    let mut st = store
        .conn
        .prepare("SELECT lang, count(*) FROM parts GROUP BY lang ORDER BY 2 DESC")?;
    let langs: Vec<String> = st
        .query_map([], |r| {
            Ok(format!(
                "{} {}",
                r.get::<_, String>(0)?,
                r.get::<_, i64>(1)?
            ))
        })?
        .collect::<rusqlite::Result<_>>()?;
    let db_bytes: i64 = store.conn.query_row(
        "SELECT page_count * page_size FROM pragma_page_count(), pragma_page_size()",
        [],
        |r| r.get(0),
    )?;
    Ok(format!(
        "files {files} parts {} ({}) db {} KiB\n",
        part_count(store)?,
        langs.join(", "),
        db_bytes / 1024
    ))
}

#[derive(Deserialize)]
pub struct Labels {
    pub case: Vec<Case>,
}

#[derive(Deserialize)]
pub struct Case {
    pub query: String,
    /// Qualified name (or its last segments) of the part the query should find.
    pub expect: String,
}

#[derive(Serialize, Deserialize, Debug)]
pub struct Recall {
    pub cases: usize,
    /// Expected part inside the largest-drop cut.
    pub recall_cut: f64,
    /// Expected part inside the sqrt(parts) candidate list.
    pub recall_depth: f64,
    #[serde(default)]
    pub misses: Vec<String>,
}

fn matches(h: &Hit, expect: &str) -> bool {
    h.qname == expect || h.qname.ends_with(&format!(".{expect}"))
}

pub fn eval(store: &Store, labels: &Labels) -> Result<Recall> {
    let n = depth(store)?;
    let (mut cut, mut deep) = (0, 0);
    let mut misses = Vec::new();
    for c in &labels.case {
        let opts = FindOpts::default();
        if find(store, &c.query, &opts)?
            .iter()
            .any(|h| matches(h, &c.expect))
        {
            cut += 1;
        }
        if candidates(store, &c.query, &opts, n)?
            .iter()
            .any(|h| matches(h, &c.expect))
        {
            deep += 1;
        } else {
            misses.push(c.expect.clone());
        }
    }
    let total = labels.case.len().max(1) as f64;
    Ok(Recall {
        cases: labels.case.len(),
        recall_cut: cut as f64 / total,
        recall_depth: deep as f64 / total,
        misses,
    })
}

#[cfg(test)]
mod tests {
    use super::largest_drop;

    #[test]
    fn cut_lands_before_the_biggest_relative_drop() {
        assert_eq!(largest_drop(&[9.0, 8.5, 2.0, 1.9]), 1);
        assert_eq!(largest_drop(&[5.0]), 0);
        assert_eq!(largest_drop(&[10.0, 1.0, 0.9]), 0);
        // No drop stands out: keep everything.
        assert_eq!(largest_drop(&[3.0, 3.0, 3.0]), 2);
        assert_eq!(largest_drop(&[2.0, 2.0]), 1);
    }
}
