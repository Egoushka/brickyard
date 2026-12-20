//! Proof runner: deterministic repository commands cached by content hash + command.
//! A proof is a fact (`proofs` table) attached to a tree state; no model or hidden command is used.

use crate::store::Store;
use anyhow::{Context, Result, bail};
use rusqlite::{OptionalExtension, params};
use serde::Serialize;
use std::process::Command;
use std::time::{Instant, SystemTime, UNIX_EPOCH};

/// Hex characters in a proof key (`proof::key_for`). Triage refuses proof-shaped keys that were
/// never recorded instead of treating a typo as a free-form note.
pub const KEY_HEX_LEN: usize = 24;

#[derive(Debug, Clone, Serialize)]
pub struct ProofResult {
    pub key: String,
    pub repo: String,
    pub command: String,
    pub ok: bool,
    pub cached: bool,
    pub exit: Option<i32>,
    pub output: String,
    pub ms: f64,
}

fn now_millis() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as i64)
}

/// Content hash of every file of a repo tree, independent of mtimes, including non-indexed inputs
/// (manifests, lockfiles, configs, fixtures, migrations) that can change a proof result.
pub fn tree_hash(store: &Store, repo: &str) -> Result<String> {
    let root = if repo.is_empty() {
        store.roots.first()
    } else {
        store.roots.iter().find(|r| r.name == repo)
    }
    .with_context(|| format!("unknown repo {repo:?}"))?;
    let nested: Vec<std::path::PathBuf> = store
        .roots
        .iter()
        .filter(|r| r.path != root.path && r.path.starts_with(&root.path))
        .map(|r| r.path.clone())
        .chain(root.skip.iter().map(|s| {
            if s.is_absolute() {
                s.clone()
            } else {
                root.path.join(s)
            }
        }))
        .collect();
    // Every file in the tree is an input, including gitignored/ignored files; only `.git` and
    // nested/skip roots are excluded. Respecting ignore files would let an unhashed input go stale.
    let walker = ignore::WalkBuilder::new(&root.path)
        .hidden(false)
        .ignore(false)
        .git_ignore(false)
        .git_global(false)
        .git_exclude(false)
        .parents(false)
        .filter_entry(move |e| {
            let p = e.path();
            !nested.iter().any(|n| p == n) && p.file_name().is_none_or(|n| n != ".git")
        })
        .build();
    let mut files: Vec<(String, std::path::PathBuf)> = Vec::new();
    for entry in walker {
        let entry = entry?;
        if !entry.file_type().is_some_and(|t| t.is_file()) {
            continue;
        }
        let rel = entry
            .path()
            .strip_prefix(&root.path)
            .unwrap_or(entry.path())
            .to_string_lossy()
            .replace('\\', "/");
        files.push((rel, entry.path().to_path_buf()));
    }
    files.sort_by(|a, b| a.0.cmp(&b.0));
    let mut h = blake3::Hasher::new();
    for (rel, abs) in files {
        let bytes = std::fs::read(&abs).with_context(|| format!("read {}", abs.display()))?;
        h.update(rel.as_bytes());
        h.update(b"\0");
        h.update(&bytes);
        h.update(b"\0");
    }
    Ok(h.finalize().to_hex()[..32].to_string())
}

pub fn key_for(store: &Store, repo: &str, command: &str) -> Result<String> {
    let tree = tree_hash(store, repo)?;
    let h = blake3::hash(format!("{repo}\n{command}\n{tree}").as_bytes()).to_hex();
    Ok(h[..KEY_HEX_LEN].to_string())
}

/// Run a proof command in the repo root. Identical tree content and command reuse the recorded result
/// unless `force` is set; output and status are facts in the store.
pub fn run(store: &Store, repo: &str, command: &str, force: bool) -> Result<ProofResult> {
    let command = command.trim();
    if command.is_empty() {
        bail!("proof needs a non-empty command");
    }
    let root = if repo.is_empty() {
        store.roots.first()
    } else {
        store.roots.iter().find(|r| r.name == repo)
    }
    .with_context(|| format!("unknown repo {repo:?}"))?;
    let key = key_for(store, repo, command)?;
    if !force
        && let Some((ok, exit, output, ms)) = store
            .conn
            .query_row(
                "SELECT ok, exit_code, output, ms FROM proofs WHERE proof_key=?1",
                [&key],
                |r| {
                    Ok((
                        r.get::<_, i64>(0)? != 0,
                        r.get::<_, Option<i64>>(1)?,
                        r.get::<_, String>(2)?,
                        r.get::<_, f64>(3)?,
                    ))
                },
            )
            .optional()?
    {
        return Ok(ProofResult {
            key,
            repo: repo.to_string(),
            command: command.to_string(),
            ok,
            cached: true,
            exit: exit.map(|c| c as i32),
            output,
            ms,
        });
    }
    let started = Instant::now();
    let out = Command::new("sh")
        .arg("-c")
        .arg(command)
        .current_dir(&root.path)
        .output()
        .with_context(|| format!("run proof {command:?} in {}", root.path.display()))?;
    let ms = started.elapsed().as_secs_f64() * 1e3;
    let ok = out.status.success();
    let exit = out.status.code();
    let mut output = String::from_utf8_lossy(&out.stdout).into_owned();
    let err = String::from_utf8_lossy(&out.stderr);
    if !err.is_empty() {
        if !output.is_empty() && !output.ends_with('\n') {
            output.push('\n');
        }
        output.push_str(&err);
    }
    // Persist only status, exit code and timing: command output can contain secrets from env or files.
    store.conn.execute(
        "INSERT INTO proofs(proof_key, repo, command, ok, exit_code, output, ms, at)
         VALUES(?1,?2,?3,?4,?5,?6,?7,?8)
         ON CONFLICT(proof_key) DO UPDATE SET repo=excluded.repo, command=excluded.command,
           ok=excluded.ok, exit_code=excluded.exit_code, output=excluded.output,
           ms=excluded.ms, at=excluded.at",
        params![
            key,
            repo,
            command,
            if ok { 1 } else { 0 },
            exit.map(|c| c as i64),
            "",
            ms,
            now_millis()
        ],
    )?;
    Ok(ProofResult {
        key,
        repo: repo.to_string(),
        command: command.to_string(),
        ok,
        cached: false,
        exit,
        output,
        ms,
    })
}

pub fn render(r: &ProofResult) -> String {
    let state = match (r.ok, r.cached) {
        (true, true) => "cached ok",
        (true, false) => "ok",
        (false, true) => "cached failed",
        (false, false) => "failed",
    };
    let repo = if r.repo.is_empty() { "(root)" } else { &r.repo };
    let mut out = format!(
        "proof {state} {repo}: {} ({:.1} ms) key={}\n",
        r.command, r.ms, r.key
    );
    for line in r.output.lines() {
        out.push_str("  ");
        out.push_str(line);
        out.push('\n');
    }
    if let Some(exit) = r.exit
        && !r.ok
    {
        out.push_str(&format!("  exit: {exit}\n"));
    }
    out
}
