//! Facts about a part, each computed from the store: who tests it, who uses it, which repos it is in, when it
//! last changed, and where the same shape exists elsewhere. Only the parts a result prints are looked at, each
//! through indexed queries on its name: callers in the part's own repo are resolved by the call graph's rules
//! (exact where an import or a same-file definition says so), callers in other repos are found by name only,
//! so any count that rests on a name prints as "about N".

use crate::graph::{self, Sight, family, is_test};
use crate::query::Hit;
use crate::store::Store;
use anyhow::Result;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::io::{BufRead, BufReader};
use std::process::{Command, Stdio};

#[derive(Debug, Clone, Default)]
pub struct Facts {
    /// Functions and methods have callers; a type's uses are not counted, so none are claimed.
    pub callable: bool,
    /// Entry points (a route, a main, a command) are called from outside the code, so "no callers" says nothing.
    pub entry: bool,
    /// No test part of the part's language family exists in its repo, so "no tests" would say nothing.
    pub no_test_detection: bool,
    pub tested_by: usize,
    pub used_by: usize,
    /// Some counted caller was matched by name alone.
    pub by_name: bool,
    /// The name is shared by too many parts for a caller count to mean anything.
    pub common: bool,
    pub copies: usize,
    pub copy_repos: Vec<String>,
    /// The shape is shared by more parts than boilerplate allows, so a copy count would be noise.
    pub common_shape: bool,
    /// Repos holding the part, a caller of it or a same-shape copy.
    pub repos: usize,
    pub changed: Option<Changed>,
}

#[derive(Debug, Clone, Copy)]
pub struct Changed {
    pub ts: i64,
    /// `git` (last commit touching the file), `uncommitted` (the file differs from HEAD: its modification
    /// time) or `file time` (no commit: the file's modification time).
    pub source: &'static str,
}

/// A part as the fact queries need it.
#[derive(Clone)]
struct Part {
    id: i64,
    file: i64,
    lang: String,
    name: String,
    qname: String,
    path: String,
    sb: i64,
    eb: i64,
}

const PART_COLS: &str =
    "p.id, p.file_id, p.lang, p.kind, p.name, p.qname, f.path, p.start_byte, p.end_byte";

fn part_row(r: &rusqlite::Row, at: usize) -> rusqlite::Result<Part> {
    Ok(Part {
        id: r.get(at)?,
        file: r.get(at + 1)?,
        lang: r.get(at + 2)?,
        name: r.get(at + 4)?,
        qname: r.get(at + 5)?,
        path: r.get(at + 6)?,
        sb: r.get(at + 7)?,
        eb: r.get(at + 8)?,
    })
}

/// What one query learns about repos, each looked up once and only for the repos a hit lives in.
struct Scope<'a> {
    store: &'a Store,
    /// part id -> (enclosing part id, whether it is a type)
    parents: HashMap<i64, Option<(i64, bool)>>,
    sights: HashMap<String, Sight>,
    sizes: HashMap<String, usize>,
}

impl Scope<'_> {
    fn parent(&mut self, p: &Part) -> Option<(i64, bool)> {
        if let Some(v) = self.parents.get(&p.id) {
            return *v;
        }
        let v = self
            .store
            .conn
            .query_row(
                "SELECT id, kind FROM parts WHERE file_id = ?1 AND id != ?2 AND start_byte <= ?3 AND end_byte >= ?4
                   AND (start_byte < ?3 OR end_byte > ?4 OR id < ?2)
                 ORDER BY start_byte DESC, end_byte ASC, id DESC LIMIT 1",
                rusqlite::params![p.file, p.id, p.sb, p.eb],
                |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?)),
            )
            .ok()
            .map(|(id, kind)| (id, graph::is_container(&kind)));
        self.parents.insert(p.id, v);
        v
    }

    fn member(&mut self, p: &Part) -> bool {
        self.parent(p).is_some_and(|(_, container)| container)
    }

    /// A name shared by more parts than sqrt(parts of the repo) says nothing about which one is meant.
    fn too_common(&mut self, repo: &str) -> Result<usize> {
        if let Some(n) = self.sizes.get(repo) {
            return Ok(*n);
        }
        let n: i64 = self.store.conn.query_row(
            "SELECT count(*) FROM parts p JOIN files f ON f.id = p.file_id WHERE f.repo = ?1",
            [repo],
            |r| r.get(0),
        )?;
        let v = (n as f64).sqrt().ceil() as usize;
        self.sizes.insert(repo.to_string(), v);
        Ok(v)
    }

    /// How the call `sp` makes (receiver `recv`) reaches `t`, by the rules the call graph uses: same language;
    /// a bare call never reaches a method; a name in the same file (or the same type) wins; then a file the
    /// caller imports; then any part of that name.
    fn reaches(
        &mut self,
        repo: &str,
        sp: &Part,
        recv: &str,
        cands: &[Part],
        t: &Part,
    ) -> Result<Option<&'static str>> {
        let fam = family(&sp.lang);
        let mut ok: Vec<&Part> = Vec::new();
        for c in cands {
            if family(&c.lang) != fam {
                continue;
            }
            let pass = match recv {
                "bare" => fam == "csharp" || !self.member(c),
                "self" => self.member(c),
                _ => true,
            };
            if pass {
                ok.push(c);
            }
        }
        if !ok.iter().any(|c| c.id == t.id) {
            return Ok(None);
        }
        let sp_parent = self.parent(sp).map(|p| p.0);
        let mut near: Vec<&Part> = Vec::new();
        match recv {
            "bare" => near.extend(ok.iter().filter(|c| c.file == sp.file)),
            "self" if sp_parent.is_some() => {
                for c in &ok {
                    if self.parent(c).map(|p| p.0) == sp_parent {
                        near.push(c);
                    }
                }
            }
            _ => {}
        }
        let targets: Vec<(i64, &'static str)> = if near.len() == 1 {
            vec![(near[0].id, "exact")]
        } else if !near.is_empty() {
            near.iter().map(|c| (c.id, "by-name")).collect()
        } else {
            let mut via: Vec<(i64, &'static str)> = Vec::new();
            if recv == "bare" {
                if !self.sights.contains_key(repo) {
                    self.sights
                        .insert(repo.to_string(), Sight::load(self.store, repo)?);
                }
                let sight = &self.sights[repo];
                for c in &ok {
                    if let Some(how) = sight.imports(&sp.path, &c.path) {
                        via.push((c.id, how));
                    }
                }
            }
            if via.len() == 1 {
                via
            } else if !via.is_empty() {
                via.iter().map(|&(c, _)| (c, "by-name")).collect()
            } else {
                ok.iter()
                    .filter(|c| c.id != sp.id)
                    .map(|c| (c.id, "by-name"))
                    .collect()
            }
        };
        if targets.len() > self.too_common(repo)? && targets.iter().all(|t| t.1 == "by-name") {
            return Ok(None);
        }
        Ok(targets.iter().find(|x| x.0 == t.id).map(|x| x.1))
    }
}

/// Facts for each hit, in order. `with_changed` also reads when each file last changed (one git pass per
/// repo of the hits, never one per hit).
pub fn of(store: &Store, hits: &[Hit], with_changed: bool) -> Result<Vec<Facts>> {
    let mut sc = Scope {
        store,
        parents: HashMap::new(),
        sights: HashMap::new(),
        sizes: HashMap::new(),
    };
    let total: i64 = store
        .conn
        .query_row("SELECT count(*) FROM parts", [], |r| r.get(0))?;
    let too_common = (total as f64).sqrt().ceil() as usize;
    let mut info = store.conn.prepare(&format!(
        "SELECT {PART_COLS}, p.shash FROM parts p JOIN files f ON f.id = p.file_id WHERE p.id = ?1"
    ))?;
    let mut same_name = store
        .conn
        .prepare("SELECT lang FROM parts WHERE name = ?1 AND kind IN ('fn','method')")?;
    let mut named = store.conn.prepare(&format!(
        "SELECT {PART_COLS} FROM parts p JOIN files f ON f.id = p.file_id
         WHERE p.name = ?1 AND f.repo = ?2 AND p.kind IN ('fn','method')"
    ))?;
    let mut callers_of = store.conn.prepare(&format!(
        "SELECT r.recv, {PART_COLS}, f.repo FROM refs r JOIN parts p ON p.id = r.part_id
         JOIN files f ON f.id = p.file_id WHERE r.name = ?1"
    ))?;
    let mut copies = store.conn.prepare(
        "SELECT f.repo, count(*) FROM parts p JOIN files f ON f.id = p.file_id
         WHERE p.shash = ?1 AND p.id != ?2 GROUP BY f.repo ORDER BY f.repo",
    )?;
    let mut is_entry = store.conn.prepare(
        "SELECT 1 FROM entry_roots WHERE part_id = ?1
         UNION ALL
         SELECT 1 FROM entry_refs er JOIN entries e ON e.id = er.entry_id JOIN files f ON f.id = e.file_id
         WHERE er.name = ?2 AND f.repo = ?3 LIMIT 1",
    )?;
    let mut out = Vec::with_capacity(hits.len());
    for h in hits {
        let (t, shash): (Part, String) =
            info.query_row([h.id], |r| Ok((part_row(r, 0)?, r.get(9)?)))?;
        let fam = family(&t.lang);
        let mut f = Facts {
            callable: matches!(h.kind.as_str(), "fn" | "method"),
            ..Facts::default()
        };
        let mut repos: BTreeSet<String> = BTreeSet::from([h.repo.clone()]);
        let mut callers: BTreeSet<(bool, String)> = BTreeSet::new();
        if f.callable {
            f.entry = is_entry
                .query_row(rusqlite::params![h.id, t.name, h.repo], |_| Ok(()))
                .is_ok();
            let langs: Vec<String> = same_name
                .query_map([&t.name], |r| r.get::<_, String>(0))?
                .collect::<rusqlite::Result<_>>()?;
            f.common = langs.iter().filter(|l| family(l) == fam).count() > too_common;
            f.no_test_detection = matches!(fam, "shell" | "other");
        }
        if f.callable && !f.common {
            let cands: Vec<Part> = named
                .query_map(rusqlite::params![t.name, h.repo], |r| part_row(r, 0))?
                .collect::<rusqlite::Result<_>>()?;
            let t_test = is_test(&t.path, &t.name, &t.qname);
            let member = h.kind == "method";
            let rows = callers_of
                .query_map([&t.name], |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        part_row(r, 1)?,
                        r.get::<_, String>(10)?,
                    ))
                })?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            for (recv, sp, repo) in rows {
                let sp_test = is_test(&sp.path, &sp.name, &sp.qname);
                if repo == h.repo {
                    if sp.id == t.id {
                        continue;
                    }
                    let Some(how) = sc.reaches(&h.repo, &sp, &recv, &cands, &t)? else {
                        continue;
                    };
                    if sp_test && t_test {
                        continue;
                    }
                    callers.insert((sp_test, format!("{}::{}", sp.path, sp.qname)));
                    f.by_name |= how == "by-name";
                } else {
                    let fits = match recv.as_str() {
                        "bare" => fam == "csharp" || !member,
                        "self" => member,
                        _ => true,
                    };
                    if family(&sp.lang) == fam
                        && fits
                        && callers.insert((sp_test, format!("{repo}:{}::{}", sp.path, sp.qname)))
                    {
                        f.by_name = true;
                        repos.insert(repo);
                    }
                }
            }
            f.tested_by = callers.iter().filter(|(t, _)| *t).count();
            f.used_by = callers.iter().filter(|(t, _)| !*t).count();
        }
        let mut n_copies = 0usize;
        let mut copy_repos = Vec::new();
        for row in copies
            .query_map(rusqlite::params![shash, h.id], |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?
        {
            n_copies += row.1 as usize;
            repos.insert(row.0.clone());
            copy_repos.push(row.0);
        }
        // The same rule `same` uses: a shape shared by more parts than sqrt(parts) is boilerplate.
        if n_copies + 1 > too_common {
            f.common_shape = true;
        } else {
            f.copies = n_copies;
            f.copy_repos = copy_repos;
        }
        f.repos = repos.len();
        out.push(f);
    }
    if with_changed {
        let mut seen: HashMap<String, Dirty> = HashMap::new();
        for (h, f) in hits.iter().zip(out.iter_mut()) {
            f.changed = last_changed(store, &mut seen, &h.repo, &h.path);
        }
    }
    Ok(out)
}

impl Facts {
    /// The facts as one phrase: `tested by 3, used in 4 places, no copies`.
    pub fn text(&self) -> String {
        let mut parts: Vec<String> = Vec::new();
        let about = if self.by_name { "about " } else { "" };
        if self.callable {
            if self.common {
                parts.push("callers not counted (name too common)".into());
            } else {
                if !self.no_test_detection {
                    parts.push(match self.tested_by {
                        0 => "no tests found".into(),
                        n => format!("tested by {about}{n}"),
                    });
                }
                match self.used_by {
                    0 if self.entry => {}
                    0 => parts.push("no callers found".into()),
                    1 => parts.push(format!("used in {about}1 place")),
                    n => parts.push(format!("used in {about}{n} places")),
                }
            }
        }
        parts.push(match self.copies {
            _ if self.common_shape => "common shape".into(),
            0 => "no copies".into(),
            n => {
                let mut repos = self.copy_repos.clone();
                repos.dedup();
                let noun = if n == 1 { "copy" } else { "copies" };
                if repos.iter().all(String::is_empty) {
                    format!("{n} {noun}")
                } else {
                    format!("{n} {noun} in {}", repos.join(", "))
                }
            }
        });
        if self.repos > 1 {
            parts.push(format!("across {} repos", self.repos));
        }
        if let Some(c) = self.changed {
            let src = match c.source {
                "git" => "",
                "uncommitted" => " (uncommitted)",
                _ => " (file time)",
            };
            parts.push(format!("changed {}{src}", date(c.ts)));
        }
        parts.join(", ")
    }

    /// Order key inside a group of equal text scores: tested first, then how much reaches it.
    pub fn rank(&self) -> (bool, usize) {
        (self.tested_by > 0, self.tested_by + self.used_by)
    }
}

/// `YYYY-MM-DD` of a unix time (proleptic Gregorian, UTC).
pub fn date(ts: i64) -> String {
    let z = ts.div_euclid(86_400) + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!("{y:04}-{m:02}-{d:02}")
}

/// Files of a repo that differ from its HEAD, read once per repo and call.
pub struct Dirty {
    files: HashSet<String>,
}

fn dirty_of(store: &Store, repo: &str) -> Dirty {
    let _ = refresh_changes(store, repo);
    let out = Command::new("git")
        .arg("-C")
        .arg(store.abs(repo, ""))
        .args(["diff", "--name-only", "-z", "--relative", "HEAD"])
        .stderr(Stdio::null())
        .output();
    let files = match out {
        Ok(o) if o.status.success() => o
            .stdout
            .split(|b| *b == 0)
            .filter(|p| !p.is_empty())
            .map(|p| String::from_utf8_lossy(p).into_owned())
            .collect(),
        _ => HashSet::new(),
    };
    Dirty { files }
}

/// When a file last changed. One `git log --name-only` pass per repo fills the `changed` table; it runs again
/// only when the repo's HEAD is no longer the one the table was built from, and `seen` holds what one call has
/// already asked git, so no hit spawns a process. A file with uncommitted edits, or one no commit touched,
/// takes its modification time.
pub fn last_changed(
    store: &Store,
    seen: &mut HashMap<String, Dirty>,
    repo: &str,
    path: &str,
) -> Option<Changed> {
    let dirty = seen
        .entry(repo.to_string())
        .or_insert_with(|| dirty_of(store, repo));
    let by_time = || {
        store
            .conn
            .query_row(
                "SELECT mtime FROM files WHERE repo = ?1 AND path = ?2",
                [repo, path],
                |r| r.get::<_, i64>(0),
            )
            .ok()
    };
    if dirty.files.contains(path) {
        if let Some(ns) = by_time() {
            return Some(Changed {
                ts: ns / 1_000_000_000,
                source: "uncommitted",
            });
        }
    }
    if let Ok(ts) = store.conn.query_row(
        "SELECT ts FROM changed WHERE repo = ?1 AND path = ?2",
        [repo, path],
        |r| r.get::<_, i64>(0),
    ) {
        return Some(Changed { ts, source: "git" });
    }
    by_time().map(|ns| Changed {
        ts: ns / 1_000_000_000,
        source: "file time",
    })
}

fn refresh_changes(store: &Store, repo: &str) -> Result<()> {
    let root = store.abs(repo, "");
    let head = Command::new("git")
        .arg("-C")
        .arg(&root)
        .args(["rev-parse", "HEAD"])
        .stderr(Stdio::null())
        .output()?;
    if !head.status.success() {
        return Ok(());
    }
    let head = String::from_utf8_lossy(&head.stdout).trim().to_string();
    let known: Option<String> = store
        .conn
        .query_row("SELECT head FROM heads WHERE repo = ?1", [repo], |r| {
            r.get(0)
        })
        .ok();
    if known.as_deref() == Some(head.as_str()) {
        return Ok(());
    }
    let mut child = Command::new("git")
        .arg("-C")
        .arg(&root)
        .args([
            "-c",
            "core.quotepath=off",
            "log",
            "--relative",
            "--format=commit:%ct",
            "--name-only",
        ])
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()?;
    let mut newest: HashMap<String, i64> = HashMap::new();
    let mut ts = 0i64;
    if let Some(out) = child.stdout.take() {
        for line in BufReader::new(out).lines().map_while(Result::ok) {
            if let Some(t) = line.strip_prefix("commit:") {
                ts = t.trim().parse().unwrap_or(0);
            } else if !line.is_empty() {
                let e = newest.entry(line).or_insert(ts);
                *e = (*e).max(ts);
            }
        }
    }
    child.wait()?;
    let tx = store.conn.unchecked_transaction()?;
    tx.execute("DELETE FROM changed WHERE repo = ?1", [repo])?;
    {
        let mut ins = tx.prepare("INSERT INTO changed(repo, path, ts) VALUES(?1,?2,?3)")?;
        for (p, t) in &newest {
            ins.execute(rusqlite::params![repo, p, t])?;
        }
    }
    tx.execute(
        "INSERT INTO heads(repo, head) VALUES(?1,?2) ON CONFLICT(repo) DO UPDATE SET head = excluded.head",
        [repo, head.as_str()],
    )?;
    tx.commit()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::date;

    #[test]
    fn dates_from_unix_time() {
        assert_eq!(date(0), "1970-01-01");
        assert_eq!(date(1_797_120_000), "2026-12-13");
    }
}
