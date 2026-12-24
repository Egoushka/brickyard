//! Proof runner: deterministic repository commands cached by content hash + command.
//! A proof is a fact (`proofs` table) attached to a tree state; no model or hidden command is used.

use crate::store::{Root, Store};
use anyhow::{Context, Result, bail};
use rayon::prelude::*;
use rusqlite::{OptionalExtension, params};
use serde::Serialize;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Instant, SystemTime, UNIX_EPOCH};

/// Hex characters in a proof key (`proof::key_for`). Triage refuses proof-shaped keys that were
/// never recorded instead of treating a typo as a free-form note.
pub const KEY_HEX_LEN: usize = 24;

/// A file whose ctime is this close to the moment it was read may change again under the same
/// timestamp, so its digest is not remembered. Two seconds is the coarsest timestamp step of a
/// filesystem in use (FAT).
const RACY_NS: i64 = 2_000_000_000;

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

fn now_nanos() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos() as i64)
}

/// Hash of a list of fields, each length-prefixed so no two lists share their bytes.
fn hash_fields(fields: &[&str]) -> String {
    let mut h = blake3::Hasher::new();
    for f in fields {
        h.update(&(f.len() as u64).to_le_bytes());
        h.update(f.as_bytes());
    }
    h.finalize().to_hex()[..32].to_string()
}

fn root_of<'a>(store: &'a Store, repo: &str) -> Result<&'a Root> {
    if repo.is_empty() {
        store.roots.first()
    } else {
        store.roots.iter().find(|r| r.name == repo)
    }
    .with_context(|| format!("unknown repo {repo:?}"))
}

/// Everything a write to a file changes, whatever the writer does to its mtime: ctime cannot be set back.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Stamp {
    size: i64,
    mtime: i64,
    ctime: i64,
    ino: i64,
}

#[cfg(unix)]
fn stamp(m: &std::fs::Metadata) -> Option<Stamp> {
    use std::os::unix::fs::MetadataExt;
    let ns = |s: i64, n: i64| s.wrapping_mul(1_000_000_000).wrapping_add(n);
    Some(Stamp {
        size: m.size() as i64,
        mtime: ns(m.mtime(), m.mtime_nsec()),
        ctime: ns(m.ctime(), m.ctime_nsec()),
        ino: m.ino() as i64,
    })
}

/// No ctime, no memory of a digest: every file is read again.
#[cfg(not(unix))]
fn stamp(_: &std::fs::Metadata) -> Option<Stamp> {
    None
}

#[cfg(unix)]
fn executable(m: &std::fs::Metadata) -> bool {
    use std::os::unix::fs::PermissionsExt;
    m.permissions().mode() & 0o111 != 0
}

#[cfg(not(unix))]
fn executable(_: &std::fs::Metadata) -> bool {
    false
}

struct Hashed {
    rel: String,
    kind: &'static str,
    digest: String,
    /// Set when the digest was computed now and may be remembered.
    remember: Option<Stamp>,
}

/// Digest of one entry; `None` when it vanished after the walk listed it.
fn hash_entry(
    rel: String,
    abs: &Path,
    link: bool,
    known: &HashMap<String, (Stamp, String)>,
) -> Result<Option<Hashed>> {
    let read = || -> std::io::Result<Hashed> {
        if link {
            let to = std::fs::read_link(abs)?;
            return Ok(Hashed {
                digest: hash_fields(&[&to.to_string_lossy()]),
                rel: rel.clone(),
                kind: "link",
                remember: None,
            });
        }
        let mut file = std::fs::File::open(abs)?;
        let meta = file.metadata()?;
        let kind = if executable(&meta) { "exec" } else { "file" };
        let before = stamp(&meta);
        if let (Some(now), Some((then, digest))) = (&before, known.get(&rel))
            && now == then
        {
            return Ok(Hashed {
                rel: rel.clone(),
                kind,
                digest: digest.clone(),
                remember: None,
            });
        }
        let started = now_nanos();
        let mut h = blake3::Hasher::new();
        h.update_reader(&mut file)?;
        let settled = before.filter(|b| {
            b.ctime.saturating_add(RACY_NS) < started
                && file.metadata().ok().as_ref().and_then(stamp).as_ref() == Some(b)
        });
        Ok(Hashed {
            rel: rel.clone(),
            kind,
            digest: h.finalize().to_hex()[..32].to_string(),
            remember: settled,
        })
    };
    match read() {
        Ok(h) => Ok(Some(h)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e).with_context(|| format!("read {}", abs.display())),
    }
}

/// Content hash of every file of a repo tree, independent of mtimes, including non-indexed inputs
/// (manifests, lockfiles, configs, fixtures, migrations) that can change a proof result.
/// Digests are remembered per file (`proof_files`), so only files whose stamp moved are read again.
pub fn tree_hash(store: &Store, repo: &str) -> Result<String> {
    let root = root_of(store, repo)?;
    let nested: Vec<PathBuf> = store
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
    let mut files: Vec<(String, PathBuf, bool)> = Vec::new();
    for entry in walker {
        let entry = entry?;
        let Some(kind) = entry.file_type() else {
            continue;
        };
        if !kind.is_file() && !kind.is_symlink() {
            continue;
        }
        let rel = entry
            .path()
            .strip_prefix(&root.path)
            .unwrap_or(entry.path())
            .to_string_lossy()
            .replace('\\', "/");
        files.push((rel, entry.path().to_path_buf(), kind.is_symlink()));
    }
    files.sort_by(|a, b| a.0.cmp(&b.0));

    let tree = root.path.to_string_lossy().into_owned();
    let mut known: HashMap<String, (Stamp, String)> = HashMap::new();
    let mut st = store
        .conn
        .prepare("SELECT path, size, mtime, ctime, ino, hash FROM proof_files WHERE root=?1")?;
    let rows = st.query_map([&tree], |r| {
        Ok((
            r.get::<_, String>(0)?,
            (
                Stamp {
                    size: r.get(1)?,
                    mtime: r.get(2)?,
                    ctime: r.get(3)?,
                    ino: r.get(4)?,
                },
                r.get::<_, String>(5)?,
            ),
        ))
    })?;
    for row in rows {
        let (path, seen) = row?;
        known.insert(path, seen);
    }
    let hashed: Vec<Hashed> = files
        .into_par_iter()
        .map(|(rel, abs, link)| hash_entry(rel, &abs, link, &known))
        .collect::<Result<Vec<_>>>()?
        .into_iter()
        .flatten()
        .collect();

    let mut h = blake3::Hasher::new();
    for f in &hashed {
        h.update(hash_fields(&[f.kind, &f.rel, &f.digest]).as_bytes());
        known.remove(&f.rel);
    }
    remember(store, &tree, &hashed, known.keys())?;
    Ok(h.finalize().to_hex()[..32].to_string())
}

/// Store new digests and drop those of files that are gone.
fn remember<'a>(
    store: &Store,
    tree: &str,
    hashed: &[Hashed],
    gone: impl ExactSizeIterator<Item = &'a String>,
) -> Result<()> {
    if gone.len() == 0 && hashed.iter().all(|f| f.remember.is_none()) {
        return Ok(());
    }
    let tx = store.conn.unchecked_transaction()?;
    {
        let mut put = tx.prepare(
            "INSERT OR REPLACE INTO proof_files(root, path, size, mtime, ctime, ino, hash)
             VALUES(?1,?2,?3,?4,?5,?6,?7)",
        )?;
        for f in hashed {
            if let Some(s) = &f.remember {
                put.execute(params![
                    tree, f.rel, s.size, s.mtime, s.ctime, s.ino, f.digest
                ])?;
            }
        }
        let mut del = tx.prepare("DELETE FROM proof_files WHERE root=?1 AND path=?2")?;
        for path in gone {
            del.execute([tree, path])?;
        }
    }
    tx.commit()?;
    Ok(())
}

/// Key of a proof: any change to the repo, the command or the tree gives another key.
fn key_of(repo: &str, command: &str, tree: &str) -> String {
    let h = blake3::hash(format!("{repo}\n{command}\n{tree}").as_bytes()).to_hex();
    h[..KEY_HEX_LEN].to_string()
}

pub fn key_for(store: &Store, repo: &str, command: &str) -> Result<String> {
    Ok(key_of(repo, command, &tree_hash(store, repo)?))
}

/// One recorded result.
struct Row {
    key: String,
    repo: String,
    command: String,
    ok: bool,
    exit: Option<i64>,
    ms: f64,
    at: i64,
    tree_hash: String,
    evidence_hash: String,
}

impl Row {
    fn hash(&self) -> String {
        hash_fields(&[
            &self.key,
            &self.repo,
            &self.command,
            if self.ok { "ok" } else { "failed" },
            &self.exit.map_or("none".into(), |e| e.to_string()),
            &self.ms.to_bits().to_string(),
            &self.at.to_string(),
            &self.tree_hash,
        ])
    }

    /// Recorded before evidence hashes existed: nothing to compare with.
    fn legacy(&self) -> bool {
        self.evidence_hash.is_empty() && self.tree_hash.is_empty()
    }

    fn intact(&self) -> bool {
        self.evidence_hash == self.hash()
    }
}

fn load(store: &Store, key: &str) -> Result<Option<Row>> {
    Ok(store
        .conn
        .query_row(
            "SELECT proof_key, repo, command, ok, exit_code, ms, at, tree_hash, evidence_hash
             FROM proofs WHERE proof_key=?1",
            [key],
            |r| {
                Ok(Row {
                    key: r.get(0)?,
                    repo: r.get(1)?,
                    command: r.get(2)?,
                    ok: r.get::<_, i64>(3)? != 0,
                    exit: r.get(4)?,
                    ms: r.get(5)?,
                    at: r.get(6)?,
                    tree_hash: r.get(7)?,
                    evidence_hash: r.get(8)?,
                })
            },
        )
        .optional()?)
}

/// The recorded verdict and command of a key. Refuses a row edited after it was recorded; a row
/// older than evidence hashes is taken as it stands.
pub fn recorded(store: &Store, key: &str) -> Result<Option<(bool, String)>> {
    let Some(row) = load(store, key)? else {
        return Ok(None);
    };
    if !row.legacy() && !row.intact() {
        bail!("proof {key} does not match its evidence hash; run brickyard proof again");
    }
    Ok(Some((row.ok, row.command)))
}

/// Run a proof command in the repo root. Identical tree content and command reuse the recorded result
/// unless `force` is set or its row fails its evidence hash; output and status are facts in the store.
pub fn run(store: &Store, repo: &str, command: &str, force: bool) -> Result<ProofResult> {
    let command = command.trim();
    if command.is_empty() {
        bail!("proof needs a non-empty command");
    }
    let root = root_of(store, repo)?;
    let tree = tree_hash(store, repo)?;
    let key = key_of(repo, command, &tree);
    let answer = |row: Row, cached: bool, output: String| ProofResult {
        key: row.key,
        repo: row.repo,
        command: row.command,
        ok: row.ok,
        cached,
        exit: row.exit.map(|c| c as i32),
        output,
        ms: row.ms,
    };
    if !force
        && let Some(row) = load(store, &key)?
        && row.intact()
    {
        return Ok(answer(row, true, String::new()));
    }
    let started = Instant::now();
    let out = Command::new("sh")
        .arg("-c")
        .arg(command)
        .current_dir(&root.path)
        .output()
        .with_context(|| format!("run proof {command:?} in {}", root.path.display()))?;
    let ms = started.elapsed().as_secs_f64() * 1e3;
    let mut output = String::from_utf8_lossy(&out.stdout).into_owned();
    let err = String::from_utf8_lossy(&out.stderr);
    if !err.is_empty() {
        if !output.is_empty() && !output.ends_with('\n') {
            output.push('\n');
        }
        output.push_str(&err);
    }
    let mut row = Row {
        key,
        repo: repo.to_string(),
        command: command.to_string(),
        ok: out.status.success(),
        exit: out.status.code().map(i64::from),
        ms,
        at: now_millis(),
        tree_hash: tree,
        evidence_hash: String::new(),
    };
    row.evidence_hash = row.hash();
    // Persist only status, exit code and timing: command output can contain secrets from env or files.
    store.conn.execute(
        "INSERT OR REPLACE INTO proofs(proof_key, repo, command, ok, exit_code, output, ms, at,
           tree_hash, evidence_hash)
         VALUES(?1,?2,?3,?4,?5,'',?6,?7,?8,?9)",
        params![
            row.key,
            row.repo,
            row.command,
            row.ok as i64,
            row.exit,
            row.ms,
            row.at,
            row.tree_hash,
            row.evidence_hash
        ],
    )?;
    Ok(answer(row, false, output))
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
