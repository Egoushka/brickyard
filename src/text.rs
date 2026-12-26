//! Literal text in the checkout's text files, or in a commit: what a chain of greps does, answered with what holds
//! each line. git names the files that hold a literal, so no tree is walked and nothing is indexed first; the lines
//! come from the content itself.

use crate::lookup::{below_root, inside_root, place};
use crate::parse::{self, Lang};
use crate::query;
use crate::sections;
use crate::store::{Root, Store, base_repo, could_not_read, hidden, refusal};
use crate::{budget, git, graph};
use anyhow::{Result, bail};
use rayon::prelude::*;
use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::fmt::Write;
use std::path::{Path, PathBuf};

#[derive(Default)]
pub struct Search {
    /// Alternatives: a line holding any of them matches.
    pub literals: Vec<String>,
    pub repo: Option<String>,
    /// A file, a directory or a file name.
    pub path: Option<String>,
    pub ignore_case: bool,
    /// Print every match, in every repo.
    pub all: bool,
    /// Search this commit instead of the checkout, without checking it out.
    pub rev: Option<String>,
    /// Where a long line is windowed; None takes it from the store's size.
    pub depth: Option<usize>,
}

/// Lines shown before and after a match in a file that has no structure to name.
const AROUND: usize = 2;

struct Line {
    number: usize,
    text: String,
    /// Which literals it holds, and the byte where the first of them starts.
    holds: Vec<usize>,
    at: usize,
    /// (start, end, label) of the innermost part or section around it.
    part: Option<(usize, usize, String)>,
}

struct Matched {
    repo: String,
    path: String,
    /// 0 source, 1 configuration and scripts, 2 prose, 3 data.
    class: u8,
    test: bool,
    content: String,
    lines: Vec<Line>,
}

fn class(path: &str) -> u8 {
    if Lang::from_path(path).is_some() {
        return 0;
    }
    let leaf = path.rsplit('/').next().unwrap_or(path);
    match leaf.rsplit_once('.').map_or("", |(_, e)| e) {
        "md" | "markdown" | "mdx" | "txt" | "rst" => 2,
        "json" | "jsonl" | "csv" | "tsv" | "lock" | "log" | "snap" | "svg" => 3,
        _ => 1,
    }
}

fn matching(content: &str, needles: &[String], ignore_case: bool) -> Vec<Line> {
    let fold = |s: &str| {
        if ignore_case {
            s.to_lowercase()
        } else {
            s.to_string()
        }
    };
    let whole = fold(content);
    if !needles.iter().any(|n| whole.contains(n.as_str())) {
        return Vec::new();
    }
    content
        .lines()
        .enumerate()
        .filter_map(|(i, text)| {
            let folded = fold(text);
            let found: Vec<(usize, usize)> = needles
                .iter()
                .enumerate()
                .filter_map(|(k, n)| Some((k, folded.find(n.as_str())?)))
                .collect();
            let at = found.iter().map(|f| f.1).min()?;
            Some(Line {
                number: i + 1,
                text: text.to_string(),
                holds: found.iter().map(|f| f.0).collect(),
                at,
                part: None,
            })
        })
        .collect()
}

/// Name what holds each line. False when the file has nothing to name it by, so its neighbours are worth showing.
fn attribute(f: &mut Matched) -> bool {
    // Named by line number alone.
    if secret(&f.path) {
        return true;
    }
    if let Some(lang) = Lang::from_path(&f.path) {
        let parts = parse::parse_file(lang, f.content.as_bytes()).parts;
        for line in &mut f.lines {
            line.part = parts
                .iter()
                .filter(|p| p.start_line <= line.number && line.number <= p.end_line)
                .min_by_key(|p| (p.end_line - p.start_line, usize::MAX - p.start_byte))
                .map(|p| (p.start_line, p.end_line, format!("{} {}", p.kind, p.qname)));
        }
        return true;
    }
    let found = sections::sections(&f.path, &f.content);
    for line in &mut f.lines {
        line.part =
            sections::around(&found, line.number).map(|s| (s.start, s.end, s.label.clone()));
    }
    !found.is_empty()
}

/// Printed in place of a line of a secret file.
pub(crate) const WITHHELD: &str = "[withheld: the file's name marks it as secret]";

/// Whether a file's name says it holds secrets. Its path and line numbers may be named, its content never printed.
pub(crate) fn secret(path: &str) -> bool {
    let name = path.rsplit(['/', '\\']).next().unwrap_or(path);
    // A copy is as secret as the file it was made from, wherever its mark sits.
    let mut left = vec![name.to_ascii_lowercase()];
    let mut seen = HashSet::new();
    while let Some(name) = left.pop() {
        if names_a_secret(&name) {
            return true;
        }
        for less in without_one_mark(&name) {
            if seen.insert(less.clone()) {
                left.push(less);
            }
        }
    }
    false
}

/// `secret` of what is read when the path is opened: a link shows its target's content, and any name on the way there
/// says what that content is.
pub(crate) fn secret_at(full: &Path, path: &str) -> bool {
    if secret(path) {
        return true;
    }
    let mut at = full.to_path_buf();
    // As many steps as the system itself follows; a loop opens nothing.
    for _ in 0..40 {
        let Ok(to) = std::fs::read_link(&at) else {
            break;
        };
        at = at.parent().map_or_else(|| to.clone(), |dir| dir.join(&to));
        if secret(&at.to_string_lossy()) {
            return true;
        }
    }
    std::fs::symlink_metadata(full).is_ok_and(|m| m.is_symlink())
        && std::fs::canonicalize(full).is_ok_and(|to| secret(&to.to_string_lossy()))
}

/// The names a copy could have been made from: this one less one mark that editors, backup tools, desktops and people
/// add, at its end or before its extension.
fn without_one_mark(name: &str) -> Vec<String> {
    let mut less: Vec<String> = without_copy_mark(name)
        .map(str::to_string)
        .into_iter()
        .collect();
    if let Some((base, extension)) = name.rsplit_once('.')
        && let Some(base) = without_copy_mark(base)
    {
        less.push(format!("{base}.{extension}"));
    }
    // Swap and lock files put a dot in front of the name.
    let swap = [".swp", ".swo", ".swn"]
        .iter()
        .find_map(|s| name.strip_suffix(s));
    let hidden = swap
        .and_then(|n| n.strip_prefix('.'))
        .or_else(|| name.strip_prefix(".#"));
    less.extend(hidden.map(str::to_string));
    less
}

fn is_copy_word(mark: &str) -> bool {
    [
        "bak", "backup", "old", "orig", "save", "copy", "tmp", "swp", "swo",
    ]
    .iter()
    .any(|m| mark.starts_with(m))
        || !mark.is_empty() && mark.bytes().all(|b| b.is_ascii_digit())
}

/// The name less one mark at its end; None when it has none.
fn without_copy_mark(name: &str) -> Option<&str> {
    let bare = name.trim_matches('#').trim_end_matches(['.', ' ', '~']);
    if bare.len() < name.len() {
        return Some(bare);
    }
    // `name (1)`, `name (copy)`, `name (another copy)`; other words in parentheses are no mark of their own.
    let bracketed = name
        .strip_suffix(')')
        .and_then(|n| n.rsplit_once('('))
        .and_then(|(rest, inside)| Some((rest, inside.split(' ').find(|w| is_copy_word(w))?)));
    let (rest, mark) = match bracketed {
        Some(found) => found,
        None => name.rsplit_once(['.', '-', '_', ' '])?,
    };
    // `name - Copy` leaves `name - ` behind.
    let rest = rest.trim_end_matches([' ', '-', '_']);
    (is_copy_word(mark) && !rest.is_empty()).then_some(rest)
}

fn names_a_secret(name: &str) -> bool {
    let parts: Vec<&str> = name.split('.').collect();
    // Source files are code whatever they are called, and a template is written to be shared. Only compiled-in
    // languages count: configuration must not open a file this refused.
    if Lang::compiled_in(name).is_some()
        || ["example", "sample", "template", "dist"]
            .iter()
            .any(|t| parts.contains(t))
    {
        return false;
    }
    let (first, last) = (parts[0], parts[parts.len() - 1]);
    let env = parts.iter().skip(1).any(|p| *p == "env") || matches!(name, ".env" | ".envrc");
    let key = matches!(
        last,
        "pem" | "key" | "p12" | "pfx" | "ppk" | "jks" | "keystore" | "tfvars" | "tfstate"
    ) || (matches!(first, "id_rsa" | "id_dsa" | "id_ecdsa" | "id_ed25519")
        && last != "pub")
        || matches!(
            name,
            ".netrc"
                | "_netrc"
                | ".npmrc"
                | ".pypirc"
                | ".git-credentials"
                | ".htpasswd"
                | "kubeconfig"
        );
    let stem = first
        .is_empty()
        .then(|| parts.get(1).copied())
        .flatten()
        .unwrap_or(first);
    // A document about secrets is not one.
    let holds = matches!(stem, "credentials" | "secrets" | "secret")
        && !matches!(last, "md" | "rst" | "adoc" | "html");
    env || key || holds || name.starts_with("service-account") && last == "json"
}

/// git's test for a binary file.
pub(crate) fn binary(bytes: &[u8]) -> bool {
    bytes.iter().take(8000).any(|&b| b == 0)
}

pub(crate) fn walked(root: &Path) -> (Vec<String>, Vec<String>) {
    let (mut files, mut unread) = (Vec::new(), Vec::new());
    for entry in ignore::WalkBuilder::new(root).build() {
        match entry {
            Ok(e) if e.file_type().is_some_and(|t| t.is_file()) => {
                let rel = e.path().strip_prefix(root).unwrap_or(e.path());
                files.push(rel.to_string_lossy().replace('\\', "/"));
            }
            Ok(_) => {}
            Err(e) => unread.extend(refusal(&e, root)),
        }
    }
    (files, unread)
}

/// Every text file a root holds in the checkout: what git lists, or the walk for a plain directory. With the paths
/// that could not be listed.
pub(crate) fn root_files(root: &Path) -> (Vec<String>, Vec<String>) {
    git::checkout(root)
        .then(|| git::files(root))
        .flatten()
        .unwrap_or_else(|| walked(root))
}

/// One root to search.
struct Scope {
    repo: String,
    top: PathBuf,
    left_out: Vec<PathBuf>,
}

/// What one root answered.
struct Answer {
    found: Vec<Matched>,
    /// (repo, `abc1234, date`) of the commit the matches were read from.
    commit: Option<(String, String)>,
    /// (repo, path) that could not be read; an empty path is the repo's own folder.
    unread: Vec<(String, String)>,
}

/// None for a root without the ref.
type Found = Option<Answer>;

/// The content of a listed file, or of `rev`'s copy of it. None for nothing to search, an error for a file that is
/// there and cannot be read.
fn content(top: &Path, path: &str, rev: Option<&str>) -> std::io::Result<Option<Vec<u8>>> {
    if let Some(rev) = rev {
        let blob = git::blob(top, rev, path);
        return blob
            .map(Some)
            .ok_or_else(|| std::io::ErrorKind::Other.into());
    }
    let full = top.join(path);
    // A link's target is listed, and searched, under its own name.
    let read = std::fs::symlink_metadata(&full)
        .and_then(|m| m.is_file().then(|| std::fs::read(&full)).transpose());
    match read {
        // Gone since it was listed: nothing in it to miss.
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        read => read,
    }
}

fn search_root(root: &Scope, needles: &[String], q: &Search, wanted: &str) -> Result<Found> {
    let answer = |found, commit, paths: Vec<String>| {
        let unread = paths.into_iter().map(|p| (root.repo.clone(), p)).collect();
        Some(Answer {
            found,
            commit,
            unread,
        })
    };
    // A folder that cannot be opened would pass for one with nothing in it, or for a repo without the ref.
    if std::fs::read_dir(&root.top).is_err() {
        return Ok(answer(Vec::new(), None, vec![String::new()]));
    }
    let commit = match &q.rev {
        None => None,
        Some(rev) => {
            if !git::checkout(&root.top) {
                return Ok(None);
            }
            let Some(commit) = git::commit(&root.top, rev)? else {
                return Ok(None);
            };
            Some(commit)
        }
    };
    let rev = commit.as_ref().map(|c| c.id.as_str());
    let wanted = &within(&root.top, rev, wanted);
    let holding = git::checkout(&root.top)
        .then(|| git::holding(&root.top, &q.literals, q.ignore_case, rev))
        .flatten();
    let (mut files, mut unread) = match (holding, rev) {
        (Some(held), _) => held,
        (None, Some(rev)) => match git::tree(&root.top, rev) {
            Some(files) => (files, Vec::new()),
            None => (Vec::new(), vec![String::new()]),
        },
        (None, None) => root_files(&root.top),
    };
    let own = |rel: &str| {
        let full = root.top.join(rel);
        !root.left_out.iter().any(|d| full.starts_with(d))
    };
    files.retain(|rel| path_matches(rel, wanted) && own(rel));
    // A folder that was refused may hold the path asked for.
    unread.retain(|rel| {
        own(rel)
            && (rel.is_empty()
                || path_matches(rel, wanted)
                || wanted.starts_with(&format!("{rel}/")))
    });
    // A new dot file git does not ignore may hold a secret nobody meant to show; a tracked one is part of the code.
    if rev.is_none() && git::checkout(&root.top) && files.iter().any(|f| hidden(f)) {
        let tracked: HashSet<String> = git::tracked(&root.top)
            .unwrap_or_default()
            .into_iter()
            .collect();
        files.retain(|f| !hidden(f) || tracked.contains(f) || secret(f));
    }
    let read: Vec<(String, std::io::Result<Option<Matched>>)> = files
        .into_par_iter()
        .map(|path| {
            let matched = content(&root.top, &path, rev).map(|bytes| {
                let bytes = bytes.filter(|b| !binary(b))?;
                let mut content = String::from_utf8_lossy(&bytes).into_owned();
                let mut lines = matching(&content, needles, q.ignore_case);
                // Dropped here, so that nothing later can print it.
                if secret(&path) {
                    content = String::new();
                    for line in &mut lines {
                        (line.text, line.at) = (WITHHELD.into(), 0);
                    }
                }
                (!lines.is_empty()).then(|| Matched {
                    repo: root.repo.clone(),
                    class: class(&path),
                    test: graph::is_test(&path, "", ""),
                    path: path.clone(),
                    content,
                    lines,
                })
            });
            (path, matched)
        })
        .collect();
    let mut found = Vec::new();
    for (path, matched) in read {
        match matched {
            Ok(matched) => found.extend(matched),
            Err(_) => unread.push(path),
        }
    }
    let commit = commit.map(|c| (root.repo.clone(), c.label));
    Ok(answer(found, commit, unread))
}

/// The part of a long line around the match, `width` characters of it.
pub(crate) fn window(text: &str, at: usize, width: usize) -> String {
    let text = text.trim_end();
    let indent = text.len() - text.trim_start().len();
    let text = text.trim_start();
    let total = text.chars().count();
    if total <= width {
        return text.to_string();
    }
    let at = at.saturating_sub(indent).min(text.len());
    let at = text.char_indices().take_while(|(i, _)| *i < at).count();
    let from = at.saturating_sub(width / 2).min(total - width);
    let cut: String = text.chars().skip(from).take(width).collect();
    let lead = if from > 0 { "…" } else { "" };
    let tail = if from + width < total { "…" } else { "" };
    format!("{lead}{cut}{tail}")
}

/// Line width past which a line is windowed: the outlier fence (Q3 + 1.5 IQR) of the lengths printed, so only
/// minified or generated text is cut, and never below `floor`.
pub(crate) fn width<'a>(lines: impl Iterator<Item = &'a str>, floor: usize) -> usize {
    let mut lengths: Vec<usize> = lines.map(|l| l.trim().chars().count()).collect();
    lengths.sort_unstable();
    let n = lengths.len();
    if n == 0 {
        return floor;
    }
    let (low, high) = (lengths[n / 4], lengths[n * 3 / 4]);
    (high + (high - low) * 3 / 2).max(floor)
}

/// Every file of a root, in its checkout or in the commit `rev`.
fn listing(top: &Path, rev: Option<&str>) -> Vec<String> {
    match rev {
        Some(rev) => git::tree(top, rev).unwrap_or_default(),
        None => root_files(top).0,
    }
}

/// `wanted` as this root writes it: a path no file here matches, that starts with the folders leading to the root,
/// was typed from above it.
fn within(top: &Path, rev: Option<&str>, wanted: &str) -> String {
    match below_root(top, wanted) {
        Some(below) if !listing(top, rev).iter().any(|f| path_matches(f, wanted)) => below,
        _ => wanted.to_string(),
    }
}

/// When `wanted` names no file in any root searched, the path as the roots would write it.
fn no_file(scopes: &[Scope], rev: Option<&str>, wanted: &str) -> Result<Option<String>> {
    let mut named = wanted.to_string();
    for scope in scopes {
        let commit = match rev {
            None => None,
            Some(rev) => match git::checkout(&scope.top) {
                true => match git::commit(&scope.top, rev)? {
                    Some(commit) => Some(commit.id),
                    None => continue,
                },
                false => continue,
            },
        };
        let here = within(&scope.top, commit.as_deref(), wanted);
        if listing(&scope.top, commit.as_deref())
            .iter()
            .any(|f| path_matches(f, &here))
        {
            return Ok(None);
        }
        if here != wanted {
            named = here;
        }
    }
    Ok(Some(named))
}

/// The repo and path prefix (or end) `--path` names.
fn path_filter(store: &Store, path: &str) -> (Option<String>, String) {
    match inside_root(store, Path::new(path)) {
        Some((repo, rel)) => (Some(repo), rel),
        None => (
            None,
            path.trim_start_matches("./")
                .trim_end_matches('/')
                .to_string(),
        ),
    }
}

fn path_matches(path: &str, wanted: &str) -> bool {
    wanted.is_empty()
        || path == wanted
        || path.starts_with(&format!("{wanted}/"))
        || path.ends_with(&format!("/{wanted}"))
}

fn under_parts(out: &mut String, f: &Matched, width: usize) -> Result<()> {
    if secret(&f.path) {
        for line in &f.lines {
            writeln!(out, "  line {}: {WITHHELD}", line.number)?;
        }
        return Ok(());
    }
    let mut current = None;
    for line in &f.lines {
        if current.as_ref() != Some(&line.part) {
            match &line.part {
                Some((start, end, name)) => writeln!(out, "  {start}-{end} {name}")?,
                None if Lang::from_path(&f.path).is_some() => writeln!(out, "  outside parts")?,
                None => writeln!(out, "  top level")?,
            }
            current = Some(line.part.clone());
        }
        writeln!(
            out,
            "    {}: {}",
            line.number,
            window(&line.text, line.at, width)
        )?;
    }
    Ok(())
}

/// A file with nothing to name a line by: each match with the lines beside it, marked as `grep -C` does.
fn with_neighbours(out: &mut String, f: &Matched, width: usize) -> Result<()> {
    let content: Vec<&str> = f.content.lines().collect();
    let matched: BTreeMap<usize, &Line> = f.lines.iter().map(|l| (l.number, l)).collect();
    let mut shown: BTreeSet<usize> = BTreeSet::new();
    for &n in matched.keys() {
        shown.extend(n.saturating_sub(AROUND).max(1)..=(n + AROUND).min(content.len()));
    }
    for n in shown {
        match matched.get(&n) {
            Some(line) => writeln!(out, "  {n}: {}", window(&line.text, line.at, width))?,
            None => writeln!(out, "  {n}- {}", window(content[n - 1], 0, width))?,
        }
    }
    Ok(())
}

/// About what a matching line takes in the answer: its text, its number and indent.
fn cost(text: &str, width: usize) -> usize {
    text.trim().len().min(width) + 10
}

/// About what a file takes besides its lines: its path.
fn heading(f: &Matched) -> usize {
    f.repo.len() + f.path.len() + 2
}

/// The lines, as (file, line) positions, that fit in `room`: each literal takes its next nearest line in turn, so a
/// common one cannot crowd out a rare one.
fn nearest(
    found: &[Matched],
    literals: usize,
    width: usize,
    room: usize,
    named: &[Option<bool>],
) -> HashSet<(usize, usize)> {
    let mut queues: Vec<_> = (0..literals)
        .map(|k| {
            found.iter().enumerate().flat_map(move |(i, f)| {
                f.lines
                    .iter()
                    .enumerate()
                    .filter(move |(_, l)| l.holds.contains(&k))
                    .map(move |(n, _)| (i, n))
            })
        })
        .collect();
    let mut keep = HashSet::new();
    let mut files = HashSet::new();
    let mut parts = HashSet::new();
    let mut used = 0;
    loop {
        let mut took = false;
        for queue in &mut queues {
            let Some((i, n)) = queue.find(|at| !keep.contains(at)) else {
                continue;
            };
            let f = &found[i];
            let line = &f.lines[n];
            let mut more = cost(&line.text, width);
            if files.insert(i) {
                more += heading(f);
            }
            match named[i] {
                Some(true) if parts.insert((i, &line.part)) => {
                    more += line.part.as_ref().map_or(0, |p| p.2.len()) + 14;
                }
                // Printed with the lines beside it.
                Some(false) => {
                    more += f
                        .content
                        .lines()
                        .skip(line.number.saturating_sub(AROUND + 1))
                        .take(2 * AROUND + 1)
                        .map(|l| cost(l, width))
                        .sum::<usize>()
                        .saturating_sub(cost(&line.text, width));
                }
                _ => {}
            }
            // At least one line of each literal, however little room is left.
            if used + more > room && keep.len() >= literals {
                return keep;
            }
            used += more;
            keep.insert((i, n));
            took = true;
        }
        if !took {
            return keep;
        }
    }
}

/// The call that was made, without `--all`, as a shell reads it.
fn command(q: &Search) -> String {
    let mut out = String::from("text");
    let dashed = q.literals.iter().any(|l| l.starts_with('-'));
    let literals: String = q
        .literals
        .iter()
        .map(|l| format!(" {}", budget::quoted(l)))
        .collect();
    if !dashed {
        out.push_str(&literals);
    }
    for (flag, value) in [("--repo", &q.repo), ("--path", &q.path), ("--ref", &q.rev)] {
        if let Some(value) = value {
            let _ = write!(out, " {flag} {}", budget::quoted(value));
        }
    }
    if q.ignore_case {
        out.push_str(" -i");
    }
    if dashed {
        let _ = write!(out, " --{literals}");
    }
    out
}

/// `here` is the caller's directory: its repo is reported first and alone when it has a match.
pub fn search(store: &Store, q: &Search, here: Option<&Path>) -> Result<String> {
    if q.literals.iter().all(|l| l.is_empty()) {
        bail!("give at least one literal to search for");
    }
    let literals: Vec<String> = q
        .literals
        .iter()
        .filter(|l| !l.is_empty())
        .cloned()
        .collect();
    let needles: Vec<String> = literals
        .iter()
        .map(|l| {
            if q.ignore_case {
                l.to_lowercase()
            } else {
                l.clone()
            }
        })
        .collect();
    let q = &Search {
        literals,
        repo: q.repo.clone(),
        path: q.path.clone(),
        ignore_case: q.ignore_case,
        all: q.all,
        rev: q.rev.clone(),
        depth: q.depth,
    };
    let mine = here
        .and_then(|d| store.repo_at(d))
        .filter(|r| !r.is_empty())
        .map(str::to_string);
    let standing = here
        .and_then(|d| inside_root(store, d))
        .map(|(repo, _)| repo);
    if let Some(repo) = &q.repo
        && !store.roots.iter().any(|r| &r.name == repo)
    {
        let names: Vec<&str> = store.roots.iter().map(|r| r.name.as_str()).collect();
        bail!("no repo {repo}; repos: {}", names.join(", "));
    }
    let (path_repo, wanted) = q
        .path
        .as_deref()
        .map_or((None, String::new()), |p| path_filter(store, p));
    let chosen = |r: &&Root| match q.repo.as_ref().or(path_repo.as_ref()) {
        Some(repo) => &r.name == repo,
        None => !r.lazy || standing.as_deref() == Some(r.name.as_str()),
    };
    let scopes: Vec<Scope> = store
        .roots
        .iter()
        .filter(chosen)
        .map(|r| Scope {
            repo: r.name.clone(),
            top: r.path.clone(),
            left_out: store.left_out(r),
        })
        .collect();
    let answers: Vec<Found> = scopes
        .par_iter()
        .map(|s| search_root(s, &needles, q, &wanted))
        .collect::<Result<_>>()?;
    let lacking = answers.iter().filter(|a| a.is_none()).count();
    if let Some(rev) = &q.rev
        && lacking == answers.len()
    {
        bail!("no searched repo has the ref {rev}");
    }
    let mut commits: BTreeMap<String, String> = BTreeMap::new();
    let mut found: Vec<Matched> = Vec::new();
    let mut unread: Vec<(String, String)> = Vec::new();
    for answer in answers.into_iter().flatten() {
        found.extend(answer.found);
        commits.extend(answer.commit);
        unread.extend(answer.unread);
    }
    let missed = could_not_read(unread.iter().map(|(r, p)| (r.as_str(), p.as_str())));

    let mut out = String::new();
    let mut elsewhere: BTreeMap<String, usize> = BTreeMap::new();
    if !q.all
        && q.repo.is_none()
        && q.path.is_none()
        && let Some(mine) = &mine
    {
        let local = |f: &Matched| base_repo(&f.repo) == mine;
        if found.iter().any(local) {
            for f in found.iter().filter(|f| !local(f)) {
                *elsewhere.entry(f.repo.clone()).or_default() += f.lines.len();
            }
            found.retain(local);
        } else if !found.is_empty() {
            let part = match unread.iter().any(|(r, _)| base_repo(r) == mine) {
                true => "'s readable files",
                false => "",
            };
            writeln!(out, "no match in {mine}{part}; matches in other repos:")?;
        }
    }
    let quoted: Vec<String> = q.literals.iter().map(|l| format!("{l:?}")).collect();
    let quoted = quoted.join(", ");
    if let Some(rev) = &q.rev {
        let shown: BTreeSet<&str> = found.iter().map(|f| f.repo.as_str()).collect();
        let at: Vec<String> = commits
            .iter()
            .filter(|(r, _)| shown.is_empty() || shown.contains(r.as_str()))
            .map(|(r, c)| format!("{} {c}", if r.is_empty() { "commit" } else { r }))
            .collect();
        writeln!(out, "at {rev}: {}", at.join("; "))?;
        if lacking > 0 {
            writeln!(out, "not searched, no {rev}: {lacking} repos")?;
        }
    }
    if found.is_empty() {
        if !wanted.is_empty()
            && missed.is_empty()
            && let Some(named) = no_file(&scopes, q.rev.as_deref(), &wanted)?
        {
            let at = q
                .rev
                .as_ref()
                .map_or_else(String::new, |r| format!(" at {r}"));
            writeln!(out, "no file matches {named}{at}")?;
            return Ok(out);
        }
        writeln!(
            out,
            "no match for {quoted} in the text files (git-tracked and new ones) searched. Each argument is one literal: pass alternatives as separate arguments."
        )?;
        out.push_str(&missed);
        return Ok(out);
    }
    found.sort_by_cached_key(|f| {
        let distinct: HashSet<usize> = f.lines.iter().flat_map(|l| l.holds.clone()).collect();
        (
            f.class,
            f.test,
            usize::MAX - distinct.len(),
            f.repo.clone(),
            f.path.clone(),
        )
    });

    let depth = match q.depth {
        Some(depth) => depth,
        None => query::depth(store)?,
    };
    let total: usize = found.iter().map(|f| f.lines.len()).sum();
    let width = if q.all {
        usize::MAX
    } else {
        width(
            found
                .iter()
                .flat_map(|f| f.lines.iter().map(|l| l.text.as_str())),
            depth,
        )
    };
    let command = command(q);
    let whole: usize = found
        .iter()
        .map(|f| heading(f) + f.lines.iter().map(|l| cost(&l.text, width)).sum::<usize>())
        .sum();
    writeln!(out, "{total} matching lines for {quoted}")?;
    let mut left = budget::Counts::new();
    if !q.all && whole > budget::ANSWER {
        let mut counts = budget::Counts::new();
        for f in &found {
            *counts
                .entry(f.repo.clone())
                .or_default()
                .entry(f.path.clone())
                .or_default() += f.lines.len();
        }
        out.push_str(&budget::totals(
            &counts,
            mine.as_deref(),
            budget::ANSWER / 4,
        ));
        // What holds a line is known only once its file is parsed: a first pick says which files to parse, the
        // second counts the part names they add.
        let room = budget::ANSWER.saturating_sub(out.len());
        let mut named: Vec<Option<bool>> = vec![None; found.len()];
        let reached = nearest(&found, needles.len(), width, room, &named);
        let files: HashSet<usize> = reached.iter().map(|at| at.0).collect();
        found
            .par_iter_mut()
            .zip(named.par_iter_mut())
            .enumerate()
            .filter(|(i, _)| files.contains(i))
            .for_each(|(_, (f, named))| *named = Some(attribute(f)));
        let keep = nearest(&found, needles.len(), width, room, &named);
        for (i, f) in found.iter_mut().enumerate() {
            let before = f.lines.len();
            let mut n = 0;
            f.lines.retain(|_| {
                n += 1;
                keep.contains(&(i, n - 1))
            });
            if before > f.lines.len() {
                *left
                    .entry(f.repo.clone())
                    .or_default()
                    .entry(f.path.clone())
                    .or_default() += before - f.lines.len();
            }
        }
        found.retain(|f| !f.lines.is_empty());
    }
    let named: Vec<bool> = found.par_iter_mut().map(attribute).collect();
    for (f, named) in found.iter().zip(named) {
        writeln!(out, "{}", place(&f.repo, &f.path))?;
        if named {
            under_parts(&mut out, f, width)?;
        } else {
            with_neighbours(&mut out, f, width)?;
        }
    }
    if !left.is_empty() {
        out.push_str(&budget::rest(
            &left,
            mine.as_deref(),
            &command,
            q.repo.is_none(),
        ));
    }
    if !elsewhere.is_empty() {
        let n: usize = elsewhere.values().sum();
        let names: Vec<String> = elsewhere.iter().map(|(r, n)| format!("{r} {n}")).collect();
        writeln!(
            out,
            "also {n} matching lines in other repos ({}): `{command} --repo NAME` prints one repo's, `{command} --all` everything",
            names.join(", ")
        )?;
    }
    out.push_str(&missed);
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::{secret, secret_at};

    /// Fixed on 2026-12-25 from the rule as it stood before languages could be added: names may join this list,
    /// none may leave it.
    #[test]
    fn a_name_once_refused_stays_refused() {
        for name in [
            ".env",
            ".envrc",
            ".env.local",
            "prod.env",
            "app.env.sh",
            "app.env.yaml",
            "a/b/.ENV",
            "server.pem",
            "server.key",
            "store.p12",
            "store.pfx",
            "putty.ppk",
            "app.jks",
            "release.keystore",
            "prod.tfvars",
            "infra.tfstate",
            "id_rsa",
            "id_dsa",
            "id_ecdsa",
            "id_ed25519",
            "id_ed25519.bak",
            ".netrc",
            "_netrc",
            ".npmrc",
            ".pypirc",
            ".git-credentials",
            ".htpasswd",
            "kubeconfig",
            "credentials",
            "credentials.json",
            "secrets.sh",
            "secrets.yaml",
            "secrets.kt",
            "secret.toml",
            ".secrets",
            "service-account.json",
            "service-account-prod.json",
        ] {
            assert!(secret(name), "{name} would be shown");
        }
    }

    #[test]
    fn a_copy_of_a_secret_file_is_refused() {
        for name in [
            "server.pem.",
            ".env ",
            "server.key.bak",
            "prod.env~",
            "SERVER.KEY.BAK2",
            "server.pem.old",
            "server.key.orig~",
            "server.pem.1",
            ".server.key.swp",
            "#server.key#",
            "id_rsa_old",
            "id_ed25519-backup",
            "store.p12 copy",
            "kubeconfig.2026-12-25",
            ".netrc.save",
            "secrets-old",
            "id_rsa.bak(server)",
            "server.pem.old(prod)",
            "secrets.bak(x)",
            // The mark before the extension.
            "secrets copy.yaml",
            "credentials_old.json",
            "secrets-2026-12-25.yaml",
            "conf/secrets (1).toml",
            "secrets - Copy.yaml",
            // The marks desktops put after a name.
            "id_rsa - Copy",
            "id_rsa (copy)",
            "id_rsa (1)",
            "id_rsa (another copy)",
            "id_rsa - Copy (2)",
            // A swap file hides the name behind a dot.
            ".id_rsa.swp",
            ".kubeconfig.swp",
            ".#kubeconfig",
            // Either separator.
            r"conf\.env",
        ] {
            assert!(secret(name), "{name} would be shown");
        }
        for name in [
            "notes.bak",
            "monkey.old",
            "keys.txt~",
            "main.rs.orig",
            "backup.md",
            "secret.rs",
            ".env.example",
            "copy",
            "1",
            "",
            "notes (1).txt",
            "report - Copy.yaml",
            "secrets (copy).md",
            "secrets copy.py",
            "id_rsa (1).pub",
            ".notes.swp",
            "secrets-manager.yaml",
        ] {
            assert!(!secret(name), "{name:?} would be withheld");
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_link_is_as_secret_as_its_target() {
        let dir = tempfile::tempdir().unwrap();
        let at = |name: &str| dir.path().join(name);
        std::fs::write(at(".env"), "A=1").unwrap();
        std::fs::write(at("open.txt"), "a").unwrap();
        std::os::unix::fs::symlink(at(".env"), at("notes.txt")).unwrap();
        std::os::unix::fs::symlink(at("open.txt"), at("other.txt")).unwrap();
        assert!(secret_at(&at("notes.txt"), "notes.txt"));
        assert!(!secret_at(&at("other.txt"), "other.txt"));
        assert!(!secret_at(&at("open.txt"), "open.txt"));
    }

    /// The secret name may be any step of the way: `memo.txt -> .env -> shared/values`.
    #[cfg(unix)]
    #[test]
    fn a_link_through_a_secret_name_is_secret() {
        let dir = tempfile::tempdir().unwrap();
        let at = |name: &str| dir.path().join(name);
        std::fs::create_dir(at("shared")).unwrap();
        std::fs::write(at("shared/values"), "A=1").unwrap();
        std::os::unix::fs::symlink("shared/values", at(".env")).unwrap();
        std::os::unix::fs::symlink(".env", at("memo.txt")).unwrap();
        std::os::unix::fs::symlink("shared/values", at("plain.txt")).unwrap();
        std::os::unix::fs::symlink("loop.txt", at("loop.txt")).unwrap();
        assert!(secret_at(&at("memo.txt"), "memo.txt"));
        assert!(!secret_at(&at("plain.txt"), "plain.txt"));
        assert!(!secret_at(&at("loop.txt"), "loop.txt"));
    }
}
