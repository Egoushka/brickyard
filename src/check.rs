//! `check`: what one diff brought in, on its changed lines: a function that repeats one, a copy left behind when its
//! twin changed, and what `agent-checks` says about new tests. It warns; it reads the index and never refreshes it;
//! each finding it says keeps one row in the facts store.

use crate::git;
use crate::parse::Lang;
use crate::store::{Root, Store};
use crate::twins::{self, Files, Function, Missed, Place, Same, Twin};
use anyhow::{Context, Result};
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};
use serde::Serialize;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitStatus, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const COPY: &str = "reuse.copy";
const UNTOUCHED: &str = "reuse.untouched-copy";

/// How long `agent-checks` gets. It answers a diff in well under a second, and a caller of `check` gives the whole
/// run some 20: by then it is hung, and what was found still has to reach the caller.
pub const PATIENCE: Duration = Duration::from_secs(10);

/// When the check is asked: before a change is sent, or after it landed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Stage {
    Ship,
    Merge,
}

pub struct Request {
    /// The repo's main checkout or a linked worktree of it, or a folder inside one.
    pub dir: PathBuf,
    pub base: String,
    /// None: the files of `dir` as they are now, uncommitted and untracked ones included.
    pub head: Option<String>,
    pub at: Stage,
    /// The branch the change is on: its rows are the ones this run may close.
    pub branch: Option<String>,
    pub record: bool,
    /// The `agent-checks` program.
    pub checker: PathBuf,
    /// How long it may take before it is killed.
    pub patience: Duration,
}

/// Where the store and its facts are.
pub struct Places {
    pub roots: Vec<Root>,
    pub db: PathBuf,
    pub facts: PathBuf,
    /// A folder that is never read, whatever `dir` says.
    pub kept_out: Option<PathBuf>,
}

#[derive(Debug, Serialize)]
pub struct Unchecked {
    pub path: String,
    pub reason: String,
}

#[derive(Debug, Serialize)]
pub struct Other {
    pub repo: String,
    pub path: String,
    pub lines: [usize; 2],
    pub name: String,
}

#[derive(Debug, Serialize)]
pub struct Finding {
    pub id: String,
    pub kind: &'static str,
    pub rule: String,
    pub path: String,
    pub lines: [usize; 2],
    pub name: String,
    pub message: String,
    pub other: Option<Other>,
    pub state: String,
}

#[derive(Debug, Default, Serialize)]
pub struct Closed {
    pub fixed: usize,
    pub ignored: usize,
}

#[derive(Debug, Serialize)]
pub struct Report {
    pub version: u32,
    pub repo: Option<String>,
    pub base: Option<String>,
    pub head: Option<String>,
    pub at: Stage,
    pub branch: Option<String>,
    /// Why nothing was looked at. Then an empty `findings` says nothing.
    pub not_checked: Option<String>,
    pub files: usize,
    pub lines_added: usize,
    pub unchecked: Vec<Unchecked>,
    pub findings: Vec<Finding>,
    pub closed: Closed,
    pub index_age_s: Option<u64>,
    /// Of this process and the programs it ran.
    pub cpu_ms: u64,
    pub wall_ms: u64,
}

/// One changed file that is still there.
struct Changed {
    path: String,
    added: Vec<(usize, usize)>,
    lang: Option<Lang>,
    old: String,
    new: Option<String>,
}

struct Diff {
    /// The files the change left, with what it added to each.
    files: Vec<Changed>,
    /// Every path the change touched, gone ones included.
    paths: HashSet<String>,
    /// Paths it removed, or renamed away.
    gone: Vec<String>,
}

impl Report {
    fn new(request: &Request) -> Report {
        Report {
            version: 1,
            repo: None,
            base: None,
            head: None,
            at: request.at,
            branch: request.branch.clone(),
            not_checked: None,
            files: 0,
            lines_added: 0,
            unchecked: Vec::new(),
            findings: Vec::new(),
            closed: Closed::default(),
            index_age_s: None,
            cpu_ms: 0,
            wall_ms: 0,
        }
    }

    /// Nothing was looked at, for this reason.
    pub fn failed(request: &Request, why: String) -> Report {
        let mut report = Report::new(request);
        report.not_checked = Some(why);
        report
    }
}

/// Never fails: whatever goes wrong is in the report, so that no caller takes a failure for a clean diff.
pub fn run(places: Places, request: &Request) -> Report {
    let started = Instant::now();
    let mut report = Report::new(request);
    match look(places, request, &mut report) {
        Ok(Ok(())) => {}
        Ok(Err(why)) => report.not_checked = Some(why),
        Err(e) => {
            report.findings.clear();
            report.not_checked = Some(format!("{e:#}"));
        }
    }
    report.cpu_ms = cpu_ms();
    report.wall_ms = started.elapsed().as_millis() as u64;
    report
}

/// The repo `dir` belongs to, the checkout to read and whether that is a linked worktree. `Err` says why it is not to
/// be read.
fn locate(places: &Places, dir: &Path) -> std::result::Result<(Root, PathBuf, bool), String> {
    let dir = dir
        .canonicalize()
        .map_err(|e| format!("{} cannot be read: {e}", dir.display()))?;
    let kept_out = places.kept_out.as_ref().and_then(|p| p.canonicalize().ok());
    let out = |p: &Path| {
        kept_out.as_ref().is_some_and(|k| p.starts_with(k)) || crate::store::in_employer_folder(p)
    };
    // Before git is asked anything: nothing of that folder is read.
    let employer = || {
        format!(
            "{} is in the employer folder, which is never read",
            dir.display()
        )
    };
    if out(&dir) {
        return Err(employer());
    }
    let top = git::toplevel(&dir).ok_or_else(|| format!("{} is in no git repo", dir.display()))?;
    let linked = crate::worktree::checkout(&top);
    let is_linked = linked.is_some();
    let main = linked.map_or_else(|| top.clone(), |(_, main)| main);
    if out(&top) || out(&main) {
        return Err(employer());
    }
    let root = places
        .roots
        .iter()
        .filter(|r| !r.lazy)
        .find(|r| r.path.canonicalize().is_ok_and(|p| p == main))
        .ok_or_else(|| {
            format!(
                "{} is not indexed: no repo of the store is there",
                main.display()
            )
        })?;
    Ok((root.clone(), top, is_linked))
}

fn read_diff(top: &Path, base: &str, head: Option<&str>, report: &mut Report) -> Result<Diff> {
    let mut diff = Diff {
        files: Vec::new(),
        paths: HashSet::new(),
        gone: Vec::new(),
    };
    let mut changes = git::changes(top, base, head).context("git could not list the diff")?;
    if head.is_none() {
        let untracked = git::untracked(top).context("git could not list the new files")?;
        changes.extend(untracked.into_iter().map(|path| git::Change {
            status: '?',
            from: None,
            path,
        }));
    }
    for change in changes {
        diff.paths.insert(change.path.clone());
        if let Some(from) = &change.from {
            diff.paths.insert(from.clone());
            diff.gone.push(from.clone());
        }
        if change.status == 'D' {
            diff.gone.push(change.path);
            continue;
        }
        let file = top.join(&change.path);
        // A link is not followed: what it points to is not part of the change.
        if head.is_none() && std::fs::symlink_metadata(&file).is_ok_and(|m| !m.is_file()) {
            continue;
        }
        let lang = Lang::from_path(&change.path);
        let mut skip = |reason: String| {
            report.unchecked.push(Unchecked {
                path: change.path.clone(),
                reason,
            });
        };
        if crate::text::secret_at(&file, &change.path) {
            skip("it opens a file named as secret, so it is not read".to_string());
            continue;
        }
        let new = match head {
            Some(rev) => git::blob(top, rev, &change.path),
            None => std::fs::read(&file).ok(),
        };
        let Some(new) = new else {
            skip("it cannot be read".to_string());
            continue;
        };
        let new = String::from_utf8(new).ok();
        let old_path = change.from.as_deref().unwrap_or(&change.path);
        let old = match change.status {
            'A' | '?' => String::new(),
            _ => git::blob(top, base, old_path)
                .and_then(|b| String::from_utf8(b).ok())
                .unwrap_or_default(),
        };
        let added = match (change.status, &new) {
            ('?', Some(text)) => vec![(1, text.lines().count())],
            ('?', None) => Vec::new(),
            _ => git::added_lines(top, base, head, old_path, &change.path)
                .context("git could not show the diff")?,
        };
        report.files += 1;
        report.lines_added += added
            .iter()
            .map(|(a, b)| (b + 1).saturating_sub(*a))
            .sum::<usize>();
        if lang.is_some() && new.is_none() {
            skip("it is not UTF-8 text".to_string());
        }
        diff.files.push(Changed {
            path: change.path,
            added,
            lang,
            old,
            new,
        });
    }
    Ok(diff)
}

fn look(
    places: Places,
    request: &Request,
    report: &mut Report,
) -> Result<std::result::Result<(), String>> {
    let (root, top, is_linked) = match locate(&places, &request.dir) {
        Ok(found) => found,
        Err(why) => return Ok(Err(why)),
    };
    report.repo = Some(root.name.clone());
    let resolve = |name: &str| git::commit(&top, name).ok().flatten().map(|c| c.id);
    let head = match &request.head {
        None => None,
        Some(name) => match resolve(name) {
            Some(id) => Some(id),
            None => return Ok(Err(format!("{name} is no commit of {}", root.name))),
        },
    };
    let Some(base) = resolve(&request.base) else {
        return Ok(Err(format!(
            "{} is no commit of {}",
            request.base, root.name
        )));
    };
    // From where the change left the base, so that what the base gained since is not read as the change's.
    let Some(base) = git::merge_base(&top, &base, head.as_deref().unwrap_or("HEAD")) else {
        return Ok(Err(format!(
            "{base} and the change have no commit in common"
        )));
    };
    report.base = Some(base.clone());
    report.head = head.clone();

    let store = match Store::read_only(&places.db) {
        Ok(Ok(store)) => store,
        Ok(Err(v)) => {
            return Ok(Err(format!(
                "the index has another format (schema {v}): run `brickyard index`"
            )));
        }
        Err(_) => {
            return Ok(Err(
                "nothing is indexed yet: run `brickyard index`".to_string()
            ));
        }
    };
    if let Err(e) = crate::query::indexed(&store) {
        return Ok(Err(format!("{e:#}")));
    }
    let mut store = store;
    store.roots = places.roots;
    report.index_age_s = store.checked_ago().map(|d| d.as_secs());

    let diff = read_diff(&top, &base, head.as_deref(), report)?;
    let worktree = is_linked.then(|| top.clone());
    let mut found = copies(&store, &root.name, &worktree, &diff, report)?;
    let tests_read = weak_tests(
        request,
        &top,
        &root.name,
        &base,
        head.as_deref(),
        &diff,
        &mut found,
        report,
    );
    let mut seen = HashSet::new();
    found.retain(|f| seen.insert(f.id.clone()));
    found.sort_by(|a, b| (&a.path, a.lines[0], a.kind).cmp(&(&b.path, b.lines[0], b.kind)));
    report.findings = found;

    if report.branch.is_none() && request.at == Stage::Ship {
        report.branch = git::branch(&top);
    }
    // The findings are worth saying whatever becomes of their rows.
    let note = |report: &mut Report, reason: String| {
        report.unchecked.push(Unchecked {
            path: "*".to_string(),
            reason,
        });
    };
    if request.record {
        match record(
            &places.facts,
            request,
            &root.name,
            &diff,
            tests_read,
            report,
        ) {
            Ok(conn) => {
                if let Err(e) = crate::facts::keep_copy(&conn, &places.facts) {
                    note(
                        report,
                        format!("the rows are kept, but not their copy: {e:#}"),
                    );
                }
            }
            Err(e) => {
                report.closed = Closed::default();
                note(report, format!("no row was kept: {e:#}"));
            }
        }
    } else if places.facts.exists() {
        let waived = crate::facts::open(&places.facts)
            .and_then(|conn| mark_waived(&conn, &mut report.findings));
        if let Err(e) = waived {
            note(report, format!("waivers not read: {e:#}"));
        }
    }
    Ok(Ok(()))
}

/// Test code, a method its type is bound to have and a function inside another are no copy anyone would take back.
fn counts(path: &str, f: &Function) -> bool {
    !f.nested
        && !twins::by_contract(&f.part.name, &f.part.qname)
        && !twins::testing(path, &f.part.name, &f.part.qname)
}

fn equal(a: &Function, b: &Function) -> Option<Same> {
    if a.text == b.text {
        Some(Same::Text)
    } else if a.renamed == b.renamed {
        Some(Same::Renamed)
    } else {
        None
    }
}

/// Copies the change wrote, and copies it left behind.
fn copies(
    store: &Store,
    repo: &str,
    worktree: &Option<PathBuf>,
    diff: &Diff,
    report: &mut Report,
) -> Result<Vec<Finding>> {
    let abs = |path: &str| match worktree {
        Some(top) => top.join(path),
        None => store.abs(repo, path),
    };
    // The index is older than the change: a candidate in a changed file is read as the change leaves it.
    let mut files = Files::default();
    for path in &diff.gone {
        files.put(abs(path), None);
    }
    for file in &diff.files {
        files.put(abs(&file.path), file.new.clone().map(String::into_bytes));
    }
    // By changed file: a candidate that was not compared leaves that file not fully looked at.
    let mut missed: BTreeMap<&str, Missed> = BTreeMap::new();
    let mut out = Vec::new();
    // The added functions seen so far, for a change that writes one thing twice.
    let mut written: Vec<(String, Function)> = Vec::new();
    for file in &diff.files {
        let (Some(lang), Some(new)) = (file.lang, &file.new) else {
            continue;
        };
        if let Err(why) = twins::built_in(&file.path) {
            report.unchecked.push(Unchecked {
                path: file.path.clone(),
                reason: why,
            });
            continue;
        }
        let parsed = twins::functions(lang, new.as_bytes(), |_| true);
        let added = twins::added(lang, &file.old, new);
        let (Some((all, errors)), Some((added, _))) = (parsed, added) else {
            report.unchecked.push(Unchecked {
                path: file.path.clone(),
                reason: twins::gave_up(lang),
            });
            continue;
        };
        if errors > 0 {
            report.unchecked.push(Unchecked {
                path: file.path.clone(),
                reason: "syntax errors may hide a function of it".to_string(),
            });
        }
        let place = Place {
            repo: repo.to_string(),
            rel: file.path.clone(),
            worktree: worktree.clone(),
        };
        let lines: HashSet<usize> = added.iter().map(|f| f.part.start_line).collect();
        let missed = missed.entry(file.path.as_str()).or_default();
        for f in added.iter().filter(|f| counts(&file.path, f)) {
            let existing = twins::twins_of(store, &place, f, &mut files, missed)?
                .into_iter()
                .find(|t| t.same != Same::Job)
                .or_else(|| {
                    all.iter()
                        .filter(|g| g.part.start_line != f.part.start_line && counts(&file.path, g))
                        // Of two the change wrote, the second repeats the first.
                        .filter(|g| {
                            !lines.contains(&g.part.start_line)
                                || g.part.start_line < f.part.start_line
                        })
                        .find_map(|g| equal(f, g).map(|same| beside(repo, &file.path, f, g, same)))
                })
                .or_else(|| {
                    written.iter().find_map(|(path, g)| {
                        equal(f, g).map(|same| beside(repo, path, f, g, same))
                    })
                });
            if let Some(twin) = existing {
                out.push(copy(repo, &file.path, f, twin));
            }
        }
        written.extend(
            added
                .iter()
                .filter(|f| counts(&file.path, f))
                .map(|f| (file.path.clone(), f.clone())),
        );
        if file.old.is_empty() {
            continue;
        }
        let Some((before, _)) = twins::functions(lang, file.old.as_bytes(), |_| true) else {
            continue;
        };
        let mut old: HashMap<&str, Vec<&Function>> = HashMap::new();
        for f in &before {
            old.entry(f.part.qname.as_str()).or_default().push(f);
        }
        for f in all.iter().filter(|f| counts(&file.path, f)) {
            // A name held twice says nothing about which of the two was changed.
            let Some([was]) = old.get(f.part.qname.as_str()).map(Vec::as_slice) else {
                continue;
            };
            if equal(f, was).is_some() {
                continue;
            }
            let mut left: Vec<Twin> = twins::twins_of(store, &place, was, &mut files, missed)?
                .into_iter()
                .filter(|t| t.same != Same::Job)
                .collect();
            left.extend(
                all.iter()
                    .filter(|g| g.part.qname != f.part.qname && counts(&file.path, g))
                    .filter(|g| !lines.contains(&g.part.start_line))
                    .filter_map(|g| {
                        equal(was, g).map(|same| beside(repo, &file.path, was, g, same))
                    }),
            );
            out.extend(left.into_iter().map(|t| untouched(repo, &file.path, f, t)));
        }
    }
    for (path, missed) in missed {
        for skipped in missed.into_skipped() {
            let files = match skipped.files.len() {
                0 => String::new(),
                _ => format!(" ({})", skipped.files.join(", ")),
            };
            report.unchecked.push(Unchecked {
                path: path.to_string(),
                reason: format!(
                    "{} candidate(s) not compared: {}{files}",
                    skipped.count, skipped.why
                ),
            });
        }
    }
    Ok(out)
}

/// A twin found in the change itself, or in the file beside the function.
fn beside(repo: &str, path: &str, new: &Function, old: &Function, same: Same) -> Twin {
    Twin {
        new: twins::describe(&new.part),
        repo: repo.to_string(),
        path: path.to_string(),
        line: old.part.start_line,
        end_line: old.part.end_line,
        name: old.part.name.clone(),
        qname: old.part.qname.clone(),
        signature: old.part.sig.clone(),
        same,
        score: 1.0,
        mentions: false,
    }
}

fn other(t: &Twin) -> Other {
    Other {
        repo: t.repo.clone(),
        path: t.path.clone(),
        lines: [t.line, t.end_line],
        name: t.name.clone(),
    }
}

/// By what it says, not where in the file it stands: an edit above must not make it another finding.
fn finding_id(rule: &str, repo: &str, path: &str, name: &str, other: Option<&Twin>) -> String {
    let other = other.map_or_else(String::new, |t| {
        format!("{}:{}:{}", t.repo, t.path, t.qname)
    });
    crate::codex::finding_id(rule, &format!("{repo}|{path}|{name}|{other}"))
}

fn finding(
    rule: &str,
    kind: &'static str,
    repo: &str,
    path: &str,
    f: &Function,
    t: Twin,
    message: String,
) -> Finding {
    Finding {
        id: finding_id(rule, repo, path, &f.part.qname, Some(&t)),
        kind,
        rule: format!("{rule}@v1"),
        path: path.to_string(),
        lines: [f.part.start_line, f.part.end_line],
        name: f.part.name.clone(),
        message,
        other: Some(other(&t)),
        state: "shown".to_string(),
    }
}

fn copy(repo: &str, path: &str, f: &Function, t: Twin) -> Finding {
    let (kind, how) = match t.same {
        Same::Renamed => ("renamed-copy", "a copy with its own names changed"),
        _ => ("copy", "a copy"),
    };
    let message = format!(
        "{} is {how} of {}:{}:{} {}: call that one, or waive with a reason",
        f.part.name, t.repo, t.path, t.line, t.name
    );
    finding(COPY, kind, repo, path, f, t, message)
}

fn untouched(repo: &str, path: &str, f: &Function, t: Twin) -> Finding {
    let message = format!(
        "{} changed, and its copy {}:{}:{} {} still has the old body",
        f.part.name, t.repo, t.path, t.line, t.name
    );
    finding(UNTOUCHED, "untouched-copy", repo, path, f, t, message)
}

#[derive(serde::Deserialize)]
struct Checked {
    #[serde(default)]
    findings: Vec<Said>,
    #[serde(default)]
    warnings: Vec<Said>,
}

#[derive(serde::Deserialize)]
struct Said {
    rule: String,
    path: String,
    line: usize,
    #[serde(default)]
    text: String,
    #[serde(default)]
    message: String,
}

/// What `agent-checks` says of new tests, kept where the diff added the line. It owns those rules; false when it could
/// not be asked, so that an empty answer is not read as clean.
#[allow(clippy::too_many_arguments)]
fn weak_tests(
    request: &Request,
    top: &Path,
    repo: &str,
    base: &str,
    head: Option<&str>,
    diff: &Diff,
    out: &mut Vec<Finding>,
    report: &mut Report,
) -> bool {
    if diff.files.is_empty() {
        return true;
    }
    let mut failed = |reason: String| {
        report.unchecked.push(Unchecked {
            path: "*".to_string(),
            reason: format!("weak tests not checked: {reason}"),
        });
        false
    };
    let mut command = Command::new(&request.checker);
    command
        .args(["check", "--tests-only", "--format", "json", "-C"])
        .arg(top);
    match head {
        // One commit on its base, which is how a squash merge lands: read from git, whatever is checked out.
        Some(head) if git::parent(top, head).as_deref() == Some(base) => {
            command.args(["--commit", head]);
        }
        Some(head)
            if git::commit(top, "HEAD")
                .ok()
                .flatten()
                .is_none_or(|c| c.id != head) =>
        {
            return failed(format!("{head} is not checked out"));
        }
        _ => {
            command.args(["--base", base]);
        }
    }
    command
        .args(diff.files.iter().map(|f| f.path.as_str()))
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE")
        .env_remove("GIT_INDEX_FILE")
        .env_remove("AGENT_CHECKS_BASE");
    let (status, said) = match answered(&mut command, request.patience) {
        Ok(Some(said)) => said,
        Ok(None) => {
            return failed(format!(
                "{} did not answer in {} s and was killed",
                request.checker.display(),
                request.patience.as_secs()
            ));
        }
        Err(e) => return failed(format!("{}: {e}", request.checker.display())),
    };
    let Ok(checked) = serde_json::from_slice::<Checked>(&said) else {
        return failed(format!(
            "{} gave no report ({status})",
            request.checker.display()
        ));
    };
    for s in checked.findings.into_iter().chain(checked.warnings) {
        let in_diff = diff
            .files
            .iter()
            .any(|f| f.path == s.path && f.added.iter().any(|(a, b)| (*a..=*b).contains(&s.line)));
        if !in_diff {
            continue;
        }
        let rule = format!("test.{}", s.rule);
        let text = s.text.trim().to_string();
        out.push(Finding {
            id: finding_id(&rule, repo, &s.path, &text, None),
            kind: "weak-test",
            rule: format!("{rule}@v1"),
            path: s.path,
            lines: [s.line, s.line],
            name: text,
            message: s.message,
            other: None,
            state: "shown".to_string(),
        });
    }
    true
}

/// Run `command` and take what it printed. None: no answer within `patience`, and it and all it started are killed.
fn answered(
    command: &mut Command,
    patience: Duration,
) -> std::io::Result<Option<(ExitStatus, Vec<u8>)>> {
    let started = Instant::now();
    let mut child = command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()?;
    let mut pipe = child.stdout.take();
    let (send, got) = mpsc::channel();
    // Read on the side: a program that fills the pipe and waits would otherwise never end.
    std::thread::spawn(move || {
        let mut bytes = Vec::new();
        let read = pipe.as_mut().map(|p| p.read_to_end(&mut bytes));
        if matches!(read, Some(Ok(_))) {
            let _ = send.send(bytes);
        }
    });
    if let Ok(bytes) = got.recv_timeout(patience) {
        // Its output is closed; it may still be running.
        while started.elapsed() < patience {
            if let Some(status) = child.try_wait()? {
                return Ok(Some((status, bytes)));
            }
            std::thread::sleep(Duration::from_millis(5));
        }
    }
    crate::references::kill_tree(child.id());
    child.wait()?;
    Ok(None)
}

fn now_millis() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as i64)
}

fn mark_waived(conn: &Connection, findings: &mut [Finding]) -> Result<()> {
    let mut st = conn.prepare(
        "SELECT 1 FROM codex_waivers WHERE finding_id=?1 AND (expires_at IS NULL OR expires_at > ?2)",
    )?;
    for f in findings {
        if st.exists(params![f.id, now_millis()])? {
            f.state = "waived".to_string();
        }
    }
    Ok(())
}

/// One row per finding, and one for the run. A shown finding that is gone is fixed; one still there when the change
/// lands is ignored.
fn record(
    facts: &Path,
    request: &Request,
    repo: &str,
    diff: &Diff,
    tests_read: bool,
    report: &mut Report,
) -> Result<Connection> {
    let mut conn = crate::facts::open(facts)?;
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    mark_waived(&tx, &mut report.findings)?;
    let now = now_millis();
    let branch = report.branch.clone().unwrap_or_default();
    for f in &mut report.findings {
        let was: Option<String> = tx
            .query_row(
                "SELECT state FROM check_findings WHERE repo=?1 AND id=?2",
                params![repo, f.id],
                |r| r.get(0),
            )
            .optional()?;
        if f.state != "waived"
            && request.at == Stage::Merge
            && matches!(was.as_deref(), Some("shown" | "ignored"))
        {
            if was.as_deref() == Some("shown") {
                report.closed.ignored += 1;
            }
            f.state = "ignored".to_string();
        }
        let other = f
            .other
            .as_ref()
            .map_or_else(String::new, |o| format!("{}:{}:{}", o.repo, o.path, o.name));
        tx.execute(
            "INSERT INTO check_findings(repo, id, kind, rule, path, name, other, branch, state, first_at, last_at)
             VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?10)
             ON CONFLICT(repo, id) DO UPDATE SET state=excluded.state, last_at=excluded.last_at,
               branch=CASE WHEN excluded.branch='' THEN branch ELSE excluded.branch END",
            params![repo, f.id, f.kind, f.rule, f.path, f.name, other, branch, f.state, now],
        )?;
    }
    let held: HashSet<&str> = report.findings.iter().map(|f| f.id.as_str()).collect();
    let unread: HashSet<&str> = report.unchecked.iter().map(|u| u.path.as_str()).collect();
    let shown: Vec<(String, String, String, String)> = tx
        .prepare(
            "SELECT id, path, branch, kind FROM check_findings WHERE repo=?1 AND state='shown'",
        )?
        .query_map([repo], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))?
        .collect::<rusqlite::Result<_>>()?;
    for (id, path, on, kind) in shown {
        // Of this change: its branch's rows, or, where no branch is known, the rows of the files it touched.
        let mine = match branch.as_str() {
            "" => diff.paths.contains(&path),
            branch => on == branch,
        };
        let looked = !unread.contains(path.as_str()) && (kind != "weak-test" || tests_read);
        if mine && looked && !held.contains(id.as_str()) {
            tx.execute(
                "UPDATE check_findings SET state='fixed', last_at=?3 WHERE repo=?1 AND id=?2",
                params![repo, id, now],
            )?;
            report.closed.fixed += 1;
        }
    }
    tx.execute(
        "INSERT INTO check_runs(repo, base, head, stage, branch, files, findings, cpu_ms, at)
         VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9)",
        params![
            repo,
            report.base,
            report.head.as_deref().unwrap_or(""),
            match request.at {
                Stage::Ship => "ship",
                Stage::Merge => "merge",
            },
            branch,
            report.files as i64,
            report.findings.len() as i64,
            cpu_ms() as i64,
            now
        ],
    )?;
    tx.commit()?;
    Ok(conn)
}

/// User and system time of this process and of the children it waited for.
pub(crate) fn cpu_ms() -> u64 {
    [libc::RUSAGE_SELF, libc::RUSAGE_CHILDREN]
        .into_iter()
        .map(|who| {
            // SAFETY: `rusage` is plain data that `getrusage` fills.
            let usage = unsafe {
                let mut usage: libc::rusage = std::mem::zeroed();
                if libc::getrusage(who, &mut usage) != 0 {
                    return 0;
                }
                usage
            };
            let ms = |t: libc::timeval| t.tv_sec as u64 * 1000 + t.tv_usec as u64 / 1000;
            ms(usage.ru_utime) + ms(usage.ru_stime)
        })
        .sum()
}

/// What the report says, for a terminal.
pub fn lines(report: &Report) -> String {
    if let Some(why) = &report.not_checked {
        return format!("not checked: {why}\n");
    }
    let mut out = format!(
        "check: {} file(s), {} added line(s), {} finding(s), {} fixed, {} ignored ({} ms CPU)\n",
        report.files,
        report.lines_added,
        report.findings.len(),
        report.closed.fixed,
        report.closed.ignored,
        report.cpu_ms
    );
    for f in &report.findings {
        out += &format!(
            "  {} [{}] {}:{} {}\n",
            f.id, f.state, f.path, f.lines[0], f.message
        );
    }
    for u in &report.unchecked {
        out += &format!("  not checked: {}: {}\n", u.path, u.reason);
    }
    out
}
