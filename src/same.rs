//! `same`: every implementation of a capability, across repos. Built for recall: a part matches on any query
//! word (after stop words, simple stemming and identifier splitting), nothing is cut by score, and the answer is
//! kept short by grouping instead: parts of the same or a renamed shape become one line, parts that match only
//! through their file's path become one line per file.

use crate::parse::split_words;
use crate::partfacts as facts;
use crate::partfacts::Facts;
use crate::query::{Hit, STOP, names, spread};
use crate::store::Store;
use anyhow::{Result, bail};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fmt::Write;

#[derive(Debug, Default, Clone)]
pub struct SameOpts {
    pub repo: Option<String>,
    pub lang: Option<String>,
}

/// The forms of a word that count as the same word: itself and its stem. A stem keeps at least three letters.
pub fn variants_of(w: &str) -> Vec<String> {
    let mut out = vec![w.to_string()];
    let strip = |s: &str, suf: &str| -> Option<String> {
        s.strip_suffix(suf)
            .filter(|r| r.chars().count() >= 3)
            .map(str::to_string)
    };
    let mut stem = w.to_string();
    if let Some(r) = strip(w, "ies") {
        stem = format!("{r}y");
        out.push(r);
    } else if let Some(r) = strip(w, "ing").or_else(|| strip(w, "ed")) {
        stem = r;
    } else if let Some(r) = strip(w, "es") {
        out.push(r.clone());
        stem = r;
    } else if let Some(r) = strip(w, "s").filter(|_| !w.ends_with("ss")) {
        stem = r;
    }
    // price, prices, priced and pricing share the stem "pric".
    if let Some(r) = strip(&stem, "e") {
        stem = r;
    }
    out.push(stem);
    out.sort();
    out.dedup();
    out
}

/// Whether a word of a part stands for the query word with these variants.
fn is_word(word: &str, vars: &[String]) -> bool {
    vars.iter().any(|v| word.starts_with(v.as_str()))
}

pub fn query_words(q: &str) -> Vec<String> {
    let mut words: Vec<String> = split_words(q)
        .into_iter()
        .filter(|w| !STOP.contains(&w.as_str()))
        .collect();
    words.dedup();
    words
}

struct Cand {
    hit: Hit,
    /// Query words found in the part's names, signature or doc.
    in_part: Vec<usize>,
    /// Query words found anywhere, the path included.
    in_any: Vec<usize>,
    /// The same, weighted by how rare each word is among the matches (set once all matches are known).
    w_part: f64,
    w_any: f64,
}

fn hit_of(r: &rusqlite::Row, at: usize) -> rusqlite::Result<Hit> {
    let mut hit = Hit {
        repo: r.get(at + 8)?,
        path: r.get(at)?,
        start_line: r.get(at + 1)?,
        end_line: r.get(at + 2)?,
        kind: r.get(at + 3)?,
        name: r.get(at + 10)?,
        qname: r.get(at + 4)?,
        lang: r.get(at + 11)?,
        sig: r.get(at + 5)?,
        score: r.get(at + 6)?,
        bytes: r.get(at + 7)?,
        shash: r.get(at + 12)?,
        chash: String::new(),
        id: r.get(at + 9)?,
        // name, language and shape are read from the first thirteen columns
    };
    hit.score = 0.0;
    Ok(hit)
}

const COLS: &str = "f.path, p.start_line, p.end_line, p.kind, p.qname, p.sig, 0.0, p.end_byte - p.start_byte, f.repo, p.id, p.name, p.lang, p.shash";

pub fn same(store: &Store, query: &str, opts: &SameOpts) -> Result<String> {
    let words = query_words(query);
    if words.is_empty() {
        bail!("no searchable words in {query:?}");
    }
    let vars: Vec<Vec<String>> = words.iter().map(|w| variants_of(w)).collect();
    let fts = vars
        .iter()
        .flatten()
        .map(|v| format!("\"{v}\"*"))
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect::<Vec<_>>()
        .join(" OR ");
    let mut st = store.conn.prepare(&format!(
        "SELECT {COLS}, -bm25(parts_fts, 10.0, 3.0, 2.0, 1.0), parts_fts.names, parts_fts.sig, parts_fts.doc
         FROM parts_fts JOIN parts p ON p.id = parts_fts.rowid JOIN files f ON f.id = p.file_id
         WHERE parts_fts MATCH ?1 AND (?2 IS NULL OR f.repo = ?2) AND (?3 IS NULL OR p.lang = ?3)"
    ))?;
    let mut cands: Vec<Cand> = Vec::new();
    let mut shape_of: HashMap<i64, String> = HashMap::new();
    let rows = st.query_map(rusqlite::params![fts, opts.repo, opts.lang], |r| {
        let mut hit = hit_of(r, 0)?;
        hit.score = r.get(13)?;
        let part: String = format!(
            "{} {} {}",
            r.get::<_, String>(14)?,
            r.get::<_, String>(15)?,
            r.get::<_, String>(16)?
        );
        Ok((hit, part))
    })?;
    for row in rows {
        let (hit, part) = row?;
        let shash = hit.shash.clone();
        let part_words = split_words(&part);
        let path_words = split_words(&hit.path);
        let found = |ws: &[&String]| -> Vec<usize> {
            (0..vars.len())
                .filter(|&i| ws.iter().any(|w| is_word(w, &vars[i])))
                .collect()
        };
        let in_part = found(&part_words.iter().collect::<Vec<_>>());
        let in_any = found(
            &part_words
                .iter()
                .chain(path_words.iter())
                .collect::<Vec<_>>(),
        );
        if in_any.is_empty() {
            continue;
        }
        shape_of.insert(hit.id, shash);
        cands.push(Cand {
            hit,
            in_part,
            in_any,
            w_part: 0.0,
            w_any: 0.0,
        });
    }
    if cands.is_empty() {
        return Ok(format!("no part matches {}\n", words.join(", ")));
    }
    // A word that few parts carry says more about what a part does than one that many carry: weigh each query
    // word by ln(parts / parts that have it), so a part with the rare word outranks one with only the common one.
    let total: i64 = store
        .conn
        .query_row("SELECT count(*) FROM parts", [], |r| r.get(0))?;
    let weight: Vec<f64> = (0..vars.len())
        .map(|i| {
            let df = cands
                .iter()
                .filter(|c| c.in_any.contains(&i))
                .count()
                .max(1);
            (total as f64 / df as f64).ln()
        })
        .collect();
    for c in &mut cands {
        c.w_part = c.in_part.iter().map(|&i| weight[i]).sum();
        c.w_any = c.in_any.iter().map(|&i| weight[i]).sum();
    }
    // Shape-mates of a match are part of the answer even when their names share no word with the query:
    // that is how a renamed copy is found. A shape shared by more parts than sqrt(parts) is boilerplate.
    let boilerplate = (total as f64).sqrt().ceil() as usize;
    let mut mates = store.conn.prepare(&format!(
        "SELECT {COLS} FROM parts p JOIN files f ON f.id = p.file_id
         WHERE p.shash = ?1 AND (?2 IS NULL OR f.repo = ?2) AND (?3 IS NULL OR p.lang = ?3)"
    ))?;
    let matched: BTreeSet<i64> = cands.iter().map(|c| c.hit.id).collect();
    let mut by_shape: BTreeMap<String, Vec<Hit>> = BTreeMap::new();
    for c in &cands {
        by_shape
            .entry(shape_of[&c.hit.id].clone())
            .or_default()
            .push(c.hit.clone());
    }
    let mut extra: Vec<Cand> = Vec::new();
    for (shash, members) in &mut by_shape {
        let all: Vec<Hit> = mates
            .query_map(
                rusqlite::params![shash.as_str(), opts.repo, opts.lang],
                |r| hit_of(r, 0),
            )?
            .collect::<rusqlite::Result<_>>()?;
        if all.len() > boilerplate {
            continue;
        }
        for h in all {
            if !matched.contains(&h.id) {
                members.push(h.clone());
                extra.push(Cand {
                    hit: h,
                    in_part: Vec::new(),
                    in_any: Vec::new(),
                    w_part: 0.0,
                    w_any: 0.0,
                });
            }
        }
    }
    let by_id: HashMap<i64, &Cand> = cands
        .iter()
        .chain(extra.iter())
        .map(|c| (c.hit.id, c))
        .collect();

    // Units of the answer: shape groups of 2+ parts, files whose parts match by name, files that match only by
    // path. A unit is one line.
    enum Kind {
        Group,
        File,
        /// A file whose parts carry fewer of the query's rare words than the best files do: listed by folder.
        Folder,
        PathOnly,
    }
    struct Unit {
        kind: Kind,
        /// A group below the top tier: one location, no facts.
        brief: bool,
        weight: (f64, f64),
        score: f64,
        members: Vec<Hit>,
    }
    let rank = |c: &Cand| (c.w_any, c.w_part, c.hit.score);
    let better = |a: &(f64, f64, f64), b: &(f64, f64, f64)| {
        a.0.total_cmp(&b.0)
            .then(a.1.total_cmp(&b.1))
            .then(a.2.total_cmp(&b.2))
    };
    let mut units: Vec<Unit> = Vec::new();
    let mut singles: Vec<&Cand> = Vec::new();
    for members in by_shape.values() {
        let best = members
            .iter()
            .map(|h| rank(by_id[&h.id]))
            .max_by(|a, b| better(a, b))
            .unwrap_or((0.0, 0.0, 0.0));
        if members.len() > 1 {
            let mut members = members.clone();
            members.sort_by(|a, b| {
                (&a.repo, &a.path, a.start_line).cmp(&(&b.repo, &b.path, b.start_line))
            });
            units.push(Unit {
                kind: Kind::Group,
                brief: false,
                weight: (best.0, best.1),
                score: best.2,
                members,
            });
        } else {
            singles.push(by_id[&members[0].id]);
        }
    }
    let mut files: BTreeMap<(String, String, bool), Vec<&Cand>> = BTreeMap::new();
    for c in singles {
        files
            .entry((c.hit.repo.clone(), c.hit.path.clone(), c.in_part.is_empty()))
            .or_default()
            .push(c);
    }
    for ((_, _, path_only), mut cs) in files {
        // Equal weight: the enclosing type before its members, then the better text score.
        // The part named like its file (IPriceTable in IPriceTable.cs) is what the file is about.
        let stem = |c: &Cand| {
            let file = c.hit.path.rsplit('/').next().unwrap_or("");
            file.split('.')
                .next()
                .unwrap_or("")
                .eq_ignore_ascii_case(&c.hit.qname)
        };
        let depth = |c: &Cand| c.hit.qname.matches('.').count();
        cs.sort_by(|a, b| {
            let (x, y) = (rank(a), rank(b));
            y.0.total_cmp(&x.0)
                .then(y.1.total_cmp(&x.1))
                .then(stem(b).cmp(&stem(a)))
                .then(depth(a).cmp(&depth(b)))
                .then(y.2.total_cmp(&x.2))
                .then(a.hit.start_line.cmp(&b.hit.start_line))
        });
        let best = rank(cs[0]);
        units.push(Unit {
            brief: false,
            kind: if path_only {
                Kind::PathOnly
            } else {
                Kind::File
            },
            weight: (best.0, best.1),
            score: best.2,
            members: cs.iter().map(|c| c.hit.clone()).collect(),
        });
    }
    let order = |k: &Kind| match k {
        Kind::PathOnly => 1,
        _ => 0,
    };
    units.sort_by(|a, b| {
        order(&a.kind)
            .cmp(&order(&b.kind))
            .then_with(|| b.weight.0.total_cmp(&a.weight.0))
            .then_with(|| b.weight.1.total_cmp(&a.weight.1))
            .then_with(|| matches!(b.kind, Kind::Group).cmp(&matches!(a.kind, Kind::Group)))
            .then_with(|| b.score.total_cmp(&a.score))
    });

    // Only the best files (those holding as many of the query's rare words as any file does) get a line with
    // facts; the rest are named by folder, which keeps recall and leaves the answer readable.
    let top = units
        .iter()
        .filter(|u| !matches!(u.kind, Kind::PathOnly))
        .map(|u| u.weight.0)
        .fold(f64::MIN, f64::max);
    for u in &mut units {
        if u.weight.0 < top {
            match u.kind {
                Kind::File => u.kind = Kind::Folder,
                Kind::Group => u.brief = true,
                _ => {}
            }
        }
    }

    // Facts for the parts that stand on a line: every member of a group, the best part of a file.
    let mut need: Vec<Hit> = Vec::new();
    for u in &units {
        match u.kind {
            Kind::Group if !u.brief => need.extend(u.members.iter().cloned()),
            Kind::Group => {}
            Kind::File => need.push(u.members[0].clone()),
            Kind::Folder | Kind::PathOnly => {}
        }
    }
    let computed = facts::of(store, &need, true)?;
    let facts_of: HashMap<i64, Facts> = need.iter().map(|h| h.id).zip(computed).collect();

    let mut out = String::new();
    let count = |k: fn(&Kind) -> bool| units.iter().filter(|u| k(&u.kind)).count();
    writeln!(
        out,
        "{} ({} parts: {} shape groups, {} files by name, {} files by path only)",
        words.join(" "),
        by_id.len(),
        count(|k| matches!(k, Kind::Group)),
        count(|k| matches!(k, Kind::File | Kind::Folder)),
        count(|k| matches!(k, Kind::PathOnly)),
    )?;
    // Files outside the top tier, grouped by folder in the order their best file appears.
    let folder_of = |u: &Unit| {
        let h = &u.members[0];
        (
            h.repo.clone(),
            h.path.rsplit_once('/').map_or("", |(d, _)| d).to_string(),
        )
    };
    let mut folders: HashMap<(String, String), Vec<&Unit>> = HashMap::new();
    for u in units.iter().filter(|u| matches!(u.kind, Kind::Folder)) {
        folders.entry(folder_of(u)).or_default().push(u);
    }
    for u in &units {
        match u.kind {
            Kind::PathOnly => {
                let h = &u.members[0];
                writeln!(
                    out,
                    "{}  file name matches, {} part{}",
                    h.place(),
                    u.members.len(),
                    if u.members.len() == 1 { "" } else { "s" }
                )?;
            }
            Kind::Folder => {
                // A folder line stands at its first file's place in the ranking.
                let (repo, dir) = folder_of(u);
                let Some(files) = folders.remove(&(repo.clone(), dir.clone())) else {
                    continue;
                };
                let parts: usize = files.iter().map(|u| u.members.len()).sum();
                let shown: Vec<String> = files
                    .iter()
                    .map(|u| {
                        let file = u.members[0].path.rsplit('/').next().unwrap_or("");
                        let names = u.members.len();
                        let take = ((names as f64).sqrt().ceil() as usize).min(names);
                        let list: Vec<&str> = u
                            .members
                            .iter()
                            .take(take)
                            .map(|m| m.qname.as_str())
                            .collect();
                        let more = names - take;
                        format!(
                            "{file} ({}{})",
                            list.join(", "),
                            if more > 0 {
                                format!(" +{more}")
                            } else {
                                String::new()
                            }
                        )
                    })
                    .collect();
                let place = if repo.is_empty() {
                    format!("{dir}/")
                } else {
                    format!("{repo}:{dir}/")
                };
                writeln!(
                    out,
                    "{place}  {} file{}, {parts} parts: {}",
                    files.len(),
                    if files.len() == 1 { "" } else { "s" },
                    shown.join("; ")
                )?;
            }
            Kind::Group if u.brief => {
                let mut per_repo: Vec<(&str, usize)> = Vec::new();
                for h in &u.members {
                    match per_repo.iter_mut().find(|(r, _)| *r == h.repo) {
                        Some((_, n)) => *n += 1,
                        None => per_repo.push((h.repo.as_str(), 1)),
                    }
                }
                let h = &u.members[0];
                writeln!(
                    out,
                    "{} same shape in {}: {}:{}-{} {}{}",
                    u.members.len(),
                    per_repo
                        .iter()
                        .map(|(r, n)| format!(
                            "{} ({n})",
                            if r.is_empty() { "one repo" } else { r }
                        ))
                        .collect::<Vec<_>>()
                        .join(", "),
                    h.place(),
                    h.start_line,
                    h.end_line,
                    h.qname,
                    if u.members.len() > 1 {
                        format!(" +{} more", u.members.len() - 1)
                    } else {
                        String::new()
                    }
                )?;
            }
            Kind::Group => {
                let mut repos: Vec<&str> = u.members.iter().map(|h| h.repo.as_str()).collect();
                repos.dedup();
                let tested = u
                    .members
                    .iter()
                    .filter(|h| facts_of[&h.id].tested_by > 0)
                    .count();
                let newest = u
                    .members
                    .iter()
                    .filter_map(|h| facts_of[&h.id].changed)
                    .map(|c| c.ts)
                    .max();
                let picked = spread(&u.members, names(u.members.len()));
                let places: Vec<String> = u
                    .members
                    .iter()
                    .zip(&picked)
                    .filter(|(_, p)| **p)
                    .map(|(h, _)| {
                        format!("{}:{}-{} {}", h.place(), h.start_line, h.end_line, h.qname)
                    })
                    .collect();
                let more = u.members.len() - places.len();
                writeln!(
                    out,
                    "{} same shape in {}: {}{}  | {} of {} tested{}",
                    u.members.len(),
                    if repos.iter().all(|r| r.is_empty()) {
                        "one repo".to_string()
                    } else {
                        repos.join(", ")
                    },
                    places.join("; "),
                    if more > 0 {
                        format!(" +{more} more")
                    } else {
                        String::new()
                    },
                    tested,
                    u.members.len(),
                    newest.map_or(String::new(), |t| format!(
                        ", newest change {}",
                        facts::date(t)
                    ))
                )?;
            }
            Kind::File => {
                let h = &u.members[0];
                let rest = &u.members[1..];
                let also = if rest.is_empty() {
                    String::new()
                } else {
                    // The other matching parts of the file: their number grows with the square root of the rest.
                    let shown = ((rest.len() as f64).sqrt().ceil() as usize).min(rest.len());
                    let names: Vec<&str> =
                        rest.iter().take(shown).map(|r| r.qname.as_str()).collect();
                    let more = rest.len() - shown;
                    format!(
                        "; {} more in this file: {}{}",
                        rest.len(),
                        names.join(", "),
                        if more > 0 {
                            format!(" +{more}")
                        } else {
                            String::new()
                        }
                    )
                };
                writeln!(out, "{}  | {}{also}", h.line(), facts_of[&h.id].text())?;
            }
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::{is_word, variants_of};

    #[test]
    fn stems_share_a_prefix() {
        for w in ["price", "prices", "priced", "pricing"] {
            assert!(is_word(w, &variants_of("price")), "{w}");
            assert!(is_word("price", &variants_of(w)), "{w}");
        }
        assert!(is_word("turns", &variants_of("turn")));
        assert!(!is_word("table", &variants_of("price")));
    }
}
