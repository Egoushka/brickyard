//! Bug triage and deterministic correlation over facts the store already owns: parts, graph edges,
//! open codex findings, imported diff-check findings, duplicate shapes, the ledger and failed proofs.
//! No model runs here and correlations are printed as evidence, never as opaque scores.

use crate::codex;
use crate::coord;
use crate::graph::{self, Edge};
use crate::proof;
use crate::store::Store;
use anyhow::{Context, Result, anyhow, bail};
use rusqlite::{OptionalExtension, params};
use serde::Serialize;
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fmt::Write as _;
use std::path::Path;
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};

fn now_millis() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as i64)
}

fn now_nanos() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos())
}

#[derive(Debug, Clone, Serialize)]
pub struct ExternalFinding {
    pub id: String,
    pub source: String,
    pub rule: String,
    pub level: String,
    pub repo: String,
    pub path: String,
    pub line: i64,
    pub text: String,
    pub detail: String,
    pub message: String,
    pub at: i64,
}

fn external_from_row(r: &rusqlite::Row) -> rusqlite::Result<ExternalFinding> {
    Ok(ExternalFinding {
        id: r.get(0)?,
        source: r.get(1)?,
        rule: r.get(2)?,
        level: r.get(3)?,
        repo: r.get(4)?,
        path: r.get(5)?,
        line: r.get(6)?,
        text: r.get(7)?,
        detail: r.get(8)?,
        message: r.get(9)?,
        at: r.get(10)?,
    })
}

fn all_external(store: &Store) -> Result<Vec<ExternalFinding>> {
    let mut st = store.facts()?.prepare(
        "SELECT id, source, rule, level, repo, path, line, text, detail, message, at
         FROM external_findings ORDER BY repo, path, line, rule, id",
    )?;
    let rows = st.query_map([], external_from_row)?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

fn source_slug(source: &str) -> String {
    let mut out = String::new();
    for c in source.trim().chars() {
        if c.is_ascii_alphanumeric() {
            out.push(c.to_ascii_lowercase());
        } else if !out.ends_with('-') {
            out.push('-');
        }
    }
    let out = out.trim_matches('-').to_string();
    if out.is_empty() {
        "ext".to_string()
    } else {
        out
    }
}

fn ext_identity(
    source: &str,
    rule: &str,
    repo: &str,
    path: &str,
    line: i64,
    item: &Value,
) -> String {
    let checker_id = ["id", "fingerprint", "check_id"].iter().find_map(|k| {
        item.get(*k)
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
    });
    match checker_id {
        Some(id) => format!("{source}\n{rule}\n{repo}\n{path}\n{line}\n{id}"),
        None => format!("{source}\n{rule}\n{repo}\n{path}\n{line}"),
    }
}

fn ext_id(source: &str, identity: &str, ordinal: usize) -> String {
    let key = if ordinal == 0 {
        identity.to_string()
    } else {
        format!("{identity}\n#{ordinal}")
    };
    let h = blake3::hash(key.as_bytes()).to_hex();
    format!("{}-{}", source_slug(source), &h[..12])
}

fn import_value(
    store: &Store,
    source: &str,
    repo: &str,
    level: &str,
    item: &Value,
    ordinals: &mut HashMap<String, usize>,
) -> Result<Option<ExternalFinding>> {
    let rule = item
        .get("rule")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim();
    let path = item
        .get("path")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .trim_start_matches("./")
        .replace('\\', "/");
    if rule.is_empty() || path.is_empty() {
        return Ok(None);
    }
    let line = item
        .get("line")
        .and_then(|v| v.as_i64().or_else(|| v.as_str()?.parse().ok()))
        .unwrap_or(0)
        .max(0);
    let get = |k: &str| {
        item.get(k)
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string()
    };
    let identity = ext_identity(source, rule, repo, &path, line, item);
    let ordinal = {
        let n = ordinals.entry(identity.clone()).or_insert(0);
        let current = *n;
        *n += 1;
        current
    };
    let id = ext_id(source, &identity, ordinal);
    let at = now_millis();
    let text = get("text");
    let detail = get("detail");
    let message = get("message");
    store.facts()?.execute(
        "INSERT INTO external_findings(id, source, rule, level, repo, path, line, text, detail, message, at)
         VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11)
         ON CONFLICT(id) DO UPDATE SET source=excluded.source, rule=excluded.rule, level=excluded.level,
           repo=excluded.repo, path=excluded.path, line=excluded.line, text=excluded.text,
           detail=excluded.detail, message=excluded.message, at=excluded.at",
        params![id, source, rule, level, repo, path, line, text, detail, message, at],
    )?;
    Ok(Some(ExternalFinding {
        id,
        source: source.to_string(),
        rule: rule.to_string(),
        level: level.to_string(),
        repo: repo.to_string(),
        path,
        line,
        text,
        detail,
        message,
        at,
    }))
}

/// Import findings from another checker: its JSON report (`findings`, `warnings`, `allowed`) or a raw list
/// of finding objects. Existing finding IDs are updated in place; findings are facts, not waivers.
pub fn import_findings(
    store: &Store,
    source: &str,
    repo: Option<&str>,
    input: &str,
) -> Result<String> {
    let source = source.trim();
    if source.is_empty() {
        bail!("findings import needs a source: the name of the checker");
    }
    let repo = match repo.map(str::trim).filter(|s| !s.is_empty()) {
        Some(r) if store.roots.iter().any(|root| root.name == r) => r.to_string(),
        Some(r) => bail!("unknown repo {r:?} for findings import"),
        None if store.roots.len() == 1 => store.roots[0].name.clone(),
        None => bail!(
            "findings import needs --repo in a workspace store; one of: {}",
            store
                .roots
                .iter()
                .map(|r| r.name.as_str())
                .collect::<Vec<_>>()
                .join(", ")
        ),
    };
    let doc: Value = serde_json::from_str(input).context("parse findings JSON")?;
    let mut items: Vec<(&str, &Value)> = Vec::new();
    match &doc {
        Value::Array(rows) => {
            for row in rows {
                items.push(("error", row));
            }
        }
        Value::Object(map) => {
            for (key, level) in [
                ("findings", "error"),
                ("warnings", "warn"),
                ("allowed", "allowed"),
            ] {
                if let Some(Value::Array(rows)) = map.get(key) {
                    for row in rows {
                        items.push((level, row));
                    }
                }
            }
            if items.is_empty() && map.contains_key("rule") {
                items.push(("error", &doc));
            }
        }
        _ => bail!("findings JSON must be an object or an array"),
    }
    let mut errors = 0usize;
    let mut warnings = 0usize;
    let mut allowed = 0usize;
    let mut skipped = 0usize;
    let mut ordinals: HashMap<String, usize> = HashMap::new();
    let total = store.in_one_commit(|| {
        for (level, item) in items {
            match import_value(store, source, &repo, level, item, &mut ordinals)? {
                Some(f) => match f.level.as_str() {
                    "error" => errors += 1,
                    "warn" => warnings += 1,
                    _ => allowed += 1,
                },
                None => skipped += 1,
            }
        }
        let total = errors + warnings + allowed;
        let detail = format!(
            "source={source} repo={} imported={total} error={errors} warn={warnings} allowed={allowed}",
            if repo.is_empty() { "(root)" } else { &repo }
        );
        coord::record(store, "findings-import", &repo, "", "", "", &detail)?;
        Ok(total)
    })?;
    let mut out = format!(
        "imported {total} finding(s) from {source} into {}\n",
        if repo.is_empty() { "(root)" } else { &repo }
    );
    let _ = writeln!(
        out,
        "  error {errors}, warn {warnings}, allowed {allowed}, skipped {skipped}"
    );
    Ok(out)
}

pub fn list_findings(
    store: &Store,
    source: Option<&str>,
    repo: Option<&str>,
    path: Option<&str>,
) -> Result<String> {
    let rows = all_external(store)?;
    let mut out = String::new();
    let mut n = 0usize;
    for f in rows {
        if source.is_some_and(|s| f.source != s) {
            continue;
        }
        if repo.is_some_and(|r| f.repo != r) {
            continue;
        }
        if let Some(p) = path.filter(|p| !p.is_empty())
            && f.path != p
            && !f.path.starts_with(&format!("{}/", p.trim_end_matches('/')))
        {
            continue;
        }
        if n == 0 {
            out.push_str("external findings:\n");
        }
        let place = if f.repo.is_empty() {
            format!("{}:{}", f.path, f.line)
        } else {
            format!("{}:{}:{}", f.repo, f.path, f.line)
        };
        let msg = if !f.detail.is_empty() {
            &f.detail
        } else {
            &f.message
        };
        let _ = writeln!(
            out,
            "  {} [{}] {} {} {}: {}",
            f.id, f.level, f.source, f.rule, place, msg
        );
        n += 1;
    }
    if n == 0 {
        out.push_str("external findings: none\n");
    }
    Ok(out)
}

#[derive(Debug, Clone, Default)]
pub struct NewBug {
    pub title: String,
    pub symptom: String,
    pub repro: String,
    pub stack: String,
    pub repo: Option<String>,
    pub path: Option<String>,
    pub findings: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct Bug {
    pub id: String,
    pub title: String,
    pub symptom: String,
    pub repro: String,
    pub stack: String,
    pub status: String,
    pub repo: String,
    pub path: String,
    pub fix_proof: String,
    pub created_at: i64,
    pub closed_at: i64,
    pub group_id: String,
}

fn bug_from_row(r: &rusqlite::Row) -> rusqlite::Result<Bug> {
    Ok(Bug {
        id: r.get(0)?,
        title: r.get(1)?,
        symptom: r.get(2)?,
        repro: r.get(3)?,
        stack: r.get(4)?,
        status: r.get(5)?,
        repo: r.get(6)?,
        path: r.get(7)?,
        fix_proof: r.get(8)?,
        created_at: r.get(9)?,
        closed_at: r.get(10)?,
        group_id: r.get(11)?,
    })
}

fn get_bug(store: &Store, id: &str) -> Result<Option<Bug>> {
    Ok(store
        .facts()?
        .query_row(
            "SELECT id, title, symptom, repro, stack, status, repo, path, fix_proof, created_at, closed_at, group_id
             FROM bugs WHERE id=?1",
            [id],
            bug_from_row,
        )
        .optional()?)
}

#[derive(Debug, Clone)]
struct BugLink {
    kind: String,
    target: String,
    repo: String,
    path: String,
    detail: String,
}

fn bug_links(store: &Store, id: &str) -> Result<Vec<BugLink>> {
    let mut st = store.facts()?.prepare(
        "SELECT kind, target, repo, path, detail FROM bug_links WHERE bug_id=?1
         ORDER BY kind, target",
    )?;
    let rows = st.query_map([id], |r| {
        Ok(BugLink {
            kind: r.get(0)?,
            target: r.get(1)?,
            repo: r.get(2)?,
            path: r.get(3)?,
            detail: r.get(4)?,
        })
    })?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

fn add_link(
    store: &Store,
    bug_id: &str,
    kind: &str,
    target: &str,
    repo: &str,
    path: &str,
    detail: &str,
) -> Result<()> {
    store.facts()?.execute(
        "INSERT INTO bug_links(bug_id, kind, target, repo, path, detail) VALUES(?1,?2,?3,?4,?5,?6)
         ON CONFLICT(bug_id, kind, target) DO UPDATE SET repo=excluded.repo, path=excluded.path,
           detail=excluded.detail",
        params![bug_id, kind, target, repo, path, detail],
    )?;
    Ok(())
}

/// Record a bug from a symptom, repro or stack trace, optionally linked to paths and findings.
pub fn bug_add(store: &Store, new: NewBug) -> Result<String> {
    let title = new.title.trim();
    if title.is_empty() {
        bail!("bug add needs a title");
    }
    let mut repo = new.repo.clone().unwrap_or_default().trim().to_string();
    let mut path = new
        .path
        .clone()
        .unwrap_or_default()
        .trim()
        .replace('\\', "/");
    if !path.is_empty()
        && repo.is_empty()
        && let Some((head, tail)) = path.split_once(':')
        && store.roots.iter().any(|r| r.name == head)
    {
        repo = head.to_string();
        path = tail.trim_start_matches('/').to_string();
    }
    if store.roots.len() == 1 && repo.is_empty() {
        repo = store.roots[0].name.clone();
    }
    if !path.is_empty() {
        let hint = (!repo.is_empty()).then_some(repo.as_str());
        let found = resolve_files(store, hint, &path, false)?;
        if found.len() == 1 {
            let (r, p) = &found[0];
            if repo.is_empty() {
                repo = r.clone();
            }
            path = p.clone();
        } else if repo.is_empty() {
            let any = resolve_files(store, None, &path, false)?;
            if any.len() == 1 {
                let (r, p) = &any[0];
                repo = r.clone();
                path = p.clone();
            }
        }
    }
    let created_at = now_millis();
    let id = format!(
        "bug-{}",
        &blake3::hash(format!("{title}\n{}\n{}", new.symptom, now_nanos()).as_bytes()).to_hex()
            [..10]
    );
    store.facts()?.execute(
        "INSERT INTO bugs(id, title, symptom, repro, stack, status, repo, path, created_at)
         VALUES(?1,?2,?3,?4,?5,'open',?6,?7,?8)",
        params![
            id,
            title,
            new.symptom.trim(),
            new.repro.trim(),
            new.stack.trim(),
            repo,
            path,
            created_at
        ],
    )?;
    if !path.is_empty() {
        add_link(store, &id, "path", &path, &repo, &path, "")?;
    }
    for fid in &new.findings {
        let fid = fid.trim();
        if fid.is_empty() {
            continue;
        }
        add_link(store, &id, "finding", fid, &repo, &path, "")?;
        if path.is_empty()
            && let Some(f) = all_external(store)?.into_iter().find(|f| f.id == fid)
        {
            path = f.path;
            if repo.is_empty() {
                repo = f.repo;
            }
            if !path.is_empty() {
                add_link(store, &id, "path", &path, &repo, &path, "")?;
                store.facts()?.execute(
                    "UPDATE bugs SET repo=?1, path=?2 WHERE id=?3",
                    params![repo, path, id],
                )?;
            }
        }
    }
    let mut first_frame_place: Option<(String, String)> = None;
    if !new.stack.trim().is_empty() {
        let mut seen_frames: HashSet<String> = HashSet::new();
        for frame in parse_stack(&new.stack) {
            let found = resolve_files_for_hint(
                store,
                (!repo.is_empty()).then_some(repo.as_str()),
                &frame.file,
            )?;
            for (r, p) in found {
                let target = format!("{}:{}", place(&r, &p), frame.line);
                if seen_frames.insert(target.clone()) {
                    add_link(store, &id, "frame", &target, &r, &p, &frame.raw)?;
                }
                if first_frame_place.is_none() {
                    first_frame_place = Some((r, p));
                }
            }
        }
    }
    if path.is_empty()
        && let Some((r, p)) = first_frame_place
    {
        repo = r;
        path = p;
        store.facts()?.execute(
            "UPDATE bugs SET repo=?1, path=?2 WHERE id=?3",
            params![repo, path, id],
        )?;
    }
    coord::record(
        store,
        "bug",
        &repo,
        &path,
        &id,
        "",
        &format!("open: {title}"),
    )?;
    let mut out = format!("added {id} [open] {title}\n");
    if !repo.is_empty() || !path.is_empty() {
        let place = if repo.is_empty() {
            path.clone()
        } else if path.is_empty() {
            repo.clone()
        } else {
            format!("{repo}:{path}")
        };
        let _ = writeln!(out, "  place: {place}");
    }
    let _ = writeln!(out, "  next: brickyard correlate {id}");
    Ok(out)
}

pub fn bug_list(store: &Store, status: Option<&str>) -> Result<String> {
    let status = status.unwrap_or("open").trim().to_ascii_lowercase();
    if !matches!(status.as_str(), "open" | "closed" | "all") {
        bail!("bug list --status must be open, closed or all");
    }
    let mut st = store.facts()?.prepare(
        "SELECT id, title, symptom, repro, stack, status, repo, path, fix_proof, created_at, closed_at, group_id
         FROM bugs ORDER BY created_at DESC, id",
    )?;
    let rows = st.query_map([], bug_from_row)?;
    let mut out = String::new();
    let mut n = 0usize;
    for bug in rows {
        let b = bug?;
        if status != "all" && b.status != status {
            continue;
        }
        if n == 0 {
            out.push_str(&format!("bugs ({status}):\n"));
        }
        let place = match (b.repo.is_empty(), b.path.is_empty()) {
            (true, true) => String::new(),
            (true, false) => format!(" @ {}", b.path),
            (false, true) => format!(" @ {}", b.repo),
            (false, false) => format!(" @ {}:{}", b.repo, b.path),
        };
        let _ = writeln!(out, "  {} [{}] {}{}", b.id, b.status, b.title, place);
        n += 1;
    }
    if n == 0 {
        out.push_str(&format!("bugs: none ({status})\n"));
    }
    Ok(out)
}

pub fn bug_show(store: &Store, id: &str) -> Result<String> {
    let bug = get_bug(store, id)?.ok_or_else(|| anyhow!("no bug {id}; run brickyard bug list"))?;
    let mut out = format!("{} [{}] {}\n", bug.id, bug.status, bug.title);
    let place_str = match (bug.repo.is_empty(), bug.path.is_empty()) {
        (true, true) => String::new(),
        (true, false) => bug.path.clone(),
        (false, true) => bug.repo.clone(),
        (false, false) => format!("{}:{}", bug.repo, bug.path),
    };
    if !place_str.is_empty() {
        let _ = writeln!(out, "  place: {place_str}");
    }
    if !bug.symptom.is_empty() {
        let _ = writeln!(out, "  symptom: {}", bug.symptom);
    }
    if !bug.repro.is_empty() {
        let _ = writeln!(out, "  repro: {}", bug.repro);
    }
    if !bug.stack.is_empty() {
        let _ = writeln!(out, "  stack:\n{}", indent(&bug.stack, "    "));
    }
    if !bug.fix_proof.is_empty() {
        let _ = writeln!(out, "  fix proof: {}", bug.fix_proof);
    }
    let groups = groups_for_target(store, "bug", &bug.id)?;
    for g in &groups {
        let proof = if g.proof.is_empty() {
            String::new()
        } else {
            format!(" proof={}", g.proof)
        };
        let _ = writeln!(out, "  group: {} [{}] {}{proof}", g.id, g.status, g.title);
    }
    let links = bug_links(store, &bug.id)?;
    if !links.is_empty() {
        out.push_str("  links:\n");
        for link in links {
            let extra = if !link.detail.is_empty() {
                format!(" — {}", link.detail)
            } else {
                String::new()
            };
            let where_ = if !link.path.is_empty() {
                format!(" ({})", place(&link.repo, &link.path))
            } else {
                String::new()
            };
            let _ = writeln!(out, "    {} {}{where_}{extra}", link.kind, link.target);
        }
    }
    let _ = writeln!(out, "  next: brickyard correlate {}", bug.id);
    Ok(out)
}

fn validate_proof_key(store: &Store, proof: &str, what: &str) -> Result<String> {
    let trimmed = proof.trim();
    if trimmed.is_empty() {
        return Ok(String::new());
    }
    let key_like =
        trimmed.len() == proof::KEY_HEX_LEN && trimmed.chars().all(|c| c.is_ascii_hexdigit());
    let normalized = if key_like {
        trimmed.to_ascii_lowercase()
    } else {
        trimmed.to_string()
    };
    if let Some((ok, command)) = proof::recorded(store, &normalized)? {
        if !ok {
            bail!("proof {normalized} failed for `{command}`; fix it before {what}");
        }
        return Ok(normalized);
    }
    if key_like {
        bail!("no proof recorded for key {normalized}; run brickyard proof first before {what}");
    }
    Ok(normalized)
}

pub fn bug_close(store: &Store, id: &str, proof: Option<&str>, parts: &[String]) -> Result<String> {
    let bug = get_bug(store, id)?.ok_or_else(|| anyhow!("no bug {id}; run brickyard bug list"))?;
    let proof = validate_proof_key(store, proof.unwrap_or(""), &format!("closing {id}"))?;
    if bug.status == "closed" && bug.fix_proof == proof && parts.is_empty() {
        return Ok(format!("bug {id} is already closed\n"));
    }
    let mut linked_parts: BTreeSet<String> = BTreeSet::new();
    for raw in parts {
        if raw.trim().is_empty() {
            continue;
        }
        let part = resolve_part_ref(
            store,
            (!bug.repo.is_empty()).then_some(bug.repo.as_str()),
            raw,
        )?;
        let target = part_target(&part);
        add_link(
            store,
            &bug.id,
            "part",
            &target,
            &part.repo,
            &part.path,
            &format!(
                "lines {}-{} shash={}",
                part.start_line, part.end_line, part.shash
            ),
        )?;
        linked_parts.insert(format!(
            "{} {}-{} {}",
            place(&part.repo, &part.path),
            part.start_line,
            part.end_line,
            part.qname
        ));
    }
    if !bug.stack.trim().is_empty() {
        for frame in parse_stack(&bug.stack) {
            for (repo, path) in resolve_files_for_hint(
                store,
                (!bug.repo.is_empty()).then_some(bug.repo.as_str()),
                &frame.file,
            )? {
                if let Some(part) = part_at(store, &repo, &path, frame.line)? {
                    let target = part_target(&part);
                    add_link(
                        store,
                        &bug.id,
                        "part",
                        &target,
                        &part.repo,
                        &part.path,
                        &format!(
                            "lines {}-{} shash={}",
                            part.start_line, part.end_line, part.shash
                        ),
                    )?;
                    linked_parts.insert(format!(
                        "{} {}-{} {}",
                        place(&part.repo, &part.path),
                        part.start_line,
                        part.end_line,
                        part.qname
                    ));
                }
            }
        }
    }
    let closed_at = now_millis();
    store.facts()?.execute(
        "UPDATE bugs SET status='closed', closed_at=?1, fix_proof=?2 WHERE id=?3",
        params![closed_at, proof, id],
    )?;
    coord::record(
        store,
        "bug-close",
        &bug.repo,
        &bug.path,
        id,
        "",
        &if proof.is_empty() {
            format!("closed: {}", bug.title)
        } else {
            format!("closed: {} proof={proof}", bug.title)
        },
    )?;
    let mut out = format!("closed {id}");
    if !proof.is_empty() {
        let _ = write!(out, " proof={proof}");
    }
    out.push('\n');
    for part in linked_parts {
        let _ = writeln!(out, "  part: {part}");
    }
    Ok(out)
}

#[derive(Debug, Clone)]
struct Frame {
    file: String,
    line: i64,
    raw: String,
}

fn parse_digits(s: &str) -> Option<i64> {
    let digits: String = s
        .trim_start()
        .chars()
        .take_while(char::is_ascii_digit)
        .collect();
    if digits.is_empty() {
        None
    } else {
        digits.parse().ok()
    }
}

fn line_after_path(after: &str) -> Option<i64> {
    let a = after;
    if let Some(rest) = a.strip_prefix(':') {
        let rest = rest
            .strip_prefix("line ")
            .or_else(|| rest.strip_prefix("line\t"))
            .unwrap_or(rest);
        return parse_digits(rest);
    }
    if let Some(rest) = a.strip_prefix('(') {
        return parse_digits(rest);
    }
    if let Some(rest) = a.strip_prefix("\", line ") {
        return parse_digits(rest);
    }
    if let Some(rest) = a.strip_prefix(", line ") {
        return parse_digits(rest);
    }
    if let Some(rest) = a.strip_prefix(" line ") {
        return parse_digits(rest);
    }
    None
}

const STACK_EXTS: &[&str] = &[
    ".kts", ".tsx", ".mjs", ".cjs", ".jsx", ".py", ".ts", ".js", ".rs", ".go", ".cs", ".java",
    ".kt", ".rb", ".php", ".swift", ".cc", ".cpp", ".hpp", ".pyi", ".sh", ".c", ".h",
];

fn parse_stack(stack: &str) -> Vec<Frame> {
    let mut out: Vec<Frame> = Vec::new();
    let mut seen: HashSet<(String, i64)> = HashSet::new();
    for line in stack.lines() {
        if line.trim().is_empty() {
            continue;
        }
        let norm = line.replace('\\', "/");
        let mut parsed: Option<(String, i64)> = None;
        // Python: File "/path/foo.py", line 12, in func
        if let Some(pos) = norm.find("File \"") {
            let rest = &norm[pos + 6..];
            if let Some(end) = rest.find('"') {
                let file = &rest[..end];
                let after = &rest[end + 1..];
                if let Some(lp) = after.find("line ")
                    && let Some(n) = parse_digits(&after[lp + 5..])
                {
                    parsed = Some((file.to_string(), n));
                }
            }
        }
        if parsed.is_none() {
            'outer: for ext in STACK_EXTS {
                let mut from = 0usize;
                while let Some(rel) = norm[from..].find(ext) {
                    let idx = from + rel;
                    let end = idx + ext.len();
                    let tail = &norm[end..];
                    if tail
                        .chars()
                        .next()
                        .is_some_and(|c| c.is_ascii_alphanumeric() || c == '_')
                    {
                        from = idx + 1;
                        continue;
                    }
                    let mut start = 0usize;
                    for (bi, ch) in norm[..end].char_indices().rev() {
                        if ch.is_whitespace()
                            || matches!(
                                ch,
                                '(' | ')' | '[' | ']' | '{' | '}' | '"' | '\'' | ',' | ';' | '='
                            )
                        {
                            start = bi + ch.len_utf8();
                            break;
                        }
                    }
                    let file = &norm[start..end];
                    if let Some(n) = line_after_path(tail) {
                        parsed = Some((file.to_string(), n));
                        break 'outer;
                    }
                    from = idx + 1;
                }
            }
        }
        if let Some((file, line_no)) = parsed {
            let file = file
                .trim()
                .trim_matches(|c| matches!(c, '(' | ')' | '"' | '\'' | ',' | ';'))
                .strip_prefix("file://")
                .unwrap_or(file.trim())
                .to_string();
            if !file.is_empty() && line_no > 0 && seen.insert((file.clone(), line_no)) {
                out.push(Frame {
                    file,
                    line: line_no,
                    raw: line.trim().to_string(),
                });
            }
        }
    }
    out
}

fn all_files(store: &Store) -> Result<Vec<(String, String)>> {
    let mut st = store
        .conn
        .prepare("SELECT repo, path FROM files ORDER BY repo, path")?;
    let rows = st.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

fn resolve_files(
    store: &Store,
    repo_hint: Option<&str>,
    raw: &str,
    prefix: bool,
) -> Result<Vec<(String, String)>> {
    let raw = raw
        .trim()
        .replace('\\', "/")
        .trim_start_matches("file://")
        .trim_start_matches("./")
        .to_string();
    if raw.is_empty() {
        return Ok(Vec::new());
    }
    let files = all_files(store)?;
    if Path::new(&raw).is_absolute() {
        let matched: Vec<(String, String)> = files
            .iter()
            .filter(|(r, _)| repo_hint.is_none_or(|h| r == h))
            .filter(|(r, p)| {
                store.roots.iter().any(|root| {
                    root.name == *r
                        && Path::new(&raw)
                            .strip_prefix(&root.path)
                            .ok()
                            .is_some_and(|rel| rel.to_string_lossy().replace('\\', "/") == *p)
                })
            })
            .cloned()
            .collect();
        if !matched.is_empty() {
            return Ok(matched);
        }
    }
    let exact: Vec<(String, String)> = files
        .iter()
        .filter(|(r, _)| repo_hint.is_none_or(|h| r == h))
        .filter(|(_, p)| {
            p == &raw || raw.ends_with(&format!("/{p}")) || p.ends_with(&format!("/{raw}"))
        })
        .cloned()
        .collect();
    if !exact.is_empty() || !prefix {
        return Ok(exact);
    }
    let trimmed = raw.trim_matches('/');
    let pref = files
        .into_iter()
        .filter(|(r, _)| repo_hint.is_none_or(|h| r == h))
        .filter(|(_, p)| {
            p == trimmed
                || p.starts_with(&format!("{trimmed}/"))
                || p.ends_with(&format!("/{trimmed}"))
        })
        .collect();
    Ok(pref)
}

#[derive(Debug, Clone)]
struct PartRow {
    repo: String,
    path: String,
    start_line: i64,
    end_line: i64,
    kind: String,
    qname: String,
    shash: String,
}

fn part_from_row(r: &rusqlite::Row) -> rusqlite::Result<PartRow> {
    Ok(PartRow {
        repo: r.get(0)?,
        path: r.get(1)?,
        start_line: r.get(2)?,
        end_line: r.get(3)?,
        kind: r.get(4)?,
        qname: r.get(5)?,
        shash: r.get(6)?,
    })
}

fn part_at(store: &Store, repo: &str, path: &str, line: i64) -> Result<Option<PartRow>> {
    Ok(store
        .conn
        .query_row(
            "SELECT f.repo, f.path, p.start_line, p.end_line, p.kind, p.qname, p.shash
             FROM parts p JOIN files f ON f.id=p.file_id
             WHERE f.repo=?1 AND f.path=?2 AND p.start_line <= ?3 AND p.end_line >= ?3
             ORDER BY p.end_line - p.start_line, p.start_line LIMIT 1",
            params![repo, path, line],
            part_from_row,
        )
        .optional()?)
}

fn parts_for_file(store: &Store, repo: &str, path: &str) -> Result<Vec<PartRow>> {
    let mut st = store.conn.prepare(
        "SELECT f.repo, f.path, p.start_line, p.end_line, p.kind, p.qname, p.shash
         FROM parts p JOIN files f ON f.id=p.file_id
         WHERE f.repo=?1 AND f.path=?2 ORDER BY p.start_line, p.end_line",
    )?;
    let rows = st.query_map(params![repo, path], part_from_row)?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

fn dup_siblings(store: &Store, part: &PartRow) -> Result<Vec<PartRow>> {
    if part.shash.is_empty() {
        return Ok(Vec::new());
    }
    let mut st = store.conn.prepare(
        "SELECT f.repo, f.path, p.start_line, p.end_line, p.kind, p.qname, p.shash
         FROM parts p JOIN files f ON f.id=p.file_id
         WHERE p.shash=?1 ORDER BY f.repo, f.path, p.start_line",
    )?;
    let rows = st.query_map([&part.shash], part_from_row)?;
    let mut out = Vec::new();
    for row in rows {
        let other = row?;
        if other.repo != part.repo
            || other.path != part.path
            || other.start_line != part.start_line
            || other.qname != part.qname
        {
            out.push(other);
        }
    }
    Ok(out)
}

fn indent(text: &str, prefix: &str) -> String {
    text.lines()
        .map(|l| format!("{prefix}{l}"))
        .collect::<Vec<_>>()
        .join("\n")
}

/// Quote one argument for the shell snippet printed in a grouping suggestion. Safe tokens stay
/// bare for readability; everything else is single-quoted with embedded quotes escaped.
fn shell_quote(s: &str) -> String {
    if !s.is_empty()
        && s.chars().all(|c| {
            c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | '/' | ':' | '@' | '=' | '+')
        })
    {
        s.to_string()
    } else {
        format!("'{}'", s.replace('\'', "'\\''"))
    }
}

fn place(repo: &str, path: &str) -> String {
    if repo.is_empty() {
        path.to_string()
    } else {
        format!("{repo}:{path}")
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct RootCauseGroup {
    pub id: String,
    pub title: String,
    pub status: String,
    pub proof: String,
    pub created_at: i64,
    pub updated_at: i64,
}

#[derive(Debug, Clone, Serialize)]
pub struct GroupMember {
    pub kind: String,
    pub target: String,
    pub repo: String,
    pub path: String,
    pub detail: String,
}

fn group_from_row(r: &rusqlite::Row) -> rusqlite::Result<RootCauseGroup> {
    Ok(RootCauseGroup {
        id: r.get(0)?,
        title: r.get(1)?,
        status: r.get(2)?,
        proof: r.get(3)?,
        created_at: r.get(4)?,
        updated_at: r.get(5)?,
    })
}

fn get_group(store: &Store, id: &str) -> Result<Option<RootCauseGroup>> {
    Ok(store
        .facts()?
        .query_row(
            "SELECT id, title, status, proof, created_at, updated_at
             FROM root_cause_groups WHERE id=?1",
            [id],
            group_from_row,
        )
        .optional()?)
}

fn group_members(store: &Store, id: &str) -> Result<Vec<GroupMember>> {
    let mut st = store.facts()?.prepare(
        "SELECT kind, target, repo, path, detail FROM root_cause_members
         WHERE group_id=?1 ORDER BY kind, target",
    )?;
    let rows = st.query_map([id], |r| {
        Ok(GroupMember {
            kind: r.get(0)?,
            target: r.get(1)?,
            repo: r.get(2)?,
            path: r.get(3)?,
            detail: r.get(4)?,
        })
    })?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

fn groups_for_target(store: &Store, kind: &str, target: &str) -> Result<Vec<RootCauseGroup>> {
    let mut st = store.facts()?.prepare(
        "SELECT g.id, g.title, g.status, g.proof, g.created_at, g.updated_at
         FROM root_cause_groups g JOIN root_cause_members m ON m.group_id=g.id
         WHERE m.kind=?1 AND m.target=?2 ORDER BY g.created_at, g.id",
    )?;
    let rows = st.query_map(params![kind, target], group_from_row)?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

fn resolve_group_members(
    store: &Store,
    bugs: &[String],
    findings: &[String],
) -> Result<Vec<GroupMember>> {
    let mut out: Vec<GroupMember> = Vec::new();
    let mut seen: HashSet<(String, String)> = HashSet::new();
    for id in bugs {
        let id = id.trim();
        if id.is_empty() {
            continue;
        }
        let bug = get_bug(store, id)?.ok_or_else(|| anyhow!("no bug {id}"))?;
        if seen.insert(("bug".to_string(), bug.id.clone())) {
            out.push(GroupMember {
                kind: "bug".to_string(),
                target: bug.id,
                repo: bug.repo,
                path: bug.path,
                detail: bug.title,
            });
        }
    }
    if findings.iter().any(|f| !f.trim().is_empty()) {
        let external = all_external(store)?;
        let codex_all = codex::audit(store, None, None)?;
        for id in findings {
            let id = id.trim();
            if id.is_empty() {
                continue;
            }
            if let Some(f) = external.iter().find(|f| f.id == id) {
                if seen.insert(("finding".to_string(), f.id.clone())) {
                    out.push(GroupMember {
                        kind: "finding".to_string(),
                        target: f.id.clone(),
                        repo: f.repo.clone(),
                        path: f.path.clone(),
                        detail: format!("{}:{} {}", f.source, f.rule, f.message),
                    });
                }
            } else if let Some(f) = codex_all.iter().find(|f| f.id == id) {
                if seen.insert(("finding".to_string(), f.id.clone())) {
                    out.push(GroupMember {
                        kind: "finding".to_string(),
                        target: f.id.clone(),
                        repo: f.repo.clone(),
                        path: f.path.clone(),
                        detail: format!("{}: {}", f.rule, f.message),
                    });
                }
            } else {
                bail!("no finding {id}; run brickyard findings list or brickyard audit");
            }
        }
    }
    Ok(out)
}

fn store_group_member(store: &Store, group_id: &str, member: &GroupMember) -> Result<()> {
    store.facts()?.execute(
        "INSERT INTO root_cause_members(group_id, kind, target, repo, path, detail)
         VALUES(?1,?2,?3,?4,?5,?6)
         ON CONFLICT(group_id, kind, target) DO UPDATE SET repo=excluded.repo,
           path=excluded.path, detail=excluded.detail",
        params![
            group_id,
            member.kind,
            member.target,
            member.repo,
            member.path,
            member.detail
        ],
    )?;
    if member.kind == "bug" {
        store.facts()?.execute(
            "UPDATE bugs SET group_id=?1 WHERE id=?2",
            params![group_id, member.target],
        )?;
    }
    Ok(())
}

/// Create a root-cause group from explicit bug/finding members. Status starts `candidate`.
pub fn group_create(
    store: &Store,
    title: &str,
    bugs: &[String],
    findings: &[String],
) -> Result<String> {
    let title = title.trim();
    if title.is_empty() {
        bail!("group create needs a title");
    }
    let members = resolve_group_members(store, bugs, findings)?;
    let now = now_millis();
    let id = format!(
        "rc-{}",
        &blake3::hash(format!("{title}\n{}", now_nanos()).as_bytes()).to_hex()[..10]
    );
    store.facts()?.execute(
        "INSERT INTO root_cause_groups(id, title, status, proof, created_at, updated_at)
         VALUES(?1,?2,'candidate','',?3,?3)",
        params![id, title, now],
    )?;
    for m in &members {
        store_group_member(store, &id, m)?;
    }
    coord::record(
        store,
        "group",
        "",
        "",
        &id,
        "",
        &format!("create [candidate]: {title}"),
    )?;
    let mut out = format!("created {id} [candidate] {title}\n");
    let _ = writeln!(out, "  members: {}", members.len());
    let _ = writeln!(out, "  next: brickyard group show {id}");
    Ok(out)
}

/// Add bug and/or finding members to an existing root-cause group.
pub fn group_add(
    store: &Store,
    group_id: &str,
    bugs: &[String],
    findings: &[String],
) -> Result<String> {
    let group = get_group(store, group_id)?
        .ok_or_else(|| anyhow!("no group {group_id}; run brickyard group list"))?;
    let members = resolve_group_members(store, bugs, findings)?;
    if members.is_empty() {
        bail!("group add needs at least one --bug or --finding");
    }
    for m in &members {
        store_group_member(store, &group.id, m)?;
    }
    let now = now_millis();
    store.facts()?.execute(
        "UPDATE root_cause_groups SET updated_at=?1 WHERE id=?2",
        params![now, group.id],
    )?;
    coord::record(
        store,
        "group-add",
        "",
        "",
        &group.id,
        "",
        &format!("added {} member(s)", members.len()),
    )?;
    Ok(format!(
        "added {} member(s) to {} [{}] {}\n",
        members.len(),
        group.id,
        group.status,
        group.title
    ))
}

/// Label a group as candidate, confirmed or rejected, optionally recording a proof key.
pub fn group_label(
    store: &Store,
    group_id: &str,
    status: &str,
    proof: Option<&str>,
) -> Result<String> {
    let group = get_group(store, group_id)?
        .ok_or_else(|| anyhow!("no group {group_id}; run brickyard group list"))?;
    let status = status.trim().to_ascii_lowercase();
    if !matches!(status.as_str(), "candidate" | "confirmed" | "rejected") {
        bail!("group label --status must be candidate, confirmed or rejected");
    }
    let raw_proof = match proof {
        Some(raw) => raw.trim().to_string(),
        None => group.proof.trim().to_string(),
    };
    let new_proof = validate_proof_key(store, &raw_proof, &format!("confirming {group_id}"))?;
    let now = now_millis();
    store.facts()?.execute(
        "UPDATE root_cause_groups SET status=?1, proof=?2, updated_at=?3 WHERE id=?4",
        params![status, new_proof, now, group.id],
    )?;
    coord::record(
        store,
        "group-label",
        "",
        "",
        &group.id,
        "",
        &if new_proof.is_empty() {
            format!("status={status}")
        } else {
            format!("status={status} proof={new_proof}")
        },
    )?;
    let mut out = format!("labeled {} [{status}] {}", group.id, group.title);
    if !new_proof.is_empty() {
        let _ = write!(out, " proof={new_proof}");
    }
    out.push('\n');
    Ok(out)
}

pub fn group_show(store: &Store, group_id: &str) -> Result<String> {
    let group = get_group(store, group_id)?
        .ok_or_else(|| anyhow!("no group {group_id}; run brickyard group list"))?;
    let mut out = format!("{} [{}] {}\n", group.id, group.status, group.title);
    if !group.proof.is_empty() {
        let _ = writeln!(out, "  proof: {}", group.proof);
    }
    let members = group_members(store, &group.id)?;
    if members.is_empty() {
        out.push_str("  members: none\n");
    } else {
        out.push_str("  members:\n");
        for m in members {
            let detail = if m.detail.is_empty() {
                String::new()
            } else {
                format!(" — {}", m.detail)
            };
            let at = if m.path.is_empty() && m.repo.is_empty() {
                String::new()
            } else if m.repo.is_empty() {
                format!(" ({})", m.path)
            } else if m.path.is_empty() {
                format!(" ({})", m.repo)
            } else {
                format!(" ({}:{})", m.repo, m.path)
            };
            let _ = writeln!(out, "    {} {}{at}{detail}", m.kind, m.target);
        }
    }
    Ok(out)
}

pub fn group_list(store: &Store, status: Option<&str>) -> Result<String> {
    let status = status.unwrap_or("all").trim().to_ascii_lowercase();
    if !matches!(
        status.as_str(),
        "candidate" | "confirmed" | "rejected" | "all"
    ) {
        bail!("group list --status must be candidate, confirmed, rejected or all");
    }
    let mut st = store.facts()?.prepare(
        "SELECT id, title, status, proof, created_at, updated_at
         FROM root_cause_groups ORDER BY updated_at DESC, id",
    )?;
    let rows = st.query_map([], group_from_row)?;
    let mut out = String::new();
    let mut n = 0usize;
    for row in rows {
        let g = row?;
        if status != "all" && g.status != status {
            continue;
        }
        if n == 0 {
            out.push_str(&format!("groups ({status}):\n"));
        }
        let count: i64 = store.facts()?.query_row(
            "SELECT count(*) FROM root_cause_members WHERE group_id=?1",
            [&g.id],
            |r| r.get(0),
        )?;
        let proof = if g.proof.is_empty() {
            String::new()
        } else {
            format!(" proof={}", g.proof)
        };
        let _ = writeln!(
            out,
            "  {} [{}] {} ({} members){proof}",
            g.id, g.status, g.title, count
        );
        n += 1;
    }
    if n == 0 {
        out.push_str(&format!("groups: none ({status})\n"));
    }
    Ok(out)
}

#[derive(Debug, Clone)]
struct RawFailure {
    name: String,
    path: String,
    line: i64,
    reason: String,
    message: String,
}

fn normalize_rel(raw: &str) -> String {
    raw.trim()
        .trim_matches('"')
        .replace('\\', "/")
        .trim_start_matches("./")
        .trim_start_matches('/')
        .to_string()
}

fn xml_unescape(input: &str) -> String {
    input
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&apos;", "'")
        .replace("&amp;", "&")
}

fn xml_attrs(tag: &str) -> BTreeMap<String, String> {
    let bytes = tag.as_bytes();
    let mut out = BTreeMap::new();
    let mut i = 0usize;
    while i < bytes.len() {
        while i < bytes.len()
            && (bytes[i].is_ascii_whitespace()
                || bytes[i] == b'<'
                || bytes[i] == b'/'
                || bytes[i] == b'>')
        {
            i += 1;
        }
        let start = i;
        while i < bytes.len()
            && (bytes[i].is_ascii_alphanumeric() || matches!(bytes[i], b'_' | b'-' | b':'))
        {
            i += 1;
        }
        if start == i {
            i += 1;
            continue;
        }
        let name = &tag[start..i];
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if i >= bytes.len() || bytes[i] != b'=' {
            continue;
        }
        i += 1;
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if i >= bytes.len() || (bytes[i] != b'"' && bytes[i] != b'\'') {
            continue;
        }
        let quote = bytes[i];
        i += 1;
        let value_start = i;
        while i < bytes.len() && bytes[i] != quote {
            i += 1;
        }
        let value = xml_unescape(&tag[value_start..i]);
        out.insert(name.to_string(), value);
        if i < bytes.len() {
            i += 1;
        }
    }
    out
}

fn parse_junit(input: &str) -> Vec<RawFailure> {
    let mut out = Vec::new();
    let mut current: Option<(String, String, i64)> = None;
    let mut failure: Option<(String, String)> = None;
    let mut inside_failure = false;
    let mut pos = 0usize;
    while pos < input.len() {
        let Some(rel_lt) = input[pos..].find('<') else {
            break;
        };
        let lt = pos + rel_lt;
        let Some(rel_gt) = input[lt..].find('>') else {
            break;
        };
        let gt = lt + rel_gt;
        let text = &input[pos..lt];
        if inside_failure && let Some((_, msg)) = failure.as_mut() {
            msg.push_str(&xml_unescape(text));
        }
        let tag = input[lt + 1..gt].trim();
        pos = gt + 1;
        if tag.starts_with('?') || tag.starts_with('!') || tag.is_empty() {
            continue;
        }
        if let Some(closing) = tag.strip_prefix('/') {
            let name = closing.split_whitespace().next().unwrap_or("");
            if name == "failure" || name == "error" {
                inside_failure = false;
            } else if name == "testcase" {
                if let (Some((n, p, l)), Some((reason, message))) = (current.take(), failure.take())
                    && !n.is_empty()
                {
                    out.push(RawFailure {
                        name: n,
                        path: normalize_rel(&p),
                        line: l,
                        reason,
                        message: message.trim().to_string(),
                    });
                }
                failure = None;
                inside_failure = false;
            }
            continue;
        }
        let self_closing = tag.ends_with('/');
        let name_end = tag
            .find(|c: char| c.is_whitespace() || c == '/')
            .unwrap_or(tag.len());
        let name = &tag[..name_end];
        let attrs = xml_attrs(&tag[name_end..]);
        match name {
            "testcase" => {
                current = None;
                failure = None;
                inside_failure = false;
                if !self_closing {
                    let raw_name = attrs.get("name").cloned().unwrap_or_default();
                    if !raw_name.is_empty() {
                        let name = match attrs.get("classname").filter(|c| !c.is_empty()) {
                            Some(class) if !raw_name.starts_with(class) => {
                                format!("{class}::{raw_name}")
                            }
                            _ => raw_name,
                        };
                        let path = attrs
                            .get("file")
                            .or_else(|| attrs.get("path"))
                            .cloned()
                            .unwrap_or_default();
                        let line = attrs
                            .get("line")
                            .and_then(|v| v.parse::<i64>().ok())
                            .unwrap_or(0);
                        current = Some((name, path, line));
                    }
                }
            }
            "failure" | "error" if current.is_some() => {
                let reason = attrs
                    .get("type")
                    .or_else(|| attrs.get("message"))
                    .cloned()
                    .unwrap_or_else(|| name.to_string());
                failure = Some((reason, attrs.get("message").cloned().unwrap_or_default()));
                inside_failure = !self_closing;
            }
            _ => {}
        }
    }
    if let (Some((n, p, l)), Some((reason, message))) = (current.take(), failure.take())
        && !n.is_empty()
    {
        out.push(RawFailure {
            name: n,
            path: normalize_rel(&p),
            line: l,
            reason,
            message: message.trim().to_string(),
        });
    }
    out
}

fn test_value_str(v: &Value, keys: &[&str]) -> String {
    for k in keys {
        if let Some(s) = v.get(*k).and_then(Value::as_str) {
            return s.to_string();
        }
        if let Some(n) = v.get(*k).and_then(Value::as_i64) {
            return n.to_string();
        }
    }
    String::new()
}

fn push_test_value(row: &Value, trust_failure: bool, out: &mut Vec<RawFailure>) {
    if !row.is_object() {
        return;
    }
    let status = test_value_str(row, &["status", "result", "outcome"]).to_ascii_lowercase();
    if !trust_failure && !status.is_empty() && !status.contains("fail") && !status.contains("error")
    {
        return;
    }
    let mut name = test_value_str(row, &["name", "test", "test_name"]);
    if let Some(class) = row.get("classname").and_then(Value::as_str)
        && !class.is_empty()
        && !name.starts_with(class)
    {
        name = format!("{class}::{name}");
    }
    if name.trim().is_empty() {
        return;
    }
    let path = normalize_rel(&test_value_str(row, &["path", "file", "file_path"]));
    let line = row
        .get("line")
        .or_else(|| row.get("line_number"))
        .and_then(|v| {
            v.as_i64()
                .or_else(|| v.as_str().and_then(|s| s.parse().ok()))
        })
        .unwrap_or(0)
        .max(0);
    let mut reason = test_value_str(row, &["reason", "type", "status", "outcome"]);
    if reason.is_empty() {
        reason = "failure".to_string();
    }
    let mut message = test_value_str(row, &["message", "error", "details", "stack"]);
    let extra = test_value_str(row, &["stack", "trace"]);
    if !extra.is_empty() && !message.contains(&extra) {
        if !message.is_empty() && !message.ends_with('\n') {
            message.push('\n');
        }
        message.push_str(&extra);
    }
    out.push(RawFailure {
        name,
        path,
        line,
        reason,
        message,
    });
}

fn parse_test_failures(input: &str) -> Result<Vec<RawFailure>> {
    let trimmed = input.trim();
    if trimmed.is_empty() {
        bail!("test report is empty");
    }
    if trimmed.starts_with('<') {
        return Ok(parse_junit(trimmed));
    }
    let doc: Value = serde_json::from_str(trimmed).context("parse test report JSON")?;
    let mut out = Vec::new();
    match &doc {
        Value::Array(rows) => {
            for row in rows {
                push_test_value(row, false, &mut out);
            }
        }
        Value::Object(map) => {
            if let Some(Value::Array(rows)) = map.get("failures") {
                for row in rows {
                    push_test_value(row, true, &mut out);
                }
            } else if let Some(Value::Array(rows)) = map.get("tests") {
                for row in rows {
                    push_test_value(row, false, &mut out);
                }
            } else if map.contains_key("name") || map.contains_key("test") {
                push_test_value(&doc, false, &mut out);
            } else {
                bail!("test report JSON needs failures/tests array or one test object");
            }
        }
        _ => bail!("test report JSON must be an object or an array"),
    }
    Ok(out)
}

/// Import structured per-test failures (JUnit XML or JSON) into the store.
pub fn import_test_failures(store: &Store, repo: Option<&str>, input: &str) -> Result<String> {
    if crate::results::is_report(input) {
        return crate::results::import(store, repo, input);
    }
    let repo = resolve_repo(store, repo)?;
    let failures = parse_test_failures(input)?;
    let at = now_millis();
    store.in_one_commit(|| {
        for f in &failures {
            let id = format!(
                "tf-{}",
                &blake3::hash(format!("{repo}\n{}\n{}", f.name, f.path).as_bytes()).to_hex()[..12]
            );
            store.facts()?.execute(
                "INSERT INTO test_failures(id, repo, name, path, line, reason, message, at)
                 VALUES(?1,?2,?3,?4,?5,?6,?7,?8)
                 ON CONFLICT(id) DO UPDATE SET repo=excluded.repo, name=excluded.name,
                   path=excluded.path, line=excluded.line, reason=excluded.reason,
                   message=excluded.message, at=excluded.at",
                params![id, repo, f.name, f.path, f.line, f.reason, f.message, at],
            )?;
        }
        coord::record(
            store,
            "tests-import",
            &repo,
            "",
            "",
            "",
            &format!("imported {} test failure(s)", failures.len()),
        )?;
        Ok(())
    })?;
    Ok(format!(
        "imported {} test failure(s) into {}\n",
        failures.len(),
        if repo.is_empty() { "(root)" } else { &repo }
    ))
}

fn hits_of(v: &Value) -> Option<i64> {
    v.as_i64()
        .or_else(|| v.as_u64().map(|n| n as i64))
        .or_else(|| v.as_f64().map(|f| f as i64))
        .or_else(|| v.as_bool().map(i64::from))
        .or_else(|| v.as_str().and_then(|s| s.parse().ok()))
}

fn add_coverage_lines(path: &str, v: &Value, out: &mut BTreeMap<(String, i64), i64>) {
    let path = normalize_rel(path);
    if path.is_empty() {
        return;
    }
    match v {
        Value::Object(map) => {
            if let Some(lines) = map.get("lines") {
                add_coverage_lines(&path, lines, out);
                return;
            }
            if let Some(line) = map
                .get("line")
                .and_then(|l| l.as_i64().or_else(|| l.as_str()?.parse().ok()))
            {
                let hits = map
                    .get("hits")
                    .or_else(|| map.get("count"))
                    .or_else(|| map.get("covered"))
                    .and_then(hits_of)
                    .unwrap_or(1);
                out.insert((path, line), hits);
                return;
            }
            for (key, value) in map {
                if let Ok(line) = key.parse::<i64>() {
                    if let Some(hits) = hits_of(value) {
                        out.insert((path.clone(), line), hits);
                    } else if let Some(obj) = value.as_object() {
                        let hits = obj
                            .get("hits")
                            .or_else(|| obj.get("count"))
                            .or_else(|| obj.get("covered"))
                            .and_then(hits_of)
                            .unwrap_or(0);
                        out.insert((path.clone(), line), hits);
                    }
                }
            }
        }
        Value::Array(items) => {
            for item in items {
                match item {
                    Value::Number(n) => {
                        if let Some(line) = n.as_i64() {
                            out.insert((path.clone(), line), 1);
                        }
                    }
                    Value::Object(map) => {
                        if let Some(line) = map.get("line").and_then(hits_of) {
                            let hits = map
                                .get("hits")
                                .or_else(|| map.get("count"))
                                .or_else(|| map.get("covered"))
                                .and_then(hits_of)
                                .unwrap_or(1);
                            out.insert((path.clone(), line), hits);
                        }
                    }
                    _ => {}
                }
            }
        }
        _ => {}
    }
}

fn parse_coverage(input: &str) -> Result<BTreeMap<(String, i64), i64>> {
    let trimmed = input.trim();
    if trimmed.is_empty() {
        bail!("coverage report is empty");
    }
    let mut out: BTreeMap<(String, i64), i64> = BTreeMap::new();
    if trimmed.lines().any(|l| l.trim_start().starts_with("SF:")) {
        let mut current = String::new();
        for line in trimmed.lines() {
            let l = line.trim();
            if let Some(p) = l.strip_prefix("SF:") {
                current = normalize_rel(p);
            } else if let Some(rest) = l.strip_prefix("DA:") {
                let mut parts = rest.split(',');
                let Some(line_no) = parts.next().and_then(|s| s.trim().parse::<i64>().ok()) else {
                    continue;
                };
                let hits = parts
                    .next()
                    .and_then(|s| {
                        s.trim()
                            .parse::<i64>()
                            .ok()
                            .or_else(|| s.trim().split('.').next()?.parse::<i64>().ok())
                    })
                    .unwrap_or(0);
                if !current.is_empty() {
                    out.insert((current.clone(), line_no), hits);
                }
            }
        }
        return Ok(out);
    }
    let doc: Value = serde_json::from_str(trimmed).context("parse coverage JSON")?;
    match &doc {
        Value::Array(rows) => {
            for row in rows {
                let Some(obj) = row.as_object() else {
                    continue;
                };
                let path = obj
                    .get("path")
                    .or_else(|| obj.get("file"))
                    .and_then(Value::as_str)
                    .unwrap_or("");
                if let Some(lines) = obj.get("lines") {
                    add_coverage_lines(path, lines, &mut out);
                } else if let Some(line) = obj.get("line").and_then(hits_of) {
                    let hits = obj
                        .get("hits")
                        .or_else(|| obj.get("count"))
                        .or_else(|| obj.get("covered"))
                        .and_then(hits_of)
                        .unwrap_or(1);
                    if !path.is_empty() {
                        out.insert((normalize_rel(path), line), hits);
                    }
                }
            }
        }
        Value::Object(map) => {
            if let Some(files) = map.get("files") {
                match files {
                    Value::Object(by_path) => {
                        for (path, value) in by_path {
                            add_coverage_lines(path, value, &mut out);
                        }
                    }
                    Value::Array(rows) => {
                        for row in rows {
                            let Some(obj) = row.as_object() else {
                                continue;
                            };
                            let path = obj
                                .get("path")
                                .or_else(|| obj.get("file"))
                                .and_then(Value::as_str)
                                .unwrap_or("");
                            if let Some(lines) = obj.get("lines") {
                                add_coverage_lines(path, lines, &mut out);
                            } else {
                                add_coverage_lines(path, row, &mut out);
                            }
                        }
                    }
                    _ => bail!("coverage JSON `files` must be an object or array"),
                }
            } else if map.contains_key("path") || map.contains_key("file") {
                let path = map
                    .get("path")
                    .or_else(|| map.get("file"))
                    .and_then(Value::as_str)
                    .unwrap_or("");
                if let Some(lines) = map.get("lines") {
                    add_coverage_lines(path, lines, &mut out);
                } else {
                    add_coverage_lines(path, &doc, &mut out);
                }
            } else {
                for (path, value) in map {
                    add_coverage_lines(path, value, &mut out);
                }
            }
        }
        _ => bail!("coverage JSON must be an object or an array"),
    }
    Ok(out)
}

/// Import simple line coverage (LCOV `SF:`/`DA:` or JSON) into the store.
pub fn import_coverage(store: &Store, repo: Option<&str>, input: &str) -> Result<String> {
    let repo = resolve_repo(store, repo)?;
    let rows = parse_coverage(input)?;
    let at = now_millis();
    let mut files: BTreeSet<String> = BTreeSet::new();
    store.in_one_commit(|| {
        for ((path, line), hits) in &rows {
            files.insert(path.clone());
            store.facts()?.execute(
                "INSERT INTO coverage(repo, path, line, hits, at) VALUES(?1,?2,?3,?4,?5)
                 ON CONFLICT(repo, path, line) DO UPDATE SET hits=excluded.hits, at=excluded.at",
                params![repo, path, line, hits, at],
            )?;
        }
        coord::record(
            store,
            "coverage-import",
            &repo,
            "",
            "",
            "",
            &format!(
                "imported {} coverage line(s) across {} file(s)",
                rows.len(),
                files.len()
            ),
        )?;
        Ok(())
    })?;
    Ok(format!(
        "imported {} coverage line(s) across {} file(s) into {}\n",
        rows.len(),
        files.len(),
        if repo.is_empty() { "(root)" } else { &repo }
    ))
}

/// Refresh cached churn and co-change facts from the repo's local git history.
pub fn history_refresh(store: &Store, repo: Option<&str>, limit: Option<usize>) -> Result<String> {
    let repo = resolve_repo(store, repo)?;
    let root = store
        .roots
        .iter()
        .find(|r| r.name == repo)
        .with_context(|| format!("unknown repo {repo:?}"))?;
    let mut cmd = Command::new("git");
    cmd.current_dir(&root.path).args([
        "-c",
        "core.quotepath=false",
        "log",
        "--no-merges",
        "--format=%x1e%ct",
        "--name-only",
    ]);
    if let Some(n) = limit {
        cmd.arg("--max-count").arg(n.to_string());
    }
    let output = cmd
        .output()
        .with_context(|| format!("run git history in {}", root.path.display()))?;
    if !output.status.success() {
        let err = String::from_utf8_lossy(&output.stderr);
        bail!(
            "git history unavailable for {}: {}",
            if repo.is_empty() { "(root)" } else { &repo },
            err.trim()
        );
    }
    let text = String::from_utf8_lossy(&output.stdout);
    let mut commits = 0usize;
    let mut history: BTreeMap<String, (i64, i64)> = BTreeMap::new();
    let mut cochange: BTreeMap<(String, String), i64> = BTreeMap::new();
    for chunk in text.split('\x1e') {
        let chunk = chunk.trim_start_matches('\n');
        if chunk.trim().is_empty() {
            continue;
        }
        let mut lines = chunk.lines();
        let Some(first) = lines.next() else {
            continue;
        };
        let ts = first.trim().parse::<i64>().unwrap_or(0);
        let mut paths: BTreeSet<String> = BTreeSet::new();
        for line in lines {
            let p = line.trim();
            if !p.is_empty() {
                paths.insert(normalize_rel(p));
            }
        }
        if paths.is_empty() {
            continue;
        }
        commits += 1;
        for p in &paths {
            let entry = history.entry(p.clone()).or_insert((0, 0));
            entry.0 += 1;
            entry.1 = entry.1.max(ts);
        }
        let list: Vec<&String> = paths.iter().collect();
        for i in 0..list.len() {
            for j in (i + 1)..list.len() {
                *cochange
                    .entry((list[i].clone(), list[j].clone()))
                    .or_insert(0) += 1;
            }
        }
    }
    store
        .conn
        .execute("DELETE FROM file_history WHERE repo=?1", [&repo])?;
    store
        .conn
        .execute("DELETE FROM file_cochange WHERE repo=?1", [&repo])?;
    for (path, (count, last_at)) in &history {
        store.conn.execute(
            "INSERT INTO file_history(repo, path, commits, last_at) VALUES(?1,?2,?3,?4)",
            params![repo, path, count, last_at],
        )?;
    }
    for ((a, b), count) in &cochange {
        store.conn.execute(
            "INSERT INTO file_cochange(repo, path_a, path_b, commits) VALUES(?1,?2,?3,?4)",
            params![repo, a, b, count],
        )?;
    }
    coord::record(
        store,
        "history",
        &repo,
        "",
        "",
        "",
        &format!(
            "refreshed: commits={commits} files={} co-change={}",
            history.len(),
            cochange.len()
        ),
    )?;
    Ok(format!(
        "history refreshed {}: commits {commits}, files {}, co-change pairs {}\n",
        if repo.is_empty() { "(root)" } else { &repo },
        history.len(),
        cochange.len()
    ))
}

#[derive(Debug, Default)]
pub struct CorrelateOpts {
    pub target: Option<String>,
    pub repo: Option<String>,
    pub stack: Option<String>,
    /// Only the local CLI may read stack-file targets (`stack:FILE` or an existing file path).
    /// MCP `correlate` accepts raw stack text and indexed paths only.
    pub allow_file_inputs: bool,
}

struct PartFacts {
    part: PartRow,
    callers: Vec<(String, String)>,
    tests: Vec<(String, String)>,
    siblings: Vec<PartRow>,
}

fn part_key(p: &PartRow) -> String {
    format!("{}::{}@{}", p.path, p.qname, p.start_line)
}

/// Stable part identity used by bug links and group members (`repo:path::qname`, or `path::qname`).
fn part_target(p: &PartRow) -> String {
    format!("{}::{}", place(&p.repo, &p.path), p.qname)
}

fn path_matches(a: &str, b: &str) -> bool {
    if a.is_empty() || b.is_empty() {
        return false;
    }
    if a == b {
        return true;
    }
    let a = a.trim_start_matches("./");
    let b = b.trim_start_matches("./");
    a == b || a.ends_with(&format!("/{b}")) || b.ends_with(&format!("/{a}"))
}

fn resolve_repo(store: &Store, repo: Option<&str>) -> Result<String> {
    let repo = repo.map(str::trim).filter(|s| !s.is_empty());
    match repo {
        Some(r) if store.roots.iter().any(|root| root.name == r) => Ok(r.to_string()),
        Some(r) => bail!("unknown repo {r:?}"),
        None if store.roots.len() == 1 => Ok(store.roots[0].name.clone()),
        None => bail!(
            "needs --repo in a workspace store; one of: {}",
            store
                .roots
                .iter()
                .map(|r| if r.name.is_empty() { "(root)" } else { &r.name })
                .collect::<Vec<_>>()
                .join(", ")
        ),
    }
}

fn resolve_files_for_hint(
    store: &Store,
    hint: Option<&str>,
    raw: &str,
) -> Result<Vec<(String, String)>> {
    let mut found = resolve_files(store, hint, raw, false)?;
    if found.is_empty() && hint.is_some() {
        found = resolve_files(store, None, raw, false)?;
    }
    Ok(found)
}

fn files_match(files: &BTreeSet<(String, String)>, repo: &str, path: &str) -> bool {
    if path.is_empty() {
        return false;
    }
    if files.contains(&(repo.to_string(), path.to_string())) {
        return true;
    }
    files.iter().any(|(_, p)| path_matches(p, path))
}

fn resolve_part_ref(store: &Store, repo_hint: Option<&str>, raw: &str) -> Result<PartRow> {
    let raw = raw.trim().replace('\\', "/");
    let (repo, rest) = if let Some((head, tail)) = raw.split_once(':')
        && store.roots.iter().any(|r| r.name == head)
    {
        (head.to_string(), tail.to_string())
    } else {
        (repo_hint.unwrap_or("").to_string(), raw.clone())
    };
    let (path, line) = rest
        .rsplit_once(':')
        .and_then(|(p, l)| l.trim().parse::<i64>().ok().map(|n| (p.to_string(), n)))
        .ok_or_else(|| anyhow!("part {raw:?} must be path:line or repo:path:line"))?;
    let mut found = resolve_files(
        store,
        (!repo.is_empty()).then_some(repo.as_str()),
        &path,
        false,
    )?;
    if found.is_empty() && !repo.is_empty() {
        found = resolve_files(store, None, &path, false)?;
    }
    if found.is_empty() {
        bail!("no indexed file matches {path:?}");
    }
    let mut last_err = None;
    for (r, p) in found {
        match part_at(store, &r, &p, line)? {
            Some(part) => return Ok(part),
            None => last_err = Some(format!("no part at {}:{}", place(&r, &p), line)),
        }
    }
    bail!(
        "{}",
        last_err.unwrap_or_else(|| format!("no part at {raw:?}"))
    )
}

fn add_groups_for(
    store: &Store,
    groups: &mut BTreeMap<String, (RootCauseGroup, Vec<String>)>,
    kind: &str,
    target: &str,
    label: &str,
) -> Result<()> {
    for g in groups_for_target(store, kind, target)? {
        let entry = groups
            .entry(g.id.clone())
            .or_insert_with(|| (g, Vec::new()));
        if !entry.1.iter().any(|x| x == label) {
            entry.1.push(label.to_string());
        }
    }
    Ok(())
}

fn coverage_for_path(store: &Store, repo: &str, path: &str) -> Result<Vec<(i64, i64)>> {
    let mut st = store
        .facts()?
        .prepare("SELECT repo, path, line, hits FROM coverage ORDER BY repo, path, line")?;
    let mut exact: Vec<(i64, i64)> = Vec::new();
    let mut other: Vec<(i64, i64)> = Vec::new();
    let rows = st.query_map([], |r| {
        Ok((
            r.get::<_, String>(0)?,
            r.get::<_, String>(1)?,
            r.get::<_, i64>(2)?,
            r.get::<_, i64>(3)?,
        ))
    })?;
    for row in rows {
        let (r, p, line, hits) = row?;
        if path_matches(&p, path) {
            if r == repo {
                exact.push((line, hits));
            } else {
                other.push((line, hits));
            }
        }
    }
    Ok(if exact.is_empty() { other } else { exact })
}

/// Correlate a bug, finding, stack trace, path or raw stack text with stored code facts.
pub fn correlate(store: &Store, opts: &CorrelateOpts) -> Result<String> {
    let target = opts.target.as_deref().unwrap_or("").trim().to_string();
    let repo_hint = opts
        .repo
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    if target.is_empty() && opts.stack.as_deref().is_none_or(|s| s.trim().is_empty()) {
        bail!("correlate needs a bug, finding, stack trace or path");
    }
    let codex_all = codex::audit(store, None, None)?;
    let external_all = all_external(store)?;
    let mut out = String::new();
    let mut files: BTreeSet<(String, String)> = BTreeSet::new();
    let mut frames: Vec<Frame> = Vec::new();
    let mut seed_parts: Vec<PartRow> = Vec::new();
    let mut linked_findings: BTreeSet<String> = BTreeSet::new();
    let mut seed_bug: Option<Bug> = None;
    let mut seed_finding: Option<String> = None;
    let mut seed_desc = String::new();
    let mut stack_texts: Vec<String> = Vec::new();
    let mut path_target = false;
    let mut path_files: Vec<(String, String)> = Vec::new();
    let mut bug_path_target: Option<(String, String)> = None;

    if let Some(s) = opts.stack.as_deref().filter(|s| !s.trim().is_empty()) {
        stack_texts.push(s.to_string());
    }

    if !target.is_empty() {
        if let Some(bug) = get_bug(store, &target)? {
            seed_desc = format!("bug {} [{}] {}", bug.id, bug.status, bug.title);
            if !bug.stack.trim().is_empty() {
                stack_texts.push(bug.stack.clone());
            }
            if !bug.path.is_empty() {
                files.insert((bug.repo.clone(), bug.path.clone()));
                bug_path_target = Some((bug.repo.clone(), bug.path.clone()));
            }
            for link in bug_links(store, &bug.id)? {
                if link.kind == "finding" {
                    linked_findings.insert(link.target);
                } else if !link.path.is_empty() {
                    files.insert((link.repo, link.path));
                }
            }
            seed_bug = Some(bug);
        } else if let Some(rest) = target.strip_prefix("stack:") {
            if !opts.allow_file_inputs {
                bail!(
                    "stack:FILE targets are only available from the CLI; pass raw stack trace text"
                );
            }
            let text = std::fs::read_to_string(rest)
                .with_context(|| format!("read stack trace {rest:?}"))?;
            stack_texts.push(text);
            seed_desc = format!("stack trace {rest}");
        } else {
            let ext_matches: Vec<&ExternalFinding> = external_all
                .iter()
                .filter(|f| f.id == target || f.id.starts_with(&target))
                .collect();
            let codex_matches: Vec<&codex::Finding> = codex_all
                .iter()
                .filter(|f| f.id == target || f.id.starts_with(&target))
                .collect();
            if ext_matches.len() + codex_matches.len() == 1 {
                if let Some(f) = ext_matches.first() {
                    seed_desc = format!("finding {} ({})", f.id, f.source);
                    seed_finding = Some(f.id.clone());
                    files.insert((f.repo.clone(), f.path.clone()));
                    let file_place = place(&f.repo, &f.path);
                    if f.line > 0 {
                        if let Some(part) = part_at(store, &f.repo, &f.path, f.line)? {
                            seed_parts.push(part);
                        }
                        frames.push(Frame {
                            file: file_place.clone(),
                            line: f.line,
                            raw: format!("{file_place}:{}", f.line),
                        });
                    } else {
                        seed_parts.extend(parts_for_file(store, &f.repo, &f.path)?);
                    }
                } else if let Some(f) = codex_matches.first() {
                    seed_desc = format!("finding {} ({})", f.id, f.rule);
                    seed_finding = Some(f.id.clone());
                    files.insert((f.repo.clone(), f.path.clone()));
                    let file_place = place(&f.repo, &f.path);
                    let line = f
                        .place
                        .strip_prefix(&file_place)
                        .and_then(|rest| rest.strip_prefix(':'))
                        .and_then(|rest| rest.split([':', '-']).next())
                        .and_then(|n| n.trim().parse::<i64>().ok());
                    if let Some(line) = line {
                        if let Some(part) = part_at(store, &f.repo, &f.path, line)? {
                            seed_parts.push(part);
                        }
                        frames.push(Frame {
                            file: file_place.clone(),
                            line,
                            raw: f.place.clone(),
                        });
                    } else {
                        seed_parts.extend(parts_for_file(store, &f.repo, &f.path)?);
                    }
                }
            } else if ext_matches.len() + codex_matches.len() > 1 {
                let ids: Vec<&str> = ext_matches
                    .iter()
                    .map(|f| f.id.as_str())
                    .chain(codex_matches.iter().map(|f| f.id.as_str()))
                    .collect();
                bail!("finding prefix {target:?} is ambiguous: {}", ids.join(", "));
            } else {
                let resolved = resolve_files(store, repo_hint, &target, true)?;
                if !resolved.is_empty() {
                    path_target = true;
                    seed_desc = format!("path {target}");
                    path_files.extend(resolved.iter().cloned());
                    files.extend(resolved);
                } else if opts.allow_file_inputs && Path::new(&target).is_file() {
                    let text = std::fs::read_to_string(&target)
                        .with_context(|| format!("read stack trace {target:?}"))?;
                    stack_texts.push(text);
                    seed_desc = format!("stack trace {target}");
                } else {
                    bail!(
                        "correlate: no bug, finding, indexed path or raw stack matches {target:?}"
                    );
                }
            }
        }
    } else {
        seed_desc = "stack text".to_string();
    }

    for text in &stack_texts {
        for frame in parse_stack(text) {
            let resolved = resolve_files(store, repo_hint, &frame.file, false)?;
            if resolved.is_empty() {
                frames.push(frame);
                continue;
            }
            for (repo, path) in resolved {
                files.insert((repo.clone(), path.clone()));
                if let Some(part) = part_at(store, &repo, &path, frame.line)? {
                    seed_parts.push(part);
                }
                let mut f = frame.clone();
                f.file = place(&repo, &path);
                frames.push(f);
            }
        }
    }
    // A path target seeds every part in every matched file; a bug path seeds its file's parts
    // only when no stack frame identified a part.
    for (repo, path) in &path_files {
        seed_parts.extend(parts_for_file(store, repo, path)?);
    }
    if seed_parts.is_empty()
        && frames.is_empty()
        && let Some((repo, path)) = &bug_path_target
    {
        seed_parts = parts_for_file(store, repo, path)?;
    }
    let mut part_seen: HashSet<String> = HashSet::new();
    seed_parts.retain(|p| part_seen.insert(format!("{}|{}", p.repo, part_key(p))));
    if let Some(fid) = &seed_finding
        && let Some(f) = external_all.iter().find(|f| &f.id == fid)
    {
        files.insert((f.repo.clone(), f.path.clone()));
    }
    if let Some(bug) = &seed_bug {
        for link in bug_links(store, &bug.id)? {
            if (link.kind == "frame" || link.kind == "path") && !link.path.is_empty() {
                files.insert((link.repo, link.path));
            } else if link.kind == "finding" {
                linked_findings.insert(link.target);
            }
        }
    }

    // Findings tied to the files or explicitly linked.
    let codex_open: Vec<&codex::Finding> = codex_all
        .iter()
        .filter(|f| f.waived.is_none())
        .filter(|f| {
            seed_finding.as_deref() == Some(f.id.as_str())
                || files.contains(&(f.repo.clone(), f.path.clone()))
                || linked_findings.contains(&f.id)
        })
        .collect();
    let external_hits: Vec<&ExternalFinding> = external_all
        .iter()
        .filter(|f| {
            seed_finding.as_deref() == Some(f.id.as_str())
                || linked_findings.contains(&f.id)
                || files.contains(&(f.repo.clone(), f.path.clone()))
        })
        .collect();

    // Graph facts for matched parts.
    let mut edges_by_repo: HashMap<String, Vec<Edge>> = HashMap::new();
    let mut parts_facts: Vec<PartFacts> = Vec::new();
    for part in &seed_parts {
        if !edges_by_repo.contains_key(&part.repo) {
            let into: HashSet<String> = seed_parts
                .iter()
                .filter(|p| p.repo == part.repo)
                .map(|p| format!("{}::{}", p.path, p.qname))
                .collect();
            let edges = graph::edges_where(store, &part.repo, |kind, _, to| {
                kind != "imports" && into.contains(to)
            })?;
            edges_by_repo.insert(part.repo.clone(), edges);
        }
        let edges = &edges_by_repo[&part.repo];
        let id = format!("{}::{}", part.path, part.qname);
        let callers = edges
            .iter()
            .filter(|e| e.kind == "calls" && e.to == id)
            .map(|e| (e.from.clone(), e.how.to_string()))
            .collect();
        let tests = edges
            .iter()
            .filter(|e| e.kind == "tests" && e.to == id)
            .map(|e| (e.from.clone(), e.how.to_string()))
            .collect();
        let siblings = dup_siblings(store, part)?;
        parts_facts.push(PartFacts {
            part: part.clone(),
            callers,
            tests,
            siblings,
        });
    }

    // Ledger entries touching the files or linked findings.
    let mut ledger_map: BTreeMap<i64, (String, String, String, String, String, String)> =
        BTreeMap::new();
    for (repo, path) in &files {
        let mut st = store.facts()?.prepare(
            "SELECT id, at, kind, repo, path, finding_id, agent, detail FROM ledger
             WHERE repo=?1 AND (path=?2 OR path LIKE ?2 || '/%' OR path LIKE '%/' || ?2)
             ORDER BY id DESC",
        )?;
        let rows = st.query_map(params![repo, path], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                (
                    r.get::<_, String>(2)?,
                    r.get::<_, String>(3)?,
                    r.get::<_, String>(4)?,
                    r.get::<_, String>(5)?,
                    r.get::<_, String>(6)?,
                    r.get::<_, String>(7)?,
                ),
            ))
        })?;
        for row in rows {
            let (id, row) = row?;
            ledger_map.insert(id, row);
        }
    }
    for fid in &linked_findings {
        let mut st = store.facts()?.prepare(
            "SELECT id, at, kind, repo, path, finding_id, agent, detail FROM ledger
             WHERE finding_id=?1 ORDER BY id DESC",
        )?;
        let rows = st.query_map([fid], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                (
                    r.get::<_, String>(2)?,
                    r.get::<_, String>(3)?,
                    r.get::<_, String>(4)?,
                    r.get::<_, String>(5)?,
                    r.get::<_, String>(6)?,
                    r.get::<_, String>(7)?,
                ),
            ))
        })?;
        for row in rows {
            let (id, row) = row?;
            ledger_map.insert(id, row);
        }
    }

    // Failed proofs for the repos touched.
    let mut repos: BTreeSet<String> = files.iter().map(|(r, _)| r.clone()).collect();
    repos.extend(seed_parts.iter().map(|p| p.repo.clone()));
    if let Some(h) = repo_hint {
        repos.insert(h.to_string());
    }
    let mut failed_proofs: Vec<(String, String, Option<i64>, String)> = Vec::new();
    for repo in &repos {
        let mut st = store.conn.prepare(
            "SELECT command, proof_key, exit_code, repo FROM proofs
             WHERE repo=?1 AND ok=0 ORDER BY at DESC, proof_key",
        )?;
        let rows = st.query_map([repo], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, Option<i64>>(2)?,
                r.get::<_, String>(3)?,
            ))
        })?;
        for row in rows {
            failed_proofs.push(row?);
        }
    }

    // Related bugs sharing a file, finding, part or stack frame.
    let mut related_bugs: Vec<(Bug, Vec<String>)> = Vec::new();
    let mut st = store.facts()?.prepare(
        "SELECT id, title, symptom, repro, stack, status, repo, path, fix_proof, created_at, closed_at, group_id
         FROM bugs ORDER BY created_at DESC, id",
    )?;
    let all_bugs = st
        .query_map([], bug_from_row)?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let part_ids: HashSet<String> = seed_parts.iter().map(part_target).collect();
    for b in &all_bugs {
        if seed_bug.as_ref().is_some_and(|s| s.id == b.id) {
            continue;
        }
        let mut reasons: Vec<String> = Vec::new();
        if files_match(&files, &b.repo, &b.path) {
            reasons.push(format!("shared file {}", place(&b.repo, &b.path)));
        }
        for link in bug_links(store, &b.id)? {
            if link.kind == "finding" {
                if seed_finding.as_deref() == Some(link.target.as_str()) {
                    reasons.push(format!("same finding {}", link.target));
                } else if linked_findings.contains(&link.target) {
                    reasons.push(format!("linked finding {}", link.target));
                }
            }
            if files_match(&files, &link.repo, &link.path) {
                reasons.push(format!("linked path {}", place(&link.repo, &link.path)));
            }
            if link.kind == "part" && part_ids.contains(&link.target) {
                reasons.push(format!("shared part {}", link.target));
            }
        }
        if !b.stack.trim().is_empty() && reasons.is_empty() {
            for frame in parse_stack(&b.stack) {
                let found = resolve_files_for_hint(
                    store,
                    (!b.repo.is_empty()).then_some(b.repo.as_str()),
                    &frame.file,
                )
                .unwrap_or_default();
                if found.iter().any(|(r, p)| files_match(&files, r, p)) {
                    reasons.push("shared stack frame".to_string());
                    break;
                }
            }
        }
        reasons.sort();
        reasons.dedup();
        if !reasons.is_empty() {
            related_bugs.push((b.clone(), reasons));
        }
    }

    // Root-cause groups attached to the seed and related bugs/findings.
    let mut groups: BTreeMap<String, (RootCauseGroup, Vec<String>)> = BTreeMap::new();
    if let Some(bug) = &seed_bug {
        add_groups_for(
            store,
            &mut groups,
            "bug",
            &bug.id,
            &format!("bug {}", bug.id),
        )?;
    }
    if let Some(fid) = &seed_finding {
        add_groups_for(
            store,
            &mut groups,
            "finding",
            fid,
            &format!("finding {fid}"),
        )?;
    }
    for (b, _) in &related_bugs {
        add_groups_for(store, &mut groups, "bug", &b.id, &format!("bug {}", b.id))?;
    }

    // Deterministic grouping suggestions from explicit shared parts/findings.
    let mut evidence_bugs: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let mut bug_group_sets: HashMap<String, HashSet<String>> = HashMap::new();
    for b in &all_bugs {
        let mut bug_groups: HashSet<String> = HashSet::new();
        for g in groups_for_target(store, "bug", &b.id)? {
            bug_groups.insert(g.id.clone());
        }
        if !b.group_id.is_empty() {
            bug_groups.insert(b.group_id.clone());
        }
        for link in bug_links(store, &b.id)? {
            if link.kind == "finding" {
                evidence_bugs
                    .entry(format!("finding:{}", link.target))
                    .or_default()
                    .push(b.id.clone());
            } else if link.kind == "part" {
                evidence_bugs
                    .entry(format!("part:{}", link.target))
                    .or_default()
                    .push(b.id.clone());
            }
        }
        bug_group_sets.insert(b.id.clone(), bug_groups);
    }
    let mut relevant_evidence: BTreeSet<String> = BTreeSet::new();
    if let Some(bug) = &seed_bug {
        for link in bug_links(store, &bug.id)? {
            if link.kind == "finding" {
                relevant_evidence.insert(format!("finding:{}", link.target));
            } else if link.kind == "part" {
                relevant_evidence.insert(format!("part:{}", link.target));
            }
        }
    }
    if let Some(fid) = &seed_finding {
        relevant_evidence.insert(format!("finding:{fid}"));
    }
    for part in &seed_parts {
        relevant_evidence.insert(format!("part:{}", part_target(part)));
    }
    for (b, reasons) in &related_bugs {
        for link in bug_links(store, &b.id)? {
            if link.kind == "finding" {
                relevant_evidence.insert(format!("finding:{}", link.target));
            } else if link.kind == "part" {
                relevant_evidence.insert(format!("part:{}", link.target));
            }
        }
        for r in reasons {
            if let Some(part) = r.strip_prefix("shared part ") {
                relevant_evidence.insert(format!("part:{part}"));
            }
            if let Some(fid) = r.strip_prefix("same finding ") {
                relevant_evidence.insert(format!("finding:{fid}"));
            }
        }
    }
    let mut suggestions: Vec<String> = Vec::new();
    let mut seen_suggestions: HashSet<String> = HashSet::new();
    for key in &relevant_evidence {
        let Some(bugs) = evidence_bugs.get(key) else {
            continue;
        };
        let mut bug_list: Vec<String> = bugs.clone();
        bug_list.sort();
        bug_list.dedup();
        if bug_list.len() < 2 {
            continue;
        }
        let shared_group = bug_list.iter().all(|id| {
            bug_group_sets.get(id).is_some_and(|set| {
                set.iter().any(|g| {
                    bug_list
                        .iter()
                        .all(|other| bug_group_sets.get(other).is_some_and(|os| os.contains(g)))
                })
            })
        });
        if shared_group {
            continue;
        }
        let (kind, target) = key.split_once(':').unwrap_or(("", key.as_str()));
        if kind != "part" && kind != "finding" {
            continue;
        }
        if kind == "finding"
            && !external_all.iter().any(|f| f.id == target)
            && !codex_all.iter().any(|f| f.id == target)
        {
            continue;
        }
        let label = if kind == "part" {
            format!("shared part {target}")
        } else {
            format!("findings {target}")
        };
        let mut cmd = format!("brickyard group create {}", shell_quote(&label));
        if kind == "finding" {
            cmd.push_str(&format!(" --finding {}", shell_quote(target)));
        }
        for id in &bug_list {
            cmd.push_str(&format!(" --bug {}", shell_quote(id)));
        }
        if !seen_suggestions.insert(cmd.clone()) {
            continue;
        }
        suggestions.push(format!("{cmd}  (evidence: {})", key.replace(':', " ")));
    }

    // Regression gaps: no test edge reaches the part.
    let mut regression_gaps: Vec<String> = Vec::new();
    for pf in &parts_facts {
        if pf.tests.is_empty() {
            let p = &pf.part;
            regression_gaps.push(format!(
                "{} {}-{} {}",
                place(&p.repo, &p.path),
                p.start_line,
                p.end_line,
                p.qname
            ));
        }
    }

    // Failing tests touching the target files, parts or test edges.
    let test_from_ids: HashSet<String> = parts_facts
        .iter()
        .flat_map(|pf| pf.tests.iter().map(|(from, _)| from.clone()))
        .collect();
    let mut failing_tests: Vec<(String, String, String, String, i64, String, String)> = Vec::new();
    let mut seen_failures: HashSet<String> = HashSet::new();
    let mut st = store.facts()?.prepare(
        "SELECT id, repo, name, path, line, reason, message FROM test_failures
         ORDER BY repo, path, name, id",
    )?;
    let failure_rows = st.query_map([], |r| {
        Ok((
            r.get::<_, String>(0)?,
            r.get::<_, String>(1)?,
            r.get::<_, String>(2)?,
            r.get::<_, String>(3)?,
            r.get::<_, i64>(4)?,
            r.get::<_, String>(5)?,
            r.get::<_, String>(6)?,
        ))
    })?;
    for row in failure_rows {
        let (id, repo, name, path, line, reason, message) = row?;
        let mut why = String::new();
        if !path.is_empty() && files.iter().any(|(_, p)| path_matches(&path, p)) {
            why = format!("touches {path}");
        }
        if why.is_empty() && line > 0 {
            for pf in &parts_facts {
                if path_matches(&path, &pf.part.path)
                    && line >= pf.part.start_line
                    && line <= pf.part.end_line
                {
                    why = format!("inside {}", pf.part.qname);
                    break;
                }
            }
        }
        if why.is_empty() && !message.is_empty() {
            for frame in parse_stack(&message) {
                let hint = (!repo.is_empty()).then_some(repo.as_str());
                let found = resolve_files_for_hint(store, hint, &frame.file).unwrap_or_default();
                if found.iter().any(|(r, p)| files_match(&files, r, p)) {
                    why = format!("stack frame {}:{}", frame.file, frame.line);
                    break;
                }
            }
        }
        if why.is_empty() && !name.is_empty() {
            let leaf = name.rsplit("::").next().unwrap_or(&name);
            if test_from_ids
                .iter()
                .any(|from| from == &name || from.rsplit("::").next().is_some_and(|f| f == leaf))
            {
                why = "matches a test edge".to_string();
            }
        }
        if !why.is_empty() && seen_failures.insert(id) {
            failing_tests.push((repo, name, path, reason, line, message, why));
        }
    }

    // Coverage facts and gaps for the matched parts.
    let mut coverage_notes: Vec<String> = Vec::new();
    let mut coverage_gaps: Vec<String> = Vec::new();
    for pf in &parts_facts {
        let p = &pf.part;
        let rows = coverage_for_path(store, &p.repo, &p.path)?;
        if rows.is_empty() {
            continue;
        }
        let in_part: Vec<(i64, i64)> = rows
            .iter()
            .filter(|(line, _)| *line >= p.start_line && *line <= p.end_line)
            .copied()
            .collect();
        if in_part.is_empty() {
            coverage_notes.push(format!(
                "{} {} has no coverage rows for lines {}-{}",
                place(&p.repo, &p.path),
                p.qname,
                p.start_line,
                p.end_line
            ));
            continue;
        }
        let covered = in_part.iter().filter(|(_, hits)| *hits > 0).count();
        coverage_notes.push(format!(
            "{} {} {}/{} lines covered",
            place(&p.repo, &p.path),
            p.qname,
            covered,
            in_part.len()
        ));
        let mut gap_lines: Vec<i64> = in_part
            .iter()
            .filter(|(_, hits)| *hits <= 0)
            .map(|(line, _)| *line)
            .collect();
        gap_lines.sort();
        gap_lines.dedup();
        if !gap_lines.is_empty() {
            let list = gap_lines
                .iter()
                .map(i64::to_string)
                .collect::<Vec<_>>()
                .join(",");
            coverage_gaps.push(format!(
                "{} {} uncovered lines: {list}",
                place(&p.repo, &p.path),
                p.qname
            ));
        }
    }

    // Churn and co-change facts from the local git history cache.
    let touched: Vec<(String, String)> = {
        let mut list: Vec<(String, String)> = files.iter().cloned().collect();
        for p in &seed_parts {
            list.push((p.repo.clone(), p.path.clone()));
        }
        if let Some(b) = &seed_bug
            && (!b.repo.is_empty() || !b.path.is_empty())
        {
            list.push((b.repo.clone(), b.path.clone()));
        }
        if let Some(fid) = &seed_finding
            && let Some(f) = external_all.iter().find(|f| &f.id == fid)
        {
            list.push((f.repo.clone(), f.path.clone()));
        }
        list.sort();
        list.dedup();
        list
    };
    let mut churn: Vec<(String, String, i64, i64)> = Vec::new();
    {
        let mut st = store.conn.prepare(
            "SELECT repo, path, commits, last_at FROM file_history ORDER BY commits DESC, path",
        )?;
        let rows = st.query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, i64>(2)?,
                r.get::<_, i64>(3)?,
            ))
        })?;
        let mut seen: HashSet<(String, String)> = HashSet::new();
        for row in rows {
            let (repo, path, commits, last_at) = row?;
            if touched
                .iter()
                .any(|(_, p)| path_matches(&path, p) && !p.is_empty())
                && seen.insert((repo.clone(), path.clone()))
            {
                churn.push((repo, path, commits, last_at));
            }
        }
    }
    let mut cochange: Vec<(String, String, String, i64)> = Vec::new();
    {
        let mut st = store.conn.prepare(
            "SELECT repo, path_a, path_b, commits FROM file_cochange
             ORDER BY commits DESC, path_a, path_b",
        )?;
        let rows = st.query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, i64>(3)?,
            ))
        })?;
        let mut seen: HashSet<(String, String, String)> = HashSet::new();
        for row in rows {
            let (repo, a, b, commits) = row?;
            let hit = touched
                .iter()
                .any(|(_, p)| !p.is_empty() && (path_matches(&a, p) || path_matches(&b, p)));
            if hit && seen.insert((repo.clone(), a.clone(), b.clone())) {
                cochange.push((repo, a, b, commits));
            }
        }
    }

    // Render.
    let _ = writeln!(out, "correlate {seed_desc}");
    if let Some(bug) = &seed_bug {
        if !bug.symptom.is_empty() {
            let _ = writeln!(out, "  symptom: {}", bug.symptom);
        }
        if !bug.repro.is_empty() {
            let _ = writeln!(out, "  repro: {}", bug.repro);
        }
        if !bug.fix_proof.is_empty() {
            let _ = writeln!(out, "  fix proof: {}", bug.fix_proof);
        }
    }
    if !frames.is_empty() {
        out.push_str("  frames:\n");
        for frame in &frames {
            let _ = writeln!(out, "    {}:{}", frame.file, frame.line);
        }
    }
    if path_target && files.len() > 1 {
        let _ = writeln!(out, "  files matched: {}", files.len());
    }
    if !parts_facts.is_empty() {
        out.push_str("  parts:\n");
        for pf in &parts_facts {
            let p = &pf.part;
            let _ = writeln!(
                out,
                "    {} {}-{} {} {}",
                place(&p.repo, &p.path),
                p.start_line,
                p.end_line,
                p.kind,
                p.qname
            );
            if !pf.callers.is_empty() {
                let list = pf
                    .callers
                    .iter()
                    .map(|(from, how)| format!("{from} [{how}]"))
                    .collect::<Vec<_>>()
                    .join(", ");
                let _ = writeln!(out, "      callers: {list}");
            }
            if !pf.tests.is_empty() {
                let list = pf
                    .tests
                    .iter()
                    .map(|(from, how)| format!("{from} [{how}]"))
                    .collect::<Vec<_>>()
                    .join(", ");
                let _ = writeln!(out, "      tests: {list}");
            }
            if !pf.siblings.is_empty() {
                let list = pf
                    .siblings
                    .iter()
                    .map(|s| {
                        format!(
                            "{}:{}-{} {}",
                            place(&s.repo, &s.path),
                            s.start_line,
                            s.end_line,
                            s.qname
                        )
                    })
                    .collect::<Vec<_>>()
                    .join(", ");
                let _ = writeln!(
                    out,
                    "      duplicate-shape siblings ({}): {list}",
                    pf.siblings.len()
                );
            }
        }
    }
    if !codex_open.is_empty() {
        out.push_str("  codex findings:\n");
        for f in &codex_open {
            let _ = writeln!(
                out,
                "    {} [{}] {} {}: {} — {}",
                f.id,
                f.severity.name(),
                f.rule,
                f.place,
                f.message,
                f.facts
            );
        }
    }
    if !external_hits.is_empty() {
        out.push_str("  imported findings:\n");
        for f in &external_hits {
            let detail = if !f.detail.is_empty() {
                format!(" — {}", f.detail)
            } else {
                String::new()
            };
            let _ = writeln!(
                out,
                "    {} [{}] {}:{} {} {} {}",
                f.id,
                f.level,
                place(&f.repo, &f.path),
                f.line,
                f.source,
                f.rule,
                format!("{}{}", f.message, detail).trim()
            );
        }
    }
    if !ledger_map.is_empty() {
        out.push_str("  recent ledger:\n");
        for (_, (kind, repo, path, fid, _agent, detail)) in ledger_map.iter().rev() {
            let where_ = if path.is_empty() {
                repo.clone()
            } else {
                place(repo, path)
            };
            let _ = writeln!(out, "    {kind} {where_} {fid} {detail}");
        }
    }
    if !failed_proofs.is_empty() {
        out.push_str("  failed proofs:\n");
        for (command, key, exit, repo) in &failed_proofs {
            let exit = exit.map_or_else(|| "?".to_string(), |e| e.to_string());
            let prefix = if repo.is_empty() {
                String::new()
            } else {
                format!("{repo}: ")
            };
            let _ = writeln!(out, "    {prefix}{command} (exit {exit}, key {key})");
        }
    }
    if !regression_gaps.is_empty() {
        out.push_str("  regression gaps:\n");
        for gap in &regression_gaps {
            let _ = writeln!(out, "    no test edge reaches {gap}");
        }
    }
    if !failing_tests.is_empty() {
        out.push_str("  failing tests:\n");
        for (repo, name, path, reason, line, message, why) in &failing_tests {
            let where_ = if path.is_empty() {
                repo.clone()
            } else {
                format!("{}:{}", place(repo, path), line)
            };
            let msg = if message.is_empty() {
                String::new()
            } else {
                format!(" — {}", message.lines().next().unwrap_or(""))
            };
            let _ = writeln!(out, "    {name} [{reason}] {where_} ({why}){msg}");
        }
    }
    if !coverage_notes.is_empty() || !coverage_gaps.is_empty() {
        if !coverage_notes.is_empty() {
            out.push_str("  coverage:\n");
            for note in &coverage_notes {
                let _ = writeln!(out, "    {note}");
            }
        }
        if !coverage_gaps.is_empty() {
            out.push_str("  coverage gaps:\n");
            for gap in &coverage_gaps {
                let _ = writeln!(out, "    {gap}");
            }
        }
    }
    if !churn.is_empty() {
        out.push_str("  history:\n");
        for (repo, path, commits, last_at) in &churn {
            let _ = writeln!(
                out,
                "    {}: {commits} commit(s), last {}",
                place(repo, path),
                last_at
            );
        }
    }
    if !cochange.is_empty() {
        out.push_str("  co-change:\n");
        for (repo, a, b, commits) in &cochange {
            let _ = writeln!(
                out,
                "    {} + {}: {commits} commit(s) (repo {})",
                place(repo, a),
                b,
                if repo.is_empty() { "(root)" } else { repo }
            );
        }
    }
    if !groups.is_empty() {
        out.push_str("  root-cause groups:\n");
        for (g, labels) in groups.values() {
            let proof = if g.proof.is_empty() {
                String::new()
            } else {
                format!(" proof={}", g.proof)
            };
            let _ = writeln!(
                out,
                "    {} [{}] {}{proof} (for {})",
                g.id,
                g.status,
                g.title,
                labels.join(", ")
            );
        }
    }
    if !suggestions.is_empty() {
        out.push_str("  grouping suggestions:\n");
        for s in &suggestions {
            let _ = writeln!(out, "    suggest: {s}");
        }
    }
    if !related_bugs.is_empty() {
        out.push_str("  related bugs:\n");
        for (b, reasons) in &related_bugs {
            let _ = writeln!(
                out,
                "    {} [{}] {} — {}",
                b.id,
                b.status,
                b.title,
                reasons.join("; ")
            );
        }
    }
    let evidence_count = files.len()
        + frames.len()
        + parts_facts.len()
        + codex_open.len()
        + external_hits.len()
        + ledger_map.len()
        + failed_proofs.len()
        + related_bugs.len()
        + groups.len()
        + suggestions.len()
        + failing_tests.len()
        + coverage_notes.len()
        + coverage_gaps.len()
        + churn.len()
        + cochange.len();
    if evidence_count == 0 {
        out.push_str(
            "  no stored evidence matches yet; add files, findings or a successful proof\n",
        );
    }
    Ok(out)
}
