//! Facts about a part, each computed from the store: who tests it, who uses it, which repos it is in, when it
//! last changed, and where the same shape exists elsewhere. Callers inside the part's own repo come from the
//! repo's call graph (exact where the graph can say so); callers in other repos are found by name only, so any
//! count that rests on a name prints as "about N".

use crate::graph::{self, family, is_test};
use crate::query::Hit;
use crate::store::Store;
use anyhow::Result;
use std::collections::{BTreeSet, HashMap};
use std::io::{BufRead, BufReader};
use std::process::{Command, Stdio};

#[derive(Debug, Clone, Default)]
pub struct Facts {
    /// Functions and methods have callers; a type's uses are not counted, so none are claimed.
    pub callable: bool,
    pub tested_by: usize,
    pub used_by: usize,
    /// Some counted caller was matched by name alone.
    pub by_name: bool,
    /// The name is shared by too many parts for a caller count to mean anything.
    pub common: bool,
    pub copies: usize,
    pub copy_repos: Vec<String>,
    /// Repos holding the part, a caller of it or a same-shape copy.
    pub repos: usize,
    pub changed: Option<Changed>,
}

#[derive(Debug, Clone, Copy)]
pub struct Changed {
    pub ts: i64,
    /// `git` (last commit touching the file) or `file time` (no commit: the file's modification time).
    pub source: &'static str,
}

type Callers = HashMap<String, Vec<(String, &'static str)>>;

/// Per-repo call and test edges keyed by the target's `path::qname`.
struct RepoEdges {
    calls: Callers,
    tests: Callers,
}

fn repo_edges(store: &Store, repo: &str) -> Result<RepoEdges> {
    let mut calls: Callers = HashMap::new();
    let mut tests: Callers = HashMap::new();
    for e in graph::edges(store, repo)? {
        let into = match e.kind {
            "calls" => &mut calls,
            "tests" => &mut tests,
            _ => continue,
        };
        into.entry(e.to).or_default().push((e.from, e.how));
    }
    Ok(RepoEdges { calls, tests })
}

fn caller_is_test(id: &str) -> bool {
    let (path, qname) = id.split_once("::").unwrap_or((id, ""));
    let name = qname.rsplit('.').next().unwrap_or(qname);
    is_test(path, name, qname)
}

/// Facts for each hit, in order. `with_changed` also runs the (cached) git pass for the repos of the hits.
pub fn of(store: &Store, hits: &[Hit], with_changed: bool) -> Result<Vec<Facts>> {
    let mut graphs: HashMap<String, RepoEdges> = HashMap::new();
    let total: i64 = store
        .conn
        .query_row("SELECT count(*) FROM parts", [], |r| r.get(0))?;
    let too_common = (total as f64).sqrt().ceil() as usize;
    let mut info = store
        .conn
        .prepare("SELECT p.lang, p.shash, p.name FROM parts p WHERE p.id = ?1")?;
    let mut same_name = store
        .conn
        .prepare("SELECT lang FROM parts WHERE name = ?1 AND kind IN ('fn','method')")?;
    let mut elsewhere = store.conn.prepare(
        "SELECT p.id, p.lang, f.repo, f.path, p.name, p.qname, r.recv
         FROM refs r JOIN parts p ON p.id = r.part_id JOIN files f ON f.id = p.file_id
         WHERE r.name = ?1 AND f.repo != ?2",
    )?;
    let mut copies = store.conn.prepare(
        "SELECT f.repo, count(*) FROM parts p JOIN files f ON f.id = p.file_id
         WHERE p.shash = ?1 AND p.id != ?2 GROUP BY f.repo ORDER BY f.repo",
    )?;
    let mut out = Vec::with_capacity(hits.len());
    for h in hits {
        let (lang, shash, name): (String, String, String) =
            info.query_row([h.id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?;
        let fam = family(&lang);
        let mut f = Facts {
            callable: matches!(h.kind.as_str(), "fn" | "method"),
            ..Facts::default()
        };
        let mut repos: BTreeSet<String> = BTreeSet::from([h.repo.clone()]);
        let mut callers: BTreeSet<(bool, String)> = BTreeSet::new();
        if f.callable {
            let langs: Vec<String> = same_name
                .query_map([&name], |r| r.get::<_, String>(0))?
                .collect::<rusqlite::Result<_>>()?;
            f.common = langs.iter().filter(|l| family(l) == fam).count() > too_common;
        }
        if f.callable && !f.common {
            let g = match graphs.get(&h.repo) {
                Some(g) => g,
                None => graphs
                    .entry(h.repo.clone())
                    .or_insert(repo_edges(store, &h.repo)?),
            };
            let key = format!("{}::{}", h.path, h.qname);
            for (from, how) in g.calls.get(&key).into_iter().flatten() {
                if *from != key && !caller_is_test(from) {
                    callers.insert((false, from.clone()));
                    f.by_name |= *how == "by-name";
                }
            }
            for (from, how) in g.tests.get(&key).into_iter().flatten() {
                callers.insert((true, from.clone()));
                f.by_name |= *how == "by-name";
            }
            let member = h.kind == "method";
            let rows = elsewhere
                .query_map(rusqlite::params![name, h.repo], |r| {
                    Ok((
                        r.get::<_, String>(1)?,
                        r.get::<_, String>(2)?,
                        r.get::<_, String>(3)?,
                        r.get::<_, String>(4)?,
                        r.get::<_, String>(5)?,
                        r.get::<_, String>(6)?,
                    ))
                })?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            for (l, repo, path, cname, cq, recv) in rows {
                let fits = match recv.as_str() {
                    "bare" => fam == "csharp" || !member,
                    "self" => member,
                    _ => true,
                };
                if family(&l) == fam && fits {
                    let id = format!("{repo}:{path}::{cq}");
                    let test = is_test(&path, &cname, &cq);
                    if callers.insert((test, id)) {
                        f.by_name = true;
                        repos.insert(repo);
                    }
                }
            }
            f.tested_by = callers.iter().filter(|(t, _)| *t).count();
            f.used_by = callers.iter().filter(|(t, _)| !*t).count();
        }
        for row in copies
            .query_map(rusqlite::params![shash, h.id], |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?
        {
            f.copies += row.1 as usize;
            repos.insert(row.0.clone());
            f.copy_repos.push(row.0);
        }
        f.repos = repos.len();
        out.push(f);
    }
    if with_changed {
        for (h, f) in hits.iter().zip(out.iter_mut()) {
            f.changed = last_changed(store, &h.repo, &h.path);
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
                parts.push(match self.tested_by {
                    0 => "not tested".into(),
                    n => format!("tested by {about}{n}"),
                });
                parts.push(match self.used_by {
                    0 => "not used".into(),
                    1 => format!("used in {about}1 place"),
                    n => format!("used in {about}{n} places"),
                });
            }
        }
        parts.push(match self.copies {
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
            let src = if c.source == "git" {
                ""
            } else {
                " (file time)"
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

/// When a file last changed. One `git log --name-only` pass per repo fills the `changed` table; it runs again
/// only when the repo's HEAD is no longer the one the table was built from. A file no commit touched falls
/// back to its modification time.
pub fn last_changed(store: &Store, repo: &str, path: &str) -> Option<Changed> {
    let _ = refresh_changes(store, repo);
    if let Ok(ts) = store.conn.query_row(
        "SELECT ts FROM changed WHERE repo = ?1 AND path = ?2",
        [repo, path],
        |r| r.get::<_, i64>(0),
    ) {
        return Some(Changed { ts, source: "git" });
    }
    store
        .conn
        .query_row(
            "SELECT mtime FROM files WHERE repo = ?1 AND path = ?2",
            [repo, path],
            |r| r.get::<_, i64>(0),
        )
        .ok()
        .map(|ns| Changed {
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
