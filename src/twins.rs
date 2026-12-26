//! The part that already does a new function's job: for each function a change added to one file, the best existing
//! function or method whose name and body say it does the same. Reads the store and the candidates' files; writes and
//! refreshes nothing, so the new function itself need not be indexed.
//!
//! Two answers, told apart by `same`. A copy is a fact: the same tokens (`text`), or the same code with its own names
//! changed (`renamed`: parameters, locals and the function's name; calls, members, types and literals must match).
//! Otherwise `job` is a suggestion: a candidate shares the name (every word of one name is in the other) and neither
//! body names the other (that is a caller, not a second copy); its score is the share of the words both bodies use
//! among the words either uses. Either way the candidate lives in another file and is no test.
//!
//! Candidates are the parts the index holds. Each one's file is read as it is now, so a changed function is compared
//! with its new text, but one added since the index was last checked is not seen; the answer says how old that was.
//!
//! Only the built-in languages are compared. A file of any other, one the parser gives up on, one named as secret and
//! one in no repo of the store are answered as not checked, never as free of copies; syntax errors, which can hide a
//! function, are counted.

use crate::parse::{self, Lang, Part, split_words};
use crate::store::{Root, Store};
use crate::text;
use anyhow::{Context, Result};
use serde::Serialize;
use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use tree_sitter::{Node, Parser};

/// A candidate that is no copy is suggested above this score. On hand-labelled pairs 6 of 17 between 0.25 and 0.35 did
/// the same job, and 36 of 40 above 0.35 (decisions.md, 2026-12-25).
pub const SAME_JOB: f64 = 0.35;

/// The function the change added.
#[derive(Debug, Clone, Serialize)]
pub struct Added {
    pub name: String,
    pub qname: String,
    pub line: usize,
}

/// How sure the answer is; the order is the order of preference.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Same {
    /// A fact: the same tokens, comments aside.
    Text,
    /// A fact: the same code with the function's own names changed.
    Renamed,
    /// A suggestion: it reads as doing the same job.
    Job,
}

/// An existing part that seems to do the job of `new`.
#[derive(Debug, Clone, Serialize)]
pub struct Twin {
    pub new: Added,
    pub repo: String,
    pub path: String,
    pub line: usize,
    pub end_line: usize,
    pub name: String,
    pub qname: String,
    pub signature: String,
    pub same: Same,
    /// The share of body words the two have in common.
    pub score: f64,
    /// One of the two bodies names the other: it calls it, so it is no second copy.
    pub mentions: bool,
}

/// One function of a source text, with what the comparison reads of it.
#[derive(Clone)]
pub(crate) struct Function {
    pub(crate) part: Part,
    /// Words of its identifiers and literals; comments and docstrings left out.
    pub(crate) words: BTreeSet<String>,
    /// Every whole word of its text.
    pub(crate) said: HashSet<String>,
    /// Identifiers it takes from somewhere else: not its own name, a plain call of itself or a `self.` member.
    pub(crate) taken: HashSet<String>,
    /// Its tokens as written, and with its own names numbered in order of first use.
    pub(crate) text: Vec<String>,
    pub(crate) renamed: Vec<String>,
    /// Defined inside another function, so nobody else can call it.
    pub(crate) nested: bool,
}

pub(crate) fn describe(part: &Part) -> Added {
    Added {
        name: part.name.clone(),
        qname: part.qname.clone(),
        line: part.start_line,
    }
}

/// A declaration with no body (an interface or abstract method): nothing to reuse and nothing written twice.
fn declaration(text: &[u8]) -> bool {
    let text = String::from_utf8_lossy(text);
    text.trim_end().ends_with(';') && !text.contains('{') && !text.contains("=>")
}

fn callable(kind: &str) -> bool {
    matches!(kind, "fn" | "method")
}

/// A name its author did not choose, so a second one is expected: a program entry, a constructor (`new` in Rust) or
/// dunder method, a method of a trait implementation.
pub(crate) fn by_contract(name: &str, qname: &str) -> bool {
    matches!(name, "main" | "new" | "constructor")
        || (name.starts_with("__") && name.ends_with("__"))
        || qname
            .rsplit_once('.')
            .is_some_and(|(of, _)| of.contains(" for "))
}

/// Test code, including the test-support and end-to-end trees beside it, whose helpers are no part to reuse.
pub(crate) fn testing(path: &str, name: &str, qname: &str) -> bool {
    crate::graph::is_test(path, name, qname)
        || path
            .split(['/', '-', '_', '.'])
            .any(|w| matches!(w, "test" | "tests" | "e2e" | "fixtures"))
}

fn singular(w: &str) -> &str {
    w.trim_end_matches('s')
}

fn name_words(name: &str) -> BTreeSet<String> {
    split_words(name)
        .iter()
        .map(|w| singular(w).to_string())
        .filter(|w| !w.is_empty())
        .collect()
}

/// Every word of one name is in the other; a one-word name only matches a name of the same words.
fn same_name(a: &BTreeSet<String>, b: &BTreeSet<String>) -> bool {
    (a.is_subset(b) || b.is_subset(a)) && (a == b || a.len().min(b.len()) >= 2)
}

/// The functions read of one source text, and its syntax errors: each can hide one.
type Parsed = (Vec<Function>, usize);

/// The functions and methods of one source text that `wanted` asks about. None when it could not be parsed.
pub(crate) fn functions(lang: Lang, src: &[u8], wanted: impl Fn(&Part) -> bool) -> Option<Parsed> {
    let parsed = parse::try_parse_file(lang, src)?;
    let errors = parsed.errors.len();
    let parts: Vec<Part> = parsed
        .parts
        .into_iter()
        .filter(|p| callable(p.kind))
        .collect();
    let spans: Vec<(usize, usize)> = parts.iter().map(|p| (p.start_byte, p.end_byte)).collect();
    let parts: Vec<Part> = parts
        .into_iter()
        .filter(|p| wanted(p) && !declaration(&src[p.start_byte..p.end_byte]))
        .collect();
    if parts.is_empty() {
        return Some((Vec::new(), errors));
    }
    let mut parser = Parser::new();
    parser.set_language(&lang.grammar()?).ok()?;
    let tree = parser.parse(src, None)?;
    let out = parts
        .into_iter()
        .map(|part| {
            let (a, b) = (part.start_byte, part.end_byte);
            let nested = spans
                .iter()
                .any(|&(x, y)| x <= a && b <= y && (x, y) != (a, b));
            let mut f = Function {
                words: BTreeSet::new(),
                said: whole_words(&String::from_utf8_lossy(&src[a..b]))
                    .map(str::to_string)
                    .collect(),
                taken: HashSet::new(),
                text: Vec::new(),
                renamed: Vec::new(),
                nested,
                part,
            };
            if let Some(node) = tree.root_node().descendant_for_byte_range(a, b) {
                read_leaves(lang, node, src, (a, b), &mut f);
            }
            f
        })
        .collect();
    Some((out, errors))
}

fn whole_words(s: &str) -> impl Iterator<Item = &str> {
    s.split(|c: char| !c.is_alphanumeric() && c != '_')
        .filter(|w| !w.is_empty())
}

fn read_leaves(lang: Lang, node: Node, src: &[u8], (a, b): (usize, usize), f: &mut Function) {
    let mut names: HashMap<String, usize> = HashMap::new();
    let mut stack = vec![node];
    let mut cursor = node.walk();
    while let Some(n) = stack.pop() {
        if n.end_byte() <= a || n.start_byte() >= b || n.kind().contains("comment") {
            continue;
        }
        // A bare string statement documents; it does no work.
        if n.kind() == "expression_statement"
            && n.named_child_count() == 1
            && n.named_child(0).is_some_and(|c| c.kind() == "string")
        {
            continue;
        }
        if n.child_count() > 0 {
            let children: Vec<Node> = n.children(&mut cursor).collect();
            stack.extend(children.into_iter().rev());
            continue;
        }
        let Ok(text) = n.utf8_text(src) else {
            continue;
        };
        if n.start_byte() < a || n.end_byte() > b {
            continue;
        }
        f.text.push(text.to_string());
        if n.kind() == "identifier" && own_name(lang, n, src, &f.part.name) {
            let next = names.len();
            let at = *names.entry(text.to_string()).or_insert(next);
            f.renamed.push(format!("\u{1}{at}"));
        } else {
            f.renamed.push(text.to_string());
        }
        if !n.is_named() {
            continue;
        }
        f.words.extend(name_words(text));
        if n.kind().contains("identifier") && !(text == f.part.name && own_use(lang, n, src)) {
            f.taken.insert(text.to_string());
        }
    }
}

/// Whether a plain identifier is one the function is free to rename: not a member of something else and not a call of
/// another function.
fn own_name(lang: Lang, n: Node, src: &[u8], own: &str) -> bool {
    let Some(parent) = n.parent() else {
        return true;
    };
    let is = |field: &str| parent.child_by_field_name(field) == Some(n);
    if is("name") && lang.def_kind(parent.kind()).is_some() {
        return true;
    }
    if is("function") {
        return n.utf8_text(src).is_ok_and(|t| t == own);
    }
    let member = ["attribute", "property", "field"].iter().any(|f| is(f))
        || (is("name") && parent.child_by_field_name("expression").is_some())
        || (is("name") && parent.child_by_field_name("path").is_some());
    !member
}

/// Whether this use of the function's own name is its definition or a call of itself.
fn own_use(lang: Lang, n: Node, src: &[u8]) -> bool {
    let Some(parent) = n.parent() else {
        return false;
    };
    let is = |field: &str| parent.child_by_field_name(field) == Some(n);
    // The definition, or a plain call: `f(x)`. A member access names its member `name` too in some grammars.
    if is("name") && lang.def_kind(parent.kind()).is_some() || is("function") {
        return true;
    }
    // A member of the object itself: `self.f`, `this.f`.
    ["object", "value", "operand", "expression"]
        .iter()
        .filter_map(|field| parent.child_by_field_name(field))
        .any(|o| {
            o != n
                && o.utf8_text(src)
                    .is_ok_and(|o| matches!(o, "self" | "this" | "Self" | "cls"))
        })
}

/// The functions `new` has that `old` did not: not edited ones, and not renamed or moved within the file.
pub(crate) fn added(lang: Lang, old: &str, new: &str) -> Option<Parsed> {
    let before: Vec<Part> = parse::try_parse_file(lang, old.as_bytes())?
        .parts
        .into_iter()
        .filter(|p| callable(p.kind))
        .collect();
    let (after, errors) = functions(lang, new.as_bytes(), |_| true)?;
    let was: HashSet<&str> = before.iter().map(|p| p.qname.as_str()).collect();
    let now: HashSet<&str> = after.iter().map(|f| f.part.qname.as_str()).collect();
    let gone: Vec<&Part> = before
        .iter()
        .filter(|p| !now.contains(p.qname.as_str()))
        .collect();
    let fresh: Vec<bool> = after
        .iter()
        .map(|f| {
            !was.contains(f.part.qname.as_str())
                && !gone
                    .iter()
                    .any(|p| p.name == f.part.name || p.shash == f.part.shash)
        })
        .collect();
    let out = after
        .into_iter()
        .zip(fresh)
        .filter_map(|(f, fresh)| fresh.then_some(f))
        .collect();
    Some((out, errors))
}

/// Where the changed file sits in the store.
pub(crate) struct Place {
    pub(crate) repo: String,
    pub(crate) rel: String,
    /// The linked worktree the file is in: the same repo's candidates are read from it, so a function the change
    /// moved away is not found in the main checkout.
    pub(crate) worktree: Option<PathBuf>,
}

/// None for a file in no repo of the store, or in a directory a repo leaves out.
fn place(roots: &[Root], file: &Path) -> Option<Place> {
    let file = file.canonicalize().ok()?;
    let own = roots
        .iter()
        .filter(|r| !r.lazy)
        .filter_map(|r| Some((r, r.path.canonicalize().ok()?)));
    let rel = |top: &Path| {
        file.strip_prefix(top)
            .ok()
            .map(|p| p.to_string_lossy().into_owned())
    };
    if let Some((top, main)) = crate::worktree::checkout(file.parent()?) {
        let (root, _) = own.into_iter().find(|(_, p)| *p == main)?;
        return Some(Place {
            repo: root.name.clone(),
            rel: rel(&top)?,
            worktree: Some(top),
        });
    }
    let (root, path) = own
        .filter(|(_, p)| file.starts_with(p))
        .max_by_key(|(_, p)| p.as_os_str().len())?;
    // A folder left out is named from the repo's own or in full, and either may go through a link.
    let skipped = |s: &PathBuf| {
        let s = path.join(s);
        file.starts_with(s.canonicalize().unwrap_or(s))
    };
    if root.skip.iter().any(skipped) {
        return None;
    }
    Some(Place {
        repo: root.name.clone(),
        rel: rel(&path)?,
        worktree: None,
    })
}

/// The `parts_fts` query for names that may match: the one word, or any two of the words together.
fn query(words: &BTreeSet<String>) -> String {
    let w: Vec<&String> = words.iter().collect();
    let any: Vec<String> = match w.as_slice() {
        [one] => vec![format!("\"{one}\"*")],
        _ => w
            .iter()
            .enumerate()
            .flat_map(|(i, a)| {
                w[i + 1..]
                    .iter()
                    .map(move |b| format!("(\"{a}\"* AND \"{b}\"*)"))
            })
            .collect(),
    };
    format!("names : ({})", any.join(" OR "))
}

/// A function the store holds that may be a twin of one the change added.
#[derive(Clone)]
struct Candidate {
    repo: String,
    path: String,
    kind: String,
    name: String,
    qname: String,
    sig: String,
    start_line: usize,
    end_line: usize,
    span: (usize, usize),
    /// The hash of the file as it was indexed.
    hash: String,
}

/// The stored functions of the same shape as `new` and those named like it; none that a test or another function holds,
/// and no worktree's copy of a repo (the same code again).
fn candidates(store: &Store, new: &Part) -> Result<Vec<Candidate>> {
    let mut out = BTreeMap::new();
    let words = name_words(&new.name);
    const COLUMNS: &str =
        "SELECT f.repo, f.path, f.hash, p.kind, p.name, p.qname, p.sig, p.start_line, p.end_line, p.start_byte,
                p.end_byte
         FROM";
    const ALONE: &str = "p.kind IN ('fn', 'method') AND NOT EXISTS(
           SELECT 1 FROM parts o WHERE o.file_id = p.file_id AND o.id <> p.id AND o.kind IN ('fn', 'method')
             AND o.start_byte <= p.start_byte AND o.end_byte >= p.end_byte)";
    let mut read = |sql: String, key: &str, by_name: bool| -> Result<()> {
        let mut st = store.conn.prepare_cached(&sql)?;
        let mut rows = st.query([key])?;
        let at = |r: &rusqlite::Row, i| r.get::<_, i64>(i).map(|v| v.max(0) as usize);
        while let Some(r) = rows.next()? {
            let (repo, path): (String, String) = (r.get(0)?, r.get(1)?);
            let (name, qname): (String, String) = (r.get(4)?, r.get(5)?);
            if repo.contains('@')
                || (by_name && !same_name(&words, &name_words(&name)))
                || by_contract(&name, &qname)
                || testing(&path, &name, &qname)
            {
                continue;
            }
            let span = (at(r, 9)?, at(r, 10)?);
            let part = Candidate {
                hash: r.get(2)?,
                kind: r.get(3)?,
                sig: r.get(6)?,
                start_line: at(r, 7)?,
                end_line: at(r, 8)?,
                span,
                name,
                qname,
                repo,
                path,
            };
            // By where it is: a part both queries find is one.
            out.entry((part.repo.clone(), part.path.clone(), span))
                .or_insert(part);
        }
        Ok(())
    };
    read(
        format!(
            "{COLUMNS} parts p JOIN files f ON f.id = p.file_id WHERE p.shash = ?1 AND {ALONE}"
        ),
        &new.shash,
        false,
    )?;
    if !words.is_empty() {
        read(
            format!(
                "{COLUMNS} parts_fts JOIN parts p ON p.id = parts_fts.rowid JOIN files f ON f.id = p.file_id
                 WHERE parts_fts MATCH ?1 AND {ALONE}"
            ),
            &query(&words),
            true,
        )?;
    }
    Ok(out.into_values().collect())
}

/// One function's own text read on its own, so a large file costs no more than the function. A method of a class
/// language only parses inside a class.
fn alone(lang: Lang, part: &Candidate, text: &[u8]) -> Option<Function> {
    let in_class = part.kind == "method"
        && matches!(
            lang,
            Lang::TypeScript | Lang::Tsx | Lang::JavaScript | Lang::CSharp
        );
    let src = if in_class {
        [b"class _ { ".as_slice(), text, b" }"].concat()
    } else {
        text.to_vec()
    };
    let at = if in_class { "class _ { ".len() } else { 0 };
    let mut parser = Parser::new();
    parser.set_language(&lang.grammar()?).ok()?;
    let tree = parser.parse(&src, None)?;
    let span = (at, at + text.len());
    let mut f = Function {
        part: Part {
            kind: if part.kind == "method" {
                "method"
            } else {
                "fn"
            },
            name: part.name.clone(),
            qname: part.qname.clone(),
            sig: part.sig.clone(),
            doc: String::new(),
            start_line: part.start_line,
            end_line: part.end_line,
            start_byte: part.span.0,
            end_byte: part.span.1,
            chash: String::new(),
            shash: String::new(),
            calls: Vec::new(),
        },
        words: BTreeSet::new(),
        said: whole_words(&String::from_utf8_lossy(text))
            .map(str::to_string)
            .collect(),
        taken: HashSet::new(),
        text: Vec::new(),
        renamed: Vec::new(),
        nested: false,
    };
    read_leaves(lang, tree.root_node(), &src, span, &mut f);
    Some(f)
}

const SECRET: &str = "it opens a file named as secret, so it is not read";

/// The language a file is compared in, or why it cannot be.
pub(crate) fn built_in(path: &str) -> Result<Lang, String> {
    match Lang::from_path(path) {
        None => Err("no language is known by this file's name".to_string()),
        Some(lang @ Lang::Added(_)) => Err(format!(
            "{} is added by configuration, and only the built-in languages are compared",
            lang.name()
        )),
        Some(lang) => Ok(lang),
    }
}

pub(crate) fn gave_up(lang: Lang) -> String {
    format!("the {} parser gave up on this file", lang.name())
}

/// Why a candidate was not compared.
#[derive(Clone)]
enum Miss {
    /// Deleted, moved, renamed or left without a body since it was indexed: there is nothing to reuse.
    Gone,
    /// Indexed as a declaration with no body: there never was anything to reuse.
    Bodiless,
    /// Still there for all that is known. `named` is false where even its path is not to be said.
    Unchecked { why: String, named: bool },
}

impl Miss {
    fn unchecked(why: impl Into<String>) -> Miss {
        Miss::Unchecked {
            why: why.into(),
            named: true,
        }
    }
}

/// The candidates' files as they are now, each read once.
#[derive(Default)]
pub(crate) struct Files(HashMap<PathBuf, Result<Source, Miss>>);

struct Source {
    bytes: Vec<u8>,
    hash: String,
    /// Every function of the file, read when it is no longer as it was indexed.
    parsed: Option<Option<Parsed>>,
}

impl Source {
    fn read(file: &Path, path: &str) -> Result<Source, Miss> {
        // The index may hold the path from before it became a link to a secret.
        if text::secret_at(file, path) {
            return Err(Miss::Unchecked {
                why: SECRET.to_string(),
                named: false,
            });
        }
        let bytes = std::fs::read(file).map_err(|e| match e.kind() {
            ErrorKind::NotFound | ErrorKind::NotADirectory | ErrorKind::IsADirectory => Miss::Gone,
            kind => Miss::unchecked(format!("it cannot be read: {kind}")),
        })?;
        Ok(Source::of(bytes))
    }

    fn of(bytes: Vec<u8>) -> Source {
        let hash = blake3::hash(&bytes).to_hex()[..32].to_string();
        Source {
            bytes,
            hash,
            parsed: None,
        }
    }
}

impl Files {
    /// Answer for `file` with this text, or as gone, whatever the disk holds.
    pub(crate) fn put(&mut self, file: PathBuf, bytes: Option<Vec<u8>>) {
        let source = bytes.map(Source::of).ok_or(Miss::Gone);
        self.0.insert(file, source);
    }

    /// The candidate as the file has it now: cut at the indexed bytes when it has not changed, else found again by name.
    fn function(&mut self, file: &Path, wanted: &Candidate) -> Result<Function, Miss> {
        let source = self
            .0
            .entry(file.to_path_buf())
            .or_insert_with(|| Source::read(file, &wanted.path))
            .as_mut()
            .map_err(|miss| miss.clone())?;
        let lang = built_in(&wanted.path).map_err(Miss::unchecked)?;
        if source.hash == wanted.hash {
            let text = source
                .bytes
                .get(wanted.span.0..wanted.span.1)
                .ok_or_else(|| Miss::unchecked("its place in the index is outside the file"))?;
            if declaration(text) {
                return Err(Miss::Bodiless);
            }
            return alone(lang, wanted, text).ok_or_else(|| Miss::unchecked(gave_up(lang)));
        }
        let bytes = &source.bytes;
        let (all, errors) = source
            .parsed
            .get_or_insert_with(|| functions(lang, bytes, |_| true))
            .as_ref()
            .ok_or_else(|| Miss::unchecked(gave_up(lang)))?;
        all.iter()
            .filter(|f| f.part.qname == wanted.qname && !f.nested)
            .min_by_key(|f| f.part.start_line.abs_diff(wanted.start_line))
            .cloned()
            .ok_or_else(|| match errors {
                0 => Miss::Gone,
                _ => Miss::unchecked("syntax errors in the file may hide it"),
            })
    }
}

/// Candidates that are there and were not compared, for one reason.
#[derive(Debug, Serialize)]
pub struct Skipped {
    pub why: String,
    pub count: usize,
    /// `repo:path` of each file; empty where a path is not to be said.
    pub files: Vec<String>,
}

/// Candidates that were not compared, each once whatever number of functions asked about it.
#[derive(Default)]
pub(crate) struct Missed {
    /// By reason, and whether they may be named.
    unchecked: BTreeMap<(String, bool), BTreeSet<Spot>>,
    gone: BTreeSet<Spot>,
}

/// Repo, path and first byte of a candidate.
type Spot = (String, String, usize);

impl Missed {
    pub(crate) fn into_skipped(self) -> Vec<Skipped> {
        self.unchecked
            .into_iter()
            .map(|((why, named), all)| {
                let files: BTreeSet<String> = all
                    .iter()
                    .filter(|_| named)
                    .map(|(repo, path, _)| crate::lookup::place(repo, path))
                    .collect();
                Skipped {
                    why,
                    count: all.len(),
                    files: files.into_iter().collect(),
                }
            })
            .collect()
    }
}

fn overlap(a: &BTreeSet<String>, b: &BTreeSet<String>) -> f64 {
    let both = a.intersection(b).count();
    let either = a.len() + b.len() - both;
    if either == 0 {
        0.0
    } else {
        both as f64 / either as f64
    }
}

/// The order of preference between two twins of one function.
fn preferred(a: &Twin, b: &Twin, own: &str) -> Ordering {
    a.same
        .cmp(&b.same)
        .then_with(|| b.score.total_cmp(&a.score))
        .then_with(|| (a.repo != own).cmp(&(b.repo != own)))
        .then_with(|| (&a.repo, &a.path, a.line).cmp(&(&b.repo, &b.path, b.line)))
}

/// Every twin of one added function, by preference; the candidates that could not be looked at go to `missed`.
pub(crate) fn twins_of(
    store: &Store,
    place: &Place,
    new: &Function,
    files: &mut Files,
    missed: &mut Missed,
) -> Result<Vec<Twin>> {
    let mut out = Vec::new();
    for c in candidates(store, &new.part)? {
        if c.repo == place.repo && c.path == place.rel {
            continue;
        }
        let file = match &place.worktree {
            Some(top) if c.repo == place.repo => top.join(&c.path),
            _ => store.abs(&c.repo, &c.path),
        };
        let at = || (c.repo.clone(), c.path.clone(), c.span.0);
        match files.function(&file, &c) {
            Ok(old) => out.extend(twin(new, &old, &c.repo, &c.path)),
            Err(Miss::Gone) => {
                missed.gone.insert(at());
            }
            Err(Miss::Bodiless) => {}
            Err(Miss::Unchecked { why, named }) => {
                missed
                    .unchecked
                    .entry((why, named))
                    .or_default()
                    .insert(at());
            }
        }
    }
    out.sort_by(|a, b| preferred(a, b, &place.repo));
    Ok(out)
}

/// None for a candidate that came only by its shape and turns out to be no copy.
fn twin(new: &Function, old: &Function, repo: &str, path: &str) -> Option<Twin> {
    let (a, b) = (&new.part.name, &old.part.name);
    let same = if new.text == old.text {
        Same::Text
    } else if new.renamed == old.renamed {
        Same::Renamed
    } else if same_name(&name_words(a), &name_words(b)) {
        Same::Job
    } else {
        return None;
    };
    let mentions = same == Same::Job
        && if a == b {
            new.taken.contains(b) || old.taken.contains(a)
        } else {
            new.said.contains(b) || old.said.contains(a)
        };
    Some(Twin {
        new: describe(&new.part),
        repo: repo.to_string(),
        path: path.to_string(),
        line: old.part.start_line,
        end_line: old.part.end_line,
        name: old.part.name.clone(),
        qname: old.part.qname.clone(),
        signature: old.part.sig.clone(),
        same,
        score: overlap(&new.words, &old.words),
        mentions,
    })
}

/// What `twins` answers: the functions the change added and the twins found for them.
#[derive(Debug, Default, Serialize)]
pub struct Answer {
    pub added: Vec<Added>,
    pub twins: Vec<Twin>,
    /// How old the index the candidates came from is, and so what it may miss. None where it was not asked.
    pub behind: Option<String>,
    /// Why the file was not looked at. Then an empty `twins` says nothing about copies.
    pub unchecked: Option<String>,
    /// Candidates that were not compared: an empty `twins` does not say they are no copy.
    pub skipped: Vec<Skipped>,
    /// Syntax errors of the asked file: they can hide an added function.
    pub errors: usize,
    /// Indexed files with syntax errors: they can hide a function to compare with. In the JSON alone.
    pub broken: usize,
    /// Candidates whose function is no longer there, so they were left out. In the JSON alone.
    pub gone: usize,
}

/// One file's change: its text before (empty for a new file) and the file as it is now.
pub struct Change {
    file: PathBuf,
    new: Vec<Function>,
    /// Why nothing could be read of the file.
    unchecked: Option<String>,
    /// Its syntax errors.
    errors: usize,
}

impl Change {
    /// The functions the change added that are worth a look; this needs no store.
    pub fn read(file: &Path, old: &str) -> Result<Change> {
        let rel = file.to_string_lossy();
        let lang = if text::secret_at(file, &rel) {
            Err(SECRET.to_string())
        } else {
            built_in(&rel)
        };
        let new = match lang {
            Err(why) => Err(why),
            Ok(lang) => {
                let text = std::fs::read_to_string(file).with_context(|| format!("read {rel}"))?;
                added(lang, old, &text).ok_or_else(|| gave_up(lang))
            }
        };
        let ((mut new, errors), unchecked) = match new {
            Ok(parsed) => (parsed, None),
            Err(why) => (Parsed::default(), Some(why)),
        };
        new.retain(|f| !f.nested && !by_contract(&f.part.name, &f.part.qname));
        Ok(Change {
            file: file.to_path_buf(),
            new,
            unchecked,
            errors,
        })
    }

    /// What is known before any candidate is asked about.
    pub fn unasked(&self) -> Answer {
        Answer {
            unchecked: self.unchecked.clone(),
            errors: self.errors,
            ..Default::default()
        }
    }

    pub fn is_empty(&self) -> bool {
        self.new.is_empty()
    }

    /// The added functions that are no test code, and the best twin of each, or, with `all`, every candidate by
    /// score. A file in no repo of the store has neither.
    pub fn answer(mut self, db: &Path, roots: Vec<Root>, all: bool) -> Result<Answer> {
        let Some(place) = place(&roots, &self.file) else {
            let mut answer = self.unasked();
            if !self.new.is_empty() {
                answer.unchecked = Some("the file is in no repo of the store".to_string());
            }
            return Ok(answer);
        };
        // By its path in the repo: a folder above the repo says nothing about the code.
        self.new
            .retain(|f| !testing(&place.rel, &f.part.name, &f.part.qname));
        if self.new.is_empty() {
            return Ok(self.unasked());
        }
        let added = self.new.iter().map(|f| describe(&f.part)).collect();
        let mut store = Store::read_only(db)?
            .map_err(|v| anyhow::anyhow!("{} has schema {v}", db.display()))?;
        crate::query::indexed(&store)?;
        let code: bool = store
            .conn
            .query_row("SELECT EXISTS(SELECT 1 FROM parts)", [], |r| r.get(0))?;
        if !code {
            anyhow::bail!(
                "{} holds files and no code parts, so nothing was compared",
                db.display()
            );
        }
        store.roots = roots;
        let broken: i64 = store.conn.query_row(
            "SELECT COUNT(DISTINCT e.file_id) FROM syntax_errors e JOIN files f ON f.id = e.file_id
             WHERE instr(f.repo, '@') = 0",
            [],
            |r| r.get(0),
        )?;
        let mut files = Files::default();
        let mut missed = Missed::default();
        let mut twins = Vec::new();
        for new in &self.new {
            let found = twins_of(&store, &place, new, &mut files, &mut missed)?;
            if all {
                twins.extend(found);
            } else {
                twins.extend(
                    found
                        .into_iter()
                        .find(|t| t.same != Same::Job || (!t.mentions && t.score > SAME_JOB)),
                );
            }
        }
        Ok(Answer {
            added,
            twins,
            behind: Some(crate::fresh::may_miss(&store)),
            gone: missed.gone.len(),
            skipped: missed.into_skipped(),
            broken: broken.max(0) as usize,
            ..self.unasked()
        })
    }
}

/// One line per twin and per reason a candidate was skipped.
pub fn lines(answer: &Answer) -> String {
    let errors = match answer.errors {
        0 => String::new(),
        n => format!("note: syntax errors in this file can hide an added function: {n}\n"),
    };
    if let Some(why) = &answer.unchecked {
        return format!("not checked: {why}\n{errors}");
    }
    let mut said: String = answer
        .twins
        .iter()
        .map(|t| {
            let place = if t.repo.is_empty() {
                t.path.clone()
            } else {
                format!("{}:{}", t.repo, t.path)
            };
            let found = match t.same {
                Same::Text => "is a copy of".to_string(),
                Same::Renamed => "is a renamed copy of".to_string(),
                Same::Job => format!(
                    "may do the job of ({:.0}% of body words shared)",
                    t.score * 100.0
                ),
            };
            format!(
                "{} {found} {place}:{} {}\n",
                t.new.qname, t.line, t.signature
            )
        })
        .collect();
    for s in &answer.skipped {
        let plural = if s.count == 1 { "" } else { "s" };
        let files = match s.files.is_empty() {
            true => String::new(),
            false => format!(" ({})", s.files.join(", ")),
        };
        said += &format!(
            "not checked: {} candidate{plural}: {}{files}\n",
            s.count, s.why
        );
    }
    if said.is_empty() {
        said = "no twin\n".to_string();
    }
    said += &errors;
    if let Some(behind) = &answer.behind {
        said += &format!("{behind}\n");
    }
    said
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_folder_left_out_by_a_relative_path_is_in_no_repo() {
        let dir = tempfile::tempdir().unwrap();
        let base = dir.path().canonicalize().unwrap();
        std::fs::create_dir_all(base.join("trees/w")).unwrap();
        std::fs::write(base.join("a.py"), "").unwrap();
        std::fs::write(base.join("trees/w/a.py"), "").unwrap();
        let roots = [Root {
            name: "r".into(),
            path: base.clone(),
            skip: vec!["trees".into()],
            lazy: false,
        }];
        assert!(place(&roots, &base.join("a.py")).is_some());
        assert!(place(&roots, &base.join("trees/w/a.py")).is_none());
    }

    #[cfg(unix)]
    #[test]
    fn a_folder_left_out_is_in_no_repo_by_whatever_path_it_is_named() {
        let dir = tempfile::tempdir().unwrap();
        let base = dir.path().canonicalize().unwrap();
        let (real, link) = (base.join("real"), base.join("link"));
        std::fs::create_dir_all(real.join("trees/w")).unwrap();
        std::fs::write(real.join("a.py"), "").unwrap();
        std::fs::write(real.join("trees/w/a.py"), "").unwrap();
        std::os::unix::fs::symlink(&real, &link).unwrap();
        for (path, skip) in [
            (&link, PathBuf::from("trees")),
            (&link, link.join("trees")),
            (&real, link.join("trees")),
        ] {
            let roots = [Root {
                name: "r".into(),
                path: path.clone(),
                skip: vec![skip],
                lazy: false,
            }];
            assert!(place(&roots, &real.join("a.py")).is_some());
            assert!(place(&roots, &link.join("trees/w/a.py")).is_none());
        }
    }
}
