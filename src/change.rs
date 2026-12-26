//! Write side: a change request is handled in one call and answers with what refused it or what changed,
//! which callers and tests reach the changed parts, and a refreshed store. A refused request writes nothing.

use crate::parse::{self, Lang};
use crate::store::{Root, Store, one_checkout};
use crate::worktree::{self, Caller};
use anyhow::{Context, Result, anyhow, bail};
use rusqlite::{OptionalExtension, params};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::fmt::Write as _;
use std::path::{Path, PathBuf};

/// One change request: `edit` (exact text swap), `add` (new file or insert source after a part),
/// `replace` (one whole part by address), `rename` (exact callers/imports), `delete` (no callers
/// unless receipt) or `move` (same tree). Optional `receipt` passes duplicate-shape/caller guards and
/// is recorded as a miss; `dry_run` validates and reports without writing.
#[derive(Debug, Clone, Default, Deserialize, Serialize)]
pub struct Request {
    pub op: String,
    #[serde(default)]
    pub repo: Option<String>,
    #[serde(default)]
    pub path: Option<String>,
    #[serde(default)]
    pub at: Option<String>,
    #[serde(default)]
    pub old: Option<String>,
    #[serde(default)]
    pub new: Option<String>,
    #[serde(default)]
    pub replace_all: bool,
    #[serde(default)]
    pub source: Option<String>,
    #[serde(default)]
    pub after: Option<String>,
    #[serde(default)]
    pub receipt: Option<String>,
    #[serde(default)]
    pub agent: Option<String>,
    #[serde(default)]
    pub dry_run: bool,
    /// The absolute path of the checkout the caller works in; needed when the repo has linked worktrees.
    #[serde(default)]
    pub dir: Option<String>,
}

#[derive(Debug, Clone)]
pub struct Outcome {
    pub text: String,
    pub ok: bool,
    pub repo: Option<String>,
}

impl Outcome {
    fn refused(op: &str, place: &str, reason: &str, details: &[String]) -> Outcome {
        let mut text = format!("refused {op} {place}: {reason} — nothing written\n");
        for d in details {
            let _ = writeln!(text, "  {d}");
        }
        Outcome {
            text,
            ok: false,
            repo: None,
        }
    }
}

/// Internal carrier so any helper can refuse a request and `run` turns it into a normal outcome.
#[derive(Debug)]
struct Refusal(Outcome);

impl std::fmt::Display for Refusal {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        write!(f, "{}", self.0.text)
    }
}

impl std::error::Error for Refusal {}

fn refuse(op: &str, place: &str, reason: &str, details: &[String]) -> anyhow::Error {
    Refusal(Outcome::refused(op, place, reason, details)).into()
}

/// Every write passes here: a file outside the caller's own checkout is refused, never written.
fn writable(caller: &Caller, abs: &Path, op: &str, place: &str) -> Result<()> {
    caller
        .may_write(abs)
        .map_err(|e| refuse(op, place, &e.to_string(), &[]))
}

fn request_mentions(store: &Store, req: &Request) -> Vec<String> {
    let mut mentions = Vec::new();
    if let Some(repo) = req.repo.as_deref().filter(|s| !s.is_empty()) {
        mentions.push(repo.to_string());
    } else if let Some(path) = req.path.as_deref().filter(|s| !s.is_empty()) {
        mentions.push(path.to_string());
        if let Ok(rel) = normalize_rel(path)
            && let Ok(root) = pick_root(store, None, &rel)
        {
            mentions.push(root.name.clone());
        }
    }
    if let Some(at) = req.at.as_deref().filter(|s| !s.is_empty()) {
        mentions.push(at.to_string());
    }
    mentions
}

/// Handle one request on a store the caller already refreshed. Store/IO failures are `Err`; a
/// refusal is an outcome with `ok: false`.
pub fn run(store: &mut Store, req: &Request) -> Result<Outcome> {
    run_from(store, req, None)
}

/// `run` for a caller that stands in a directory, as a command line does.
pub fn run_from(store: &mut Store, req: &Request, standing: Option<&Path>) -> Result<Outcome> {
    let (req, caller) = match aimed(store, req, standing) {
        Ok(aimed) => aimed,
        Err(refused) => return Ok(refused),
    };
    // Worktree roots are indexed when a request first targets one; the initial refresh only held metadata.
    if store.activate_mentions(request_mentions(store, &req)) | caller.added {
        store.refresh()?;
    }
    execute_and_record(store, &req, &caller)
}

/// Handle one request after activating its mentions and refreshing the store once (MCP tool calls).
pub(crate) fn run_fresh(store: &mut Store, req: &Request) -> Result<Outcome> {
    let (req, caller) = match aimed(store, req, None) {
        Ok(aimed) => aimed,
        Err(refused) => return Ok(refused),
    };
    store.activate_mentions(request_mentions(store, &req));
    store.refresh()?;
    execute_and_record(store, &req, &caller)
}

/// The request pointed at the caller's checkout, or the refusal that says why it cannot be.
fn aimed(
    store: &mut Store,
    req: &Request,
    standing: Option<&Path>,
) -> std::result::Result<(Request, Caller), Outcome> {
    let mut req = req.clone();
    match worktree::aim(store, &mut req, standing) {
        Ok(caller) => Ok((req, caller)),
        Err(e) => {
            let place = req
                .path
                .clone()
                .or_else(|| req.at.clone())
                .unwrap_or_default();
            Err(Outcome::refused(&req.op, &place, &format!("{e:#}"), &[]))
        }
    }
}

fn execute_and_record(store: &mut Store, req: &Request, caller: &Caller) -> Result<Outcome> {
    let result = match execute(store, req, caller) {
        Ok(out) => Ok(out),
        Err(err) => match err.downcast_ref::<Refusal>() {
            Some(r) => Ok(r.0.clone()),
            None => Err(err),
        },
    };
    if let Ok(out) = &result
        && !req.dry_run
    {
        let repo = out
            .repo
            .clone()
            .or_else(|| request_repo(store, req))
            .unwrap_or_default();
        let path = req
            .path
            .clone()
            .or_else(|| req.at.clone())
            .unwrap_or_default();
        let detail = out.text.lines().next().unwrap_or("").to_string();
        crate::coord::record(
            store,
            if out.ok { "change" } else { "refusal" },
            &repo,
            &path,
            "",
            req.agent.as_deref().unwrap_or(""),
            &detail,
        )?;
    }
    result
}

/// Repo a request targets, used for ledger/proofs before or after execution.
pub fn request_repo(store: &Store, req: &Request) -> Option<String> {
    if let Some(r) = req.repo.as_deref().filter(|s| !s.is_empty()) {
        return Some(r.to_string());
    }
    if let Some(raw) = req.path.as_deref()
        && let Ok(rel) = normalize_rel(raw)
        && let Ok(root) = pick_root(store, None, &rel)
    {
        return Some(root.name.clone());
    }
    if let Some(at) = req.at.as_deref()
        && let Ok(cands) = lookup_parts(store, at)
        && let Some(p) = cands.first()
    {
        return Some(p.repo.clone());
    }
    if store.roots.len() == 1 {
        return Some(store.roots[0].name.clone());
    }
    None
}

fn execute(store: &mut Store, req: &Request, caller: &Caller) -> Result<Outcome> {
    let op = req.op.as_str();
    if !matches!(
        op,
        "edit" | "add" | "replace" | "rename" | "delete" | "move"
    ) {
        return Err(refuse(
            op,
            "?",
            &format!("unknown op {op:?}"),
            &["use edit, add, replace, rename, delete or move".to_string()],
        ));
    }
    if op == "rename" {
        return rename_op(store, req, caller);
    }
    if op == "delete" {
        return delete_op(store, req, caller);
    }
    if op == "move" {
        return move_op(store, req, caller);
    }
    let (repo, rel, abs, old_text, new_text) = match op {
        "edit" => edit_text(store, req)?,
        "add" => add_text(store, req)?,
        "replace" => replace_text(store, req)?,
        _ => unreachable!(),
    };
    let display = display_path(&repo, &rel);
    writable(caller, &abs, op, &display)?;
    let lang = Lang::from_path(&rel);

    // 1. Syntax: tree-sitter errors and missing nodes in the new content refuse the whole request.
    if let Some(lang) = lang {
        let errs = parse::new_errors(lang, old_text.as_bytes(), new_text.as_bytes());
        if !errs.is_empty() {
            let details: Vec<String> = errs
                .iter()
                .map(|e| format!("{display}:{}:{}: {}", e.line, e.col, describe_error(e)))
                .collect();
            return Err(refuse(op, &display, "syntax errors", &details));
        }
    }

    // 2. Part diff and duplicate-shape guard.
    let old_parts = file_parts(store, &repo, &rel)?;
    let new_parts: Vec<Shape> = lang
        .map(|l| {
            parse::parse(l, new_text.as_bytes())
                .into_iter()
                .map(|p| Shape {
                    start_line: p.start_line as i64,
                    end_line: p.end_line as i64,
                    kind: p.kind.to_string(),
                    qname: p.qname,
                    sig: p.sig,
                    shash: p.shash,
                    chash: p.chash,
                })
                .collect()
        })
        .unwrap_or_default();
    let old_keys: HashSet<(String, String, String)> = old_parts
        .iter()
        .map(|p| (p.kind.clone(), p.qname.clone(), p.chash.clone()))
        .collect();
    let new_keys: HashSet<(String, String, String)> = new_parts
        .iter()
        .map(|p| (p.kind.clone(), p.qname.clone(), p.chash.clone()))
        .collect();
    let (guard_hits, notes) =
        guard_parts(store, req, &repo, &rel, &display, &new_parts, &old_keys)?;
    if !guard_hits.is_empty() {
        return Err(refuse(
            op,
            &display,
            "new part copies an existing part",
            &guard_hits,
        ));
    }

    // 3. Apply (or plan).
    let changed: Vec<&Shape> = new_parts
        .iter()
        .filter(|p| !old_keys.contains(&(p.kind.clone(), p.qname.clone(), p.chash.clone())))
        .collect();
    let new_by_qname: HashSet<(String, String)> = new_parts
        .iter()
        .map(|p| (p.kind.clone(), p.qname.clone()))
        .collect();
    let removed: Vec<&Shape> = old_parts
        .iter()
        .filter(|p| {
            !new_keys.contains(&(p.kind.clone(), p.qname.clone(), p.chash.clone()))
                && !new_by_qname.contains(&(p.kind.clone(), p.qname.clone()))
        })
        .collect();
    // Only the calls and tests that reach a part of this file are reported.
    let here = format!("{rel}::");
    let into_file = |kind: &str, _: &str, to: &str| kind != "imports" && to.starts_with(&here);
    let edges_pre = if req.dry_run || !removed.is_empty() {
        Some(crate::graph::edges_where(store, &repo, into_file)?)
    } else {
        None
    };
    let refresh = if req.dry_run {
        None
    } else {
        if let Some(parent) = abs.parent()
            && !parent.as_os_str().is_empty()
        {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::write(&abs, new_text.as_bytes())
            .with_context(|| format!("write {}", abs.display()))?;
        Some(store.refresh()?)
    };
    let edges_after = if req.dry_run {
        None
    } else {
        Some(crate::graph::edges_where(store, &repo, into_file)?)
    };

    // 4. Render the immediate result.
    let mut out = String::new();
    let verb = if req.dry_run {
        "would apply"
    } else {
        "applied"
    };
    let _ = writeln!(
        out,
        "{verb} {op} {display} (lines {}→{})",
        text_lines(&old_text),
        text_lines(&new_text)
    );
    let mut part_lines = Vec::new();
    for p in &new_parts {
        match old_parts
            .iter()
            .find(|o| o.kind == p.kind && o.qname == p.qname)
        {
            None => part_lines.push(part_line('+', p, &display)),
            Some(o) if o.chash != p.chash => part_lines.push(part_line('~', p, &display)),
            Some(_) => {}
        }
    }
    for o in &old_parts {
        if !new_keys.contains(&(o.kind.clone(), o.qname.clone(), o.chash.clone()))
            && !new_by_qname.contains(&(o.kind.clone(), o.qname.clone()))
        {
            part_lines.push(part_line('-', o, &display));
        }
    }
    if part_lines.is_empty() {
        if lang.is_some() {
            part_lines.push("(no parts added, changed or removed)".to_string());
        } else {
            part_lines.push("(file is not indexed as a code language)".to_string());
        }
    }
    for l in &part_lines {
        let _ = writeln!(out, "  {l}");
    }
    for n in &notes {
        let _ = writeln!(out, "  {n}");
    }

    let id_of = |p: &Shape| format!("{rel}::{}", p.qname);
    let changed_ids: Vec<String> = changed.iter().map(|p| id_of(p)).collect();
    let removed_ids: Vec<String> = removed.iter().map(|p| id_of(p)).collect();
    let (mut calls, mut tests) = (Vec::new(), Vec::new());
    if let Some(edges) = &edges_after {
        collect_edges(edges, &changed_ids, &mut calls, &mut tests);
    }
    if let Some(edges) = &edges_pre {
        if req.dry_run {
            let mut targets = changed_ids.clone();
            targets.extend(removed_ids.clone());
            collect_edges(edges, &targets, &mut calls, &mut tests);
        } else {
            collect_edges(edges, &removed_ids, &mut calls, &mut tests);
        }
    }
    calls.sort();
    calls.dedup();
    tests.sort();
    tests.dedup();
    let report_impact = !changed_ids.is_empty() || !removed_ids.is_empty();
    if report_impact {
        let depth = crate::query::depth(store)?;
        write_edges(&mut out, "callers", &calls, store, &repo, depth)?;
        write_edges(&mut out, "tests", &tests, store, &repo, depth)?;
    }
    if let Some(r) = refresh {
        let _ = writeln!(out, "  index: {r}");
    } else {
        let _ = writeln!(out, "  dry run: nothing written");
    }
    if !req.dry_run
        && let Ok(findings) = crate::codex::open_for_path(store, &repo, &rel)
    {
        crate::codex::append_findings(&mut out, &findings, "codex open findings on touched file");
    }
    Ok(Outcome {
        text: out,
        ok: true,
        repo: Some(repo),
    })
}

struct FileEdit {
    abs: PathBuf,
    original: String,
    replacements: Vec<(usize, usize)>,
}

fn ident_char(c: char) -> bool {
    c.is_alphanumeric() || c == '_' || c == '$'
}

fn add_replacement(
    map: &mut BTreeMap<(String, String), FileEdit>,
    repo: &str,
    path: &str,
    abs: &Path,
    original: String,
    ranges: Vec<(usize, usize)>,
) -> Result<()> {
    if ranges.is_empty() {
        return Ok(());
    }
    let key = (repo.to_string(), path.to_string());
    if !map.contains_key(&key) {
        map.insert(
            key.clone(),
            FileEdit {
                abs: abs.to_path_buf(),
                original,
                replacements: Vec::new(),
            },
        );
    }
    map.get_mut(&key).unwrap().replacements.extend(ranges);
    Ok(())
}

fn apply_file_edit(text: &str, placements: &mut Vec<(usize, usize)>, new: &str) -> String {
    placements.sort_unstable();
    placements.dedup();
    let mut out = text.to_string();
    placements.sort_unstable_by(|a, b| b.0.cmp(&a.0).then_with(|| b.1.cmp(&a.1)));
    for (s, e) in placements.iter() {
        out.replace_range(*s..*e, new);
    }
    out
}

fn one_part(store: &Store, at: &str, op: &str) -> Result<RowPart> {
    let cands = lookup_parts(store, at)?;
    if cands.is_empty() {
        return Err(refuse(
            op,
            at,
            "no part at this address",
            &["address as [repo:]path:line or a (qualified) name".to_string()],
        ));
    }
    if cands.len() > 1 {
        let details: Vec<String> = cands
            .iter()
            .map(|p| {
                format!(
                    "{}:{}-{} {} {}",
                    display_path(&p.repo, &p.path),
                    p.start_line,
                    p.end_line,
                    p.kind,
                    p.qname
                )
            })
            .collect();
        return Err(refuse(
            op,
            at,
            &format!(
                "{} parts match; address one by [repo:]path:line",
                cands.len()
            ),
            &details,
        ));
    }
    Ok(cands.into_iter().next().unwrap())
}

fn part_abs(store: &Store, p: &RowPart, op: &str) -> Result<PathBuf> {
    let root = if p.repo.is_empty() {
        store
            .roots
            .first()
            .ok_or_else(|| anyhow!("store has no roots"))?
    } else {
        store
            .roots
            .iter()
            .find(|r| r.name == p.repo)
            .ok_or_else(|| anyhow!("unknown repo {}", p.repo))?
    };
    check_root(root, &p.path).map_err(|e| refuse(op, &p.path, &e.to_string(), &[]))?;
    let abs = root.path.join(&p.path);
    ensure_inside(&root.path, &abs).map_err(|e| refuse(op, &p.path, &e.to_string(), &[]))?;
    Ok(abs)
}

fn indexed_file_text(store: &Store, p: &RowPart, op: &str) -> Result<String> {
    let abs = part_abs(store, p, op)?;
    let bytes = std::fs::read(&abs).with_context(|| format!("read {}", abs.display()))?;
    let text = String::from_utf8(bytes)
        .map_err(|_| refuse(op, &p.path, "file is not valid UTF-8", &[]))?;
    let indexed: String = store.conn.query_row(
        "SELECT hash FROM files WHERE repo=?1 AND path=?2",
        params![p.repo, p.path],
        |r| r.get(0),
    )?;
    if blake3::hash(text.as_bytes()).to_hex()[..32] != indexed {
        return Err(refuse(
            op,
            &p.path,
            "index is stale for this file; retry",
            &[],
        ));
    }
    Ok(text)
}

fn rename_op(store: &mut Store, req: &Request, caller: &Caller) -> Result<Outcome> {
    let op = "rename";
    let at = req
        .at
        .as_deref()
        .ok_or_else(|| refuse(op, "?", "rename needs `at`", &[]))?;
    let new_name = req
        .new
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| refuse(op, at, "rename needs `new` (new name)", &[]))?;
    if new_name.chars().next().is_some_and(|c| c.is_ascii_digit())
        || !new_name.chars().all(ident_char)
    {
        return Err(refuse(
            op,
            at,
            &format!("invalid identifier {new_name:?}"),
            &[],
        ));
    }
    let p = one_part(store, at, op)?;
    let old_name = p.name.clone();
    if old_name == new_name {
        return Err(refuse(
            op,
            at,
            &format!("{} is already named {new_name}", p.qname),
            &[],
        ));
    }
    let display = display_path(&p.repo, &p.path);
    let new_qname = match p.qname.strip_suffix(&old_name) {
        Some(prefix) => format!("{prefix}{new_name}"),
        None => new_name.to_string(),
    };
    let collision: i64 = store.conn.query_row(
        "SELECT count(*) FROM parts p JOIN files f ON f.id=p.file_id
         WHERE f.repo=?1 AND f.path=?2 AND p.qname=?3
           AND NOT (p.start_byte=?4 AND p.end_byte=?5)",
        params![p.repo, p.path, new_qname, p.start_byte, p.end_byte],
        |r| r.get(0),
    )?;
    if collision > 0 {
        return Err(refuse(
            op,
            at,
            &format!("{new_qname} already exists in {display}"),
            &[],
        ));
    }
    let text = indexed_file_text(store, &p, op)?;
    let (start, end) = (p.start_byte as usize, p.end_byte as usize);
    if start > end
        || end > text.len()
        || !text.is_char_boundary(start)
        || !text.is_char_boundary(end)
    {
        return Err(refuse(op, at, "part span is outside the file; retry", &[]));
    }
    let lang = Lang::from_path(&p.path);
    if let Some(Lang::Added(def)) = lang {
        return Err(refuse(
            op,
            at,
            &format!(
                "{} is an added language, whose callers are found by name only: rename it with `replace`",
                def.name
            ),
            &[],
        ));
    }
    let def_ranges = lang
        .and_then(|l| parse::definition_name_span(l, text.as_bytes(), start, end, &old_name))
        .into_iter()
        .collect::<Vec<_>>();
    if def_ranges.is_empty() {
        return Err(refuse(
            op,
            at,
            &format!("definition of {old_name} not found in the part source"),
            &[],
        ));
    }
    let mut edits: BTreeMap<(String, String), FileEdit> = BTreeMap::new();
    let anchor = format!("{}::{}", p.path, p.qname);
    let edges = crate::graph::edges_where(store, &p.repo, |kind, _, to| {
        (kind == "calls" && to == anchor) || (kind == "imports" && to == p.path)
    })?;
    let mut caller_files: BTreeSet<String> = BTreeSet::new();
    let mut caller_parts: Vec<(String, String, String)> = Vec::new();
    let mut import_files: BTreeSet<String> = BTreeSet::new();
    let mut callers: Vec<(String, &'static str)> = Vec::new();
    for e in &edges {
        if e.kind == "calls" && e.to == anchor && e.how == "exact" {
            callers.push((e.from.clone(), "exact"));
            if let Some((path, qname)) = e.from.split_once("::") {
                caller_files.insert(path.to_string());
                caller_parts.push((path.to_string(), qname.to_string(), e.from.clone()));
            }
        }
        if e.kind == "imports" && e.to == p.path {
            import_files.insert(e.from.clone());
        }
    }
    let root = store
        .roots
        .iter()
        .find(|r| r.name == p.repo || (r.name.is_empty() && p.repo.is_empty()))
        .ok_or_else(|| anyhow!("unknown repo {}", p.repo))?;
    let mut all_files: BTreeSet<String> = caller_files.clone();
    all_files.extend(import_files.clone());
    all_files.insert(p.path.clone());
    for fpath in &all_files {
        let (abs, ftext) = if *fpath == p.path {
            (root.path.join(fpath), text.clone())
        } else {
            check_root(root, fpath).map_err(|e| refuse(op, fpath, &e.to_string(), &[]))?;
            let abs = root.path.join(fpath);
            ensure_inside(&root.path, &abs).map_err(|e| refuse(op, fpath, &e.to_string(), &[]))?;
            let bytes = std::fs::read(&abs).with_context(|| format!("read {}", abs.display()))?;
            let ftext = String::from_utf8(bytes)
                .map_err(|_| refuse(op, fpath, "file is not valid UTF-8", &[]))?;
            (abs, ftext)
        };
        writable(caller, &abs, op, fpath)?;
        let Some(flang) = Lang::from_path(fpath) else {
            continue;
        };
        let mut ranges: Vec<(usize, usize)> = Vec::new();
        if *fpath == p.path {
            ranges.extend(def_ranges.iter().copied());
            ranges.extend(parse::reference_spans(
                flang,
                ftext.as_bytes(),
                &old_name,
                Some((start, end)),
            ));
        }
        for (cpath, cqname, _) in &caller_parts {
            if cpath != fpath {
                continue;
            }
            let bounds: Option<(i64, i64)> = store
                .conn
                .query_row(
                    "SELECT p.start_byte, p.end_byte FROM parts p JOIN files f ON f.id=p.file_id
                     WHERE f.repo=?1 AND f.path=?2 AND p.qname=?3 LIMIT 1",
                    params![p.repo, cpath, cqname],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .optional()?;
            if let Some((sb, eb)) = bounds
                && sb >= 0
                && eb >= sb
                && (eb as usize) <= ftext.len()
            {
                ranges.extend(parse::reference_spans(
                    flang,
                    ftext.as_bytes(),
                    &old_name,
                    Some((sb as usize, eb as usize)),
                ));
            }
        }
        if import_files.contains(fpath) {
            let groups = parse::import_bindings(flang, ftext.as_bytes(), &old_name);
            if !groups.is_empty() {
                let specs: Vec<String> = groups
                    .iter()
                    .flat_map(|g| g.specs.iter().cloned())
                    .collect::<BTreeSet<_>>()
                    .into_iter()
                    .collect();
                let resolved =
                    crate::graph::resolved_import_specs(store, &p.repo, fpath, &specs, &p.path)
                        .map_err(|e| refuse(op, fpath, &format!("resolve imports: {e}"), &[]))?;
                for group in groups {
                    if group.specs.iter().any(|s| resolved.contains(s)) {
                        ranges.extend(group.spans);
                    }
                }
            }
        }
        ranges.sort_unstable();
        ranges.dedup();
        add_replacement(&mut edits, &p.repo, fpath, &abs, ftext, ranges)?;
    }
    // Build new contents and validate syntax before touching any file.
    let mut new_texts: BTreeMap<(String, String), String> = BTreeMap::new();
    for (key, edit) in &mut edits {
        let mut ranges = edit.replacements.clone();
        let new_text = apply_file_edit(&edit.original, &mut ranges, new_name);
        if let Some(lang) = Lang::from_path(&key.1) {
            let errs = parse::new_errors(lang, edit.original.as_bytes(), new_text.as_bytes());
            if !errs.is_empty() {
                let details: Vec<String> = errs
                    .iter()
                    .map(|e| {
                        format!(
                            "{}:{}:{}: {}",
                            display_path(&key.0, &key.1),
                            e.line,
                            e.col,
                            describe_error(e)
                        )
                    })
                    .collect();
                return Err(refuse(op, display.as_str(), "syntax errors", &details));
            }
        }
        new_texts.insert(key.clone(), new_text);
    }
    let mut out = String::new();
    let verb = if req.dry_run {
        "would apply"
    } else {
        "applied"
    };
    let _ = writeln!(
        out,
        "{verb} rename {display}:{}-{} {} {} -> {new_name}",
        p.start_line, p.end_line, p.kind, p.qname
    );
    let mut touched: Vec<String> = Vec::new();
    for (_, path) in edits.keys() {
        touched.push(display_path(&p.repo, path));
    }
    let _ = writeln!(out, "  files ({}): {}", touched.len(), touched.join(", "));
    let depth = crate::query::depth(store)?;
    write_edges(&mut out, "callers", &callers, store, &p.repo, depth)?;
    if !req.dry_run {
        let mut written: Vec<(PathBuf, String)> = Vec::new();
        for (key, edit) in &edits {
            let new_text = &new_texts[key];
            if let Err(err) = std::fs::write(&edit.abs, new_text.as_bytes()) {
                for (path, original) in written.iter().rev() {
                    let _ = std::fs::write(path, original.as_bytes());
                }
                return Err(err.into());
            }
            written.push((edit.abs.clone(), edit.original.clone()));
        }
        let refresh = store.refresh()?;
        let _ = writeln!(out, "  index: {refresh}");
        let mut findings = Vec::new();
        for (_, path) in edits.keys() {
            if let Ok(fs) = crate::codex::open_for_path(store, &p.repo, path) {
                findings.extend(fs);
            }
        }
        findings.sort_by(|a, b| a.id.cmp(&b.id));
        findings.dedup_by(|a, b| a.id == b.id);
        crate::codex::append_findings(&mut out, &findings, "codex open findings on touched files");
    } else {
        let _ = writeln!(out, "  dry run: nothing written");
    }
    Ok(Outcome {
        text: out,
        ok: true,
        repo: Some(p.repo),
    })
}

fn delete_op(store: &mut Store, req: &Request, caller: &Caller) -> Result<Outcome> {
    let op = "delete";
    let at = req
        .at
        .as_deref()
        .ok_or_else(|| refuse(op, "?", "delete needs `at`", &[]))?;
    let p = one_part(store, at, op)?;
    let display = display_path(&p.repo, &p.path);
    let text = indexed_file_text(store, &p, op)?;
    writable(caller, &part_abs(store, &p, op)?, op, at)?;
    let (start, end) = (p.start_byte as usize, p.end_byte as usize);
    if start > end
        || end > text.len()
        || !text.is_char_boundary(start)
        || !text.is_char_boundary(end)
    {
        return Err(refuse(op, at, "part span is outside the file; retry", &[]));
    }
    let nested: i64 = store.conn.query_row(
        "SELECT count(*) FROM parts p JOIN files f ON f.id=p.file_id
         WHERE f.repo=?1 AND f.path=?2
           AND NOT (p.start_byte=?3 AND p.end_byte=?4)
           AND p.start_byte >= ?3 AND p.end_byte <= ?4",
        params![p.repo, p.path, p.start_byte, p.end_byte],
        |r| r.get(0),
    )?;
    if nested > 0 {
        return Err(refuse(
            op,
            at,
            &format!("part contains {nested} nested part(s); delete them first"),
            &[],
        ));
    }
    let anchor = format!("{}::{}", p.path, p.qname);
    let edges = crate::graph::edges_where(store, &p.repo, |kind, _, to| {
        kind != "imports" && to == anchor
    })?;
    let callers: Vec<(String, &'static str)> = edges
        .iter()
        .filter(|e| e.kind == "calls" && e.to == anchor)
        .map(|e| (e.from.clone(), e.how))
        .collect();
    let mut notes = Vec::new();
    if !callers.is_empty() {
        let reason = req
            .receipt
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty());
        if reason.is_none() {
            let depth = crate::query::depth(store)?;
            let mut details = Vec::new();
            for (from, how) in &callers {
                let (path, qname) = from.split_once("::").unwrap_or((from.as_str(), ""));
                details.push(format!("{path} {qname} [{how}]"));
            }
            if callers.len() > depth {
                details.truncate(depth);
            }
            details.push("pass a receipt to delete anyway: \"why callers are safe\"".to_string());
            return Err(refuse(
                op,
                &display,
                &format!("{} caller(s) still reference the part", callers.len()),
                &details,
            ));
        }
        notes.push(format!(
            "receipt accepted for {} remaining caller(s): {}",
            callers.len(),
            reason.unwrap()
        ));
    }
    let new_text = format!("{}{}", &text[..start], &text[end..]);
    if let Some(lang) = Lang::from_path(&p.path) {
        let errs = parse::new_errors(lang, text.as_bytes(), new_text.as_bytes());
        if !errs.is_empty() {
            let details: Vec<String> = errs
                .iter()
                .map(|e| format!("{display}:{}:{}: {}", e.line, e.col, describe_error(e)))
                .collect();
            return Err(refuse(op, &display, "syntax errors", &details));
        }
    }
    let mut out = String::new();
    let verb = if req.dry_run {
        "would apply"
    } else {
        "applied"
    };
    let _ = writeln!(
        out,
        "{verb} delete {display}:{}-{} {} {}",
        p.start_line, p.end_line, p.kind, p.qname
    );
    let _ = writeln!(
        out,
        "  - {display}:{}-{} {} {}",
        p.start_line, p.end_line, p.kind, p.qname
    );
    for n in notes {
        let _ = writeln!(out, "  {n}");
    }
    let depth = crate::query::depth(store)?;
    write_edges(&mut out, "callers", &callers, store, &p.repo, depth)?;
    if !req.dry_run {
        let abs = part_abs(store, &p, op)?;
        std::fs::write(&abs, new_text.as_bytes())
            .with_context(|| format!("write {}", abs.display()))?;
        let refresh = store.refresh()?;
        let _ = writeln!(out, "  index: {refresh}");
        if let Ok(findings) = crate::codex::open_for_path(store, &p.repo, &p.path) {
            crate::codex::append_findings(
                &mut out,
                &findings,
                "codex open findings on touched file",
            );
        }
    } else {
        let _ = writeln!(out, "  dry run: nothing written");
    }
    Ok(Outcome {
        text: out,
        ok: true,
        repo: Some(p.repo),
    })
}

fn move_op(store: &mut Store, req: &Request, caller: &Caller) -> Result<Outcome> {
    let op = "move";
    let at = req
        .at
        .as_deref()
        .ok_or_else(|| refuse(op, "?", "move needs `at` (source part)", &[]))?;
    let dest_raw = req
        .path
        .as_deref()
        .ok_or_else(|| refuse(op, at, "move needs `path` (destination file)", &[]))?;
    let dest_rel = normalize_rel(dest_raw).map_err(|e| refuse(op, at, &e.to_string(), &[]))?;
    let p = one_part(store, at, op)?;
    if let Some(repo) = req.repo.as_deref().filter(|r| !r.is_empty())
        && repo != p.repo
    {
        return Err(refuse(
            op,
            at,
            &format!("move stays within one tree ({}), not {repo}", p.repo),
            &[],
        ));
    }
    if dest_rel == p.path {
        return Err(refuse(op, at, "part is already in that file", &[]));
    }
    let root = store
        .roots
        .iter()
        .find(|r| r.name == p.repo)
        .or_else(|| p.repo.is_empty().then(|| store.roots.first()).flatten())
        .ok_or_else(|| anyhow!("unknown repo {}", p.repo))?;
    check_root(root, &dest_rel).map_err(|e| refuse(op, &dest_rel, &e.to_string(), &[]))?;
    let dest_abs = root.path.join(&dest_rel);
    writable(caller, &dest_abs, op, &dest_rel)?;
    ensure_inside(&root.path, &dest_abs).map_err(|e| refuse(op, &dest_rel, &e.to_string(), &[]))?;
    let display = display_path(&p.repo, &p.path);
    let dest_display = display_path(&p.repo, &dest_rel);
    let text = indexed_file_text(store, &p, op)?;
    let (start, end) = (p.start_byte as usize, p.end_byte as usize);
    if start > end
        || end > text.len()
        || !text.is_char_boundary(start)
        || !text.is_char_boundary(end)
    {
        return Err(refuse(op, at, "part span is outside the file; retry", &[]));
    }
    let nested: i64 = store.conn.query_row(
        "SELECT count(*) FROM parts p JOIN files f ON f.id=p.file_id
         WHERE f.repo=?1 AND f.path=?2
           AND NOT (p.start_byte=?3 AND p.end_byte=?4)
           AND ((p.start_byte <= ?3 AND p.end_byte >= ?4)
                OR (p.start_byte >= ?3 AND p.end_byte <= ?4))",
        params![p.repo, p.path, p.start_byte, p.end_byte],
        |r| r.get(0),
    )?;
    if nested > 0 {
        return Err(refuse(
            op,
            at,
            &format!("part overlaps {nested} other part(s); move the whole container or a leaf"),
            &[],
        ));
    }
    let dup_q: i64 = store.conn.query_row(
        "SELECT count(*) FROM parts p JOIN files f ON f.id=p.file_id
         WHERE f.repo=?1 AND f.path=?2 AND p.qname=?3",
        params![p.repo, dest_rel, p.qname],
        |r| r.get(0),
    )?;
    if dup_q > 0 {
        return Err(refuse(
            op,
            &dest_display,
            &format!("destination already has part {}", p.qname),
            &[],
        ));
    }
    let dest_old = match std::fs::read(&dest_abs) {
        Ok(bytes) => Some(
            String::from_utf8(bytes)
                .map_err(|_| refuse(op, &dest_display, "destination is not valid UTF-8", &[]))?,
        ),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        Err(e) => return Err(anyhow!("read {}: {e}", dest_abs.display())),
    };
    let source_part = &text[start..end];
    let new_source = format!("{}{}", &text[..start], &text[end..]);
    let new_dest = match &dest_old {
        None => source_part.to_string(),
        Some(existing) if existing.is_empty() => source_part.to_string(),
        Some(existing) if existing.ends_with('\n') => format!("{existing}\n{source_part}"),
        Some(existing) => format!("{existing}\n\n{source_part}"),
    };
    let dest_before = dest_old.as_deref().unwrap_or("");
    for (lang, old_text, new_text, display) in [
        (
            Lang::from_path(&p.path),
            text.as_str(),
            &new_source,
            &display,
        ),
        (
            Lang::from_path(&dest_rel),
            dest_before,
            &new_dest,
            &dest_display,
        ),
    ] {
        if let Some(lang) = lang {
            let errs = parse::new_errors(lang, old_text.as_bytes(), new_text.as_bytes());
            if !errs.is_empty() {
                let details: Vec<String> = errs
                    .iter()
                    .map(|e| format!("{display}:{}:{}: {}", e.line, e.col, describe_error(e)))
                    .collect();
                return Err(refuse(op, display, "syntax errors", &details));
            }
        }
    }
    let anchor = format!("{}::{}", p.path, p.qname);
    let edges = crate::graph::edges_where(store, &p.repo, |kind, _, to| {
        kind != "imports" && to == anchor
    })?;
    let callers: Vec<(String, &'static str)> = edges
        .iter()
        .filter(|e| e.kind == "calls" && e.to == anchor)
        .map(|e| (e.from.clone(), e.how))
        .collect();
    let tests: Vec<(String, &'static str)> = edges
        .iter()
        .filter(|e| e.kind == "tests" && e.to == anchor)
        .map(|e| (e.from.clone(), e.how))
        .collect();
    let mut notes = Vec::new();
    if !callers.is_empty() {
        let reason = req
            .receipt
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty());
        if reason.is_none() {
            let depth = crate::query::depth(store)?;
            let mut details = Vec::new();
            for (from, how) in &callers {
                let (path, qname) = from.split_once("::").unwrap_or((from.as_str(), ""));
                details.push(format!("{path} {qname} [{how}]"));
            }
            if callers.len() > depth {
                details.truncate(depth);
            }
            details.push(
                "pass a receipt to move anyway: \"why callers/imports are safe\"".to_string(),
            );
            return Err(refuse(
                op,
                &display,
                &format!("{} caller(s) still reference the part", callers.len()),
                &details,
            ));
        }
        notes.push(format!(
            "receipt accepted for {} caller(s): {}",
            callers.len(),
            reason.unwrap()
        ));
    }
    let mut out = String::new();
    let verb = if req.dry_run {
        "would apply"
    } else {
        "applied"
    };
    let _ = writeln!(
        out,
        "{verb} move {display}:{}-{} {} {} -> {dest_display}",
        p.start_line, p.end_line, p.kind, p.qname
    );
    let _ = writeln!(
        out,
        "  files ({}): {display}, {dest_display}",
        if dest_old.is_some() { 2 } else { 1 }
    );
    for n in &notes {
        let _ = writeln!(out, "  {n}");
    }
    let depth = crate::query::depth(store)?;
    write_edges(&mut out, "callers", &callers, store, &p.repo, depth)?;
    write_edges(&mut out, "tests", &tests, store, &p.repo, depth)?;
    if !req.dry_run {
        let src_abs = part_abs(store, &p, op)?;
        writable(caller, &src_abs, op, at)?;
        if let Some(parent) = dest_abs.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::write(&src_abs, new_source.as_bytes())
            .with_context(|| format!("write {}", src_abs.display()))?;
        if let Err(err) = std::fs::write(&dest_abs, new_dest.as_bytes()) {
            let _ = std::fs::write(&src_abs, text.as_bytes());
            return Err(err.into());
        }
        let refresh = store.refresh()?;
        let _ = writeln!(out, "  index: {refresh}");
        let mut findings = Vec::new();
        if let Ok(fs) = crate::codex::open_for_path(store, &p.repo, &p.path) {
            findings.extend(fs);
        }
        if let Ok(fs) = crate::codex::open_for_path(store, &p.repo, &dest_rel) {
            findings.extend(fs);
        }
        findings.sort_by(|a, b| a.id.cmp(&b.id));
        findings.dedup_by(|a, b| a.id == b.id);
        crate::codex::append_findings(&mut out, &findings, "codex open findings on touched files");
    } else {
        let _ = writeln!(out, "  dry run: nothing written");
    }
    Ok(Outcome {
        text: out,
        ok: true,
        repo: Some(p.repo),
    })
}

fn text_lines(s: &str) -> usize {
    if s.is_empty() { 0 } else { s.lines().count() }
}

fn describe_error(e: &parse::SyntaxError) -> String {
    if e.missing {
        format!("expected '{}'", e.kind)
    } else if e.text.trim().is_empty() {
        format!("unexpected {}", e.kind)
    } else {
        let collapsed = e.text.split_whitespace().collect::<Vec<_>>().join(" ");
        let shown = if collapsed.chars().count() > 60 {
            format!("{}…", collapsed.chars().take(59).collect::<String>())
        } else {
            collapsed
        };
        format!("unexpected '{shown}'")
    }
}

fn display_path(repo: &str, rel: &str) -> String {
    if repo.is_empty() {
        rel.to_string()
    } else {
        format!("{repo}:{rel}")
    }
}

fn normalize_rel(raw: &str) -> Result<String> {
    if raw.trim().is_empty() {
        bail!("path is empty");
    }
    if raw.starts_with('/') || raw.starts_with('\\') {
        bail!("path {raw} must be repo-relative");
    }
    let mut out: Vec<&str> = Vec::new();
    let normalized = raw.replace('\\', "/");
    for seg in normalized.split('/') {
        match seg {
            "" | "." => {}
            ".." => bail!("path {raw} leaves the repo"),
            s => out.push(s),
        }
    }
    if out.is_empty() {
        bail!("path is empty");
    }
    Ok(out.join("/"))
}

fn root_names(store: &Store) -> String {
    store
        .roots
        .iter()
        .map(|r| {
            if r.name.is_empty() {
                "(root)".to_string()
            } else {
                r.name.clone()
            }
        })
        .collect::<Vec<_>>()
        .join(", ")
}

fn pick_root<'a>(store: &'a Store, repo: Option<&str>, rel: &str) -> Result<&'a Root> {
    if let Some(name) = repo.filter(|r| !r.is_empty()) {
        return store
            .roots
            .iter()
            .find(|r| r.name == name)
            .ok_or_else(|| anyhow!("unknown repo {name}; known: {}", root_names(store)));
    }
    if store.roots.len() == 1 {
        return Ok(&store.roots[0]);
    }
    let hits: Vec<&Root> = store
        .roots
        .iter()
        .filter(|r| r.path.join(rel).exists())
        .collect();
    if hits.len() == 1 {
        return Ok(hits[0]);
    }
    if hits.is_empty()
        && let Some(primary) = store.roots.iter().find(|r| r.name.is_empty())
    {
        return Ok(primary);
    }
    bail!(
        "repo is required in a workspace store; one of: {}",
        root_names(store)
    )
}

pub(crate) fn ensure_inside(root: &Path, abs: &Path) -> Result<()> {
    let canon = root
        .canonicalize()
        .with_context(|| format!("root {}", root.display()))?;
    let mut cur = abs.to_path_buf();
    loop {
        if cur.exists() {
            let c = cur
                .canonicalize()
                .with_context(|| format!("resolve {}", cur.display()))?;
            if !c.starts_with(&canon) {
                bail!("{} leaves its repo root", abs.display());
            }
            return Ok(());
        }
        if !cur.pop() {
            bail!("{} leaves its repo root", abs.display());
        }
    }
}

pub(crate) fn check_root(root: &Root, rel: &str) -> Result<()> {
    let skipped = root.skip.iter().any(|s| {
        let rel_skip = if s.is_absolute() {
            s.strip_prefix(&root.path)
                .map(|p| p.to_string_lossy().replace('\\', "/"))
                .unwrap_or_default()
        } else {
            s.to_string_lossy().replace('\\', "/")
        };
        let skip = rel_skip.trim_matches('/');
        !skip.is_empty() && (rel == skip || rel.starts_with(&format!("{skip}/")))
    });
    if skipped {
        bail!("{rel} is in a tree this store does not own");
    }
    Ok(())
}

/// (repo name, repo-relative path, absolute path, old source if the file exists)
fn target_path(
    store: &Store,
    req: &Request,
    op: &str,
    place: &str,
) -> Result<(String, String, PathBuf, String)> {
    let raw = match req.path.as_deref() {
        Some(raw) => raw,
        None => return Err(refuse(op, place, &format!("{op} needs `path`"), &[])),
    };
    let rel = normalize_rel(raw).map_err(|e| refuse(op, place, &e.to_string(), &[]))?;
    let root = pick_root(store, req.repo.as_deref(), &rel)
        .map_err(|e| refuse(op, place, &e.to_string(), &[]))?;
    check_root(root, &rel).map_err(|e| refuse(op, place, &e.to_string(), &[]))?;
    let abs = root.path.join(&rel);
    ensure_inside(&root.path, &abs).map_err(|e| refuse(op, place, &e.to_string(), &[]))?;
    let old_text = match std::fs::read(&abs) {
        Ok(bytes) => String::from_utf8(bytes)
            .map_err(|_| refuse(op, place, "file is not valid UTF-8", &[]))?,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(e) => return Err(anyhow!("read {}: {e}", abs.display())),
    };
    Ok((root.name.clone(), rel, abs, old_text))
}

fn edit_text(store: &Store, req: &Request) -> Result<(String, String, PathBuf, String, String)> {
    let op = "edit";
    let place = req.path.as_deref().unwrap_or("?");
    let (repo, rel, abs, old_text) = target_path(store, req, op, place)?;
    if !abs.exists() {
        return Err(refuse(
            op,
            place,
            "file does not exist (use add to create it)",
            &[],
        ));
    }
    let old = req
        .old
        .as_deref()
        .ok_or_else(|| refuse(op, place, "edit needs `old`", &[]))?;
    let new = req
        .new
        .as_deref()
        .ok_or_else(|| refuse(op, place, "edit needs `new`", &[]))?;
    if old.is_empty() {
        return Err(refuse(op, place, "`old` is empty", &[]));
    }
    let count = old_text.matches(old).count();
    if count == 0 {
        return Err(refuse(op, place, "old text not found", &[]));
    }
    if count > 1 && !req.replace_all {
        let details = vec![format!(
            "old text occurs {count} times; include more context or set replace_all"
        )];
        return Err(refuse(op, place, "ambiguous old text", &details));
    }
    let new_text = if req.replace_all {
        old_text.replace(old, new)
    } else {
        old_text.replacen(old, new, 1)
    };
    Ok((repo, rel, abs, old_text, new_text))
}

fn add_text(store: &Store, req: &Request) -> Result<(String, String, PathBuf, String, String)> {
    let op = "add";
    let place = req.path.as_deref().unwrap_or("?");
    let (repo, rel, abs, old_text) = target_path(store, req, op, place)?;
    let source = req
        .source
        .as_deref()
        .ok_or_else(|| refuse(op, place, "add needs `source`", &[]))?;
    let new_text = if abs.exists() {
        if let Some(at) = req.after.as_deref() {
            let cands: Vec<RowPart> = lookup_parts(store, at)?
                .into_iter()
                .filter(|p| p.repo == repo && p.path == rel)
                .collect();
            if cands.is_empty() {
                return Err(refuse(
                    op,
                    place,
                    &format!("no part in {place} matches after address {at}"),
                    &[],
                ));
            }
            if cands.len() > 1 {
                let details: Vec<String> = cands
                    .iter()
                    .map(|p| {
                        format!(
                            "{place}:{}-{} {} {}",
                            p.start_line, p.end_line, p.kind, p.qname
                        )
                    })
                    .collect();
                return Err(refuse(
                    op,
                    place,
                    &format!(
                        "{} parts match after address {at}; address one by path:line",
                        cands.len()
                    ),
                    &details,
                ));
            }
            let at_byte = cands[0].end_byte as usize;
            let indexed: String = store.conn.query_row(
                "SELECT hash FROM files WHERE repo=?1 AND path=?2",
                params![repo, rel],
                |r| r.get(0),
            )?;
            if blake3::hash(old_text.as_bytes()).to_hex()[..32] != indexed
                || at_byte > old_text.len()
                || !old_text.is_char_boundary(at_byte)
            {
                return Err(refuse(
                    op,
                    place,
                    "index is stale for this file; retry",
                    &[],
                ));
            }
            let head = &old_text[..at_byte];
            let tail = &old_text[at_byte..];
            let src = source.trim_end_matches('\n');
            let lead = if head.ends_with('\n') { "" } else { "\n" };
            let trail = if tail.starts_with('\n') { "" } else { "\n" };
            format!("{head}{lead}\n{src}{trail}{tail}")
        } else {
            // Default for an existing file: append at the end with a blank line between.
            let mut out = old_text.clone();
            if !out.is_empty() {
                if !out.ends_with('\n') {
                    out.push('\n');
                }
                out.push('\n');
            }
            out.push_str(source);
            if !out.ends_with('\n') {
                out.push('\n');
            }
            out
        }
    } else {
        if req.after.is_some() {
            return Err(refuse(op, place, "`after` needs an existing file", &[]));
        }
        source.to_string()
    };
    Ok((repo, rel, abs, old_text, new_text))
}

fn replace_text(store: &Store, req: &Request) -> Result<(String, String, PathBuf, String, String)> {
    let op = "replace";
    let at = req
        .at
        .as_deref()
        .ok_or_else(|| refuse(op, "?", "replace needs `at`", &[]))?;
    let source = req
        .source
        .as_deref()
        .ok_or_else(|| refuse(op, at, "replace needs `source`", &[]))?;
    let cands = lookup_parts(store, at)?;
    if cands.is_empty() {
        return Err(refuse(
            op,
            at,
            "no part at this address",
            &["address as [repo:]path:line or a (qualified) name".to_string()],
        ));
    }
    if cands.len() > 1 {
        let details: Vec<String> = cands
            .iter()
            .map(|p| {
                format!(
                    "{}:{}-{} {} {}",
                    display_path(&p.repo, &p.path),
                    p.start_line,
                    p.end_line,
                    p.kind,
                    p.qname
                )
            })
            .collect();
        return Err(refuse(
            op,
            at,
            &format!(
                "{} parts match; address one by [repo:]path:line",
                cands.len()
            ),
            &details,
        ));
    }
    let p = &cands[0];
    let root = if p.repo.is_empty() {
        store
            .roots
            .first()
            .ok_or_else(|| anyhow!("store has no roots"))?
    } else {
        store
            .roots
            .iter()
            .find(|r| r.name == p.repo)
            .ok_or_else(|| anyhow!("unknown repo {}", p.repo))?
    };
    check_root(root, &p.path).map_err(|e| refuse(op, at, &e.to_string(), &[]))?;
    let abs = root.path.join(&p.path);
    ensure_inside(&root.path, &abs).map_err(|e| refuse(op, at, &e.to_string(), &[]))?;
    let bytes = std::fs::read(&abs).with_context(|| format!("read {}", abs.display()))?;
    let text =
        String::from_utf8(bytes).map_err(|_| refuse(op, at, "file is not valid UTF-8", &[]))?;
    let indexed: String = store.conn.query_row(
        "SELECT hash FROM files WHERE repo=?1 AND path=?2",
        params![p.repo, p.path],
        |r| r.get(0),
    )?;
    if blake3::hash(text.as_bytes()).to_hex()[..32] != indexed {
        return Err(refuse(op, at, "index is stale for this file; retry", &[]));
    }
    let (start, end) = (p.start_byte as usize, p.end_byte as usize);
    if start > end
        || end > text.len()
        || !text.is_char_boundary(start)
        || !text.is_char_boundary(end)
    {
        return Err(refuse(op, at, "part span is outside the file; retry", &[]));
    }
    let new_text = format!("{}{}{}", &text[..start], source, &text[end..]);
    Ok((p.repo.clone(), p.path.clone(), abs, text, new_text))
}

#[derive(Clone, Debug)]
struct RowPart {
    repo: String,
    path: String,
    start_line: i64,
    end_line: i64,
    start_byte: i64,
    end_byte: i64,
    kind: String,
    qname: String,
    name: String,
}

#[derive(Clone, Debug)]
struct Shape {
    start_line: i64,
    end_line: i64,
    kind: String,
    qname: String,
    sig: String,
    shash: String,
    chash: String,
}

fn lookup_parts(store: &Store, at: &str) -> Result<Vec<RowPart>> {
    let cols = "SELECT f.repo, f.path, p.start_line, p.end_line, p.start_byte, p.end_byte, p.kind, p.qname, p.name FROM parts p JOIN files f ON f.id = p.file_id";
    let (repo, rest) = match at.split_once(':') {
        Some((r, r_rest)) if !r.is_empty() && store.roots.iter().any(|x| x.name == r) => {
            (Some(r.to_string()), r_rest)
        }
        _ => (None, at),
    };
    let map = |r: &rusqlite::Row| -> rusqlite::Result<RowPart> {
        Ok(RowPart {
            repo: r.get(0)?,
            path: r.get(1)?,
            start_line: r.get(2)?,
            end_line: r.get(3)?,
            start_byte: r.get(4)?,
            end_byte: r.get(5)?,
            kind: r.get(6)?,
            qname: r.get(7)?,
            name: r.get(8)?,
        })
    };
    if let Some((path, line)) = rest
        .rsplit_once(':')
        .and_then(|(p, l)| l.parse::<i64>().ok().map(|n| (p, n)))
    {
        let sql = format!(
            "{cols} WHERE f.path = ?1 AND p.start_line <= ?2 AND p.end_line >= ?2
               AND (?3 IS NULL OR f.repo = ?3)
             ORDER BY p.end_line - p.start_line LIMIT 1"
        );
        let mut st = store.conn.prepare(&sql)?;
        let rows = st.query_map(params![path, line, repo.as_deref()], map)?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    } else {
        let sql = format!(
            "{cols} WHERE (p.qname = ?1 OR p.name = ?1 OR substr(p.qname, -(length(?1) + 1)) = '.' || ?1)
               AND (?2 IS NULL OR f.repo = ?2)
             ORDER BY f.repo, f.path, p.start_line"
        );
        let mut st = store.conn.prepare(&sql)?;
        let rows = st.query_map(params![rest, repo.as_deref()], map)?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }
}

fn file_parts(store: &Store, repo: &str, rel: &str) -> Result<Vec<Shape>> {
    let mut st = store.conn.prepare(
        "SELECT p.start_line, p.end_line, p.kind, p.qname, p.sig, p.shash, p.chash
         FROM parts p JOIN files f ON f.id = p.file_id
         WHERE f.repo = ?1 AND f.path = ?2 ORDER BY p.start_line",
    )?;
    let rows = st.query_map(params![repo, rel], |r| {
        Ok(Shape {
            start_line: r.get(0)?,
            end_line: r.get(1)?,
            kind: r.get(2)?,
            qname: r.get(3)?,
            sig: r.get(4)?,
            shash: r.get(5)?,
            chash: r.get(6)?,
        })
    })?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

fn other_store_parts(store: &Store, repo: &str, rel: &str) -> Result<Vec<(String, String, Shape)>> {
    let mut st = store.conn.prepare(
        "SELECT f.repo, f.path, p.start_line, p.end_line, p.kind, p.qname, p.sig, p.shash, p.chash
         FROM parts p JOIN files f ON f.id = p.file_id
         ORDER BY f.repo, f.path, p.start_line",
    )?;
    let rows = st.query_map([], |r| {
        Ok((
            r.get::<_, String>(0)?,
            r.get::<_, String>(1)?,
            Shape {
                start_line: r.get(2)?,
                end_line: r.get(3)?,
                kind: r.get(4)?,
                qname: r.get(5)?,
                sig: r.get(6)?,
                shash: r.get(7)?,
                chash: r.get(8)?,
            },
        ))
    })?;
    let mut parts: Vec<(String, String, Shape)> = rows.collect::<rusqlite::Result<_>>()?;
    one_checkout(&mut parts, Some(repo), |(r, p, s)| {
        [r, p, &s.qname, &s.shash]
    });
    parts.retain(|(r, p, _)| r != repo || p != rel);
    Ok(parts)
}

fn now_millis() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as i64)
}

fn guard_parts(
    store: &Store,
    req: &Request,
    repo: &str,
    rel: &str,
    display: &str,
    new_parts: &[Shape],
    old_keys: &HashSet<(String, String, String)>,
) -> Result<(Vec<String>, Vec<String>)> {
    let changed: Vec<(usize, &Shape)> = new_parts
        .iter()
        .enumerate()
        .filter(|(_, p)| !old_keys.contains(&(p.kind.clone(), p.qname.clone(), p.chash.clone())))
        .collect();
    if changed.is_empty() {
        return Ok((Vec::new(), Vec::new()));
    }
    // Candidates: indexed parts outside this file, plus every part of the new file content.
    let mut others: Vec<(String, String, Shape, Option<usize>)> =
        other_store_parts(store, repo, rel)?
            .into_iter()
            .map(|(r, p, s)| (r, p, s, None))
            .collect();
    for (i, p) in new_parts.iter().enumerate() {
        others.push((repo.to_string(), rel.to_string(), p.clone(), Some(i)));
    }
    let receipt = req
        .receipt
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let mut refusals: Vec<String> = Vec::new();
    let mut notes: Vec<String> = Vec::new();
    for (ci, c) in changed {
        let mut matches: Vec<&(String, String, Shape, Option<usize>)> = others
            .iter()
            .filter(|(_, _, o, ni)| *ni != Some(ci) && o.shash == c.shash)
            .collect();
        matches.sort_by(|a, b| {
            (a.0.as_str(), a.1.as_str(), a.2.start_line).cmp(&(
                b.0.as_str(),
                b.1.as_str(),
                b.2.start_line,
            ))
        });
        if matches.is_empty() {
            continue;
        }
        if let Some(reason) = receipt {
            if !req.dry_run {
                store.facts()?.execute(
                    "INSERT INTO change_misses(candidate_chash, shash, reason, path, at)
                     VALUES(?1,?2,?3,?4,?5)
                     ON CONFLICT(candidate_chash, shash) DO UPDATE SET reason=excluded.reason, path=excluded.path, at=excluded.at",
                    params![c.chash, c.shash, reason, display, now_millis()],
                )?;
            }
            if req.dry_run {
                notes.push(format!(
                    "would record receipt for {} {} ({display}:{}): {reason}",
                    c.kind, c.qname, c.start_line
                ));
            } else {
                notes.push(format!(
                    "receipt recorded for {} {} ({display}:{}): {reason}",
                    c.kind, c.qname, c.start_line
                ));
            }
            continue;
        }
        let existing: Option<String> = store
            .facts()?
            .query_row(
                "SELECT reason FROM change_misses WHERE candidate_chash=?1 AND shash=?2",
                params![c.chash, c.shash],
                |r| r.get(0),
            )
            .ok();
        if let Some(reason) = existing {
            notes.push(format!(
                "passes with receipt — {} {} ({display}:{}): {reason}",
                c.kind, c.qname, c.start_line
            ));
            continue;
        }
        let (orepo, opath, o, _) = matches[0];
        let oplace = display_path(orepo, opath);
        let mut line = format!(
            "new {} {}  {display}:{}-{}  copies {oplace}:{}-{} {} {}  {}",
            c.kind,
            c.qname,
            c.start_line,
            c.end_line,
            o.start_line,
            o.end_line,
            o.kind,
            o.qname,
            o.sig
        );
        if matches.len() > 1 {
            let _ = write!(line, " (+{} more same-shape parts)", matches.len() - 1);
        }
        refusals.push(line);
        refusals.push(format!("reuse: brickyard show {oplace}:{}", o.start_line));
        refusals
            .push("or pass receipt: \"why this is different\" (recorded as a miss)".to_string());
    }
    Ok((refusals, notes))
}

fn part_line(marker: char, p: &Shape, display: &str) -> String {
    let sig = if p.sig.trim().is_empty() {
        String::new()
    } else {
        format!("  {}", p.sig)
    };
    format!(
        "{marker} {display}:{}-{} {} {}{sig}",
        p.start_line, p.end_line, p.kind, p.qname
    )
}

fn collect_edges(
    edges: &[crate::graph::Edge],
    targets: &[String],
    calls: &mut Vec<(String, &'static str)>,
    tests: &mut Vec<(String, &'static str)>,
) {
    for e in edges {
        if !targets.contains(&e.to) {
            continue;
        }
        if e.kind == "calls" {
            calls.push((e.from.clone(), e.how));
        } else if e.kind == "tests" {
            tests.push((e.from.clone(), e.how));
        }
    }
}

fn write_edges(
    out: &mut String,
    label: &str,
    edges: &[(String, &'static str)],
    store: &Store,
    repo: &str,
    depth: usize,
) -> Result<()> {
    if edges.is_empty() {
        let _ = writeln!(out, "  {label}: 0");
        return Ok(());
    }
    if edges.len() > depth {
        let _ = writeln!(
            out,
            "  {label}: {} (too many to list; brickyard map {})",
            edges.len(),
            if repo.is_empty() { "(root)" } else { repo }
        );
        return Ok(());
    }
    let _ = writeln!(out, "  {label} ({}):", edges.len());
    let mut st = store.conn.prepare(
        "SELECT p.start_line FROM parts p JOIN files f ON f.id = p.file_id
         WHERE f.repo = ?1 AND f.path = ?2 AND p.qname = ?3 ORDER BY p.start_line LIMIT 1",
    )?;
    for (from, how) in edges {
        let (path, qname) = from.split_once("::").unwrap_or((from.as_str(), ""));
        let line: Option<i64> = st.query_row(params![repo, path, qname], |r| r.get(0)).ok();
        let place = match line {
            Some(l) => format!("{}:{l}", display_path(repo, path)),
            None => display_path(repo, path),
        };
        let _ = writeln!(out, "    {place} {qname} [{how}]");
    }
    Ok(())
}
