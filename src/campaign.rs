//! Rewrite campaigns: deterministic mechanical plans across trees with per-tree transactions,
//! rollback on conflict/proof failure, proof-backed labels and honest `unproven` status.

use crate::store::Store;
use anyhow::{Context, Result, anyhow, bail};
use rusqlite::{OptionalExtension, params};
use serde_json::json;
use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

fn now_millis() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as i64)
}

#[derive(Debug, Clone, Default)]
pub struct Item {
    pub idx: i64,
    pub repo: String,
    pub path: String,
    pub at: String,
    pub op: String,
    pub new_name: String,
    pub detail: String,
    pub proof_required: bool,
    pub tests: i64,
    pub status: String,
}

#[derive(Debug, Clone)]
pub struct Campaign {
    pub id: String,
    pub name: String,
    pub status: String,
    pub detail: String,
    pub proof_cmd: String,
    pub items: Vec<Item>,
}

pub enum PlanMode {
    Rename { old: String, new: String },
    Rule { rule: String },
}

fn root_of<'a>(store: &'a Store, repo: &str) -> Result<&'a crate::store::Root> {
    if repo.is_empty() {
        return store
            .roots
            .first()
            .ok_or_else(|| anyhow!("store has no roots"));
    }
    store
        .roots
        .iter()
        .find(|r| r.name == repo)
        .ok_or_else(|| anyhow!("unknown repo {repo:?}"))
}

fn scope_matches(store: &Store, target: Option<&str>, repo: &str, path: &str) -> bool {
    let Some(t) = target.map(str::trim).filter(|s| !s.is_empty()) else {
        return true;
    };
    if let Some((head, tail)) = t.split_once(':')
        && store
            .roots
            .iter()
            .any(|r| !r.name.is_empty() && r.name == head)
    {
        if head != repo {
            return false;
        }
        let p = tail.trim_matches('/');
        return p.is_empty() || path == p || path.starts_with(&format!("{p}/"));
    }
    if store
        .roots
        .iter()
        .any(|r| !r.name.is_empty() && r.name == t)
    {
        return repo == t;
    }
    let p = t.trim_matches('/');
    path == p || path.starts_with(&format!("{p}/"))
}

fn place(repo: &str, path: &str, start: i64, end: i64) -> String {
    if repo.is_empty() {
        format!("{path}:{start}-{end}")
    } else {
        format!("{repo}:{path}:{start}-{end}")
    }
}

fn at_addr(repo: &str, path: &str, line: i64) -> String {
    if repo.is_empty() {
        format!("{path}:{line}")
    } else {
        format!("{repo}:{path}:{line}")
    }
}

fn edge_count(edges: &[crate::graph::Edge], kind: &str, repo_path: &str, qname: &str) -> i64 {
    let anchor = format!("{repo_path}::{qname}");
    edges
        .iter()
        .filter(|e| e.kind == kind && e.to == anchor)
        .count() as i64
}

fn insert_campaign(
    store: &Store,
    name: &str,
    status: &str,
    detail: &str,
    proof_cmd: &str,
    plan: serde_json::Value,
    items: &[Item],
) -> Result<()> {
    let now = now_millis();
    let plan_json = serde_json::to_string(&plan)?;
    store.in_one_commit(|| {
        store
            .facts()?
            .execute("DELETE FROM campaign_items WHERE campaign_id=?1", [name])?;
        store.facts()?.execute(
            "INSERT INTO campaigns(id, name, status, plan_json, detail, proof_cmd, at, updated_at)
             VALUES(?1,?2,?3,?4,?5,?6,?7,?7)
             ON CONFLICT(id) DO UPDATE SET name=excluded.name, status=excluded.status,
               plan_json=excluded.plan_json, detail=excluded.detail, proof_cmd=excluded.proof_cmd,
               updated_at=excluded.updated_at",
            params![name, name, status, plan_json, detail, proof_cmd, now],
        )?;
        for it in items {
            store.facts()?.execute(
                "INSERT INTO campaign_items(campaign_id, idx, repo, path, at, op, new_name, detail,
                   proof_required, tests, status) VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11)",
                params![
                    name,
                    it.idx,
                    it.repo,
                    it.path,
                    it.at,
                    it.op,
                    it.new_name,
                    it.detail,
                    if it.proof_required { 1 } else { 0 },
                    it.tests,
                    it.status
                ],
            )?;
        }
        Ok(())
    })?;
    Ok(())
}

fn load_campaign(store: &Store, name: &str) -> Result<Campaign> {
    let row: Option<(String, String, String, String, String)> = store
        .facts()?
        .query_row(
            "SELECT id, status, detail, proof_cmd, name FROM campaigns WHERE id=?1",
            [name],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
        )
        .optional()?;
    let Some((id, status, detail, proof_cmd, cname)) = row else {
        bail!("no campaign {name:?}; run brickyard campaign plan");
    };
    let mut st = store.facts()?.prepare(
        "SELECT idx, repo, path, at, op, new_name, detail, proof_required, tests, status
         FROM campaign_items WHERE campaign_id=?1 ORDER BY idx",
    )?;
    let items = st
        .query_map([name], |r| {
            Ok(Item {
                idx: r.get(0)?,
                repo: r.get(1)?,
                path: r.get(2)?,
                at: r.get(3)?,
                op: r.get(4)?,
                new_name: r.get(5)?,
                detail: r.get(6)?,
                proof_required: r.get::<_, i64>(7)? != 0,
                tests: r.get(8)?,
                status: r.get(9)?,
            })
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(Campaign {
        id,
        name: cname,
        status,
        detail,
        proof_cmd,
        items,
    })
}

fn update_item(store: &Store, campaign: &str, idx: i64, status: &str, detail: &str) -> Result<()> {
    store.facts()?.execute(
        "UPDATE campaign_items SET status=?1, detail=?2 WHERE campaign_id=?3 AND idx=?4",
        params![status, detail, campaign, idx],
    )?;
    Ok(())
}

fn recompute_status(store: &Store, campaign: &str) -> Result<(String, String)> {
    let c = load_campaign(store, campaign)?;
    let count = |s: &str| c.items.iter().filter(|i| i.status == s).count();
    let status = if count("conflict") > 0 {
        "conflict"
    } else if count("unproven") > 0 {
        "unproven"
    } else if count("planned") > 0 {
        "planned"
    } else if count("proven") > 0 && count("applied") == 0 {
        "proven"
    } else if count("applied") > 0 || count("proven") > 0 {
        "applied"
    } else {
        "planned"
    };
    let detail = format!(
        "{} item(s): {} planned, {} applied, {} proven, {} unproven, {} conflict",
        c.items.len(),
        count("planned"),
        count("applied"),
        count("proven"),
        count("unproven"),
        count("conflict")
    );
    store.facts()?.execute(
        "UPDATE campaigns SET status=?1, detail=?2, updated_at=?3 WHERE id=?4",
        params![status, detail, now_millis(), campaign],
    )?;
    Ok((status.to_string(), detail))
}

fn render_campaign(store: &Store, name: &str) -> Result<String> {
    let c = load_campaign(store, name)?;
    let mut out = format!("campaign {} [{}]: {}\n", c.name, c.status, c.detail);
    if !c.proof_cmd.is_empty() {
        let _ = writeln!(out, "  proof: {}", c.proof_cmd);
    }
    for it in &c.items {
        let repo = if it.repo.is_empty() {
            "(root)"
        } else {
            &it.repo
        };
        let target = if it.new_name.is_empty() {
            String::new()
        } else {
            format!(" -> {}", it.new_name)
        };
        let _ = writeln!(
            out,
            "  [{}] {} {}:{} at {}{target} — {}",
            it.status, it.op, repo, it.path, it.at, it.detail
        );
    }
    Ok(out)
}

/// Plan a mechanical campaign. `Rename` renames each matching part across trees; `Rule` supports
/// `reuse.duplicate-shape` by planning deletion of non-canonical copies with no callers.
pub fn plan(
    store: &Store,
    name: &str,
    target: Option<&str>,
    mode: PlanMode,
    proof_cmd: Option<&str>,
) -> Result<String> {
    let name = name.trim();
    if name.is_empty() {
        bail!("campaign needs a name");
    }
    let proof_cmd = proof_cmd.unwrap_or("").trim();
    let mut items: Vec<Item> = Vec::new();
    let (plan_json, conflict_seen);
    match mode {
        PlanMode::Rename { old, new } => {
            let old = old.trim();
            let new = new.trim();
            if old.is_empty() || new.is_empty() {
                bail!("rename campaign needs OLD=NEW with both names non-empty");
            }
            if new.chars().next().is_some_and(|c| c.is_ascii_digit())
                || !new
                    .chars()
                    .all(|c| c.is_alphanumeric() || c == '_' || c == '$')
            {
                bail!("invalid identifier {new:?}");
            }
            let mut st = store.conn.prepare(
                "SELECT f.repo, f.path, p.start_line, p.qname, p.name, p.start_byte, p.end_byte
                 FROM parts p JOIN files f ON f.id=p.file_id
                 WHERE p.name=?1 ORDER BY f.repo, f.path, p.start_line",
            )?;
            let rows = st.query_map([old], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, i64>(2)?,
                    r.get::<_, String>(3)?,
                    r.get::<_, String>(4)?,
                    r.get::<_, i64>(5)?,
                    r.get::<_, i64>(6)?,
                ))
            })?;
            let mut seen_targets: BTreeSet<(String, String, String)> = BTreeSet::new();
            for row in rows {
                let (repo, path, line, qname, pname, sb, eb) = row?;
                if !scope_matches(store, target, &repo, &path) {
                    continue;
                }
                let new_qname = match qname.strip_suffix(&pname) {
                    Some(prefix) => format!("{prefix}{new}"),
                    None => new.to_string(),
                };
                let collision: i64 = store.conn.query_row(
                    "SELECT count(*) FROM parts p JOIN files f ON f.id=p.file_id
                     WHERE f.repo=?1 AND f.path=?2 AND p.qname=?3
                       AND NOT (p.start_byte=?4 AND p.end_byte=?5)",
                    params![repo, path, new_qname, sb, eb],
                    |r| r.get(0),
                )?;
                let mut status = "planned".to_string();
                let mut detail = format!("rename {pname} -> {new}");
                if collision > 0 {
                    status = "conflict".to_string();
                    detail = format!("conflict: {new_qname} already exists in {path}");
                } else if !seen_targets.insert((repo.clone(), path.clone(), new_qname.clone())) {
                    status = "conflict".to_string();
                    detail = format!("conflict: another item targets {new_qname} in this file");
                }
                items.push(Item {
                    idx: items.len() as i64,
                    repo: repo.clone(),
                    path: path.clone(),
                    at: at_addr(&repo, &path, line),
                    op: "rename".to_string(),
                    new_name: new.to_string(),
                    detail,
                    proof_required: false,
                    tests: 0,
                    status,
                });
            }
            plan_json = json!({"kind":"rename","old":old,"new":new,"target":target});
            conflict_seen = items.iter().any(|i| i.status == "conflict");
        }
        PlanMode::Rule { rule } => {
            match rule.as_str() {
                "reuse.duplicate-shape" => {}
                other => bail!(
                    "no mechanical rewrite for rule {other:?}; use reuse.duplicate-shape or rename"
                ),
            }
            type Member = (String, String, i64, i64, String, String);
            let mut groups: BTreeMap<String, Vec<Member>> = BTreeMap::new();
            let mut st = store.conn.prepare(
                "SELECT p.shash, f.repo, f.path, p.start_line, p.end_line, p.qname, p.name
                 FROM parts p JOIN files f ON f.id=p.file_id
                 WHERE p.shash IN (SELECT shash FROM parts GROUP BY shash HAVING count(*) > 1)
                 ORDER BY p.shash, f.repo, f.path, p.start_line",
            )?;
            let rows = st.query_map([], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, i64>(3)?,
                    r.get::<_, i64>(4)?,
                    r.get::<_, String>(5)?,
                    r.get::<_, String>(6)?,
                ))
            })?;
            for row in rows {
                let (shash, repo, path, sl, el, qname, pname) = row?;
                groups
                    .entry(shash)
                    .or_default()
                    .push((repo, path, sl, el, qname, pname));
            }
            for (_shash, members) in groups {
                let Some(canonical) = members.first().cloned() else {
                    continue;
                };
                let canon_place = place(&canonical.0, &canonical.1, canonical.2, canonical.3);
                for (repo, path, sl, _el, qname, pname) in members.iter().skip(1) {
                    if !scope_matches(store, target, repo, path) {
                        continue;
                    }
                    let anchor = format!("{path}::{qname}");
                    let edges = crate::graph::edges_where(store, repo, |kind, _, to| {
                        kind != "imports" && to == anchor
                    })?;
                    let callers: i64 = edges
                        .iter()
                        .filter(|e| {
                            if e.kind != "calls" || e.to != anchor {
                                return false;
                            }
                            let (from_path, from_q) =
                                e.from.split_once("::").unwrap_or((e.from.as_str(), ""));
                            !crate::graph::is_test(from_path, from_q, "")
                        })
                        .count() as i64;
                    let tests = edge_count(&edges, "tests", path, qname);
                    let (status, detail) = if callers > 0 {
                        (
                            "conflict".to_string(),
                            format!(
                                "conflict: {callers} caller(s) still reference duplicate of {canon_place}"
                            ),
                        )
                    } else {
                        (
                            "planned".to_string(),
                            format!("duplicate of {canon_place}; proof required; tests {tests}"),
                        )
                    };
                    items.push(Item {
                        idx: items.len() as i64,
                        repo: repo.clone(),
                        path: path.clone(),
                        at: at_addr(repo, path, *sl),
                        op: "delete".to_string(),
                        new_name: String::new(),
                        detail: format!("{detail} ({pname})"),
                        proof_required: true,
                        tests,
                        status,
                    });
                }
            }
            plan_json = json!({"kind":"rule","rule":rule,"target":target});
            conflict_seen = items.iter().any(|i| i.status == "conflict");
        }
    }
    let status = if conflict_seen { "conflict" } else { "planned" };
    let detail = format!("{} item(s) planned", items.len());
    insert_campaign(store, name, status, &detail, proof_cmd, plan_json, &items)?;
    recompute_status(store, name)?;
    crate::coord::record(
        store,
        "campaign",
        "",
        "",
        "",
        "",
        &format!("plan {name}: {} item(s)", items.len()),
    )?;
    render_campaign(store, name)
}

fn snapshot_tree(store: &Store, repo: &str) -> Result<Vec<(PathBuf, Option<Vec<u8>>)>> {
    let root = root_of(store, repo)?;
    let mut st = store
        .conn
        .prepare("SELECT path FROM files WHERE repo=?1 ORDER BY path")?;
    let paths = st
        .query_map([repo], |r| r.get::<_, String>(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let mut out = Vec::new();
    for rel in paths {
        crate::change::check_root(root, &rel)?;
        let abs = root.path.join(&rel);
        crate::change::ensure_inside(&root.path, &abs)?;
        let bytes = match std::fs::read(&abs) {
            Ok(bytes) => Some(bytes),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
            Err(e) => return Err(e).with_context(|| format!("read {}", abs.display())),
        };
        out.push((abs, bytes));
    }
    Ok(out)
}

fn restore_tree(
    store: &mut Store,
    repo: &str,
    snapshot: &[(PathBuf, Option<Vec<u8>>)],
) -> Result<()> {
    let root = root_of(store, repo)?;
    for (abs, _) in snapshot {
        crate::change::ensure_inside(&root.path, abs)?;
    }
    for (abs, bytes) in snapshot {
        match bytes {
            Some(b) => {
                if let Some(parent) = abs.parent() {
                    std::fs::create_dir_all(parent)?;
                }
                std::fs::write(abs, b)?;
            }
            None => {
                if abs.exists() {
                    std::fs::remove_file(abs)?;
                }
            }
        }
    }
    store.refresh()?;
    Ok(())
}

fn item_pending(it: &Item) -> bool {
    it.status == "planned" || (it.status == "unproven" && !it.detail.starts_with("applied"))
}

fn first_line(s: &str) -> &str {
    s.lines().next().unwrap_or("").trim()
}

/// Apply pending campaign items. Each tree is one transaction: a refusal or failing proof restores
/// that tree's files while other trees keep their results. Behavior-changing items without a test
/// path or proof command are blocked as `unproven` unless `allow_unproven` is set.
pub fn apply(
    store: &mut Store,
    name: &str,
    allow_unproven: bool,
    dry_run: bool,
    dir: Option<&str>,
    standing: Option<&Path>,
) -> Result<(String, bool)> {
    let campaign = load_campaign(store, name)?;
    if campaign.status == "paused" {
        return Ok((
            format!("campaign {name} is paused; run campaign resume {name}\n"),
            false,
        ));
    }
    let pending: Vec<Item> = campaign
        .items
        .iter()
        .filter(|i| item_pending(i) && i.status != "conflict")
        .cloned()
        .collect();
    if pending.is_empty() {
        return Ok((
            render_campaign(store, name)?,
            campaign.status == "applied" || campaign.status == "proven",
        ));
    }
    let mut by_repo: BTreeMap<String, Vec<Item>> = BTreeMap::new();
    for it in pending {
        by_repo.entry(it.repo.clone()).or_default().push(it);
    }
    let mut out = String::new();
    let mut ok = true;
    let proof_cmd = campaign.proof_cmd.clone();
    for (repo, items) in by_repo {
        // Each tree is written in the caller's own checkout of it, or not at all. `dir` speaks only for its repo.
        let listed = root_of(store, &repo)?.path.clone();
        let theirs = dir.filter(|d| crate::worktree::same_repo(&listed, Path::new(d)));
        let aimed = crate::worktree::tree_for(store, &repo, theirs, None, standing).and_then(
            |(tree, caller)| {
                let root = root_of(store, &tree)?.path.clone();
                caller.may_write(&root)?;
                Ok((tree, root))
            },
        );
        let (tree, root) = match aimed {
            Ok(aimed) => aimed,
            Err(why) => {
                let shown = if repo.is_empty() { "(root)" } else { &repo };
                let _ = writeln!(out, "tree {shown}: refused: {why:#}");
                ok = false;
                continue;
            }
        };
        let at_dir = root
            .canonicalize()
            .ok()
            .map(|p| p.to_string_lossy().into_owned());
        if dry_run {
            let mut lines = String::new();
            let _ = writeln!(
                lines,
                "tree {}",
                if repo.is_empty() { "(root)" } else { &repo }
            );
            let mut all_ok = true;
            for it in &items {
                if it.proof_required && it.tests == 0 && proof_cmd.is_empty() && !allow_unproven {
                    let _ = writeln!(
                        lines,
                        "  [would block] {} {}: {} — no tests reach part and no proof command",
                        it.op, it.path, it.at
                    );
                    all_ok = false;
                    continue;
                }
                let (res, applied) = run_item(store, name, it, &tree, at_dir.as_deref(), true)?;
                let _ = writeln!(
                    lines,
                    "  [would {}] {} {} -> {}",
                    if applied { "apply" } else { "refuse" },
                    it.op,
                    it.at,
                    first_line(&res)
                );
                if !applied {
                    all_ok = false;
                }
            }
            out.push_str(&lines);
            if !all_ok {
                ok = false;
            }
            continue;
        }
        let snapshot = snapshot_tree(store, &tree)?;
        let mut applied_idx: Vec<i64> = Vec::new();
        let mut failed = false;
        for it in &items {
            if it.proof_required && it.tests == 0 && proof_cmd.is_empty() && !allow_unproven {
                update_item(
                    store,
                    name,
                    it.idx,
                    "unproven",
                    &format!(
                        "blocked: no tests reach part and no proof command; {}",
                        it.detail
                    ),
                )?;
                ok = false;
                continue;
            }
            match run_item(store, name, it, &tree, at_dir.as_deref(), false) {
                Ok((res, true)) => {
                    applied_idx.push(it.idx);
                    let _ = writeln!(
                        out,
                        "  tree {}: {}",
                        if repo.is_empty() { "(root)" } else { &repo },
                        first_line(&res)
                    );
                }
                Ok((res, false)) => {
                    let reason = first_line(&res);
                    if !applied_idx.is_empty() {
                        restore_tree(store, &tree, &snapshot)?;
                        for idx in &applied_idx {
                            update_item(
                                store,
                                name,
                                *idx,
                                "planned",
                                "rolled back after refusal in tree",
                            )?;
                        }
                    }
                    update_item(store, name, it.idx, "conflict", reason)?;
                    failed = true;
                    ok = false;
                    break;
                }
                Err(err) => {
                    // An error can happen after a file was written (e.g. refresh failure), so restore
                    // the snapshot even when no earlier item was recorded as applied.
                    restore_tree(store, &tree, &snapshot)?;
                    for idx in &applied_idx {
                        update_item(
                            store,
                            name,
                            *idx,
                            "planned",
                            "rolled back after error in tree",
                        )?;
                    }
                    update_item(store, name, it.idx, "conflict", &format!("error: {err}"))?;
                    failed = true;
                    ok = false;
                    break;
                }
            }
        }
        if failed || applied_idx.is_empty() {
            continue;
        }
        // Proof step: behavior-changing items need tests/proof; if a proof command is configured,
        // run it on the new tree content and roll back the whole tree when it fails.
        let has_proof_item = applied_idx.iter().any(|idx| {
            campaign
                .items
                .iter()
                .find(|i| i.idx == *idx)
                .is_some_and(|i| i.proof_required)
        });
        if has_proof_item && !proof_cmd.is_empty() {
            let result = match crate::proof::run(store, &tree, &proof_cmd, false) {
                Ok(result) => result,
                Err(err) => {
                    restore_tree(store, &tree, &snapshot)?;
                    let reason = format!("proof error; tree rolled back: {err}");
                    for idx in &applied_idx {
                        let it = campaign.items.iter().find(|i| i.idx == *idx);
                        if it.is_some_and(|i| i.proof_required) {
                            update_item(store, name, *idx, "unproven", &reason)?;
                        } else {
                            update_item(
                                store,
                                name,
                                *idx,
                                "planned",
                                "rolled back after proof error",
                            )?;
                        }
                    }
                    ok = false;
                    continue;
                }
            };
            if !result.ok {
                restore_tree(store, &tree, &snapshot)?;
                let reason = format!(
                    "proof failed; tree rolled back: {}",
                    result
                        .output
                        .lines()
                        .next()
                        .unwrap_or("command failed")
                        .trim()
                );
                for idx in &applied_idx {
                    let it = campaign.items.iter().find(|i| i.idx == *idx);
                    if it.is_some_and(|i| i.proof_required) {
                        update_item(store, name, *idx, "unproven", &reason)?;
                    } else {
                        update_item(
                            store,
                            name,
                            *idx,
                            "planned",
                            "rolled back after proof failure",
                        )?;
                    }
                }
                ok = false;
                continue;
            }
            for idx in &applied_idx {
                let it = campaign.items.iter().find(|i| i.idx == *idx).unwrap();
                if it.proof_required {
                    update_item(
                        store,
                        name,
                        *idx,
                        "proven",
                        &format!("applied; proof ok key={}", result.key),
                    )?;
                } else {
                    update_item(store, name, *idx, "applied", "applied; mechanical rewrite")?;
                }
            }
        } else {
            for idx in &applied_idx {
                let it = campaign.items.iter().find(|i| i.idx == *idx).unwrap();
                if it.proof_required {
                    let detail = if it.tests > 0 {
                        format!(
                            "applied; tests exist ({}) but no proof command ran",
                            it.tests
                        )
                    } else {
                        "applied with --allow-unproven; no tests reach part".to_string()
                    };
                    update_item(store, name, *idx, "unproven", &detail)?;
                } else {
                    update_item(store, name, *idx, "applied", "applied; mechanical rewrite")?;
                }
            }
        }
        crate::coord::record(
            store,
            "campaign",
            &repo,
            "",
            "",
            "",
            &format!("apply {name}: tree applied"),
        )?;
    }
    if !dry_run {
        let (status, detail) = recompute_status(store, name)?;
        let _ = writeln!(out, "campaign {name} [{status}]: {detail}");
    }
    out.push_str(&render_campaign(store, name)?);
    Ok((out, ok))
}

fn run_item(
    store: &mut Store,
    campaign_name: &str,
    it: &Item,
    tree: &str,
    dir: Option<&str>,
    dry_run: bool,
) -> Result<(String, bool)> {
    // A test-only caller is the proof surface for a duplicate copy: pass the test count as receipt.
    let receipt = (it.proof_required && it.tests > 0)
        .then(|| format!("covered by {} test caller(s)", it.tests));
    let req = crate::change::Request {
        op: it.op.clone(),
        repo: (!tree.is_empty()).then(|| tree.to_string()),
        dir: dir.map(str::to_string),
        path: Some(it.path.clone()),
        at: Some(it.at.clone()),
        new: (!it.new_name.is_empty()).then(|| it.new_name.clone()),
        agent: Some(format!("campaign:{campaign_name}")),
        receipt,
        dry_run,
        ..Default::default()
    };
    let out = crate::change::run(store, &req)?;
    Ok((out.text, out.ok))
}

/// Show one campaign in full or list all campaigns compactly.
pub fn status(store: &Store, name: Option<&str>) -> Result<String> {
    if let Some(name) = name {
        return render_campaign(store, name);
    }
    let mut st = store
        .facts()?
        .prepare("SELECT id, status, detail FROM campaigns ORDER BY id")?;
    let rows = st.query_map([], |r| {
        Ok((
            r.get::<_, String>(0)?,
            r.get::<_, String>(1)?,
            r.get::<_, String>(2)?,
        ))
    })?;
    let mut out = String::new();
    for row in rows {
        let (id, status, detail) = row?;
        let _ = writeln!(out, "campaign {id} [{status}]: {detail}");
    }
    if out.is_empty() {
        out.push_str("campaign: none\n");
    }
    Ok(out)
}

pub fn pause(store: &Store, name: &str) -> Result<String> {
    let c = load_campaign(store, name)?;
    if c.status == "paused" {
        return Ok(format!("campaign {name} already paused\n"));
    }
    store.facts()?.execute(
        "UPDATE campaigns SET status='paused', updated_at=?1 WHERE id=?2",
        params![now_millis(), name],
    )?;
    crate::coord::record(store, "campaign", "", "", "", "", &format!("pause {name}"))?;
    Ok(format!("campaign {name} paused (was {})\n", c.status))
}

pub fn resume(store: &Store, name: &str) -> Result<String> {
    let c = load_campaign(store, name)?;
    if c.status != "paused" {
        return Ok(format!(
            "campaign {name} is not paused (status {})\n",
            c.status
        ));
    }
    let (status, detail) = recompute_status(store, name)?;
    crate::coord::record(store, "campaign", "", "", "", "", &format!("resume {name}"))?;
    Ok(format!("campaign {name} resumed [{status}]: {detail}\n"))
}
