//! Read side: find, show, dups, stats, eval. Output is one line per part to keep agent context small.

use crate::budget;
use crate::copies;
use crate::graph;
use crate::parse::split_words;
use crate::partfacts::{self as facts, Facts};
use crate::store::Store;
use anyhow::{Context, Result, bail};
use rusqlite::{params, params_from_iter};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeSet, HashMap, HashSet};
use std::fmt::Write;

/// One code part. Serialized as is by every `--json` read command.
#[derive(Debug, Clone, Serialize)]
pub struct Hit {
    /// Row id of the part in this store.
    #[serde(skip)]
    pub id: i64,
    /// Repo name in a workspace store; empty in a per-root store.
    pub repo: String,
    pub path: String,
    #[serde(rename = "line")]
    pub start_line: i64,
    pub end_line: i64,
    pub kind: String,
    pub name: String,
    pub qname: String,
    #[serde(rename = "language")]
    pub lang: String,
    #[serde(rename = "signature")]
    pub sig: String,
    /// Only `find` ranks; it prints the score through `Ranked`.
    #[serde(skip)]
    pub score: f64,
    pub bytes: i64,
    #[serde(rename = "shape_hash")]
    pub shash: String,
    #[serde(rename = "content_hash")]
    pub chash: String,
}

/// Columns `hit_row` reads, from `parts p JOIN files f`; callers append their own after these.
const HIT_COLS: &str =
    "f.repo, f.path, p.start_line, p.end_line, p.kind, p.name, p.qname, p.lang, p.sig,
                p.end_byte - p.start_byte, p.shash, p.chash";
const HIT_COLS_LEN: usize = 12;

fn hit_row(r: &rusqlite::Row) -> rusqlite::Result<Hit> {
    Ok(Hit {
        id: 0,
        repo: r.get(0)?,
        path: r.get(1)?,
        start_line: r.get(2)?,
        end_line: r.get(3)?,
        kind: r.get(4)?,
        name: r.get(5)?,
        qname: r.get(6)?,
        lang: r.get(7)?,
        sig: r.get(8)?,
        score: 0.0,
        bytes: r.get(9)?,
        shash: r.get(10)?,
        chash: r.get(11)?,
    })
}

/// Every part of one repo by its row id.
pub fn repo_hits(store: &Store, repo: &str) -> Result<HashMap<i64, Hit>> {
    let mut st = store.conn.prepare(&format!(
        "SELECT {HIT_COLS}, p.id FROM parts p JOIN files f ON f.id = p.file_id WHERE f.repo = ?1"
    ))?;
    let rows = st.query_map([repo], |r| {
        let id: i64 = r.get(HIT_COLS_LEN)?;
        let mut hit = hit_row(r)?;
        hit.id = id;
        Ok((id, hit))
    })?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

/// A part with its place in a result list, best first from 1.
#[derive(Serialize)]
pub struct Ranked<'a, T: Serialize> {
    pub rank: usize,
    pub score: f64,
    #[serde(flatten)]
    pub part: &'a T,
}

pub fn ranked(hits: &[Hit]) -> Vec<Ranked<'_, Hit>> {
    hits.iter()
        .enumerate()
        .map(|(i, part)| Ranked {
            rank: i + 1,
            score: part.score,
            part,
        })
        .collect()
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
    /// The repo the caller works in: its parts rank higher, the others stay in the answer.
    pub here: Option<String>,
    /// Only these repos; empty means all.
    pub repos: Vec<String>,
    /// Take this many of each repo's best matches instead of the best of all, so that no repo crowds out another.
    pub per_repo: Option<usize>,
}

/// Measured on 60 questions written without seeing the code (decisions.md, 2026-12-25).
const HERE: f64 = 1.3;
const TEST: f64 = 0.6;
/// A copy of another project is set back as far as a test is: found, and behind the repo's own code at the same words.
pub(crate) const COPY: f64 = TEST;

// Words that carry no intent in a natural-language query.
pub const STOP: &[&str] = &[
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
    Ok(depth_of(part_count(store)?))
}

pub(crate) fn depth_of(parts: usize) -> usize {
    ((parts as f64).sqrt().ceil() as usize).max(1)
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
    let words = searchable(query)?;
    // Reordering looks at the full depth, since the best part of this repo can sit below `n`; not beyond it.
    let pool = if n == usize::MAX {
        n
    } else {
        n.max(depth(store)?)
    };
    let found = ordered(store, &words, opts, pool)?.0;
    Ok(found.into_iter().take(n).map(|(_, hit)| hit).collect())
}

/// A candidate of `counted`, and the searched words it holds nowhere.
pub(crate) type Partial = (Hit, Vec<String>);

/// Every candidate in order, and how many parts matched under the filters, counted in the same pass.
pub(crate) fn counted(
    store: &Store,
    query: &str,
    opts: &FindOpts,
) -> Result<(Vec<Partial>, usize)> {
    let mut words = searchable(query)?;
    let (found, matched) = ordered(store, &words, opts, usize::MAX)?;
    let mut seen = HashSet::new();
    words.retain(|word| seen.insert(word.clone()));
    let ids: Vec<i64> = found.iter().map(|(id, _)| *id).collect();
    let mut missing = absent(store, &words, &ids)?;
    let found = found
        .into_iter()
        .map(|(id, hit)| (hit, missing.remove(&id).unwrap_or_default()))
        .collect();
    Ok((found, matched))
}

/// For each part, the words that none of its indexed text holds. One pass of the index for each word: asked part by
/// part, a word costs a pass over every word that starts like it, each time.
fn absent(store: &Store, words: &[String], ids: &[i64]) -> Result<HashMap<i64, Vec<String>>> {
    let mut missing: HashMap<i64, Vec<String>> = HashMap::new();
    // Every part found holds the only word.
    if words.len() < 2 {
        return Ok(missing);
    }
    let (table, _) = word_index(store)?;
    let mut st = store
        .conn
        .prepare(&format!("SELECT rowid FROM {table} WHERE {table} MATCH ?1"))?;
    for word in words {
        let mut lacking: HashSet<i64> = ids.iter().copied().collect();
        let mut rows = st.query([fts(std::slice::from_ref(word))])?;
        while !lacking.is_empty() {
            let Some(row) = rows.next()? else { break };
            lacking.remove(&row.get(0)?);
        }
        for id in lacking {
            missing.entry(id).or_default().push(word.clone());
        }
    }
    Ok(missing)
}

fn ordered(
    store: &Store,
    words: &[String],
    opts: &FindOpts,
    pool: usize,
) -> Result<(Vec<(i64, Hit)>, usize)> {
    let (table, rank) = word_index(store)?;
    let (mut hits, matched) = matching(store, table, rank, fts(words), opts, pool)?;
    let wants_tests = words.iter().any(|w| w == "test" || w == "tests");
    for (_, h) in &mut hits {
        if opts
            .here
            .as_ref()
            .is_some_and(|here| here == crate::store::base_repo(&h.repo))
        {
            h.score *= HERE;
        }
        if !wants_tests && crate::graph::is_test(&h.path, &h.name, &h.qname) {
            h.score *= TEST;
        }
    }
    hits.sort_by(|(_, a), (_, b)| b.score.total_cmp(&a.score));
    Ok((hits, matched))
}

pub(crate) fn searchable(query: &str) -> Result<Vec<String>> {
    let words: Vec<String> = split_words(query)
        .into_iter()
        .filter(|w| !STOP.contains(&w.as_str()))
        .collect();
    if words.is_empty() {
        bail!("no searchable words in {query:?}");
    }
    Ok(words)
}

/// Both forms: a whole word counts more than the start of a longer one, and neither hides the other.
fn fts(words: &[String]) -> String {
    let forms: Vec<String> = words
        .iter()
        .map(|w| format!("\"{w}\" OR \"{w}\"*"))
        .collect();
    forms.join(" OR ")
}

/// The table searched and its ranking: `parts_words` takes over once a refresh has filled it.
fn word_index(store: &Store) -> Result<(&'static str, &'static str)> {
    Ok(if crate::words::ready(&store.conn)? {
        ("parts_words", "parts_words, 10.0, 3.0, 2.0, 1.0, 1.0")
    } else {
        ("parts_fts", "parts_fts, 10.0, 3.0, 2.0, 1.0")
    })
}

fn filters(opts: &FindOpts, sql: &mut String, args: &mut Vec<String>) -> std::fmt::Result {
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
    if !opts.repos.is_empty() {
        let holes: Vec<String> = opts
            .repos
            .iter()
            .map(|r| {
                args.push(r.clone());
                format!("?{}", args.len())
            })
            .collect();
        write!(sql, " AND f.repo IN ({})", holes.join(","))?;
    }
    Ok(())
}

fn matching(
    store: &Store,
    table: &str,
    rank: &str,
    fts: String,
    opts: &FindOpts,
    n: usize,
) -> Result<(Vec<(i64, Hit)>, usize)> {
    if let Some(k) = opts.per_repo {
        return shares(store, table, rank, fts, opts, k);
    }
    let mut sql = format!(
        "SELECT {HIT_COLS}, -bm25({rank}) AS s, p.id
         FROM {table} JOIN parts p ON p.id = {table}.rowid JOIN files f ON f.id = p.file_id WHERE {table} MATCH ?1"
    );
    let mut args: Vec<String> = vec![fts];
    filters(opts, &mut sql, &mut args)?;
    write!(sql, " ORDER BY s DESC LIMIT {}", n.min(i64::MAX as usize))?;
    let mut st = store.conn.prepare(&sql)?;
    let rows = st.query_map(params_from_iter(args.iter()), |r| {
        let id: i64 = r.get(HIT_COLS_LEN + 1)?;
        let hit = Hit {
            id,
            score: r.get(HIT_COLS_LEN)?,
            ..hit_row(r)?
        };
        Ok((id, hit))
    })?;
    let hits = rows.collect::<rusqlite::Result<Vec<_>>>()?;
    let matched = hits.len();
    Ok((hits, matched))
}

/// The best `k` matches of each repo, and how many parts matched under the filters. A repo's own parts and its
/// copies of others' are kept apart, or the copies could fill its whole share. The rows are sifted as they come: a
/// window function has every match sorted to keep these few.
fn shares(
    store: &Store,
    table: &str,
    rank: &str,
    fts: String,
    opts: &FindOpts,
    k: usize,
) -> Result<(Vec<(i64, Hit)>, usize)> {
    // A reference store has an index of what a match is filtered and grouped by, so that the row of a part that is
    // not shown is never read.
    let by = if store.has("reference_parts_match")? {
        "INDEXED BY reference_parts_match"
    } else {
        ""
    };
    // Materialized, so that the word index leads whatever the filters are.
    let mut sql = format!(
        "WITH m AS MATERIALIZED (SELECT rowid AS id, -bm25({rank}) AS s FROM {table} WHERE {table} MATCH ?1)
         SELECT m.id, m.s, f.repo, f.path
         FROM m JOIN parts p {by} ON p.id = m.id JOIN files f ON f.id = p.file_id WHERE 1"
    );
    let mut args: Vec<String> = vec![fts];
    filters(opts, &mut sql, &mut args)?;
    let mut st = store.conn.prepare(&sql)?;
    let mut rows = st.query(params_from_iter(args.iter()))?;
    let mut repos: HashMap<String, [Vec<(f64, i64)>; 2]> = HashMap::new();
    let mut matched = 0;
    while let Some(row) = rows.next()? {
        matched += 1;
        let repo = row.get_ref(2)?.as_str()?;
        if !repos.contains_key(repo) {
            repos.insert(repo.to_string(), Default::default());
        }
        let copy = copies::is(row.get_ref(3)?.as_str()?);
        if let Some(share) = repos.get_mut(repo).map(|s| &mut s[usize::from(copy)]) {
            share.push((row.get(1)?, row.get(0)?));
            if share.len() >= k.saturating_mul(2) {
                keep_best(share, k);
            }
        }
    }
    let mut kept: Vec<(f64, i64)> = Vec::new();
    for mut share in repos.into_values().flatten() {
        keep_best(&mut share, k);
        kept.append(&mut share);
    }
    kept.sort_by_key(|(_, id)| *id);
    let mut one = store.conn.prepare(&format!(
        "SELECT {HIT_COLS} FROM parts p JOIN files f ON f.id = p.file_id WHERE p.id = ?1"
    ))?;
    let hits = kept
        .into_iter()
        .map(|(score, id)| {
            let hit = one.query_row([id], |r| {
                Ok(Hit {
                    id,
                    score,
                    ..hit_row(r)?
                })
            })?;
            Ok((id, hit))
        })
        .collect::<rusqlite::Result<_>>()?;
    Ok((hits, matched))
}

/// Cut `share` to its `k` best scores, the earlier part among equals.
fn keep_best(share: &mut Vec<(f64, i64)>, k: usize) {
    if share.len() > k {
        share.select_nth_unstable_by(k, |a, b| b.0.total_cmp(&a.0).then(a.1.cmp(&b.1)));
        share.truncate(k);
    }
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

/// A part answers a query when it has more than this share of the query's weight, a rare word weighing more than a
/// common one. Measured on 83 past queries (decisions.md, 2026-12-26).
const FITS: f64 = 1.0 / 3.0;

/// Whether every one of `hits` shares only a little of `query`: they are then the closest parts, not an answer.
pub fn none_fits(store: &Store, query: &str, hits: &[Hit]) -> Result<bool> {
    if hits.is_empty() {
        return Ok(false);
    }
    let mut by_place = store.conn.prepare(
        "SELECT p.id FROM parts p JOIN files f ON f.id = p.file_id
         WHERE f.repo = ?1 AND f.path = ?2 AND p.start_line = ?3 AND p.name = ?4",
    )?;
    let mut ids = Vec::with_capacity(hits.len());
    for h in hits {
        let rows = by_place.query_map(params![h.repo, h.path, h.start_line, h.name], |r| {
            r.get::<_, i64>(0)
        })?;
        for id in rows {
            ids.push(id?.to_string());
        }
    }
    let (table, _) = word_index(store)?;
    let mut everywhere = store.conn.prepare(&format!(
        "SELECT count(*) FROM {table} WHERE {table} MATCH ?1"
    ))?;
    let mut among = store.conn.prepare(&format!(
        "SELECT rowid FROM {table} WHERE {table} MATCH ?1 AND rowid IN ({})",
        ids.join(",")
    ))?;
    let parts = part_count(store)? as f64;
    let words: BTreeSet<String> = searchable(query)?.into_iter().collect();
    let mut asked = 0.0;
    let mut shared: HashMap<i64, f64> = HashMap::new();
    for word in words {
        let forms = fts(&[word]);
        let with = everywhere.query_row([&forms], |r| r.get::<_, i64>(0))? as f64;
        // The weight BM25 gives a word, kept above zero for one that most parts have.
        let weight = (1.0 + (parts - with + 0.5) / (with + 0.5)).ln();
        asked += weight;
        for id in among.query_map([&forms], |r| r.get::<_, i64>(0))? {
            *shared.entry(id?).or_default() += weight;
        }
    }
    Ok(shared.values().all(|s| *s <= FITS * asked))
}

/// The files a list of hits names.
pub fn files_of(hits: &[Hit]) -> Vec<(String, String)> {
    hits.iter()
        .map(|h| (h.repo.clone(), h.path.clone()))
        .collect()
}

pub fn lines(hits: &[Hit]) -> String {
    if hits.is_empty() {
        return "no match\n".into();
    }
    hits.iter().map(|h| h.line() + "\n").collect()
}

/// A hit with the facts computed for it.
pub struct Found {
    pub hit: Hit,
    pub facts: Facts,
}

/// Tier of each score, best first: a new tier starts where the relative drop to the next score is bigger than
/// the list's own average drop, so scores that differ by noise (the same words in two copies) share a tier.
fn tiers(scores: &[f64]) -> Vec<usize> {
    let drops: Vec<f64> = scores
        .windows(2)
        .map(|w| ((w[0] - w[1]) / w[0].abs().max(f64::MIN_POSITIVE)).max(0.0))
        .collect();
    let mean = drops.iter().sum::<f64>() / drops.len().max(1) as f64;
    let mut tier = 0;
    let mut out = vec![0];
    for d in drops {
        if d > mean {
            tier += 1;
        }
        out.push(tier);
    }
    out.truncate(scores.len());
    out
}

/// A list of hits with facts, ordered by text first (score tiers) and facts second (tested, then how much reaches
/// the part) inside a tier.
fn with_facts(store: &Store, hits: Vec<Hit>) -> Result<Vec<Found>> {
    let facts = facts::of(store, &hits, false)?;
    let scores: Vec<f64> = hits.iter().map(|h| h.score).collect();
    let tier = tiers(&scores);
    let mut found: Vec<(usize, Found)> = tier
        .into_iter()
        .zip(hits.into_iter().zip(facts))
        .map(|(t, (hit, facts))| (t, Found { hit, facts }))
        .collect();
    found.sort_by(|a, b| {
        a.0.cmp(&b.0)
            .then_with(|| b.1.facts.rank().cmp(&a.1.facts.rank()))
    });
    Ok(found.into_iter().map(|(_, f)| f).collect())
}

/// `find` with facts: the same hits as `find`, ordered by text first (score tiers) and facts second (tested,
/// then how much reaches the part) inside a tier.
pub fn find_facts(store: &Store, query: &str, opts: &FindOpts) -> Result<Vec<Found>> {
    let hits = find(store, query, opts)?;
    with_facts(store, hits)
}

pub fn found_lines(found: &[Found]) -> String {
    if found.is_empty() {
        return "no match\n".into();
    }
    found
        .iter()
        .map(|f| format!("{}  | {}\n", f.hit.line(), f.facts.text()))
        .collect()
}

const NOTHING_FITS: &str =
    "nothing matches this well: each part below shares only a little of what was asked\n";

/// What `find` prints: one line per hit with its facts, one page at most unless a number was asked for.
pub fn found_from(store: &Store, found: &[Found], opts: &FindOpts, weak: bool) -> Result<String> {
    if found.is_empty()
        && let Some(why) = never_matches(store, opts)?
    {
        return Ok(why);
    }
    let mut out = String::from(if weak { NOTHING_FITS } else { "" });
    let all = found_lines(found);
    if opts.limit.is_some() || out.len() + all.len() <= budget::PAGE {
        return Ok(out + &all);
    }
    let mut kept = 0;
    for line in all.lines() {
        if out.len() + line.len() >= budget::PAGE {
            break;
        }
        out += line;
        out.push('\n');
        kept += 1;
    }
    let _ = writeln!(
        out,
        "{} more: pass --limit (MCP limit) for them",
        found.len() - kept
    );
    Ok(out)
}

/// What `find` prints for raw hits: facts are computed and the result is ranked again inside each text tier.
pub fn found(store: &Store, hits: &[Hit], opts: &FindOpts, weak: bool) -> Result<String> {
    let found = with_facts(store, hits.to_vec())?;
    found_from(store, &found, opts, weak)
}

/// The line for a kind or language filter that no part of the index has.
fn never_matches(store: &Store, opts: &FindOpts) -> Result<Option<String>> {
    let filters = [
        (
            "kind",
            "SELECT DISTINCT kind FROM parts ORDER BY 1",
            &opts.kind,
        ),
        (
            "language",
            "SELECT DISTINCT lang FROM parts ORDER BY 1",
            &opts.lang,
        ),
    ];
    for (what, sql, wanted) in filters {
        let Some(wanted) = wanted else { continue };
        let mut query = store.conn.prepare(sql)?;
        let held = query
            .query_map([], |row| row.get::<_, String>(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        if !held.is_empty() && !held.contains(wanted) {
            return Ok(Some(format!(
                "no match: no part of {what} {wanted} is indexed; there are: {}\n",
                held.join(", ")
            )));
        }
    }
    Ok(None)
}

/// One part answered by `show`: its source when it is the only match and the file still equals the index.
#[derive(Serialize)]
pub struct Shown {
    #[serde(flatten)]
    pub part: Hit,
    /// The file changed after it was indexed, so no source is given.
    pub stale: bool,
    pub source: Option<String>,
    /// None when the codex was not run.
    pub open_findings: Option<Vec<crate::codex::Finding>>,
}

/// Parts at `path:line` or with a (qualified) name, with their byte spans.
pub(crate) fn parts_at(store: &Store, at: &str) -> Result<Vec<(Hit, i64, i64)>> {
    let base = format!(
        "SELECT {HIT_COLS}, p.start_byte, p.end_byte FROM parts p JOIN files f ON f.id = p.file_id"
    );
    // `repo:path:line` or `repo:name` names the repo; the prefix counts only when it is a repo of this store.
    let (repo, at) = split_repo(store, at);
    let by_line = at
        .rsplit_once(':')
        .and_then(|(p, l)| l.parse::<i64>().ok().map(|l| (p, l)));
    let mut st;
    let rows: Vec<(Hit, i64, i64)> = {
        let map =
            |r: &rusqlite::Row| Ok((hit_row(r)?, r.get(HIT_COLS_LEN)?, r.get(HIT_COLS_LEN + 1)?));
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
                    "{base} WHERE p.name IN (:at, :leaf)
                       AND (p.qname = :at OR p.name = :at OR substr(p.qname, -(length(:at) + 1)) = '.' || :at)
                       AND (:repo IS NULL OR f.repo = :repo)
                     ORDER BY f.repo, f.path, p.start_line"
                ))?;
                let leaf = at.rsplit('.').next().unwrap_or(at);
                st.query_map(
                    rusqlite::named_params! {":at": at, ":leaf": leaf, ":repo": repo},
                    map,
                )?
                .collect::<rusqlite::Result<_>>()?
            }
        }
    };
    Ok(rows)
}

/// Takes the lines of source out of a part whose path opens a secret: the index may hold it from before the path
/// became a link to one. True when it did.
pub(crate) fn withhold(store: &Store, part: &mut Hit) -> bool {
    let secret = crate::text::secret_at(&store.abs(&part.repo, &part.path), &part.path);
    if secret {
        part.sig = crate::text::WITHHELD.to_string();
    }
    secret
}

/// The parts `at` names; source, and findings when asked for, only when exactly one matches.
pub fn show_parts(store: &Store, at: &str, findings: bool) -> Result<Vec<Shown>> {
    let rows = parts_at(store, at)?;
    let only = rows.len() == 1;
    rows.into_iter()
        .map(|(part, a, b)| {
            let mut shown = Shown {
                part,
                stale: false,
                source: None,
                open_findings: None,
            };
            let secret = withhold(store, &mut shown.part);
            if !only {
                return Ok(shown);
            }
            if secret {
                shown.source = Some(crate::text::WITHHELD.to_string());
                return Ok(shown);
            }
            let h = &shown.part;
            let src = std::fs::read(store.abs(&h.repo, &h.path))
                .with_context(|| format!("read {}", h.place()))?;
            let indexed: String = store.conn.query_row(
                "SELECT hash FROM files WHERE repo = ?1 AND path = ?2",
                [&h.repo, &h.path],
                |r| r.get(0),
            )?;
            match src.get(a as usize..b as usize) {
                Some(span) if blake3::hash(&src).to_hex()[..32] == indexed => {
                    let source = crate::parse::readable(span).into_owned();
                    if findings {
                        shown.open_findings = Some(match store.code_only {
                            true => Vec::new(),
                            false => crate::codex::open_for_path(store, &h.repo, &h.path)?,
                        });
                    }
                    shown.source = Some(source);
                }
                _ => shown.stale = true,
            }
            Ok(shown)
        })
        .collect()
}

pub(crate) fn split_repo<'a>(store: &Store, at: &'a str) -> (Option<String>, &'a str) {
    match at.split_once(':') {
        Some((r, rest)) if !r.is_empty() && store.roots.iter().any(|x| x.name == r) => {
            (Some(r.to_string()), rest)
        }
        _ => (None, at),
    }
}

/// Source of one part, addressed by `path:line` or by (qualified) name.
pub fn show(store: &Store, at: &str) -> Result<String> {
    crate::lookup::show(store, &[at.to_string()], &Default::default())
}

#[derive(Serialize)]
pub struct DupGroup {
    pub dup_lines: i64,
    pub shape_hash: String,
    #[serde(rename = "parts")]
    pub members: Vec<Hit>,
}

/// An empty store has nothing to report and has not looked: the two answers must differ, and the reader has to know
/// which store it was. A store with files and no parts did look, and there is no code in them.
pub(crate) fn indexed(store: &Store) -> Result<()> {
    let files: i64 = store
        .conn
        .query_row("SELECT count(*) FROM files", [], |r| r.get(0))?;
    if files == 0 {
        anyhow::bail!(
            "nothing is indexed in {}, so nothing was compared; run `brickyard index`",
            store.conn.path().unwrap_or("this store")
        );
    }
    Ok(())
}

/// Same-shape parts (renamed-identifier clones), most duplicated lines first.
pub fn dups(store: &Store, all: bool) -> Result<Vec<DupGroup>> {
    indexed(store)?;
    let mut st = store.conn.prepare(&format!(
        "SELECT {HIT_COLS} FROM parts p JOIN files f ON f.id = p.file_id
         WHERE p.shash IN (SELECT shash FROM parts GROUP BY shash HAVING count(*) > 1)
         ORDER BY p.shash, f.repo, f.path, p.start_line",
    ))?;
    let mut groups: Vec<DupGroup> = Vec::new();
    for hit in st.query_map([], hit_row)? {
        let hit = hit?;
        if groups.last().is_none_or(|g| g.shape_hash != hit.shash) {
            groups.push(DupGroup {
                dup_lines: 0,
                shape_hash: hit.shash.clone(),
                members: Vec::new(),
            });
        }
        groups.last_mut().expect("pushed").members.push(hit);
    }
    for g in &mut groups {
        crate::store::one_checkout(&mut g.members, None, |h| {
            [&h.repo, &h.path, &h.qname, &h.shash]
        });
    }
    groups.retain(|g| g.members.len() > 1);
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

/// Which parts a `dups` scope keeps.
#[derive(Debug, Default, Clone)]
pub struct DupOpts {
    /// `repo`, `repo:path/prefix` or a path prefix, as in `map`.
    pub target: Option<String>,
    pub repo: Option<String>,
    pub lang: Option<String>,
    /// Only groups whose copies sit in two or more repos.
    pub across: bool,
    /// Every group, still one page of the text answer.
    pub all: bool,
    /// The members of one group, by shape hash (a prefix is enough).
    pub group: Option<String>,
}

fn in_dup_scope(h: &Hit, store: &Store, opts: &DupOpts) -> bool {
    if opts.repo.as_ref().is_some_and(|r| *r != h.repo) {
        return false;
    }
    let Some(t) = &opts.target else { return true };
    let (repo, prefix) = graph::split_target(store, t);
    repo.is_none_or(|r| r == h.repo) && graph::in_scope(&h.path, &prefix)
}

/// Same-shape parts (renamed-identifier clones), most duplicated lines first, narrowed by scope and language.
/// The scope picks groups with a copy inside it; every copy of those groups counts, wherever it is.
pub fn dups_scoped(store: &Store, opts: &DupOpts) -> Result<Vec<DupGroup>> {
    indexed(store)?;
    let mut st = store.conn.prepare(&format!(
        "SELECT {HIT_COLS} FROM parts p JOIN files f ON f.id = p.file_id
         WHERE p.shash IN (SELECT shash FROM parts GROUP BY shash HAVING count(*) > 1)
           AND (?1 IS NULL OR p.lang = ?1)
         ORDER BY p.shash, f.repo, f.path, p.start_line",
    ))?;
    let mut groups: Vec<DupGroup> = Vec::new();
    for hit in st.query_map([&opts.lang], hit_row)? {
        let hit = hit?;
        if groups.last().is_none_or(|g| g.shape_hash != hit.shash) {
            groups.push(DupGroup {
                dup_lines: 0,
                shape_hash: hit.shash.clone(),
                members: Vec::new(),
            });
        }
        groups.last_mut().expect("pushed").members.push(hit);
    }
    for g in &mut groups {
        crate::store::one_checkout(&mut g.members, None, |h| {
            [&h.repo, &h.path, &h.qname, &h.shash]
        });
    }
    groups.retain(|g| g.members.len() > 1);
    if let Some(prefix) = &opts.group {
        groups.retain(|g| g.shape_hash.starts_with(prefix.as_str()));
    } else {
        groups.retain(|g| g.members.iter().any(|h| in_dup_scope(h, store, opts)));
        if opts.across {
            groups.retain(|g| {
                let mut repos: Vec<&str> = g.members.iter().map(|h| h.repo.as_str()).collect();
                repos.sort_unstable();
                repos.dedup();
                repos.len() > 1
            });
        }
    }
    for g in &mut groups {
        let sizes: Vec<i64> = g
            .members
            .iter()
            .map(|h| h.end_line - h.start_line + 1)
            .collect();
        g.dup_lines = sizes.iter().sum::<i64>() - sizes.iter().max().copied().unwrap_or(0);
    }
    groups.sort_by(|a, b| {
        b.dup_lines
            .cmp(&a.dup_lines)
            .then_with(|| a.shape_hash.cmp(&b.shape_hash))
    });
    if !opts.all && opts.group.is_none() && !groups.is_empty() {
        let v: Vec<f64> = groups.iter().map(|g| g.dup_lines as f64).collect();
        groups.truncate(largest_drop(&v) + 1);
    }
    Ok(groups)
}

/// Which members of a group a line names: the first in each repo, then the next ones until the count reaches
/// `want`.
pub fn spread(members: &[Hit], want: usize) -> Vec<bool> {
    let n = members.len();
    let mut pick = vec![false; n];
    let mut seen = std::collections::HashSet::new();
    for (i, h) in members.iter().enumerate() {
        if seen.insert(h.repo.as_str()) {
            pick[i] = true;
        }
    }
    let have = pick.iter().filter(|p| **p).count();
    for p in pick
        .iter_mut()
        .filter(|p| !**p)
        .take(want.saturating_sub(have))
    {
        *p = true;
    }
    pick
}

/// How many copies of a group a line names: the square root of the copies (at least two), the way candidate
/// depth grows.
pub fn names(n: usize) -> usize {
    ((n as f64).sqrt().ceil() as usize).max(2).min(n)
}

/// The totals and one page of the groups. `all` says whether `groups` is every group or stops at the largest drop.
pub fn dup_lines(groups: &[DupGroup], all: bool, page: usize) -> String {
    if groups.is_empty() {
        return "no same-shape parts\n".into();
    }
    let cut = if all {
        ""
    } else {
        ", cut at the largest drop (--all, MCP all: true, for every group)"
    };
    let summary = format!(
        "dups: {} same-shape group(s), {} duplicated lines{cut}\n",
        groups.len(),
        groups.iter().map(|g| g.dup_lines).sum::<i64>()
    );
    let blocks: Vec<_> = groups
        .iter()
        .map(|g| crate::budget::Block {
            head: format!(
                "{} duplicated lines, {} parts",
                g.dup_lines,
                g.members.len()
            ),
            lines: g
                .members
                .iter()
                .map(|h| format!("  {}", h.line()))
                .collect(),
        })
        .collect();
    crate::budget::paged(&summary, &blocks, page)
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
