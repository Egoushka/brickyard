//! `show`: whatever a reader would otherwise page or grep for, several targets at once. A target is a part's name,
//! `path`, `path:line`, `path:from-to` or `path:name`, read from the checkout or from a commit.

use crate::fresh::Answer;
use crate::parse::{self, Lang};
use crate::query::{self, Hit, Shown};
use crate::sections;
use crate::store::{Store, base_repo, could_not_read};
use crate::{budget, git, graph, text};
use anyhow::{Context, Result, bail};
use rayon::prelude::*;
use std::borrow::Cow;
use std::cmp::Reverse;
use std::collections::BTreeMap;
use std::fmt::Write;
use std::path::{Path, PathBuf};

/// How `show` answers.
#[derive(Default)]
pub struct Options<'a> {
    /// Run the codex over the file of a part and list what it finds. It reads the whole repo, so only on request.
    pub findings: bool,
    /// Read this commit instead of the checkout.
    pub rev: Option<String>,
    /// The caller's directory: its repo wins between equal candidates.
    pub here: Option<&'a Path>,
    /// Names listed beside the printed one; None takes it from the store's size.
    pub depth: Option<usize>,
}

/// Every indexed source file as (repo, path).
fn source_files(store: &Store) -> Result<Vec<(String, String)>> {
    let mut st = store
        .conn
        .prepare("SELECT repo, path FROM files ORDER BY repo, path")?;
    let rows = st.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

/// The root that holds an existing file or directory, and the path inside it.
pub(crate) fn inside_root(store: &Store, path: &Path) -> Option<(String, String)> {
    let path = path.canonicalize().ok()?;
    store
        .roots
        .iter()
        .filter_map(|r| {
            let root = r.path.canonicalize().ok()?;
            let rel = path.strip_prefix(&root).ok()?;
            let rel = rel.to_string_lossy().replace('\\', "/");
            Some((root.components().count(), r.name.clone(), rel))
        })
        .max_by_key(|(depth, ..)| *depth)
        .map(|(_, repo, rel)| (repo, rel))
}

/// `path` without the folders that lead to `top`, when it starts with some of them or with all of them: how a file
/// reads when typed from above its root. Nothing has to exist, so it serves for a commit too.
pub(crate) fn below_root(top: &Path, path: &str) -> Option<String> {
    let top = top.canonicalize().unwrap_or_else(|_| top.to_path_buf());
    if Path::new(path).is_absolute() {
        let rel = Path::new(path).strip_prefix(&top).ok()?;
        return Some(rel.to_string_lossy().replace('\\', "/"));
    }
    let folders: Vec<&str> = top.iter().filter_map(|c| c.to_str()).collect();
    let typed: Vec<&str> = path.trim_start_matches("./").split('/').collect();
    let most = folders.len().min(typed.len().saturating_sub(1));
    let lead = (1..=most)
        .rev()
        .find(|&n| typed[..n] == folders[folders.len() - n..])?;
    Some(typed[lead..].join("/"))
}

/// The files `path` names in a list: the whole path, else the end of one. A worktree's copy answers only when
/// named or when nothing else does.
fn pick(all: &[(String, String)], repo: Option<&str>, path: &str) -> Vec<(String, String)> {
    let path = path.trim_start_matches("./");
    let tail = format!("/{path}");
    let matching = |exact: bool| -> Vec<(String, String)> {
        all.iter()
            .filter(|(r, _)| repo.is_none_or(|x| x == r))
            .filter(|(_, p)| if exact { p == path } else { p.ends_with(&tail) })
            .cloned()
            .collect()
    };
    let mut hits = matching(true);
    if hits.is_empty() {
        hits = matching(false);
    }
    if repo.is_none() && hits.iter().any(|(r, _)| !r.contains('@')) {
        hits.retain(|(r, _)| !r.contains('@'));
    }
    hits
}

/// Indexed source files a target names: `[repo:]path`, where the path is absolute, relative to the current
/// directory, repo-relative or the end of one.
pub fn files_named(store: &Store, at: &str) -> Result<Vec<(String, String)>> {
    if Lang::from_path(at).is_none() {
        return Ok(Vec::new());
    }
    let (repo, path) = query::split_repo(store, at);
    let all = source_files(store)?;
    if repo.is_none()
        && let Some(found) = inside_root(store, Path::new(path))
        && all.contains(&found)
    {
        return Ok(vec![found]);
    }
    Ok(pick(&all, repo.as_deref(), path))
}

pub(crate) fn place(repo: &str, path: &str) -> String {
    if repo.is_empty() {
        path.to_string()
    } else {
        format!("{repo}:{path}")
    }
}

/// A file's parts and constants in source order, nested ones indented: what a reader pages through a file to learn.
pub fn outline(store: &Store, repo: &str, path: &str) -> Result<String> {
    let full = store.abs(repo, path);
    // The index may hold the path from before it became a link to a secret.
    anyhow::ensure!(
        !text::secret_at(&full, path),
        "{} is withheld: it opens a file named as secret",
        place(repo, path)
    );
    let src = std::fs::read(full).with_context(|| format!("read {}", place(repo, path)))?;
    outline_of(&place(repo, path), path, &src)
}

fn outline_of(at: &str, path: &str, src: &[u8]) -> Result<String> {
    let lang = Lang::from_path(path).with_context(|| format!("no parser for {path}"))?;
    // Parts, constants and lines all come from the same text, so an old file reads the same in each.
    let text = parse::readable(src);
    let src = text.as_bytes();
    let parsed = parse::parse_file(lang, src);
    let lines: Vec<&[u8]> = src.split(|&b| b == b'\n').collect();
    let constants = parse::constants(lang, src);
    // (start byte, end byte, first line, last line, text, holds others)
    let mut rows: Vec<(usize, usize, usize, usize, Cow<str>, bool)> = parsed
        .parts
        .iter()
        .map(|p| {
            // A function held by a variable has only the name for a signature; its first line has the arguments.
            let sig = match lines.get(p.start_line - 1) {
                Some(line) if p.sig == p.name => {
                    Cow::Owned(String::from_utf8_lossy(line).trim().to_string())
                }
                _ => Cow::Borrowed(p.sig.as_str()),
            };
            (
                p.start_byte,
                p.end_byte,
                p.start_line,
                p.end_line,
                sig,
                true,
            )
        })
        .chain(constants.iter().map(|c| {
            let text = Cow::Borrowed(c.text.as_str());
            (
                c.start_byte,
                c.end_byte,
                c.start_line,
                c.end_line,
                text,
                false,
            )
        }))
        .collect();
    rows.sort_by_key(|r| (r.0, Reverse(r.1)));
    let mut out = format!(
        "{at}  lines {}, parts {}, constants {}\n",
        String::from_utf8_lossy(src).lines().count(),
        parsed.parts.len(),
        constants.len()
    );
    let mut open: Vec<usize> = Vec::new();
    for (start, end, first, last, text, holds) in rows {
        while open.last().is_some_and(|&e| start >= e) {
            open.pop();
        }
        let indent = "  ".repeat(open.len() + 1);
        writeln!(out, "{indent}{first}-{last} {text}")?;
        if holds {
            open.push(end);
        }
    }
    Ok(out)
}

/// What a target asks of a file.
#[derive(Clone, Copy)]
enum Want<'a> {
    Whole,
    Line(usize),
    Lines(usize, usize),
    Named(&'a str),
}

fn split_want(at: &str) -> (&str, Want<'_>) {
    let Some((path, tail)) = at.rsplit_once(':') else {
        return (at, Want::Whole);
    };
    if let Ok(line) = tail.parse() {
        return (path, Want::Line(line));
    }
    match tail.split_once('-') {
        Some((a, b)) if let (Ok(a), Ok(b)) = (a.parse(), b.parse()) => (path, Want::Lines(a, b)),
        _ => (at, Want::Whole),
    }
}

/// Whether every target is a line range of a file: those are read from the file alone, so nothing has to be indexed
/// first.
pub fn only_ranges(targets: &[String]) -> bool {
    targets
        .iter()
        .all(|t| matches!(split_want(t).1, Want::Lines(..)))
}

/// One answering run: the store, and what it has already listed or resolved.
struct Show<'a> {
    store: &'a Store,
    q: &'a Options<'a>,
    /// The caller's repo.
    mine: Option<String>,
    depth: usize,
    /// repo -> (commit id, `abc1234, date`); only the repos that have the ref.
    commits: BTreeMap<String, (String, String)>,
    listed: Option<Vec<(String, String)>>,
    /// The indexed files the answers name, and whether one was not found or no longer fits its file.
    used: Vec<(String, String)>,
    missed: bool,
    /// What the listing was refused.
    refused: Vec<(String, String)>,
    /// A part's source was printed, so the findings line is worth saying.
    sourced: bool,
    /// The source files the targets name, and their languages: what tells same-named parts apart.
    named: Vec<(String, Lang)>,
}

/// The language of a source file; TypeScript and JavaScript call each other, so they are one.
fn family(path: &str) -> Option<Lang> {
    Lang::from_path(path).map(|lang| match lang {
        Lang::TypeScript | Lang::Tsx => Lang::JavaScript,
        other => other,
    })
}

/// One part in a list of same-named ones: where it is and what language it is.
fn candidate_line(h: &Hit) -> String {
    let lang = Lang::from_path(&h.path).map_or("", Lang::name);
    format!(
        "  {}:{}-{}  {lang}  {} {}  {}\n",
        h.place(),
        h.start_line,
        h.end_line,
        h.kind,
        h.qname,
        h.sig
    )
}

/// A part that answers a name, with its source once it is read.
struct Candidate {
    hit: Hit,
    /// Byte span in the content it was found in.
    span: (usize, usize),
}

impl<'a> Show<'a> {
    fn new(store: &'a Store, q: &'a Options<'a>) -> Result<Self> {
        let mine = q
            .here
            .and_then(|d| store.repo_at(d))
            .filter(|r| !r.is_empty())
            .map(str::to_string);
        let mut commits = BTreeMap::new();
        if let Some(rev) = &q.rev {
            let found: Vec<Option<(String, (String, String))>> = store
                .roots
                .iter()
                .filter(|r| !r.lazy && git::checkout(&r.path))
                .collect::<Vec<_>>()
                .par_iter()
                .map(|r| Ok(git::commit(&r.path, rev)?.map(|c| (r.name.clone(), (c.id, c.label)))))
                .collect::<Result<_>>()?;
            commits.extend(found.into_iter().flatten());
            if commits.is_empty() {
                bail!("no repo has the ref {rev}");
            }
        }
        Ok(Show {
            store,
            q,
            mine,
            depth: match q.depth {
                Some(depth) => depth,
                None => query::depth(store)?,
            },
            commits,
            listed: None,
            used: Vec::new(),
            missed: false,
            refused: Vec::new(),
            sourced: false,
            named: Vec::new(),
        })
    }

    fn local(&self, repo: &str) -> bool {
        self.mine.as_deref().is_some_and(|m| base_repo(repo) == m)
    }

    /// Content of a file of this run, or None when it cannot be read.
    fn bytes(&self, repo: &str, path: &str) -> Option<Vec<u8>> {
        match &self.q.rev {
            None => std::fs::read(self.store.abs(repo, path)).ok(),
            Some(_) => {
                let (id, _) = self.commits.get(repo)?;
                git::blob(&self.store.abs(repo, ""), id, path)
            }
        }
    }

    /// Whether what `bytes` reads of the file is a secret; at a commit a link reads as its target's path.
    fn withholds(&self, repo: &str, path: &str) -> bool {
        text::secret(path)
            || self.q.rev.is_none() && text::secret_at(&self.store.abs(repo, path), path)
    }

    /// `repo:path`, with the commit it was read from.
    fn headed(&self, repo: &str, path: &str) -> String {
        let at = place(repo, path);
        match (&self.q.rev, self.commits.get(repo)) {
            (Some(rev), Some((_, label))) => format!("{at} @ {rev} {label}"),
            _ => at,
        }
    }

    /// Every file of every searched root, listed the first time a target needs it.
    fn listing(&mut self) -> &[(String, String)] {
        if self.listed.is_none() {
            let roots: Vec<(&str, &Path)> = self
                .store
                .roots
                .iter()
                .filter(|r| !r.lazy)
                .map(|r| (r.name.as_str(), r.path.as_path()))
                .collect();
            let (rev, commits) = (&self.q.rev, &self.commits);
            let per_root: Vec<(&str, _)> = roots
                .par_iter()
                .map(|&(name, top)| {
                    let held = match rev {
                        None => text::root_files(top),
                        Some(_) => {
                            let tree = commits.get(name).and_then(|(id, _)| git::tree(top, id));
                            (tree.unwrap_or_default(), Vec::new())
                        }
                    };
                    (name, held)
                })
                .collect();
            let mut listed = Vec::new();
            for (name, (files, refused)) in per_root {
                listed.extend(files.into_iter().map(|f| (name.to_string(), f)));
                self.refused
                    .extend(refused.into_iter().map(|p| (name.to_string(), p)));
            }
            self.listed = Some(listed);
        }
        self.listed.as_deref().unwrap_or_default()
    }

    /// The files a path names that are found without listing: one that exists where it says, or an indexed one.
    fn known_files(&self, repo: Option<&str>, path: &str) -> Result<Vec<(String, String)>> {
        if self.q.rev.is_some() {
            return Ok(Vec::new());
        }
        match repo {
            Some(repo) => {
                if self.store.abs(repo, path).is_file() {
                    return Ok(vec![(repo.to_string(), path.to_string())]);
                }
            }
            None => {
                if Path::new(path).is_file()
                    && let Some(found) = inside_root(self.store, Path::new(path))
                {
                    return Ok(vec![found]);
                }
            }
        }
        if Lang::from_path(path).is_none() {
            return Ok(Vec::new());
        }
        Ok(pick(&source_files(self.store)?, repo, path))
    }

    fn listed_files(&mut self, repo: Option<&str>, path: &str) -> Vec<(String, String)> {
        // A path the caller typed with its root's directory in front still names one file.
        if repo.is_none()
            && let Some(found) = inside_root(self.store, Path::new(path))
            && self.listing().contains(&found)
        {
            return vec![found];
        }
        let picked = pick(self.listing(), repo, path);
        if !picked.is_empty() {
            return picked;
        }
        // Typed from above the root, and gone from the checkout or read from a commit.
        let below = self.below(repo, path);
        let listing = self.listing();
        below.into_iter().filter(|f| listing.contains(f)).collect()
    }

    /// `path` as each root whose folders it starts with would write it.
    fn below(&self, repo: Option<&str>, path: &str) -> Vec<(String, String)> {
        self.store
            .roots
            .iter()
            .filter(|r| repo.is_none_or(|x| x == r.name))
            .filter_map(|r| Some((r.name.clone(), below_root(&r.path, path)?)))
            .collect()
    }

    /// What a path that names no file answers: not a part with a name like it.
    fn absent(&mut self, repo: Option<&str>, path: &str) -> String {
        let path = self
            .below(repo, path)
            .into_iter()
            .next()
            .map_or_else(|| path.to_string(), |(_, rel)| rel);
        let at = match &self.q.rev {
            Some(rev) => {
                let commits: Vec<String> = self
                    .commits
                    .iter()
                    .filter(|(r, _)| repo.is_none_or(|x| x == r.as_str()))
                    .map(|(r, (_, label))| match r.is_empty() {
                        true => label.clone(),
                        false => format!("{r} {label}"),
                    })
                    .collect();
                format!(" at {rev} ({})", commits.join("; "))
            }
            None => String::new(),
        };
        self.missed = true;
        format!("no file {path}{at}\n{}", self.unread())
    }

    fn lines(&self, out: &mut String, head: &str, content: &str, from: usize, to: usize) {
        let total = content.lines().count();
        if from > total || from > to || from == 0 {
            let _ = writeln!(out, "{head} has {total} lines; no lines {from}-{to}");
            return;
        }
        let to = to.min(total);
        let _ = writeln!(out, "{head}:{from}-{to} of {total} lines");
        for line in content.lines().skip(from - 1).take(to - from + 1) {
            let _ = writeln!(out, "{line}");
        }
    }

    /// What a secret file answers: where, never what.
    fn withheld(head: &str, content: &str, want: Want) -> String {
        let total = content.lines().count();
        let place = match want {
            Want::Whole => format!("{head}: {total} lines"),
            Want::Line(line) => format!("{head}:{line} of {total} lines"),
            Want::Lines(from, to) => format!("{head}:{from}-{to} of {total} lines"),
            Want::Named(name) => {
                let held: Vec<String> = content
                    .lines()
                    .enumerate()
                    .filter(|(_, l)| l.contains(name))
                    .map(|(i, _)| (i + 1).to_string())
                    .collect();
                if held.is_empty() {
                    return format!("no {name} in {head}\n{}\n", text::WITHHELD);
                }
                format!("{head}: lines {} hold {name}", held.join(", "))
            }
        };
        format!("{place}\n{}\n", text::WITHHELD)
    }

    /// One file, as the target asks.
    fn file(&mut self, repo: &str, path: &str, want: Want) -> Result<String> {
        let head = self.headed(repo, path);
        let bytes = self
            .bytes(repo, path)
            .with_context(|| format!("could not be read: {head}"))?;
        if text::binary(&bytes) {
            return Ok(format!("{head}: binary, {} bytes\n", bytes.len()));
        }
        let content = parse::readable(&bytes);
        if self.withholds(repo, path) {
            return Ok(Self::withheld(&head, &content, want));
        }
        let total = content.lines().count();
        let lang = Lang::from_path(path);
        let mut out = String::new();
        match want {
            Want::Lines(from, to) => self.lines(&mut out, &head, &content, from, to),
            Want::Line(line) => {
                let part = lang.and_then(|lang| {
                    parse::parse_file(lang, &bytes)
                        .parts
                        .into_iter()
                        .filter(|p| p.start_line <= line && line <= p.end_line)
                        .min_by_key(|p| (p.end_line - p.start_line, usize::MAX - p.start_byte))
                });
                match part {
                    Some(p) => {
                        let body = parse::readable(&bytes[p.start_byte..p.end_byte]);
                        writeln!(out, "{head}:{}-{}\n{body}", p.start_line, p.end_line)?;
                        self.sourced = true;
                        self.findings(&mut out, repo, path)?;
                    }
                    None if line == 0 || line > total => {
                        writeln!(out, "{head} has {total} lines; no line {line}")?;
                    }
                    None => {
                        let found = sections::sections(path, &content);
                        if let Some(s) = sections::around(&found, line) {
                            writeln!(out, "under {}-{} {}", s.start, s.end, s.label)?;
                        }
                        let from = line.saturating_sub(2).max(1);
                        self.lines(&mut out, &head, &content, from, line + 2);
                    }
                }
            }
            Want::Whole if lang.is_some() => out = outline_of(&head, path, &bytes)?,
            Want::Whole => {
                let found = sections::sections(path, &content);
                // A file no longer than a lookup's depth is cheaper to print than to list and ask for again.
                if total <= self.depth || found.is_empty() {
                    self.lines(&mut out, &head, &content, 1, total.max(1));
                } else {
                    writeln!(
                        out,
                        "{head}  lines {total}, sections {}; {head}:FROM-TO prints a range",
                        found.len()
                    )?;
                    for s in found {
                        let indent = "  ".repeat(s.depth + 1);
                        writeln!(out, "{indent}{}-{} {}", s.start, s.end, s.label)?;
                    }
                }
            }
            Want::Named(name) => {
                let asked = |label: &str| {
                    let bare = label.trim_start_matches('#').trim().trim_end_matches("()");
                    bare == name
                        || bare.ends_with(&format!(".{name}"))
                        || label.trim_matches(['[', ']']) == name
                };
                let found = sections::sections(path, &content);
                let hits: Vec<_> = found.iter().filter(|s| asked(&s.label)).collect();
                if hits.is_empty() {
                    writeln!(out, "no {name} in {head}")?;
                }
                for s in hits {
                    self.lines(&mut out, &head, &content, s.start, s.end);
                }
            }
        }
        Ok(out)
    }

    fn findings(&self, out: &mut String, repo: &str, path: &str) -> Result<()> {
        if !self.q.findings || self.q.rev.is_some() {
            return Ok(());
        }
        let found = crate::codex::open_for_path(self.store, repo, path)?;
        crate::codex::append_findings(out, &found, "codex open findings");
        Ok(())
    }

    /// Parts that answer `name`, from the index for the checkout and from the files that hold the word for a
    /// commit.
    fn candidates(&mut self, repo: Option<&str>, name: &str) -> Result<Vec<Candidate>> {
        if self.q.rev.is_none() {
            let at = match repo {
                Some(repo) => format!("{repo}:{name}"),
                None => name.to_string(),
            };
            return Ok(query::parts_at(self.store, &at)?
                .into_iter()
                .map(|(hit, a, b)| Candidate {
                    hit,
                    span: (a as usize, b as usize),
                })
                .collect());
        }
        let leaf = name.rsplit('.').next().unwrap_or(name);
        let suffix = format!(".{name}");
        Ok(self
            .parts_holding(repo, leaf)
            .into_iter()
            .filter(|c| c.hit.name == name || c.hit.qname == name || c.hit.qname.ends_with(&suffix))
            .collect())
    }

    /// Every part of the ref's files that hold `word`.
    fn parts_holding(&self, repo: Option<&str>, word: &str) -> Vec<Candidate> {
        let commits: Vec<(&String, &String, PathBuf)> = self
            .commits
            .iter()
            .filter(|(r, _)| repo.is_none_or(|x| x == r.as_str()))
            .map(|(r, (id, _))| (r, id, self.store.abs(r, "")))
            .collect();
        commits
            .par_iter()
            .flat_map_iter(|(repo, id, top)| {
                let (repo, id) = (*repo, *id);
                let held = git::holding(top, &[word.to_string()], false, Some(id));
                held.map_or_else(Vec::new, |(files, _)| files)
                    .into_iter()
                    .filter_map(|path| {
                        let lang = Lang::from_path(&path)?;
                        let src = git::blob(top, id, &path)?;
                        Some((path, lang, src))
                    })
                    .flat_map(|(path, lang, src)| {
                        parse::parse_file(lang, &src)
                            .parts
                            .into_iter()
                            .map(|p| Candidate {
                                span: (p.start_byte, p.end_byte),
                                hit: Hit {
                                    id: 0,
                                    repo: repo.clone(),
                                    path: path.clone(),
                                    start_line: p.start_line as i64,
                                    end_line: p.end_line as i64,
                                    kind: p.kind.to_string(),
                                    name: p.name,
                                    qname: p.qname,
                                    lang: lang.name().to_string(),
                                    sig: p.sig,
                                    score: 0.0,
                                    bytes: (p.end_byte - p.start_byte) as i64,
                                    shash: p.shash,
                                    chash: p.chash,
                                },
                            })
                            .collect::<Vec<_>>()
                    })
                    .collect::<Vec<_>>()
            })
            .collect()
    }

    /// Parts a name that matches none was probably after: the member of a type whose name ends like the one
    /// asked (`Store.Put` for `httpStore.Put`), else every member of that name, else the name in another case.
    fn near(&mut self, repo: Option<&str>, name: &str) -> Result<Vec<Candidate>> {
        let Some((owner, member)) = name.rsplit_once('.') else {
            if self.q.rev.is_some() {
                return Ok(Vec::new());
            }
            let mut st = self
                .store
                .conn
                .prepare("SELECT DISTINCT name FROM parts WHERE name = ?1 COLLATE NOCASE")?;
            let names: Vec<String> = st
                .query_map([name], |r| r.get(0))?
                .collect::<rusqlite::Result<_>>()?;
            let mut found = Vec::new();
            for other in names {
                found.extend(self.candidates(repo, &other)?);
            }
            return Ok(found);
        };
        let owner = owner.rsplit('.').next().unwrap_or(owner).to_lowercase();
        let members = self.candidates(repo, member)?;
        let under = |c: &Candidate| {
            c.hit
                .qname
                .rsplit('.')
                .nth(1)
                .is_some_and(|o| o.to_lowercase().ends_with(&owner))
        };
        Ok(if members.iter().any(under) {
            members.into_iter().filter(under).collect()
        } else {
            members
        })
    }

    /// Lower comes first: not a worktree's copy, in the caller's repo, not a test, the full name asked for, a
    /// definition rather than a block of them, the longest body.
    /// Smaller is likelier. Everything but the length comes from the question.
    fn rank(&self, name: &str, h: &Hit) -> [i64; 8] {
        let in_file = |path: &String| h.path == *path || h.path.ends_with(&format!("/{path}"));
        let in_language = |lang: &Lang| family(&h.path) == Some(*lang);
        [
            h.repo.contains('@') as i64,
            !self.local(&h.repo) as i64,
            graph::is_test(&h.path, &h.name, &h.qname) as i64,
            (h.qname != name) as i64,
            matches!(h.kind.as_str(), "impl" | "mod") as i64,
            !self.named.iter().any(|(path, _)| in_file(path)) as i64,
            (!self.named.is_empty() && !self.named.iter().any(|(_, l)| in_language(l))) as i64,
            -(h.end_line - h.start_line),
        ]
    }

    fn source(&mut self, out: &mut String, c: &Candidate) -> Result<()> {
        let h = &c.hit;
        let head = self.headed(&h.repo, &h.path);
        let src = self
            .bytes(&h.repo, &h.path)
            .with_context(|| format!("could not be read: {head}"))?;
        if self.q.rev.is_none() {
            let indexed: String = self.store.conn.query_row(
                "SELECT hash FROM files WHERE repo = ?1 AND path = ?2",
                [&h.repo, &h.path],
                |r| r.get(0),
            )?;
            if blake3::hash(&src).to_hex()[..32] != indexed {
                self.missed = true;
                writeln!(
                    out,
                    "{head}:{}-{} changed since the index; refresh and retry",
                    h.start_line, h.end_line
                )?;
                return Ok(());
            }
        }
        let body = src
            .get(c.span.0..c.span.1)
            .with_context(|| format!("{head} is shorter than its index says"))?;
        writeln!(
            out,
            "{head}:{}-{}\n{}",
            h.start_line,
            h.end_line,
            parse::readable(body)
        )?;
        self.sourced = true;
        self.findings(out, &h.repo, &h.path)
    }

    /// The source of the best of several parts, why it was taken, and the rest by name.
    /// What put the first of several parts first when the question did not: `top` is its rank, `rest` the others.
    fn first_only_as(&self, name: &str, top: &[i64; 8], rest: &[Candidate]) -> String {
        let alike: Vec<[i64; 8]> = rest
            .iter()
            .map(|c| self.rank(name, &c.hit))
            .filter(|r| r[..6] == top[..6])
            .collect();
        let narrowed = alike.iter().any(|r| r[6] != top[6]);
        let among = if narrowed {
            " in the language of the files you named"
        } else {
            ""
        };
        match alike.iter().filter(|r| r[6] == top[6]).map(|r| r[7]).min() {
            None if narrowed => format!("the one{among}"),
            Some(length) if length == top[7] => format!("the first by path{among}"),
            _ => format!("the longest one{among}"),
        }
    }

    fn best(&mut self, name: &str, mut found: Vec<Candidate>, lead: &str) -> Result<String> {
        found.sort_by_cached_key(|c| {
            (
                self.rank(name, &c.hit),
                c.hit.repo.clone(),
                c.hit.path.clone(),
                c.hit.start_line,
            )
        });
        let mut out = String::new();
        let first = found.remove(0);
        if self.q.rev.is_none() {
            self.used
                .push((first.hit.repo.clone(), first.hit.path.clone()));
        }
        // Where the best two part ways. Only the signs up to the file named say which one is meant: language, length
        // and path order do no more than order the rest.
        let top = self.rank(name, &first.hit);
        let why = found.first().map(|second| {
            let next = self.rank(name, &second.hit);
            match top.iter().zip(next).position(|(x, y)| *x != y) {
                Some(0) => Some("not a worktree copy"),
                Some(1) => Some("in your repo"),
                Some(2) => Some("not a test"),
                Some(3) => Some("named exactly so"),
                Some(4) => Some("a definition"),
                Some(5) => Some("in a file you named"),
                _ => None,
            }
        });
        // The source is the answer; the list is for when it was the wrong one, so it grows with the square root of
        // the matches, and a list shorter than the square root of the depth is printed whole.
        let root = |n: usize| (n as f64).sqrt().ceil() as usize;
        let listed = root(found.len()).max(root(self.depth));
        let mut list = String::new();
        if why == Some(None) {
            list.push_str(&candidate_line(&first.hit));
        }
        let mut shown = 0;
        for c in &found {
            // With no pick the list is the answer, and goes on while it takes a quarter of a long one.
            if shown >= listed && (why != Some(None) || list.len() >= budget::ANSWER / 4) {
                break;
            }
            if self.q.rev.is_none() {
                self.used.push((c.hit.repo.clone(), c.hit.path.clone()));
            }
            list.push_str(&candidate_line(&c.hit));
            shown += 1;
        }
        if found.len() > shown {
            writeln!(
                list,
                "  and {} more: ask repo:{name} or path:{name} to narrow",
                found.len() - shown
            )?;
        }
        match why {
            None => out.push_str(lead),
            Some(Some(why)) => writeln!(
                out,
                "{lead}{} parts; showing {} ({why})",
                found.len() + 1,
                first.hit.qname
            )?,
            Some(None) => {
                // Said before any source, so that a guess is not read as the answer.
                write!(
                    out,
                    "{lead}{} parts are named {name} and nothing in the question says which is meant (path:{name} picks one):\n{list}the source below is just {}: ",
                    found.len() + 1,
                    self.first_only_as(name, &top, &found)
                )?;
                self.source(&mut out, &first)?;
                return Ok(out);
            }
        }
        self.source(&mut out, &first)?;
        if !found.is_empty() {
            write!(out, "others:\n{list}")?;
        }
        Ok(out)
    }

    fn files(&mut self, at: &str, mut files: Vec<(String, String)>, want: Want) -> Result<String> {
        if files.iter().any(|(r, _)| self.local(r)) {
            files.retain(|(r, _)| self.local(r));
        }
        if let [(repo, path)] = files.as_slice() {
            return self.file(repo, path, want);
        }
        let mut out = format!("{} files match {at}; name one in full\n", files.len());
        for (repo, path) in &files {
            writeln!(out, "  {}", place(repo, path))?;
        }
        Ok(out)
    }

    fn one(&mut self, at: &str) -> Result<String> {
        let (repo, rest) = query::split_repo(self.store, at);
        let repo = repo.as_deref();
        let (path, want) = split_want(rest);
        let known = self.known_files(repo, path)?;
        if !known.is_empty() {
            return self.files(at, known, want);
        }
        // `Type::member` is written `Type.member` in the index.
        let name = rest.replace("::", ".");
        if matches!(want, Want::Whole) {
            if let Some((path, member)) = name.rsplit_once(':')
                && !member.is_empty()
            {
                let mut files = self.known_files(repo, path)?;
                if files.is_empty() {
                    files = self.listed_files(repo, path);
                }
                if files.iter().any(|(r, _)| self.local(r)) {
                    files.retain(|(r, _)| self.local(r));
                }
                if !files.is_empty() {
                    return self.in_files(&files, member);
                }
            }
            let found = self.candidates(repo, &name)?;
            if !found.is_empty() {
                return self.best(&name, found, "");
            }
        }
        let listed = self.listed_files(repo, path);
        if !listed.is_empty() {
            return self.files(at, listed, want);
        }
        let file = match want {
            Want::Whole => name.rsplit_once(':').map_or(path, |(file, _)| file),
            _ => path,
        };
        if file.contains('/') || Lang::from_path(file).is_some() || !matches!(want, Want::Whole) {
            return Ok(self.absent(repo, file));
        }
        if matches!(want, Want::Whole) {
            let near = self.near(repo, &name)?;
            if !near.is_empty() {
                self.missed = true;
                let lead = format!("no part is named {rest}; nearest: ");
                return Ok(self.best(&name, near, &lead)? + &self.unread());
            }
        }
        self.missed = true;
        Ok(format!("no part at {rest}\n{}", self.unread()))
    }

    /// What a miss could not look in, or nothing: a miss is not "no such part" while something was refused.
    fn unread(&self) -> String {
        if self.q.rev.is_some() {
            return String::new();
        }
        let all = self.store.refused.iter().chain(&self.refused);
        could_not_read(all.map(|(r, p)| (r.as_str(), p.as_str())))
    }

    /// `path:name`: the parts of that name in those files, else the section so labelled.
    fn in_files(&mut self, files: &[(String, String)], name: &str) -> Result<String> {
        let suffix = format!(".{name}");
        let mut found = Vec::new();
        for (repo, path) in files {
            // Left to `file` below, which names it and withholds what it holds.
            if self.withholds(repo, path) {
                continue;
            }
            let (Some(lang), Some(src)) = (Lang::from_path(path), self.bytes(repo, path)) else {
                continue;
            };
            for p in parse::parse_file(lang, &src).parts {
                if p.name == name || p.qname == name || p.qname.ends_with(&suffix) {
                    let head = self.headed(repo, path);
                    let body = parse::readable(&src[p.start_byte..p.end_byte]).into_owned();
                    found.push((
                        repo,
                        path,
                        format!("{head}:{}-{}\n{body}\n", p.start_line, p.end_line),
                    ));
                }
            }
        }
        if found.is_empty() {
            let mut out = String::new();
            for (repo, path) in files {
                out.push_str(&self.file(repo, path, Want::Named(name))?);
            }
            return Ok(out);
        }
        let mut out = String::new();
        for (repo, path, source) in found {
            out.push_str(&source);
            self.sourced = true;
            self.findings(&mut out, repo, path)?;
        }
        Ok(out)
    }
}

/// `show` for one or more targets. A target that cannot be answered says so and leaves the others alone.
pub fn show(store: &Store, targets: &[String], options: &Options) -> Result<String> {
    Ok(answer(store, targets, options)?.text)
}

/// `show`, and what it leaned on in the index.
pub fn answer(store: &Store, targets: &[String], options: &Options) -> Result<Answer> {
    let mut run = Show::new(store, options)?;
    run.named = targets
        .iter()
        .filter_map(|at| {
            let (_, rest) = query::split_repo(store, at);
            let (path, _) = split_want(rest);
            // `path:member` names its file too.
            let path = path.split_once(':').map_or(path, |(file, _)| file);
            Some((path.trim_start_matches("./").to_string(), family(path)?))
        })
        .collect();
    let mut answers = Vec::new();
    for at in targets {
        answers.push(match run.one(at) {
            Ok(answer) => answer,
            Err(e) if targets.len() > 1 => {
                run.missed = true;
                format!("{at}: {e:#}\n")
            }
            Err(e) => return Err(e),
        });
    }
    let mut out = answers.join("\n");
    if run.sourced && !options.findings && options.rev.is_none() {
        out.push_str("code checks not run: --findings (MCP findings) runs them\n");
    }
    Ok(Answer {
        text: out,
        used: run.used,
        missed: run.missed,
    })
}

/// `show` as data. A file target lists its parts, without source.
pub fn show_parts(store: &Store, targets: &[String], findings: bool) -> Result<Vec<Shown>> {
    let mut all = Vec::new();
    for at in targets {
        let files = files_named(store, at)?;
        if files.is_empty() {
            let hits = query::show_parts(store, &indexed_line(store, at)?, findings)?;
            if hits.is_empty() && !store.refused.is_empty() {
                let refused = store.refused.iter();
                let named = could_not_read(refused.map(|(r, p)| (r.as_str(), p.as_str())));
                bail!("no part at {at}; {}", named.trim_end());
            }
            all.extend(hits);
        }
        for (repo, path) in files {
            let mut hits: Vec<_> = query::repo_hits(store, &repo)?
                .into_values()
                .filter(|h| h.path == path)
                .collect();
            hits.sort_by_key(|h| (h.start_line, h.end_line));
            all.extend(hits.into_iter().map(|mut part| {
                query::withhold(store, &mut part);
                Shown {
                    part,
                    stale: false,
                    source: None,
                    open_findings: None,
                }
            }));
        }
    }
    Ok(all)
}

/// `path:line` with the path written any of the ways a file target may be, as the index writes it.
fn indexed_line(store: &Store, at: &str) -> Result<String> {
    let Some((path, line)) = at.rsplit_once(':') else {
        return Ok(at.to_string());
    };
    if line.parse::<usize>().is_err() {
        return Ok(at.to_string());
    }
    Ok(match files_named(store, path)?.as_slice() {
        [(repo, path)] => format!("{}:{line}", place(repo, path)),
        _ => at.to_string(),
    })
}
