//! `feature`: everything one entry point reaches. Entry points are found when a file is parsed (`entry`); what
//! they reach is the call graph of their repo walked from the entry's handler parts, through exact edges first
//! and then through by-name ones, so each part says how certain its link to the entry is.

use crate::graph::{self, family_of_lang as family};
use crate::parse::split_words;
use crate::same::query_words;
use crate::store::Store;
use anyhow::Result;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque};
use std::fmt::Write;

struct Entry {
    id: i64,
    repo: String,
    path: String,
    line: i64,
    kind: String,
    label: String,
    lang: String,
}

impl Entry {
    fn place(&self) -> String {
        if self.repo.is_empty() {
            format!("{}:{}", self.path, self.line)
        } else {
            format!("{}:{}:{}", self.repo, self.path, self.line)
        }
    }
}

fn entries(store: &Store, target: Option<&str>) -> Result<Vec<Entry>> {
    let (repo, prefix) = match target {
        Some(t) => graph::split_target(store, t),
        None => (None, String::new()),
    };
    let mut st = store.conn.prepare(
        "SELECT e.id, f.repo, f.path, e.line, e.kind, e.label,
                COALESCE((SELECT p.lang FROM parts p WHERE p.file_id = f.id LIMIT 1), '')
         FROM entries e JOIN files f ON f.id = e.file_id
         ORDER BY f.repo, f.path, e.line",
    )?;
    let rows = st
        .query_map([], |r| {
            Ok(Entry {
                id: r.get(0)?,
                repo: r.get(1)?,
                path: r.get(2)?,
                line: r.get(3)?,
                kind: r.get(4)?,
                label: r.get(5)?,
                lang: r.get(6)?,
            })
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(rows
        .into_iter()
        .filter(|e| repo.as_ref().is_none_or(|r| *r == e.repo) && graph::in_scope(&e.path, &prefix))
        .collect())
}

/// Entry points of a target, one line each; in a workspace store without a target, one line per repo.
fn list(store: &Store, found: &[Entry], target: Option<&str>) -> String {
    if found.is_empty() {
        return format!("no entry point found under {}\n", target.unwrap_or("."));
    }
    let workspace = !(store.roots.len() == 1 && store.roots[0].name.is_empty());
    let mut out = String::new();
    if workspace && target.is_none() {
        let mut per: BTreeMap<&str, BTreeMap<&str, usize>> = BTreeMap::new();
        for e in found {
            *per.entry(&e.repo).or_default().entry(&e.kind).or_default() += 1;
        }
        for (repo, kinds) in per {
            let k: Vec<String> = kinds.iter().map(|(k, n)| format!("{n} {k}")).collect();
            let _ = writeln!(out, "{repo}: {}", k.join(", "));
        }
        out.push_str("name a feature, or give a repo or path prefix to list its entry points\n");
        return out;
    }
    for e in found {
        let _ = writeln!(out, "{}  {}  {}", e.kind, e.label, e.place());
    }
    out
}

/// Entry points whose label (or handler name) carries every query word; an exact label wins outright.
fn matching<'a>(
    found: &'a [Entry],
    handler: &HashMap<i64, Vec<String>>,
    name: &str,
) -> Vec<&'a Entry> {
    let exact: Vec<&Entry> = found
        .iter()
        .filter(|e| e.label.eq_ignore_ascii_case(name))
        .collect();
    if !exact.is_empty() {
        return exact;
    }
    let words = query_words(name);
    if words.is_empty() {
        return Vec::new();
    }
    let vars: Vec<Vec<String>> = words.iter().map(|w| crate::same::variants_of(w)).collect();
    found
        .iter()
        .filter(|e| {
            let mut have = split_words(&e.label);
            for h in handler.get(&e.id).into_iter().flatten() {
                have.extend(split_words(h));
            }
            vars.iter().all(|v| {
                have.iter()
                    .any(|w| v.iter().any(|x| w.starts_with(x.as_str())))
            })
        })
        .collect()
}

struct PartInfo {
    path: String,
    qname: String,
    kind: String,
    start_byte: usize,
    end_byte: usize,
}

struct Reach {
    parts: HashMap<String, PartInfo>,
    calls: HashMap<String, Vec<(String, &'static str)>>,
    tests_of: HashMap<String, Vec<String>>,
}

fn load_reach(store: &Store, repo: &str) -> Result<Reach> {
    let mut parts = HashMap::new();
    let mut st = store.conn.prepare(
        "SELECT f.path, p.qname, p.kind, p.start_byte, p.end_byte
         FROM parts p JOIN files f ON f.id = p.file_id WHERE f.repo = ?1",
    )?;
    for row in st.query_map([repo], |r| {
        Ok(PartInfo {
            path: r.get(0)?,
            qname: r.get(1)?,
            kind: r.get(2)?,
            start_byte: r.get::<_, i64>(3)? as usize,
            end_byte: r.get::<_, i64>(4)? as usize,
        })
    })? {
        let p = row?;
        parts.insert(format!("{}::{}", p.path, p.qname), p);
    }
    let mut calls: HashMap<String, Vec<(String, &'static str)>> = HashMap::new();
    let mut tests_of: HashMap<String, Vec<String>> = HashMap::new();
    for e in graph::edges_where(store, repo, |kind, _, _| kind == "calls" || kind == "tests")? {
        match e.kind {
            "calls" => calls.entry(e.from).or_default().push((e.to, e.how)),
            "tests" => tests_of.entry(e.to).or_default().push(e.from),
            _ => {}
        }
    }
    Ok(Reach {
        parts,
        calls,
        tests_of,
    })
}

/// Handler parts of an entry: the parts it is, and the parts its registration names (by name in its repo).
fn starts(store: &Store, e: &Entry, reach: &Reach) -> Result<Vec<(String, &'static str)>> {
    let mut out: Vec<(String, &'static str)> = Vec::new();
    let mut st = store.conn.prepare(
        "SELECT f.path, p.qname FROM entry_roots r JOIN parts p ON p.id = r.part_id JOIN files f ON f.id = p.file_id
         WHERE r.entry_id = ?1",
    )?;
    for row in st.query_map([e.id], |r| {
        Ok(format!(
            "{}::{}",
            r.get::<_, String>(0)?,
            r.get::<_, String>(1)?
        ))
    })? {
        out.push((row?, "exact"));
    }
    let fam = family(&e.lang);
    let mut by_name = store.conn.prepare(
        "SELECT f.path, p.qname, p.lang FROM parts p JOIN files f ON f.id = p.file_id
         WHERE f.repo = ?1 AND p.name = ?2 AND p.kind IN ('fn','method','class','struct')",
    )?;
    let total = reach.parts.len();
    let too_common = (total as f64).sqrt().ceil() as usize;
    let mut refs = store
        .conn
        .prepare("SELECT name FROM entry_refs WHERE entry_id = ?1")?;
    let names: Vec<String> = refs
        .query_map([e.id], |r| r.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    for name in names {
        let cands: Vec<(String, String)> = by_name
            .query_map(rusqlite::params![e.repo, name], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get::<_, String>(2)?))
            })?
            .collect::<rusqlite::Result<Vec<(String, String, String)>>>()?
            .into_iter()
            .filter(|(_, _, l)| family(l) == fam)
            .map(|(p, q, _)| (p, q))
            .collect();
        let near: Vec<&(String, String)> = cands.iter().filter(|(p, _)| *p == e.path).collect();
        let pick: Vec<&(String, String)> = if near.len() == 1 {
            near
        } else {
            cands.iter().collect()
        };
        if pick.len() > too_common {
            continue;
        }
        let how = if cands.len() == 1 || pick.len() == 1 && !cands.is_empty() && pick[0].0 == e.path
        {
            "exact"
        } else {
            "by-name"
        };
        for (p, q) in pick {
            out.push((format!("{p}::{q}"), how));
        }
    }
    out.retain(|(id, _)| reach.parts.contains_key(id));
    Ok(out)
}

fn walk(reach: &Reach, from: &[(String, &'static str)], exact_only: bool) -> HashSet<String> {
    let mut seen: HashSet<String> = HashSet::new();
    let mut queue: VecDeque<String> = VecDeque::new();
    for (id, how) in from {
        if (!exact_only || *how == "exact") && seen.insert(id.clone()) {
            queue.push_back(id.clone());
        }
    }
    while let Some(id) = queue.pop_front() {
        for (to, how) in reach.calls.get(&id).into_iter().flatten() {
            if (!exact_only || *how == "exact") && seen.insert(to.clone()) {
                queue.push_back(to.clone());
            }
        }
    }
    seen
}

fn is_config(lit: &str) -> bool {
    let lit = lit.trim();
    if lit.is_empty() || lit.contains(char::is_whitespace) {
        return false;
    }
    let lower = lit.to_ascii_lowercase();
    [
        ".toml",
        ".json",
        ".yaml",
        ".yml",
        ".env",
        ".ini",
        ".conf",
        ".cfg",
        ".properties",
    ]
    .iter()
    .any(|ext| lower.ends_with(ext))
        || lower
            .rsplit('/')
            .next()
            .is_some_and(|f| f.starts_with(".env"))
}

fn string_literals(text: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let b = text.as_bytes();
    let mut i = 0;
    while i < b.len() {
        if matches!(b[i], b'"' | b'\'' | b'`') {
            let q = b[i];
            let mut j = i + 1;
            while j < b.len() && b[j] != q && b[j] != b'\n' {
                if b[j] == b'\\' {
                    j += 1;
                }
                j += 1;
            }
            if j < b.len() && b[j] == q && text.is_char_boundary(i + 1) && text.is_char_boundary(j)
            {
                out.push(&text[i + 1..j]);
            }
            i = j + 1;
        } else {
            i += 1;
        }
    }
    out
}

fn describe(store: &Store, e: &Entry) -> Result<String> {
    let reach = load_reach(store, &e.repo)?;
    let start = starts(store, e, &reach)?;
    let exact = walk(&reach, &start, true);
    let all = walk(&reach, &start, false);
    let mut out = String::new();
    writeln!(out, "{}  {}  {}", e.kind, e.label, e.place())?;
    if start.is_empty() {
        writeln!(out, "  no handler part found for this entry point")?;
        return Ok(out);
    }
    let mut per_file: BTreeMap<&str, (BTreeSet<&str>, BTreeSet<&str>)> = BTreeMap::new();
    for id in &all {
        let p = &reach.parts[id];
        let slot = per_file.entry(&p.path).or_default();
        if exact.contains(id) {
            slot.0.insert(&p.qname);
        } else {
            slot.1.insert(&p.qname);
        }
    }
    writeln!(
        out,
        "  reaches {} parts in {} files: {} exact, {} by name",
        all.len(),
        per_file.len(),
        exact.len(),
        all.len() - exact.len()
    )?;
    for (path, (ex, by)) in &per_file {
        let mut line = ex.iter().copied().collect::<Vec<_>>().join(", ");
        if !by.is_empty() {
            if !line.is_empty() {
                line.push_str("; ");
            }
            let _ = write!(
                line,
                "by name: {}",
                by.iter().copied().collect::<Vec<_>>().join(", ")
            );
        }
        writeln!(out, "    {path}  {line}")?;
    }
    // Tests: test parts that call anything the feature reaches.
    let mut tests: BTreeMap<&str, BTreeSet<&str>> = BTreeMap::new();
    for id in &all {
        for t in reach.tests_of.get(id).into_iter().flatten() {
            let p = &reach.parts[t];
            tests.entry(&p.path).or_default().insert(&p.qname);
        }
    }
    if tests.is_empty() {
        writeln!(out, "  tests: none reach it")?;
    } else {
        writeln!(out, "  tests:")?;
        for (path, names) in &tests {
            writeln!(
                out,
                "    {path}  {}",
                names.iter().copied().collect::<Vec<_>>().join(", ")
            )?;
        }
    }
    // Config: manifests in the directories above the reached files, and config files named in their source.
    let mut config: BTreeSet<String> = BTreeSet::new();
    let mut manifests = store
        .conn
        .prepare("SELECT path FROM manifests WHERE repo = ?1")?;
    let manifest_paths: Vec<String> = manifests
        .query_map([&e.repo], |r| r.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    let dir_of = |p: &str| p.rsplit_once('/').map_or("", |(d, _)| d).to_string();
    let files: BTreeSet<&str> = per_file.keys().copied().collect();
    for m in &manifest_paths {
        let md = dir_of(m);
        if files
            .iter()
            .any(|f| md.is_empty() || graph::in_scope(f, &md))
        {
            // Only the nearest manifest of each reached file.
            let nearest = files.iter().any(|f| {
                manifest_paths
                    .iter()
                    .filter(|o| graph::in_scope(f, &dir_of(o)) || dir_of(o).is_empty())
                    .max_by_key(|o| dir_of(o).len())
                    .is_some_and(|o| o == m)
            });
            if nearest {
                config.insert(m.clone());
            }
        }
    }
    let mut source: HashMap<&str, Vec<u8>> = HashMap::new();
    for id in &all {
        let p = &reach.parts[id];
        if matches!(p.kind.as_str(), "impl" | "mod") {
            continue;
        }
        let bytes = source
            .entry(&p.path)
            .or_insert_with(|| std::fs::read(store.abs(&e.repo, &p.path)).unwrap_or_default());
        if let Some(span) = bytes.get(p.start_byte..p.end_byte) {
            for lit in string_literals(&String::from_utf8_lossy(span)) {
                if is_config(lit) {
                    config.insert(lit.trim().to_string());
                }
            }
        }
    }
    if config.is_empty() {
        writeln!(out, "  config: none found")?;
    } else {
        writeln!(
            out,
            "  config: {}",
            config.into_iter().collect::<Vec<_>>().join(", ")
        )?;
    }
    Ok(out)
}

/// `feature NAME`: what one entry point reaches. Without a name, the entry points of the target.
pub fn feature(store: &Store, name: Option<&str>, target: Option<&str>) -> Result<String> {
    let found = entries(store, target)?;
    let Some(name) = name.filter(|n| !n.trim().is_empty()) else {
        return Ok(list(store, &found, target));
    };
    let mut handlers: HashMap<i64, Vec<String>> = HashMap::new();
    let mut st = store.conn.prepare(
        "SELECT r.entry_id, p.qname FROM entry_roots r JOIN parts p ON p.id = r.part_id",
    )?;
    for row in st.query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?)))? {
        let (id, q) = row?;
        handlers.entry(id).or_default().push(q);
    }
    let hits = matching(&found, &handlers, name);
    match hits.as_slice() {
        [] => Ok(format!("no entry point matches {name}\n")),
        [one] => describe(store, one),
        many => {
            let mut out = format!("{} entry points match {name}; name one:\n", many.len());
            for e in many {
                let _ = writeln!(out, "  {}  {}  {}", e.kind, e.label, e.place());
            }
            Ok(out)
        }
    }
}
