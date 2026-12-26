//! The parts closest to a task or to the name of something about to be written, cheap enough to ask before writing:
//! the search of `find`, then only what is close enough to be worth a look. The index is read as it is.

use crate::parse::{Lang, split_words};
use crate::query::{self, FindOpts, Hit};
use crate::store::{Root, Store, base_repo, in_employer_folder, resolved};
use anyhow::Result;
use rusqlite::OptionalExtension;
use serde::Serialize;
use std::collections::HashSet;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::time::Instant;

const SHOWN: usize = 3;

/// Words of a task that say how to write and not what for: matched in a name they count, missing they cost nothing.
const FILLER: &[&str] = &[
    "a",
    "an",
    "and",
    "the",
    "to",
    "of",
    "for",
    "from",
    "in",
    "on",
    "with",
    "that",
    "which",
    "into",
    "by",
    "or",
    "is",
    "are",
    "be",
    "it",
    "its",
    "this",
    "we",
    "i",
    "add",
    "write",
    "new",
    "create",
    "implement",
    "make",
    "function",
    "fn",
    "method",
    "helper",
    "struct",
    "type",
    "class",
    "code",
    "rust",
    "python",
    "typescript",
    "javascript",
    "swift",
    "kotlin",
    "string",
    "value",
    "given",
    "like",
    "takes",
    "returns",
    "return",
    "should",
    "need",
    "small",
    "some",
    "one",
    "get",
    "given",
    "each",
    "all",
    "when",
    "then",
    "so",
    "as",
    "at",
    "not",
    "no",
];
/// One word names that many parts carry for unrelated jobs.
const GENERIC: &[&str] = &[
    "add", "apply", "build", "check", "close", "default", "format", "from", "get", "handle",
    "init", "load", "main", "new", "next", "open", "parse", "read", "render", "run", "set",
    "start", "stop", "test", "update", "write",
];
/// Short forms that are no prefix of their word, or too short to count as one.
const SAME: &[(&str, &str)] = &[
    ("cfg", "config"),
    ("dir", "directory"),
    ("dur", "duration"),
    ("fmt", "format"),
    ("len", "length"),
    ("msg", "message"),
    ("str", "string"),
];

/// What is about to be written.
#[derive(Debug, Default, Clone)]
pub struct Ask {
    pub task: Option<String>,
    pub names: Vec<String>,
    /// The repo the caller works in: its parts rank higher, the others stay.
    pub repo: Option<String>,
    /// The file being written, relative to `repo`.
    pub file: Option<String>,
    /// Only parts of this language; TypeScript and JavaScript count as one.
    pub lang: Option<String>,
}

#[derive(Debug, Clone)]
pub struct Near {
    pub hit: Hit,
    /// The first line of the part's doc comment.
    pub summary: Option<String>,
    /// Parts of the same repo that call this name, matched by name alone; tests are not counted.
    pub callers: usize,
    /// The asked name this answers; none when the task found it.
    pub asked: Option<String>,
    /// 0 to 1: how much of what was asked the part's name, signature and doc carry.
    pub score: f64,
}

impl Near {
    pub fn line(&self) -> String {
        format!("{}  ({} caller(s))", self.hit.line(), self.callers)
    }
}

fn stem(word: &str) -> &str {
    let n = word.len();
    if n > 5 && word.ends_with("ing") {
        &word[..n - 3]
    } else if n > 3 && word.ends_with('s') && !word.ends_with("ss") {
        &word[..n - 1]
    } else {
        word
    }
}

/// The singular of a word in "ies", beside `stem`'s: "directory" for "directories", where `stem` alone keeps
/// "cookie" for "cookies".
fn in_y(word: &str) -> Option<String> {
    (word.len() > 4)
        .then(|| word.strip_suffix("ies"))
        .flatten()
        .map(|head| format!("{head}y"))
}

fn same(a: &str, b: &str) -> bool {
    let (ay, by) = (in_y(a), in_y(b));
    [Some(stem(a)), ay.as_deref()]
        .into_iter()
        .flatten()
        .any(|a| {
            [Some(stem(b)), by.as_deref()]
                .into_iter()
                .flatten()
                .any(|b| same_stem(a, b))
        })
}

fn same_stem(a: &str, b: &str) -> bool {
    let (short, long) = if a.len() <= b.len() { (a, b) } else { (b, a) };
    short == long
        || (short.len() >= 4 && long.starts_with(short))
        || SAME
            .iter()
            .any(|&(s, l)| s == short && long.starts_with(stem(l)))
}

/// One thing asked for: a new name, or the task.
struct Wanted {
    /// The words a part has to carry.
    must: Vec<String>,
    /// The words that only count for it.
    may: Vec<String>,
    name: Option<String>,
}

impl Wanted {
    fn name(name: &str) -> Wanted {
        let leaf = name.rsplit(['.', ':']).next().unwrap_or(name);
        Wanted {
            must: split_words(leaf),
            may: Vec::new(),
            name: Some(name.to_string()),
        }
    }

    fn task(task: &str) -> Wanted {
        let (may, must) = split_words(task)
            .into_iter()
            // A number is a value in the example, not what the part is for.
            .filter(|w| w.len() > 1 && !w.chars().any(|c| c.is_ascii_digit()))
            .partition(|w| FILLER.contains(&w.as_str()));
        Wanted {
            must: unique(must),
            may: unique(may),
            name: None,
        }
    }

    /// How close a part is, or none when it is not close enough to mention.
    fn close(&self, name: &str, rest: &str) -> Option<f64> {
        let named = split_words(name);
        let other = split_words(rest);
        let n = self.must.len();
        if n == 0 || named.is_empty() {
            return None;
        }
        let in_name = |w: &String| named.iter().any(|x| same(w, x));
        let in_name_count = self.must.iter().filter(|w| in_name(w)).count();
        let anywhere = self
            .must
            .iter()
            .filter(|w| in_name(w) || other.iter().any(|x| same(w, x)))
            .count();
        let exact = named.concat() == self.must.concat();
        let strong = match &self.name {
            // One word is close only as the whole name, and only when the word says something.
            Some(_) if n == 1 => exact && !GENERIC.contains(&self.must[0].as_str()),
            Some(_) => {
                exact || in_name_count == n || (in_name_count >= 2 && 3 * in_name_count >= 2 * n)
            }
            None => {
                let called = in_name_count + self.may.iter().filter(|w| in_name(w)).count();
                exact
                    || (in_name_count >= 2 && 2 * anywhere >= n)
                    || (in_name_count >= 1 && anywhere >= 3 && 5 * anywhere >= 3 * n)
                    // Half of a short task in the name, the verb of the task with it: `add` for "add numbers".
                    || (called >= 2 && anywhere >= 1 && 2 * anywhere >= n)
                    || (n == 1 && in_name_count == 1 && named.len() <= 2)
            }
        };
        if !strong {
            return None;
        }
        if exact {
            return Some(1.0);
        }
        let (named_part, any_part) = (in_name_count as f64 / n as f64, anywhere as f64 / n as f64);
        let score = match self.name {
            Some(_) => 0.8 * named_part + 0.2 * any_part,
            None => (named_part + any_part) / 2.0,
        };
        // A name with words nobody asked for is a little further off.
        let extra = named.len().saturating_sub(in_name_count) as f64;
        Some((score * 100.0 - extra).clamp(1.0, 99.0).round() / 100.0)
    }
}

fn unique(words: Vec<String>) -> Vec<String> {
    let mut seen = HashSet::new();
    words
        .into_iter()
        .filter(|w| seen.insert(w.clone()))
        .collect()
}

fn family(lang: &str) -> &str {
    match lang {
        "typescript" | "tsx" | "javascript" => "js",
        other => other,
    }
}

/// The closest parts, best first, at most three over everything asked. Asked names come before the task.
pub fn near(store: &Store, ask: &Ask) -> Result<Vec<Near>> {
    let mut wanted: Vec<Wanted> = ask.names.iter().map(|n| Wanted::name(n)).collect();
    wanted.extend(ask.task.iter().map(|t| Wanted::task(t)));
    let opts = FindOpts {
        here: ask.repo.as_deref().map(|r| base_repo(r).to_string()),
        ..FindOpts::default()
    };
    let lang = ask.lang.clone().or_else(|| {
        ask.file
            .as_deref()
            .and_then(Lang::from_path)
            .map(|l| l.name().to_string())
    });
    let mut doc = store.conn.prepare(
        "SELECT p.doc FROM parts p JOIN files f ON f.id = p.file_id
         WHERE p.name = ?3 AND p.start_line = ?4 AND f.repo = ?1 AND f.path = ?2",
    )?;
    // As deep as `find` looks, grown with the index.
    let pool = query::depth(store)?;
    let mut found: Vec<Near> = Vec::new();
    for w in &wanted {
        let mut words: Vec<&str> = w.must.iter().map(String::as_str).collect();
        words.extend(w.must.iter().map(|w| stem(w)));
        let singular: Vec<String> = w.must.iter().filter_map(|w| in_y(w)).collect();
        words.extend(singular.iter().map(String::as_str));
        if words.is_empty() {
            continue;
        }
        // `find` refuses a query of nothing but stop words; so is there nothing to look for. Any other failure is
        // one: an index that cannot be searched has not said that nothing is close.
        let words = words.join(" ");
        if query::searchable(&words).is_err() {
            continue;
        }
        let hits = query::candidates(store, &words, &opts, pool)?;
        let asks_tests = w.must.iter().any(|w| stem(w) == "test");
        let mut mine: Vec<Near> = Vec::new();
        for hit in hits {
            // A worktree's parts are its repo's once more.
            if hit.repo.contains('@') {
                continue;
            }
            if lang
                .as_deref()
                .is_some_and(|l| family(l) != family(&hit.lang))
            {
                continue;
            }
            if !asks_tests && crate::graph::is_test(&hit.path, &hit.name, &hit.qname) {
                continue;
            }
            // The part being rewritten is not something to reuse.
            let own = ask.file.as_deref() == Some(hit.path.as_str())
                && ask.repo.as_deref().is_none_or(|r| base_repo(r) == hit.repo)
                && ask.names.iter().any(|n| *n == hit.name || *n == hit.qname);
            if own {
                continue;
            }
            let text: String = doc
                .query_row(
                    rusqlite::params![hit.repo, hit.path, hit.name, hit.start_line],
                    |r| r.get(0),
                )
                .optional()?
                .unwrap_or_default();
            let Some(score) = w.close(&hit.name, &format!("{} {} {text}", hit.qname, hit.sig))
            else {
                continue;
            };
            mine.push(Near {
                hit,
                summary: text
                    .lines()
                    .map(str::trim)
                    .find(|l| !l.is_empty())
                    .map(str::to_string),
                callers: 0,
                asked: w.name.clone(),
                score,
            });
        }
        // Stable: parts of one score keep the order `find` gave them.
        mine.sort_by(|a, b| b.score.total_cmp(&a.score));
        for part in mine {
            let again = found.iter().any(|f| {
                (f.hit.repo == part.hit.repo && f.hit.path == part.hit.path && f.hit.qname == part.hit.qname)
                    // The same text in another place says nothing more.
                    || f.hit.chash == part.hit.chash
            });
            if !again && found.len() < SHOWN {
                found.push(part);
            }
        }
    }
    count_callers(store, &mut found)?;
    Ok(found)
}

fn count_callers(store: &Store, found: &mut [Near]) -> Result<()> {
    if found.is_empty() {
        return Ok(());
    }
    let holes = vec!["?"; found.len()].join(",");
    let mut st = store.conn.prepare(&format!(
        "SELECT r.name, f.repo, f.path, p.start_line, p.name, p.qname FROM refs r
         JOIN parts p ON p.id = r.part_id JOIN files f ON f.id = p.file_id WHERE r.name IN ({holes})"
    ))?;
    let rows = st
        .query_map(
            rusqlite::params_from_iter(found.iter().map(|f| &f.hit.name)),
            |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, i64>(3)?,
                    r.get::<_, String>(4)?,
                    r.get::<_, String>(5)?,
                ))
            },
        )?
        .collect::<rusqlite::Result<HashSet<_>>>()?;
    for near in found {
        let h = &near.hit;
        near.callers = rows
            .iter()
            .filter(|(name, repo, path, line, part, qname)| {
                *name == h.name
                    && *repo == h.repo
                    && !(*path == h.path && *line == h.start_line)
                    && !crate::graph::is_test(path, part, qname)
            })
            .count();
    }
    Ok(())
}

/// The answer as text: the parts and the next step, or one line when nothing is close.
pub fn lines(task: &str, found: &[Near]) -> String {
    if found.is_empty() {
        return format!("context: task {task:?}; nothing close in the index, write it\n");
    }
    let mut out = format!("context: task {task:?}; {} close part(s)\n", found.len());
    for f in found {
        let _ = writeln!(out, "  {}", f.line());
    }
    let first = &found[0].hit;
    let _ = writeln!(
        out,
        "next: show {}:{} and reuse or extend it before writing a new one",
        first.place(),
        first.start_line
    );
    out
}

#[derive(Debug, Serialize)]
pub struct Similar {
    /// `repo:path:qualified name`, the same while the part keeps its place and name.
    pub id: String,
    pub repo: String,
    pub path: String,
    pub line: i64,
    pub end_line: i64,
    pub kind: String,
    pub name: String,
    pub signature: String,
    pub summary: Option<String>,
    pub score: f64,
    pub callers: usize,
    #[serde(rename = "for")]
    pub asked: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct Guide {
    pub id: String,
    pub text: String,
    pub source: Option<String>,
}

/// The edit tool to write through, with its arguments save the new code. Not offered yet.
#[derive(Debug, Serialize)]
pub struct Write {
    pub tool: &'static str,
    pub args: serde_json::Value,
}

#[derive(Debug, Serialize)]
pub struct Report {
    pub version: u32,
    pub repo: Option<String>,
    pub not_checked: Option<String>,
    pub similar: Vec<Similar>,
    pub guides: Vec<Guide>,
    pub write: Option<Write>,
    pub cpu_ms: u64,
    pub wall_ms: u64,
}

impl Report {
    /// Nothing was looked at, and why.
    pub fn failed(why: String) -> Report {
        Report {
            version: 1,
            repo: None,
            not_checked: Some(why),
            similar: Vec::new(),
            guides: Vec::new(),
            write: None,
            cpu_ms: 0,
            wall_ms: 0,
        }
    }
}

/// Where the index is and what it covers.
pub struct Places {
    pub roots: Vec<Root>,
    pub db: PathBuf,
}

/// The question as a caller puts it: `path` is the file being written, absolute or relative to `repo`.
#[derive(Debug, Default)]
pub struct Request {
    pub ask: Ask,
    pub path: Option<PathBuf>,
}

/// The repo and repo-relative path of a file that need not exist yet.
fn placed(roots: &[Root], path: &Path) -> Option<(String, String)> {
    let real = resolved(path)?;
    roots
        .iter()
        .filter_map(|r| {
            let root = r.path.canonicalize().ok()?;
            let rel = real
                .strip_prefix(&root)
                .ok()?
                .to_string_lossy()
                .replace('\\', "/");
            Some((root.components().count(), r.name.as_str(), rel))
        })
        .max_by_key(|(depth, ..)| *depth)
        .map(|(_, name, rel)| {
            // A file of a worktree is the repo's file: the worktree may be a root of its own, named
            // `repo@branch`, or lie inside its repo's.
            let rel = match rel.strip_prefix(".claude/worktrees/") {
                Some(under) => under
                    .split_once('/')
                    .map_or("", |(_, rest)| rest)
                    .to_string(),
                None => rel,
            };
            (base_repo(name).to_string(), rel)
        })
}

fn look(places: Places, request: &Request, report: &mut Report) -> Result<()> {
    let mut ask = request.ask.clone();
    if let Some(path) = &request.path {
        let full = match &ask.repo {
            Some(repo) if path.is_relative() => places
                .roots
                .iter()
                .find(|r| r.name == *repo)
                .map_or_else(|| path.clone(), |r| r.path.join(path)),
            _ => path.clone(),
        };
        anyhow::ensure!(
            !in_employer_folder(&full),
            "{} is in the employer folder, which is never read",
            path.display()
        );
        match placed(&places.roots, &full) {
            Some((repo, file)) => {
                ask.repo = Some(repo);
                ask.file = Some(file);
            }
            // Outside every root: its language still narrows the search.
            None => ask.file = Some(path.to_string_lossy().into_owned()),
        }
    }
    let mut store = match Store::read_only(&places.db) {
        Ok(Ok(store)) => store,
        Ok(Err(version)) => anyhow::bail!(
            "the index is schema {version}, this binary reads {}: run `brickyard index`",
            Store::SCHEMA
        ),
        Err(e) => anyhow::bail!(
            "no index at {}: {e:#}; run `brickyard index`",
            places.db.display()
        ),
    };
    store.roots = places.roots;
    report.repo = ask.repo.clone();
    report.similar = near(&store, &ask)?
        .into_iter()
        .map(|n| Similar {
            id: format!("{}:{}:{}", n.hit.repo, n.hit.path, n.hit.qname),
            repo: n.hit.repo,
            path: n.hit.path,
            line: n.hit.start_line,
            end_line: n.hit.end_line,
            kind: n.hit.kind,
            name: n.hit.qname,
            signature: n.hit.sig,
            summary: n.summary,
            score: n.score,
            callers: n.callers,
            asked: n.asked,
        })
        .collect();
    Ok(())
}

pub fn run(places: Places, request: &Request) -> Report {
    let started = Instant::now();
    let mut report = Report::failed(String::new());
    report.not_checked = None;
    if let Err(e) = look(places, request, &mut report) {
        report.not_checked = Some(format!("{e:#}"));
    }
    report.cpu_ms = crate::check::cpu_ms();
    report.wall_ms = started.elapsed().as_millis() as u64;
    report
}

/// The report as text, for a person asking with the flags.
pub fn report_lines(report: &Report) -> String {
    if let Some(why) = &report.not_checked {
        return format!("context: not checked: {why}\n");
    }
    if report.similar.is_empty() {
        return "context: nothing close in the index, write it\n".into();
    }
    let mut out = format!("context: {} close part(s)\n", report.similar.len());
    for s in &report.similar {
        let _ = writeln!(
            out,
            "  {}:{}:{}-{} {} {}  {}  ({} caller(s))",
            s.repo, s.path, s.line, s.end_line, s.kind, s.name, s.signature, s.callers
        );
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn words_match_across_plurals_and_short_forms() {
        assert!(same("parses", "parse"));
        assert!(same("fmt", "format"));
        assert!(same("directories", "dir"));
        assert!(same("cookies", "cookie"));
        assert!(same("directories", "directory"));
        assert!(!same("run", "running_total"));
        assert!(!same("part", "path"));
    }

    #[test]
    fn a_task_is_reduced_to_what_it_is_for() {
        let w = Wanted::task("write a new Rust function that parses a duration string like \"5m\"");
        assert_eq!(w.must, ["parses", "duration"]);
        assert!(
            w.close("parse_duration", "fn parse_duration(s: &str)")
                .is_some()
        );
        assert!(
            w.close("parse", "pub fn parse(v: &Value, default_duration_ms: u64)")
                .is_none()
        );
    }
}
