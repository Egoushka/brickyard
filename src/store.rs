//! SQLite store and incremental refresh.

use crate::entry;
use crate::parse::{self, Lang, Part};
use anyhow::{Context, Result};
use rayon::prelude::*;
use rusqlite::{Connection, OpenFlags, OptionalExtension, params};
use std::cell::{Cell, OnceCell};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// One indexed tree. `name` is empty for a single-root store and the repo name in a workspace store.
#[derive(Debug, Clone)]
pub struct Root {
    pub name: String,
    pub path: PathBuf,
    /// Directories under `path` that are never walked: for the manifest's own repo, every tree a row names
    /// (a parked or employer repo is not ours to index, whatever .gitignore says).
    pub skip: Vec<PathBuf>,
    /// Worktree roots are discovered as metadata but indexed only when targeted or already in the store.
    pub lazy: bool,
}

pub struct Store {
    /// First root; the only one for a per-root store.
    pub root: PathBuf,
    pub roots: Vec<Root>,
    pub conn: Connection,
    /// A store of other people's code: no design indexing and no findings on it.
    pub code_only: bool,
    /// (repo, path) the last refresh was refused; an empty path is the repo's own folder. The index holds
    /// nothing current of them, so a lookup that finds nothing has to name them.
    pub(crate) refused: Vec<(String, String)>,
    /// Set by the command line and the server: lookups then answer first and check the rest in another process.
    pub background: Option<crate::fresh::Background>,
    activated: std::collections::HashSet<String>,
    /// What cannot be rebuilt, in its own database (see `facts`), opened on first use. None for a read-only store.
    facts_path: Option<PathBuf>,
    facts: OnceCell<Connection>,
    /// The index database, when the facts are a workspace's and earlier indexes beside it may still hold some.
    gather_from: Option<PathBuf>,
    /// Facts rows written when the last backup copy was taken.
    copied: Cell<u64>,
}

#[derive(Debug, Default, Clone)]
pub struct Refresh {
    pub walked: usize,
    pub reparsed: usize,
    pub removed: usize,
    pub parts: usize,
    pub ms: f64,
    /// Slowest single-file read+parse in this refresh.
    pub max_file_ms: f64,
}

impl std::fmt::Display for Refresh {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        write!(
            f,
            "walked {} reparsed {} removed {} parts {} in {:.1} ms",
            self.walked, self.reparsed, self.removed, self.parts, self.ms
        )
    }
}

/// The repo a root belongs to: a worktree root is named `repo@branch`.
pub(crate) fn base_repo(root: &str) -> &str {
    root.split('@').next().unwrap_or(root)
}

/// Checkouts of one repository hold mostly the same parts, so what compares parts reads each once: from the checkout
/// in hand (`mine`), then the main one, then the rest. Another checkout adds only the parts no earlier one has at the
/// same place or under the same name and shape, so what a parallel session alone has written is still compared.
/// `part` gives repo, path, qualified name and shape.
pub(crate) fn one_checkout<T>(
    items: &mut Vec<T>,
    mine: Option<&str>,
    part: impl Fn(&T) -> [&str; 4],
) {
    if !items.iter().any(|item| part(item)[0].contains('@')) {
        return;
    }
    let mut roots: BTreeMap<(bool, &str), Vec<usize>> = BTreeMap::new();
    for (i, item) in items.iter().enumerate() {
        let root = part(item)[0];
        roots.entry((mine != Some(root), root)).or_default().push(i);
    }
    let (mut places, mut names) = (HashSet::new(), HashSet::new());
    let mut keep = vec![true; items.len()];
    for ((_, root), members) in &roots {
        let base = base_repo(root);
        for &i in members {
            let [_, path, qname, shape] = part(&items[i]);
            keep[i] =
                !places.contains(&(base, path, qname)) && !names.contains(&(base, qname, shape));
        }
        for &i in members {
            let [_, path, qname, shape] = part(&items[i]);
            places.insert((base, path, qname));
            names.insert((base, qname, shape));
        }
    }
    let mut keep = keep.into_iter();
    items.retain(|_| keep.next().unwrap_or(true));
}

/// Bumped when the tables change; an older store is only a cache, so it is dropped and rebuilt.
const SCHEMA_VERSION: i64 = 15;

/// Bumped when what is read out of a file changes. The tables stay: a file whose rows were written by another
/// version is read again at the next refresh, and nothing else in the database is touched.
pub(crate) const PARSER_VERSION: i64 = 2;

const CONN_PRAGMAS: &str = "PRAGMA synchronous=NORMAL;";
const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS files(id INTEGER PRIMARY KEY, repo TEXT NOT NULL DEFAULT '', path TEXT NOT NULL,
  mtime INTEGER NOT NULL, size INTEGER NOT NULL, hash TEXT NOT NULL, UNIQUE(repo, path));
CREATE TABLE IF NOT EXISTS parts(id INTEGER PRIMARY KEY, file_id INTEGER NOT NULL, lang TEXT NOT NULL,
  kind TEXT NOT NULL, name TEXT NOT NULL, qname TEXT NOT NULL, sig TEXT NOT NULL, doc TEXT NOT NULL,
  start_line INTEGER NOT NULL, end_line INTEGER NOT NULL, start_byte INTEGER NOT NULL, end_byte INTEGER NOT NULL,
  chash TEXT NOT NULL, shash TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS refs(part_id INTEGER NOT NULL, name TEXT NOT NULL, recv TEXT NOT NULL);
CREATE INDEX IF NOT EXISTS refs_part ON refs(part_id);
CREATE TABLE IF NOT EXISTS imports(file_id INTEGER NOT NULL, spec TEXT NOT NULL);
CREATE INDEX IF NOT EXISTS imports_file ON imports(file_id);
CREATE TABLE IF NOT EXISTS manifests(repo TEXT NOT NULL, path TEXT NOT NULL, mtime INTEGER NOT NULL, size INTEGER NOT NULL);
CREATE TABLE IF NOT EXISTS modules(repo TEXT NOT NULL, dir TEXT NOT NULL, name TEXT NOT NULL, kind TEXT NOT NULL);
CREATE INDEX IF NOT EXISTS parts_name ON parts(name);
CREATE INDEX IF NOT EXISTS parts_file ON parts(file_id);
CREATE INDEX IF NOT EXISTS parts_shash ON parts(shash);
CREATE INDEX IF NOT EXISTS parts_qname ON parts(qname);
CREATE VIRTUAL TABLE IF NOT EXISTS parts_fts USING fts5(names, sig, doc, path, tokenize='unicode61');
CREATE TABLE IF NOT EXISTS design_files(id INTEGER PRIMARY KEY, repo TEXT NOT NULL DEFAULT '', path TEXT NOT NULL,
  mtime INTEGER NOT NULL, size INTEGER NOT NULL, hash TEXT NOT NULL, kind TEXT NOT NULL, UNIQUE(repo, path));
CREATE TABLE IF NOT EXISTS design_parts(id INTEGER PRIMARY KEY, repo TEXT NOT NULL DEFAULT '', path TEXT NOT NULL,
  line INTEGER NOT NULL, level INTEGER NOT NULL, kind TEXT NOT NULL, name TEXT NOT NULL, qname TEXT NOT NULL,
  value TEXT NOT NULL, sig TEXT NOT NULL, doc TEXT NOT NULL, chash TEXT NOT NULL, shape TEXT NOT NULL,
  origin TEXT NOT NULL, used_by INTEGER NOT NULL DEFAULT 0, approved_by INTEGER NOT NULL DEFAULT 0);
CREATE INDEX IF NOT EXISTS design_parts_name ON design_parts(name);
CREATE INDEX IF NOT EXISTS design_parts_kind ON design_parts(kind);
CREATE INDEX IF NOT EXISTS design_parts_shape ON design_parts(shape);
CREATE TABLE IF NOT EXISTS design_token_uses(repo TEXT NOT NULL DEFAULT '', path TEXT NOT NULL, name TEXT NOT NULL,
  count INTEGER NOT NULL, PRIMARY KEY(repo, path, name));
CREATE TABLE IF NOT EXISTS design_notes(repo TEXT NOT NULL DEFAULT '', path TEXT NOT NULL, note TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS design_rationale(id INTEGER PRIMARY KEY, repo TEXT NOT NULL DEFAULT '', path TEXT NOT NULL,
  line INTEGER NOT NULL, kind TEXT NOT NULL, name TEXT NOT NULL, category TEXT NOT NULL DEFAULT '',
  why TEXT NOT NULL DEFAULT '', verify TEXT NOT NULL DEFAULT '');
CREATE INDEX IF NOT EXISTS design_rationale_kind ON design_rationale(kind);
CREATE INDEX IF NOT EXISTS design_rationale_name ON design_rationale(name);
CREATE TABLE IF NOT EXISTS design_evidence(key TEXT PRIMARY KEY, id TEXT NOT NULL, kind TEXT NOT NULL,
  dir TEXT NOT NULL DEFAULT '', repo TEXT NOT NULL DEFAULT '', project TEXT NOT NULL DEFAULT '',
  feature TEXT NOT NULL DEFAULT '', pass INTEGER NOT NULL DEFAULT 0, at INTEGER NOT NULL DEFAULT 0,
  at_text TEXT NOT NULL DEFAULT '', file TEXT NOT NULL DEFAULT '', words TEXT NOT NULL DEFAULT '',
  label TEXT NOT NULL DEFAULT '', app TEXT NOT NULL DEFAULT '', model TEXT NOT NULL DEFAULT '',
  mechanical_pass INTEGER, judge_pass INTEGER);
CREATE INDEX IF NOT EXISTS design_evidence_repo ON design_evidence(repo);
CREATE TABLE IF NOT EXISTS syntax_errors(file_id INTEGER NOT NULL, line INTEGER NOT NULL, col INTEGER NOT NULL,
  end_line INTEGER NOT NULL, end_col INTEGER NOT NULL, kind TEXT NOT NULL, missing INTEGER NOT NULL,
  text TEXT NOT NULL);
CREATE INDEX IF NOT EXISTS syntax_errors_file ON syntax_errors(file_id);
CREATE TABLE IF NOT EXISTS codex_claims(scope TEXT PRIMARY KEY, agent TEXT NOT NULL, reason TEXT NOT NULL,
  at INTEGER NOT NULL DEFAULT 0, expires_at INTEGER NOT NULL DEFAULT 0);
CREATE TABLE IF NOT EXISTS proofs(proof_key TEXT PRIMARY KEY, repo TEXT NOT NULL DEFAULT '',
  command TEXT NOT NULL, ok INTEGER NOT NULL, exit_code INTEGER,
  output TEXT NOT NULL DEFAULT '', ms INTEGER NOT NULL DEFAULT 0, at INTEGER NOT NULL DEFAULT 0);
CREATE TABLE IF NOT EXISTS file_history(
  repo TEXT NOT NULL DEFAULT '', path TEXT NOT NULL, commits INTEGER NOT NULL DEFAULT 0,
  last_at INTEGER NOT NULL DEFAULT 0, PRIMARY KEY(repo, path));
CREATE TABLE IF NOT EXISTS file_cochange(
  repo TEXT NOT NULL DEFAULT '', path_a TEXT NOT NULL, path_b TEXT NOT NULL, commits INTEGER NOT NULL DEFAULT 0,
  PRIMARY KEY(repo, path_a, path_b));
";

/// Tables and columns added without a `SCHEMA_VERSION` bump: a bump drops every table, here and in any older
/// binary that opens the store. An older binary ignores these, and a rebuild leaves the tables alone.
const ADDED_TABLES: &str = "
CREATE TABLE IF NOT EXISTS proof_files(root TEXT NOT NULL, path TEXT NOT NULL, size INTEGER NOT NULL,
  mtime INTEGER NOT NULL, ctime INTEGER NOT NULL, ino INTEGER NOT NULL, hash TEXT NOT NULL,
  PRIMARY KEY(root, path)) WITHOUT ROWID;
CREATE TABLE IF NOT EXISTS components_pending(one INTEGER PRIMARY KEY);
CREATE TABLE IF NOT EXISTS file_language(repo TEXT NOT NULL, path TEXT NOT NULL, revision TEXT NOT NULL,
  PRIMARY KEY(repo, path)) WITHOUT ROWID;
CREATE TABLE IF NOT EXISTS parsed_by(repo TEXT NOT NULL, path TEXT NOT NULL, design INTEGER NOT NULL,
  hash TEXT NOT NULL, version INTEGER NOT NULL, PRIMARY KEY(repo, path, design)) WITHOUT ROWID;
CREATE INDEX IF NOT EXISTS refs_name ON refs(name);
CREATE TABLE IF NOT EXISTS entries(id INTEGER PRIMARY KEY, file_id INTEGER NOT NULL, line INTEGER NOT NULL,
  kind TEXT NOT NULL, label TEXT NOT NULL);
CREATE INDEX IF NOT EXISTS entries_file ON entries(file_id);
CREATE TABLE IF NOT EXISTS entry_roots(entry_id INTEGER NOT NULL, part_id INTEGER NOT NULL);
CREATE INDEX IF NOT EXISTS entry_roots_entry ON entry_roots(entry_id);
CREATE INDEX IF NOT EXISTS entry_roots_part ON entry_roots(part_id);
CREATE TABLE IF NOT EXISTS entry_refs(entry_id INTEGER NOT NULL, name TEXT NOT NULL);
CREATE INDEX IF NOT EXISTS entry_refs_entry ON entry_refs(entry_id);
CREATE INDEX IF NOT EXISTS entry_refs_name ON entry_refs(name);
CREATE TABLE IF NOT EXISTS heads(repo TEXT PRIMARY KEY, head TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS changed(repo TEXT NOT NULL, path TEXT NOT NULL, ts INTEGER NOT NULL, PRIMARY KEY(repo, path));
";
const ADDED_TABLE_NAMES: [&str; 9] = [
    "proof_files",
    "components_pending",
    "file_language",
    "parsed_by",
    "entries",
    "entry_roots",
    "entry_refs",
    "heads",
    "changed",
];
const ADDED_PROOF_COLUMNS: [&str; 2] = ["tree_hash", "evidence_hash"];

fn missing_additions(conn: &Connection) -> Result<(bool, Vec<&'static str>)> {
    let has = |sql: &str, name: &str| conn.query_row(sql, [name], |r| r.get::<_, bool>(0));
    let mut tables = false;
    for t in ADDED_TABLE_NAMES {
        tables |= !has(
            "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name=?1)",
            t,
        )?;
    }
    let mut columns = Vec::new();
    for c in ADDED_PROOF_COLUMNS {
        if !has(
            "SELECT EXISTS(SELECT 1 FROM pragma_table_info('proofs') WHERE name=?1)",
            c,
        )? {
            columns.push(c);
        }
    }
    Ok((tables, columns))
}

fn add_missing(conn: &Connection) -> Result<()> {
    if missing_additions(conn)? == (false, Vec::new()) {
        return Ok(());
    }
    // Another process may be adding the same; look again under the write lock.
    let tx = rusqlite::Transaction::new_unchecked(conn, rusqlite::TransactionBehavior::Immediate)?;
    let (tables, columns) = missing_additions(&tx)?;
    if tables {
        tx.execute_batch(ADDED_TABLES)?;
    }
    for c in columns {
        tx.execute_batch(&format!(
            "ALTER TABLE proofs ADD COLUMN {c} TEXT NOT NULL DEFAULT ''"
        ))?;
    }
    tx.commit()?;
    Ok(())
}

/// `$XDG_STATE_HOME`, else `$HOME/.local/state`. An empty variable counts as unset.
fn state_home() -> Option<PathBuf> {
    let set = |name| std::env::var_os(name).filter(|v| !v.is_empty());
    set("XDG_STATE_HOME")
        .map(PathBuf::from)
        .or_else(|| set("HOME").map(|h| PathBuf::from(h).join(".local/state")))
}

/// Refuses to run with no place for the index: it would land in the current folder, often the repo itself.
pub fn require_state_home() -> Result<()> {
    if state_home().is_none() {
        anyhow::bail!(
            "nowhere to keep the index: HOME and XDG_STATE_HOME are both unset. Set one of them, or pass --db FILE"
        );
    }
    Ok(())
}

/// Default store location: `$XDG_STATE_HOME/brickyard/<hash of root>.db`.
pub fn default_db(root: &Path) -> PathBuf {
    let base = state_home().unwrap_or_else(|| PathBuf::from("."));
    let key = blake3::hash(root.to_string_lossy().as_bytes()).to_hex();
    base.join("brickyard").join(format!("{}.db", &key[..16]))
}

/// Store location for a set of roots: one hash over the sorted root paths.
pub fn default_db_roots(roots: &[Root]) -> PathBuf {
    // Lazy worktree roots are metadata, not part of the store identity: adding or removing a worktree must
    // not move the store to a fresh path and rebuild the whole workspace.
    let base: Vec<&Root> = roots.iter().filter(|r| !r.lazy).collect();
    if let [only] = base.as_slice()
        && only.name.is_empty()
    {
        return default_db(&only.path);
    }
    let mut paths: Vec<String> = base
        .iter()
        .map(|r| format!("{}={}", r.name, r.path.to_string_lossy()))
        .collect();
    paths.sort();
    let base = default_db(Path::new("workspace"));
    let key = blake3::hash(paths.join("\n").as_bytes()).to_hex();
    base.with_file_name(format!("ws-{}.db", &key[..16]))
}

/// Repos a manifest (`repos.toml`) lists as ours and not archived: kind personal or infra, never work or oss. No root
/// is inside or around the `work/` folder beside the manifest, whatever a row says: that folder is the employer's.
pub fn manifest_roots(manifest: &Path) -> Result<Vec<Root>> {
    #[derive(serde::Deserialize)]
    struct Row {
        name: String,
        path: String,
        #[serde(default)]
        kind: String,
        #[serde(default)]
        status: String,
    }
    #[derive(serde::Deserialize)]
    struct Own {
        #[serde(default)]
        remote: String,
    }
    #[derive(serde::Deserialize)]
    struct Doc {
        #[serde(default)]
        repo: Vec<Row>,
        workspace: Option<Own>,
    }
    let text = std::fs::read_to_string(manifest)
        .with_context(|| format!("manifest {}", manifest.display()))?;
    let doc: Doc =
        toml::from_str(&text).with_context(|| format!("parse {}", manifest.display()))?;
    // In full, however the manifest was named: a folder left out is compared with a root's own path.
    let base = manifest
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let base =
        std::path::absolute(base).with_context(|| format!("manifest {}", manifest.display()))?;
    let base = base.as_path();
    let employer = base.join("work");
    let kept_out = employer.canonicalize().ok();
    // The repo that holds the manifest (`[workspace]` with a remote) is ours too: its tools were in no index.
    // It is named after its remote and walked without any tree a row names.
    let own = doc
        .workspace
        .as_ref()
        .and_then(|w| w.remote.trim_end_matches('/').rsplit('/').next())
        .map(|n| n.trim_end_matches(".git").to_string())
        .filter(|n| !n.is_empty() && doc.repo.iter().all(|r| &r.name != n))
        .map(|name| Root {
            name,
            path: base.to_path_buf(),
            skip: doc
                .repo
                .iter()
                .map(|r| base.join(&r.path))
                .chain([employer])
                .collect(),
            lazy: false,
        });
    let mut roots: Vec<Root> = doc
        .repo
        .into_iter()
        .filter(|r| r.status != "archived" && (r.kind == "personal" || r.kind == "infra"))
        .map(|r| Root {
            path: base.join(&r.path),
            name: r.name,
            skip: Vec::new(),
            lazy: false,
        })
        .filter(|r| r.path.is_dir())
        // A path or a link that leads into the employer folder, or to a folder that holds it.
        .filter(|r| {
            let at = r.path.canonicalize();
            !kept_out
                .as_ref()
                .is_some_and(|out| at.is_ok_and(|p| p.starts_with(out) || out.starts_with(p)))
        })
        .collect();
    roots.extend(own);
    let mut roots = with_worktrees(roots);
    // Nor a worktree that was put there.
    roots.retain(|r| {
        let at = r.path.canonicalize();
        !kept_out
            .as_ref()
            .is_some_and(|out| at.is_ok_and(|p| p.starts_with(out)))
    });
    Ok(roots)
}

/// Pick what to index: explicit `--root`s win, then `--manifest`, then a `repos.toml` in the current
/// directory or above it, then the current directory alone.
pub fn resolve_roots(roots: &[PathBuf], manifest: Option<&Path>) -> Result<Vec<Root>> {
    Ok(resolve(roots, manifest)?.0)
}

/// `resolve_roots`, with the manifest the roots came from, when one did.
pub fn resolve(roots: &[PathBuf], manifest: Option<&Path>) -> Result<(Vec<Root>, Option<PathBuf>)> {
    if let Some(m) = manifest {
        return Ok((manifest_roots(m)?, Some(m.to_path_buf())));
    }
    if !roots.is_empty() {
        let mut r = plain_roots(roots)?;
        if let [only] = r.as_mut_slice() {
            only.name.clear();
        }
        return Ok((r, None));
    }
    let cwd = std::env::current_dir()?;
    for dir in cwd.ancestors() {
        let m = dir.join("repos.toml");
        if m.is_file() {
            let r = manifest_roots(&m)?;
            if !r.is_empty() {
                return Ok((r, Some(m)));
            }
        }
    }
    let mut r = plain_roots(&[PathBuf::from(".")])?;
    r[0].name.clear();
    Ok((r, None))
}

/// `path` with the links resolved in as much of it as exists: a file about to be written has no canonical path.
pub(crate) fn resolved(path: &Path) -> Option<PathBuf> {
    let path = std::path::absolute(path).ok()?;
    path.ancestors().find_map(|dir| {
        let under = path.strip_prefix(dir).ok()?;
        Some(dir.canonicalize().ok()?.join(under))
    })
}

/// Whether `path` is in the `work/` folder beside a `repos.toml`: a workspace's employer folder, which is never read,
/// however it was named.
pub(crate) fn in_employer_folder(path: &Path) -> bool {
    // As it was written and where it leads: the folder may be a link, and so may the way into it.
    [std::path::absolute(path).ok(), resolved(path)]
        .into_iter()
        .flatten()
        .any(|p| {
            p.ancestors().any(|dir| {
                dir.file_name().is_some_and(|n| n == "work")
                    && dir.parent().is_some_and(|w| w.join("repos.toml").is_file())
            })
        })
}

/// Roots from plain paths: the directory name is the repo name; a clash gets its parent's name too.
pub fn plain_roots(paths: &[PathBuf]) -> Result<Vec<Root>> {
    let mut roots: Vec<Root> = Vec::new();
    for p in paths {
        if in_employer_folder(p) {
            anyhow::bail!(
                "{} is in the employer folder, which is never read",
                p.display()
            );
        }
        let path = p
            .canonicalize()
            .with_context(|| format!("root {}", p.display()))?;
        let leaf = |p: &Path| {
            p.file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default()
        };
        let mut name = leaf(&path);
        if roots.iter().any(|r| r.name == name) {
            name = format!("{}-{}", path.parent().map(leaf).unwrap_or_default(), name);
        }
        roots.push(Root {
            name,
            path,
            skip: Vec::new(),
            lazy: false,
        });
    }
    let mut roots = with_worktrees(roots);
    // Nor a worktree that was put there.
    roots.retain(|r| !in_employer_folder(&r.path));
    Ok(roots)
}

/// Branch or short revision of a git checkout (works for `.git` dirs and worktree `.git` files).
fn git_branch(dir: &Path) -> Option<String> {
    let dot = dir.join(".git");
    let gitdir = if dot.is_dir() {
        dot
    } else {
        let text = std::fs::read_to_string(&dot).ok()?;
        let rel = text
            .lines()
            .find_map(|l| l.trim().strip_prefix("gitdir:"))?
            .trim();
        let p = PathBuf::from(rel);
        if p.is_absolute() { p } else { dir.join(p) }
    };
    let head = std::fs::read_to_string(gitdir.join("HEAD")).ok()?;
    let head = head.trim();
    if let Some(r) = head.strip_prefix("ref:") {
        let r = r.trim();
        let name = r.strip_prefix("refs/heads/").unwrap_or(r);
        return (!name.is_empty()).then(|| name.replace('/', "-"));
    }
    (head.len() >= 7).then(|| head[..7].to_string())
}

/// Active git worktrees live under `<repo>/.claude/worktrees/<name>`. Each becomes its own tree root
/// named `<repo>@<branch-or-dir>`; the main tree skips those directories so files are indexed once.
fn with_worktrees(mut roots: Vec<Root>) -> Vec<Root> {
    let originals = roots.clone();
    // Canonical paths of roots already known, so checking each worktree is O(1) instead of re-canonicalizing every root per candidate.
    let mut known: std::collections::HashSet<PathBuf> = roots
        .iter()
        .filter_map(|r| r.path.canonicalize().ok())
        .collect();
    for root in originals {
        let base_dir = root.path.join(".claude/worktrees");
        let Ok(base_meta) = std::fs::symlink_metadata(&base_dir) else {
            continue;
        };
        if !base_meta.file_type().is_dir() {
            continue;
        }
        let (Ok(base_canon), Ok(root_canon)) = (base_dir.canonicalize(), root.path.canonicalize())
        else {
            continue;
        };
        if !base_canon.starts_with(&root_canon) {
            continue;
        }
        let Ok(entries) = std::fs::read_dir(&base_dir) else {
            continue;
        };
        let mut dirs: Vec<(PathBuf, PathBuf)> = Vec::new();
        for e in entries.flatten() {
            let path = e.path();
            let Ok(meta) = std::fs::symlink_metadata(&path) else {
                continue;
            };
            // Reject symlinks, sockets, nested links and anything not a real child directory.
            if !meta.file_type().is_dir() {
                continue;
            }
            let Ok(canon) = path.canonicalize() else {
                continue;
            };
            if !canon.starts_with(&base_canon) {
                continue;
            }
            dirs.push((path, canon));
        }
        dirs.sort_by(|a, b| a.0.cmp(&b.0));
        let base_name = if root.name.is_empty() {
            root.path
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| "root".to_string())
        } else {
            root.name.clone()
        };
        for (dir, canon) in dirs {
            if !known.insert(canon.clone()) {
                continue;
            }
            let label = git_branch(&canon).unwrap_or_else(|| {
                dir.file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_else(|| "worktree".to_string())
            });
            let mut name = format!("{base_name}@{label}");
            if roots.iter().any(|r| r.name == name) {
                let leaf = dir
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_default();
                name = format!("{base_name}@{label}-{leaf}");
            }
            if let Some(parent) = roots.iter_mut().find(|r| r.path == root.path)
                && let Ok(rel) = dir.strip_prefix(&parent.path)
            {
                parent.skip.push(rel.to_path_buf());
            }
            roots.push(Root {
                name,
                path: canon,
                skip: Vec::new(),
                lazy: true,
            });
        }
    }
    roots
}

/// What moved in one root since it was indexed.
struct Moved {
    candidates: Vec<Candidate>,
    removed: Vec<(String, String)>,
    refused: Vec<(String, String)>,
}

/// What the last refresh of every file left beside the store.
pub(crate) struct LastRefresh {
    /// How long ago it ended.
    pub ago: Duration,
    pub took: Duration,
    /// When it began comparing; None if the stamp does not say.
    pub began: Option<SystemTime>,
}

/// When a file was last written, renamed or had its times set; for one that is gone, when the nearest directory
/// still there was changed.
fn changed_at(path: &Path) -> Option<SystemTime> {
    let meta = path
        .ancestors()
        .find_map(|p| std::fs::symlink_metadata(p).ok())?;
    let written = meta.modified().ok();
    // A copy or an unpacked archive can keep an old time of writing; the inode's own time still moves.
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let inode = u64::try_from(meta.ctime())
            .ok()
            .map(|s| UNIX_EPOCH + Duration::new(s, meta.ctime_nsec() as u32));
        written.max(inode)
    }
    #[cfg(not(unix))]
    written
}

fn stamp(path: &Path) -> Option<(i64, i64)> {
    let meta = std::fs::symlink_metadata(path).ok()?;
    if !meta.is_file() {
        return None;
    }
    let mtime = meta
        .modified()
        .ok()
        .and_then(|m| m.duration_since(UNIX_EPOCH).ok())
        .map_or(0, |d| d.as_nanos() as i64);
    Some((mtime, meta.len() as i64))
}

/// The walk skips dot files and dot directories; a listing from git has them.
pub(crate) fn hidden(rel: &str) -> bool {
    rel.split('/').any(|part| part.starts_with('.'))
}

/// None when only a full refresh can answer: git failed, or a module manifest changed.
fn sync_root(
    root: &Root,
    left_out: &[PathBuf],
    known: &FileRows,
    before: &[&str],
    manifests: &HashMap<(String, String), (i64, i64)>,
    manifests_before: &[&str],
) -> Option<Moved> {
    let own = |rel: &str| {
        !hidden(rel)
            && (left_out.is_empty() || {
                let full = root.path.join(rel);
                !left_out.iter().any(|d| full.starts_with(d))
            })
    };
    let (listed, mut refused) = crate::git::files(&root.path)?;
    let listed: Vec<String> = listed
        .into_iter()
        .filter(|rel| {
            (Lang::from_path(rel).is_some()
                || script_lang(&root.path.join(rel), rel).is_some()
                || is_manifest(rel))
                && own(rel)
        })
        .collect();
    refused.retain(|rel| own(rel));
    let mut moved = Moved {
        candidates: Vec::new(),
        removed: Vec::new(),
        refused: Vec::new(),
    };
    let mut fresh: Vec<&String> = Vec::new();
    for rel in &listed {
        let key = (root.name.clone(), rel.clone());
        if is_manifest(rel) {
            match manifests.get(&key) {
                Some(&had) if stamp(&root.path.join(rel)) == Some(had) => {}
                _ => fresh.push(rel),
            }
        }
        if lang_of(&root.path.join(rel), rel).is_some() && !known.contains_key(&key) {
            fresh.push(rel);
        }
    }
    // Tracked files that match an ignore rule are listed by git and left out by the walk.
    if !fresh.is_empty() {
        let ignored: std::collections::HashSet<String> = crate::git::tracked_ignored(&root.path)
            .into_iter()
            .collect();
        fresh.retain(|rel| !ignored.contains(*rel));
    }
    if fresh.iter().any(|rel| is_manifest(rel)) {
        return None;
    }
    if manifests_before
        .iter()
        .any(|rel| stamp(&root.path.join(rel)).is_none())
    {
        return None;
    }
    for rel in fresh {
        let path = root.path.join(rel);
        if let (Some(lang), Some((mtime, size))) = (lang_of(&path, rel), stamp(&path)) {
            let key = (root.name.clone(), rel.clone());
            moved.candidates.push((key, path, lang, mtime, size));
        }
    }
    for &rel in before {
        let key = (root.name.clone(), rel.to_string());
        let path = root.path.join(rel);
        match stamp(&path) {
            Some((mtime, size)) => {
                let (_, had_mtime, had_size, _) = known[&key];
                if (mtime, size) != (had_mtime, had_size) {
                    match lang_of(&path, rel) {
                        Some(lang) => moved.candidates.push((key, path, lang, mtime, size)),
                        // Its language is no longer configured.
                        None => moved.removed.push(key),
                    }
                }
            }
            None => {
                if std::fs::metadata(&path).is_err_and(|e| e.kind() != std::io::ErrorKind::NotFound)
                {
                    refused.push(rel.to_string());
                }
                moved.removed.push(key);
            }
        }
    }
    moved.refused = refused
        .into_iter()
        .map(|rel| (root.name.clone(), rel))
        .collect();
    Some(moved)
}

struct Parsed {
    repo: String,
    rel: String,
    lang: Lang,
    mtime: i64,
    size: i64,
    hash: String,
    parts: Vec<Part>,
    imports: Vec<String>,
    errors: Vec<parse::SyntaxError>,
    entries: Vec<entry::Entry>,
}

/// A manifest file seen in the walk: it makes a module of its directory.
struct Manifest {
    repo: String,
    rel: String,
    mtime: i64,
    size: i64,
    abs: PathBuf,
}

/// Language of an extensionless file from its shebang. Only the first line is read, and only when the file
/// starts with `#!`.
fn script_lang(path: &Path, rel: &str) -> Option<Lang> {
    use std::io::{BufRead, Read};
    if rel.rsplit('/').next()?.contains('.') {
        return None;
    }
    let mut f = std::io::BufReader::new(std::fs::File::open(path).ok()?);
    let mut magic = [0u8; 2];
    f.read_exact(&mut magic).ok()?;
    if &magic != b"#!" {
        return None;
    }
    let mut line = Vec::new();
    f.read_until(b'\n', &mut line).ok()?;
    Lang::from_shebang(&format!("#!{}", String::from_utf8_lossy(&line)))
}

/// A file's language from its extension or, for an extensionless script, its shebang.
fn lang_of(path: &Path, rel: &str) -> Option<Lang> {
    Lang::from_path(rel).or_else(|| script_lang(path, rel))
}

fn is_manifest(rel: &str) -> bool {
    let leaf = rel.rsplit('/').next().unwrap_or(rel);
    matches!(
        leaf,
        "Cargo.toml" | "package.json" | "pyproject.toml" | "go.mod"
    ) || leaf.ends_with(".csproj")
}

/// (name, kind) of the module a manifest declares; None when it declares none (a bare cargo workspace).
fn module_of(rel: &str, text: &str) -> Option<(String, &'static str)> {
    let leaf = rel.rsplit('/').next().unwrap_or(rel);
    let dir_name = || {
        rel.rsplit('/')
            .nth(1)
            .filter(|d| !d.is_empty())
            .unwrap_or("(root)")
            .to_string()
    };
    match leaf {
        "Cargo.toml" => {
            let v: toml::Value = toml::from_str(text).ok()?;
            let n = v.get("package")?.get("name")?.as_str()?;
            Some((n.to_string(), "cargo"))
        }
        "package.json" => {
            let v: serde_json::Value = serde_json::from_str(text).ok()?;
            let n = v
                .get("name")
                .and_then(|n| n.as_str())
                .map_or_else(dir_name, str::to_string);
            Some((n, "npm"))
        }
        "pyproject.toml" => {
            let v: toml::Value = toml::from_str(text).ok()?;
            let n = v
                .get("project")
                .and_then(|p| p.get("name"))
                .or_else(|| {
                    v.get("tool")
                        .and_then(|t| t.get("poetry"))
                        .and_then(|p| p.get("name"))
                })
                .and_then(|n| n.as_str())
                .map_or_else(dir_name, str::to_string);
            Some((n, "python"))
        }
        "go.mod" => {
            let n = text
                .lines()
                .find_map(|l| l.trim().strip_prefix("module "))
                .map_or_else(dir_name, |m| m.trim().to_string());
            Some((n, "go"))
        }
        _ => {
            let stem = leaf.strip_suffix(".csproj")?;
            Some((stem.to_string(), "dotnet"))
        }
    }
}

/// Rebuild the module table when the set of manifests (or one of them) changed since the last refresh.
fn rebuild_modules(
    tx: &rusqlite::Transaction,
    seen: &[Manifest],
    only: Option<&BTreeSet<String>>,
) -> Result<()> {
    match only {
        None => rebuild_modules_of(tx, seen, None),
        Some(repos) => repos
            .iter()
            .try_for_each(|repo| rebuild_modules_of(tx, seen, Some(repo))),
    }
}

/// The modules of one repo, or of all without a name, rewritten when a manifest changed.
fn rebuild_modules_of(
    tx: &rusqlite::Transaction,
    seen: &[Manifest],
    repo: Option<&str>,
) -> Result<()> {
    let seen: Vec<&Manifest> = seen
        .iter()
        .filter(|m| repo.is_none_or(|r| m.repo == r))
        .collect();
    let mut have: Vec<(String, String, i64, i64)> = {
        let mut st = tx
            .prepare("SELECT repo, path, mtime, size FROM manifests WHERE ?1 IS NULL OR repo=?1")?;
        st.query_map([repo], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))?
            .collect::<rusqlite::Result<_>>()?
    };
    let mut now: Vec<(String, String, i64, i64)> = seen
        .iter()
        .map(|m| (m.repo.clone(), m.rel.clone(), m.mtime, m.size))
        .collect();
    have.sort();
    now.sort();
    if have == now {
        return Ok(());
    }
    tx.execute("DELETE FROM manifests WHERE ?1 IS NULL OR repo=?1", [repo])?;
    tx.execute("DELETE FROM modules WHERE ?1 IS NULL OR repo=?1", [repo])?;
    for m in seen {
        tx.execute(
            "INSERT INTO manifests(repo, path, mtime, size) VALUES(?1,?2,?3,?4)",
            params![m.repo, m.rel, m.mtime, m.size],
        )?;
        let Ok(bytes) = std::fs::read(&m.abs) else {
            continue;
        };
        let Some((name, kind)) = module_of(&m.rel, &crate::parse::readable(&bytes)) else {
            continue;
        };
        let dir = m.rel.rsplit_once('/').map_or("", |(d, _)| d);
        tx.execute(
            "INSERT INTO modules(repo, dir, name, kind) VALUES(?1,?2,?3,?4)",
            params![m.repo, dir, name, kind],
        )?;
    }
    Ok(())
}

/// How long a connection waits for another process' write lock before failing.
pub(crate) const LOCK_WAIT: std::time::Duration = std::time::Duration::from_secs(5);

pub(crate) fn is_busy(e: &rusqlite::Error) -> bool {
    matches!(
        e,
        rusqlite::Error::SqliteFailure(err, _)
            if matches!(
                err.code,
                rusqlite::ErrorCode::DatabaseBusy | rusqlite::ErrorCode::DatabaseLocked
            )
    )
}

/// Ensure the store is in WAL mode. `PRAGMA journal_mode=WAL` needs an exclusive lock and fails
/// immediately with SQLITE_BUSY instead of waiting, so retry it while another process switches.
pub(crate) fn ensure_wal(conn: &Connection) -> Result<()> {
    let deadline = Instant::now() + LOCK_WAIT;
    loop {
        let step = (|| -> Result<()> {
            let mode: String = conn.query_row("PRAGMA journal_mode", [], |r| r.get(0))?;
            if !mode.eq_ignore_ascii_case("wal") {
                conn.execute_batch("PRAGMA journal_mode=WAL;")?;
            }
            Ok(())
        })();
        match step {
            Ok(()) => return Ok(()),
            Err(e)
                if e.downcast_ref::<rusqlite::Error>().is_some_and(is_busy)
                    && Instant::now() < deadline =>
            {
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
            Err(e) => return Err(e),
        }
    }
}

/// The path, inside `root`, a walk was refused. None for an error that hides no file: one that vanished
/// between listing and reading, or a bad ignore rule.
pub(crate) fn refusal(e: &ignore::Error, root: &Path) -> Option<String> {
    fn path(e: &ignore::Error) -> Option<&Path> {
        match e {
            ignore::Error::WithPath { path, .. } => Some(path),
            ignore::Error::WithDepth { err, .. } | ignore::Error::WithLineNumber { err, .. } => {
                path(err)
            }
            _ => None,
        }
    }
    if e.io_error()?.kind() == std::io::ErrorKind::NotFound {
        return None;
    }
    let at = path(e).unwrap_or(root);
    let rel = at.strip_prefix(root).unwrap_or(at);
    Some(rel.to_string_lossy().replace('\\', "/"))
}

/// The line naming what an answer could not look in, or nothing. `repo` alone is the repo's own folder.
pub(crate) fn could_not_read<'a>(paths: impl Iterator<Item = (&'a str, &'a str)>) -> String {
    let named: std::collections::BTreeSet<String> = paths
        .map(|(repo, rel)| match (repo, rel) {
            ("", "") => "the repo folder".to_string(),
            (repo, "") => repo.to_string(),
            (repo, rel) => crate::lookup::place(repo, rel),
        })
        .collect();
    if named.is_empty() {
        return String::new();
    }
    let named: Vec<String> = named.into_iter().collect();
    format!("could not be read: {}\n", named.join(", "))
}

type FileRows = HashMap<(String, String), (i64, i64, i64, String)>;

/// What the index holds of each file, of the repos in `only` when given. One read by another parser version, or parsed
/// under another description of its language than today's, has a stamp and hash that no file has, so it is read again.
/// `abs` resolves a stored repo and path to the file on disk, for languages read from a file's first line.
fn known_files(
    conn: &Connection,
    only: Option<&BTreeSet<String>>,
    abs: &dyn Fn(&str, &str) -> PathBuf,
) -> rusqlite::Result<FileRows> {
    let all = "SELECT f.repo, f.path, f.id, f.mtime, f.size, f.hash, l.revision, p.version FROM files f
               LEFT JOIN file_language l ON l.repo=f.repo AND l.path=f.path
               LEFT JOIN parsed_by p ON p.repo=f.repo AND p.path=f.path AND p.design=0 AND p.hash=f.hash";
    let row = |r: &rusqlite::Row| {
        let repo: String = r.get(0)?;
        let path: String = r.get(1)?;
        let parsed_as: Option<String> = r.get(6)?;
        let ours = r.get::<_, Option<i64>>(7)? == Some(PARSER_VERSION);
        let revision = lang_of(&abs(&repo, &path), &path).and_then(Lang::revision);
        let held = if ours && parsed_as.as_deref() == revision {
            (r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?)
        } else {
            (r.get(2)?, -1, -1, String::new())
        };
        Ok(((repo, path), held))
    };
    let Some(repos) = only else {
        return conn.prepare(all)?.query_map([], row)?.collect();
    };
    let mut st = conn.prepare(&format!("{all} WHERE f.repo=?1"))?;
    let mut out = FileRows::new();
    for repo in repos {
        for file in st.query_map([repo], row)? {
            let (key, value) = file?;
            out.insert(key, value);
        }
    }
    Ok(out)
}

impl Drop for Store {
    fn drop(&mut self) {
        self.keep_facts();
    }
}

impl Store {
    /// A store of other people's code opened for reading and nothing else: not created, rebuilt or added to, and no
    /// lock taken. `Err` holds the schema version of one this binary cannot read.
    pub(crate) fn read_only(db: &Path) -> Result<std::result::Result<Store, i64>> {
        let flags = OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX;
        let conn = Connection::open_with_flags(db, flags)?;
        conn.busy_timeout(LOCK_WAIT)?;
        let have: i64 = conn.query_row("PRAGMA user_version", [], |r| r.get(0))?;
        Ok(match have {
            SCHEMA_VERSION => Ok(Store {
                root: PathBuf::new(),
                roots: Vec::new(),
                conn,
                code_only: true,
                refused: Vec::new(),
                activated: std::collections::HashSet::new(),
                background: None,
                facts_path: None,
                facts: OnceCell::new(),
                gather_from: None,
                copied: Cell::new(0),
            }),
            other => Err(other),
        })
    }

    pub(crate) const SCHEMA: i64 = SCHEMA_VERSION;

    /// Whether the database has a table or index of this name.
    pub(crate) fn has(&self, name: &str) -> Result<bool> {
        Ok(self.conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE name=?1)",
            [name],
            |r| r.get(0),
        )?)
    }

    pub fn open(root: &Path, db: Option<&Path>) -> Result<Store> {
        let root = root
            .canonicalize()
            .with_context(|| format!("root {}", root.display()))?;
        Store::open_roots(
            vec![Root {
                name: String::new(),
                path: root,
                skip: Vec::new(),
                lazy: false,
            }],
            db,
        )
    }

    /// One store over many roots. A single unnamed root is the per-root store of v0.
    pub fn open_roots(roots: Vec<Root>, db: Option<&Path>) -> Result<Store> {
        Store::open_with(roots, db, None)
    }

    /// As `open_roots`, with the facts of a workspace named apart from the index (`facts::beside`). Without them the
    /// facts sit beside the index database, so a database named by hand never writes into a workspace's.
    pub fn open_with(roots: Vec<Root>, db: Option<&Path>, facts: Option<PathBuf>) -> Result<Store> {
        // A store named by file may hold no repo at all: the refresh then empties it.
        if db.is_none() && roots.is_empty() {
            anyhow::bail!("no roots to index");
        }
        // Only the workspace's own index, under its default name, has earlier indexes beside it.
        let workspace = facts.is_some() && db.is_none();
        let first = roots.first().map(|r| r.path.clone()).unwrap_or_default();
        let db = db
            .map(Path::to_path_buf)
            .unwrap_or_else(|| default_db_roots(&roots));
        if let Some(dir) = db.parent() {
            std::fs::create_dir_all(dir)
                .with_context(|| format!("create the index folder {}", dir.display()))?;
        }
        let facts_path = facts.unwrap_or_else(|| crate::facts::beside_index(&db));
        let conn = Connection::open(&db).with_context(|| format!("open {}", db.display()))?;
        // Parallel agents/processes contend on one store; wait for the write lock instead of failing.
        conn.busy_timeout(LOCK_WAIT)?;
        conn.execute_batch(CONN_PRAGMAS)
            .context("pragma synchronous")?;
        let have: i64 = conn
            .query_row("PRAGMA user_version", [], |r| r.get(0))
            .context("read user_version")?;
        if have != SCHEMA_VERSION {
            // A fresh DB's WAL switch takes an exclusive lock that ignores the busy handler, so
            // retry it here; parallel first-run processes then serialize on BEGIN IMMEDIATE below.
            ensure_wal(&conn).context("set journal_mode WAL")?;
            // Serialize first-run schema creation: a deferred check can race and drop another
            // process's tables between DROP and CREATE.
            conn.execute_batch("BEGIN IMMEDIATE;")
                .context("begin immediate schema init")?;
            let mut moved = None;
            let init = (|| -> Result<()> {
                let have: i64 = conn.query_row("PRAGMA user_version", [], |r| r.get(0))?;
                if have == SCHEMA_VERSION {
                    return Ok(());
                }
                // An index from before the facts database may hold the only copy of its facts.
                if crate::facts::held(&conn)? {
                    let facts = crate::facts::open(&facts_path)?;
                    crate::facts::take(&conn, &facts, &db)?;
                    moved = Some(facts);
                }
                conn.execute_batch(
                    "DROP TABLE IF EXISTS parts_fts; DROP TABLE IF EXISTS parts; DROP TABLE IF EXISTS files;
                     DROP TABLE IF EXISTS refs; DROP TABLE IF EXISTS imports; DROP TABLE IF EXISTS manifests; DROP TABLE IF EXISTS modules;
                     DROP TABLE IF EXISTS change_misses;
                     DROP TABLE IF EXISTS syntax_errors; DROP TABLE IF EXISTS codex_waivers; DROP TABLE IF EXISTS codex_claims;
                     DROP TABLE IF EXISTS ledger; DROP TABLE IF EXISTS proofs; DROP TABLE IF EXISTS campaigns;
                     DROP TABLE IF EXISTS campaign_items; DROP TABLE IF EXISTS notified_findings;
                     DROP TABLE IF EXISTS bug_links; DROP TABLE IF EXISTS bugs;
                     DROP TABLE IF EXISTS root_cause_members; DROP TABLE IF EXISTS root_cause_groups;
                     DROP TABLE IF EXISTS test_failures; DROP TABLE IF EXISTS coverage;
                     DROP TABLE IF EXISTS file_cochange; DROP TABLE IF EXISTS file_history;
                     DROP TABLE IF EXISTS external_findings;
                     DROP TABLE IF EXISTS design_misses; DROP TABLE IF EXISTS design_taken; DROP TABLE IF EXISTS design_evidence;
                     DROP TABLE IF EXISTS design_token_uses; DROP TABLE IF EXISTS design_rationale; DROP TABLE IF EXISTS design_notes; DROP TABLE IF EXISTS design_parts; DROP TABLE IF EXISTS design_files;
                     DROP TABLE IF EXISTS reference_empty; DROP TABLE IF EXISTS reference_sizes;",
                )?;
                conn.execute_batch(SCHEMA)?;
                conn.execute_batch(crate::facts::MOVED_TABLES)?;
                conn.execute_batch(&format!("PRAGMA user_version={SCHEMA_VERSION};"))?;
                Ok(())
            })();
            if let Err(e) = init {
                let _ = conn.execute_batch("ROLLBACK;");
                return Err(e);
            }
            conn.execute_batch("COMMIT;")
                .context("commit schema init")?;
            if let Some(facts) = moved {
                crate::facts::forget(&facts, &db)?;
            }
        }
        add_missing(&conn).context("add proof tables")?;
        let store = Store {
            root: first,
            roots,
            conn,
            code_only: false,
            refused: Vec::new(),
            background: None,
            activated: std::collections::HashSet::new(),
            gather_from: workspace.then_some(db.clone()),
            facts_path: Some(facts_path),
            facts: OnceCell::new(),
            copied: Cell::new(0),
        };
        store.take_left_facts(&db)?;
        // A workspace's first facts database: gather now, while the indexes of earlier repo lists are still there.
        // Later ones are read again when something opens the facts.
        if workspace
            && store.facts_path.as_ref().is_some_and(|p| !p.exists())
            && let Err(e) = store.facts()
        {
            eprintln!("brickyard: facts not opened: {e:#}");
        }
        Ok(store)
    }

    /// Move what an older binary wrote into this index's tables. A read when there is nothing to move.
    fn take_left_facts(&self, db: &Path) -> Result<()> {
        if !crate::facts::held(&self.conn)? {
            return Ok(());
        }
        let facts = self.facts()?;
        let tx = rusqlite::Transaction::new_unchecked(
            &self.conn,
            rusqlite::TransactionBehavior::Immediate,
        )?;
        crate::facts::take(&tx, facts, db)?;
        tx.commit()?;
        crate::facts::forget(facts, db)
    }

    /// Run `write` as one commit of the facts: a report of thousands of rows costs one sync, and one that fails or
    /// is killed part way leaves none of them.
    pub(crate) fn in_one_commit<T>(&self, write: impl FnOnce() -> Result<T>) -> Result<T> {
        let tx = rusqlite::Transaction::new_unchecked(
            self.facts()?,
            rusqlite::TransactionBehavior::Immediate,
        )?;
        let out = write()?;
        tx.commit()?;
        Ok(out)
    }

    /// The facts database: test results, coverage, waivers, bugs, the ledger (see `facts`).
    pub fn facts(&self) -> Result<&Connection> {
        if let Some(conn) = self.facts.get() {
            return Ok(conn);
        }
        let path = self
            .facts_path
            .as_deref()
            .context("a read-only store holds no facts")?;
        let conn = crate::facts::open(path)?;
        if let Some(index) = &self.gather_from {
            let repos = self
                .roots
                .iter()
                .map(|r| base_repo(&r.name).to_string())
                .collect();
            crate::facts::gather(&conn, index, &repos)?;
        }
        Ok(self.facts.get_or_init(|| conn))
    }

    pub fn facts_path(&self) -> Option<&Path> {
        self.facts_path.as_deref()
    }

    /// Refresh the facts' backup copy when rows changed since the last one. Runs when a store closes; a long-lived
    /// one calls it after each answer. A copy that cannot be written is said, and fails nothing.
    pub fn keep_facts(&self) {
        let (Some(conn), Some(path)) = (self.facts.get(), self.facts_path.as_deref()) else {
            return;
        };
        let now = conn.total_changes();
        if now == self.copied.get() {
            return;
        }
        match crate::facts::keep_copy(conn, path) {
            Ok(()) => self.copied.set(now),
            Err(e) => eprintln!("brickyard: no backup copy of {}: {e:#}", path.display()),
        }
    }

    /// The root of a linked worktree of `repo` at `dir`, added when the store does not list it yet, and active. Its
    /// name, and whether the store has to be refreshed to read it.
    pub(crate) fn worktree_root(&mut self, repo: &str, dir: &Path) -> (String, bool) {
        let listed = self
            .roots
            .iter()
            .find(|r| r.path.canonicalize().is_ok_and(|p| p == dir))
            .map(|r| r.name.clone());
        let name = listed.unwrap_or_else(|| {
            let leaf = dir
                .file_name()
                .map_or_else(String::new, |n| n.to_string_lossy().into_owned());
            let base = if repo.is_empty() { "repo" } else { repo };
            let label = git_branch(dir).unwrap_or_else(|| leaf.clone());
            let mut name = format!("{base}@{label}");
            if self.roots.iter().any(|r| r.name == name) {
                name = format!("{base}@{label}-{leaf}");
            }
            self.roots.push(Root {
                name: name.clone(),
                path: dir.to_path_buf(),
                skip: Vec::new(),
                lazy: true,
            });
            name
        });
        let added = self.activate(&name);
        (name, added)
    }

    /// Index a discovered worktree root on first reference. Returns true when it was newly activated.
    pub fn activate(&mut self, name: &str) -> bool {
        if !self.roots.iter().any(|r| r.name == name && r.lazy) {
            return false;
        }
        self.activated.insert(name.to_string())
    }

    /// Repos that already carry persisted code, manifest, design or take rows, so a lazy worktree
    /// stays active after reopen. Modules derive from manifests, design parts/token uses from design
    /// files, and evidence is external ingest (not tree content), so they need no extra union arm.
    pub fn indexed_repos(&self) -> Result<std::collections::HashSet<String>> {
        let mut st = self.conn.prepare(
            "SELECT repo FROM files
             UNION SELECT repo FROM manifests
             UNION SELECT repo FROM design_files
             UNION SELECT repo FROM design_notes",
        )?;
        let rows = st.query_map([], |r| r.get::<_, String>(0))?;
        let mut repos: std::collections::HashSet<String> = rows.collect::<rusqlite::Result<_>>()?;
        // A take is recorded in the facts; a store that never opened them has none of its own to keep active.
        if self.facts_path.as_ref().is_some_and(|p| p.exists()) {
            let mut st = self
                .facts()?
                .prepare("SELECT DISTINCT repo FROM design_taken")?;
            for repo in st.query_map([], |r| r.get::<_, String>(0))? {
                repos.insert(repo?);
            }
        }
        Ok(repos)
    }

    /// The repo a directory belongs to, a worktree counting as its repo. None outside every root, and at the top of a
    /// root that holds other roots: there the caller could mean any of them.
    pub fn repo_at(&self, dir: &Path) -> Option<&str> {
        let dir = dir.canonicalize().ok()?;
        let root = self
            .roots
            .iter()
            .filter_map(|r| Some((r, r.path.canonicalize().ok()?)))
            .filter(|(_, path)| dir.starts_with(path))
            .max_by_key(|(_, path)| path.components().count());
        let (root, path) = root?;
        let holds_others = self
            .roots
            .iter()
            .any(|r| !r.lazy && r.path != root.path && r.path.starts_with(&root.path));
        if dir == path && holds_others {
            return None;
        }
        Some(base_repo(&root.name))
    }

    /// Whether a lazy root was explicitly activated in this process.
    pub(crate) fn is_activated(&self, name: &str) -> bool {
        self.activated.contains(name)
    }

    /// Activate every lazy worktree root a request names (`repo@branch`, `repo@branch:path...`,
    /// or `--flag=repo@branch`), points into by path, or already indexed (design-only included).
    pub fn activate_mentions<S: AsRef<str>>(
        &mut self,
        mentions: impl IntoIterator<Item = S>,
    ) -> bool {
        let lazy: Vec<(String, PathBuf)> = self
            .roots
            .iter()
            .filter(|r| r.lazy)
            .map(|r| (r.name.clone(), r.path.clone()))
            .collect();
        let mut any = false;
        for mention in mentions {
            let raw = mention.as_ref();
            if raw.is_empty() {
                continue;
            }
            // clap accepts `--repo=alpha@w1` as one token; match the value too, not just `--repo`.
            let value = raw
                .strip_prefix("--")
                .and_then(|rest| rest.split_once('='))
                .map(|(_, v)| v);
            for text in std::iter::once(raw).chain(value) {
                if text.is_empty() {
                    continue;
                }
                let path = (text.contains('/') || text.contains('\\'))
                    .then(|| Path::new(text).canonicalize().ok())
                    .flatten();
                for (name, root) in &lazy {
                    if text == name
                        || text.starts_with(&format!("{name}:"))
                        || path.as_ref().is_some_and(|p| p.starts_with(root))
                    {
                        any |= self.activate(name);
                    }
                }
            }
        }
        any
    }

    /// Absolute path of a file in a repo of this store.
    pub fn abs(&self, repo: &str, rel: &str) -> PathBuf {
        let root = self
            .roots
            .iter()
            .find(|r| r.name == repo)
            .map_or(&self.root, |r| &r.path);
        root.join(rel)
    }

    /// Worktrees are metadata until targeted or already indexed; indexing hundreds of stale sessions on every
    /// workspace refresh is not a cache, it is a full duplicate copy of every checkout.
    fn active_roots(&self, indexed: &std::collections::HashSet<String>) -> Vec<&Root> {
        self.roots
            .iter()
            .filter(|root| {
                !(root.lazy
                    && !self.activated.contains(&root.name)
                    && !indexed.contains(&root.name))
            })
            .collect()
    }

    /// Directories under `root` that are not its own: a root nested inside is read as its own repo, not twice.
    pub(crate) fn left_out(&self, root: &Root) -> Vec<PathBuf> {
        self.roots
            .iter()
            .filter(|o| o.path != root.path && o.path.starts_with(&root.path))
            .map(|o| o.path.clone())
            .chain(root.skip.iter().map(|s| {
                if s.is_absolute() {
                    s.clone()
                } else {
                    root.path.join(s)
                }
            }))
            .collect()
    }

    /// The store's file; None for one held in memory.
    pub(crate) fn file(&self) -> Option<PathBuf> {
        self.conn
            .path()
            .filter(|p| !p.is_empty())
            .map(PathBuf::from)
    }

    /// A file that sits beside the store's.
    pub(crate) fn beside(&self, what: &str) -> Option<PathBuf> {
        Some(crate::fresh::beside(&self.file()?, what))
    }

    /// Notes that every source file was compared with the index, by a comparison that began at `began`.
    fn checked(&self, began: SystemTime) {
        if let Some(stamp) = self.beside("checked") {
            // Only the age a note prints comes from it: that of the files read, not of the last write.
            let _ = std::fs::File::create(stamp).and_then(|f| f.set_modified(began));
        }
    }

    /// Notes how long a refresh of every file took, ending now, and when it began comparing.
    pub(crate) fn refreshed(&self, took: Duration, began: SystemTime) {
        if let Some(stamp) = self.beside("refreshed") {
            let began = began.duration_since(UNIX_EPOCH).unwrap_or_default();
            // Without it the next answer starts a refresh.
            let _ = std::fs::write(stamp, format!("{} {}", took.as_micros(), began.as_micros()));
        }
    }

    /// The last refresh of every file.
    pub(crate) fn last_refresh(&self) -> Option<LastRefresh> {
        let stamp = self.beside("refreshed")?;
        let noted = std::fs::read_to_string(&stamp).ok()?;
        let mut noted = noted.split_whitespace().map(|n| n.parse().ok());
        let took = Duration::from_micros(noted.next()??);
        let began = noted
            .next()
            .flatten()
            .map(|at| UNIX_EPOCH + Duration::from_micros(at));
        let ago = std::fs::metadata(stamp)
            .ok()?
            .modified()
            .ok()?
            .elapsed()
            .ok()?;
        Some(LastRefresh { ago, took, began })
    }

    pub(crate) fn checked_ago(&self) -> Option<Duration> {
        let stamp = std::fs::metadata(self.beside("checked")?).ok()?;
        stamp.modified().ok()?.elapsed().ok()
    }

    /// Until this is dropped, every read sees the index as it was at the first one.
    pub(crate) fn snapshot(&self) -> Result<rusqlite::Transaction<'_>> {
        Ok(self.conn.unchecked_transaction()?)
    }

    /// Whether there is an index to answer from before anything is checked.
    pub(crate) fn answers_first(&self) -> Result<bool> {
        let indexed: bool = self
            .conn
            .query_row("SELECT EXISTS(SELECT 1 FROM files)", [], |r| r.get(0))?;
        Ok(indexed && crate::words::ready(&self.conn)?)
    }

    /// Whether any of these files is not the one the index read: changed since, gone, read by another parser
    /// version or under another description of its language, or source it has never read.
    pub(crate) fn moved(&self, files: &[(String, String)]) -> Result<bool> {
        let mut had = self.conn.prepare(
            "SELECT f.mtime, f.size, l.revision, p.version FROM files f
             LEFT JOIN file_language l ON l.repo=f.repo AND l.path=f.path
             LEFT JOIN parsed_by p ON p.repo=f.repo AND p.path=f.path AND p.design=0 AND p.hash=f.hash
             WHERE f.repo = ?1 AND f.path = ?2",
        )?;
        let files: std::collections::BTreeSet<&(String, String)> = files.iter().collect();
        for (repo, path) in files {
            type Row = (i64, i64, Option<String>, Option<i64>);
            let row: Option<Row> = had
                .query_row([repo, path], |r| {
                    Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))
                })
                .optional()?;
            let disk = self.abs(repo, path);
            let read = match row {
                Some((mtime, size, parsed_as, version)) => {
                    version == Some(PARSER_VERSION)
                        && stamp(&disk) == Some((mtime, size))
                        && parsed_as.as_deref() == lang_of(&disk, path).and_then(Lang::revision)
                }
                None => lang_of(&disk, path).is_none(),
            };
            if !read {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// The refresh a lookup needs: source files only, listed by git so that no tree is walked, and no write when
    /// none moved. Design facts, find's word index and the module table wait for the next full refresh, which this
    /// falls back to where only the walk can tell: a first index, a plain directory, a changed manifest.
    /// When files were read into or dropped from the index, which leaves the rest for a full refresh: the newest
    /// time one of those changes was made.
    pub fn sync(&mut self) -> Result<Option<SystemTime>> {
        let began = SystemTime::now();
        let roots = &self.roots;
        let fallback = &self.root;
        let abs = |repo: &str, rel: &str| -> PathBuf {
            roots
                .iter()
                .find(|r| r.name == repo)
                .map_or(fallback, |r| &r.path)
                .join(rel)
        };
        let known = known_files(&self.conn, None, &abs)?;
        let indexed = self.indexed_repos()?;
        let active = self.active_roots(&indexed);
        if known.is_empty() || !active.iter().all(|r| crate::git::checkout(&r.path)) {
            return self.refresh().map(|_| None);
        }
        let manifests: HashMap<(String, String), (i64, i64)> = {
            let mut st = self
                .conn
                .prepare("SELECT repo, path, mtime, size FROM manifests")?;
            let rows =
                st.query_map([], |r| Ok(((r.get(0)?, r.get(1)?), (r.get(2)?, r.get(3)?))))?;
            rows.collect::<rusqlite::Result<_>>()?
        };
        let mut before: HashMap<&str, Vec<&str>> = HashMap::new();
        for (repo, path) in known.keys() {
            before.entry(repo).or_default().push(path);
        }
        let mut listed_manifests: HashMap<&str, Vec<&str>> = HashMap::new();
        for (repo, path) in manifests.keys() {
            listed_manifests.entry(repo).or_default().push(path);
        }
        // The connection cannot cross threads: what the roots need of the store is taken first.
        let active: Vec<(&Root, Vec<PathBuf>)> =
            active.iter().map(|&r| (r, self.left_out(r))).collect();
        let moved: Vec<Option<Moved>> = active
            .par_iter()
            .map(|(root, left_out)| {
                let name = root.name.as_str();
                let empty = Vec::new();
                sync_root(
                    root,
                    left_out,
                    &known,
                    before.get(name).unwrap_or(&empty),
                    &manifests,
                    listed_manifests.get(name).unwrap_or(&empty),
                )
            })
            .collect();
        let mut candidates = Vec::new();
        let mut removed = Vec::new();
        let mut refused = Vec::new();
        for m in moved {
            let Some(m) = m else {
                return self.refresh().map(|_| None);
            };
            candidates.extend(m.candidates);
            removed.extend(m.removed);
            refused.extend(m.refused);
        }
        self.refused = refused;
        if candidates.is_empty() && removed.is_empty() {
            self.checked(began);
            return Ok(None);
        }
        let edited = candidates
            .iter()
            .filter_map(|c| changed_at(&c.1))
            .chain(
                removed
                    .iter()
                    .filter_map(|(repo, path)| changed_at(&self.abs(repo, path))),
            )
            .max();
        let (parsed, unread) = parse_changed(candidates, &known);
        self.refused.extend(unread);
        let tx = self
            .conn
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let known_now = known_files(&tx, None, &abs)?;
        let mut components = write_parsed(
            &tx,
            &parsed,
            &known_now,
            &mut Refresh::default(),
            &mut BTreeSet::new(),
        )?;
        for key in &removed {
            if let Some((id, ..)) = known_now.get(key) {
                components |= crate::design::is_component_source(&key.1);
                drop_file_parts(&tx, *id)?;
                tx.execute("DELETE FROM files WHERE id=?1", [id])?;
                forget_file(&tx, key)?;
            }
        }
        if components {
            tx.execute("INSERT OR IGNORE INTO components_pending VALUES(1)", [])?;
        }
        tx.commit()?;
        // `find` ranks by these words, so a part read again goes in now.
        self.fill_words()?;
        self.checked(began);
        Ok(edited)
    }

    /// Puts the parts written since the last time into the word index; returns the roots by name.
    fn fill_words(&self) -> Result<Vec<(String, PathBuf)>> {
        let roots: Vec<(String, PathBuf)> = self
            .roots
            .iter()
            .map(|r| (r.name.clone(), r.path.clone()))
            .collect();
        // What changed is committed: with the lock taken by others the rest stays queued for the next one.
        if let Err(e) = crate::words::fill(&self.conn, &roots)
            && !e.downcast_ref::<rusqlite::Error>().is_some_and(is_busy)
        {
            return Err(e);
        }
        Ok(roots)
    }

    /// The line naming what the last refresh was not allowed to read, or nothing.
    pub fn unread(&self) -> String {
        could_not_read(self.refused.iter().map(|(r, p)| (r.as_str(), p.as_str())))
    }

    /// Bring the store in line with the files on disk; only changed files are reparsed.
    pub fn refresh(&mut self) -> Result<Refresh> {
        Ok(self.refresh_in(None)?.0)
    }

    /// `refresh` for the repos in `only`: no row of another is read or written, and one of them with no root loses
    /// its rows. Design files are indexed by a whole refresh alone. Also names the repos whose files changed.
    pub(crate) fn refresh_in(
        &mut self,
        only: Option<&BTreeSet<String>>,
    ) -> Result<(Refresh, BTreeSet<String>)> {
        let (t0, began) = (Instant::now(), SystemTime::now());
        type Key = (String, String);
        let mut changed = BTreeSet::new();
        let roots = &self.roots;
        let fallback = &self.root;
        let abs = |repo: &str, rel: &str| -> PathBuf {
            roots
                .iter()
                .find(|r| r.name == repo)
                .map_or(fallback, |r| &r.path)
                .join(rel)
        };
        let known = known_files(&self.conn, only, &abs)?;
        let known_repos = self.indexed_repos()?;
        // Worktrees are metadata until targeted or already indexed; indexing hundreds of stale sessions
        // on every workspace refresh is not a cache, it is a full duplicate copy of every checkout.
        let active: Vec<&Root> = self
            .active_roots(&known_repos)
            .into_iter()
            .filter(|root| only.is_none_or(|o| o.contains(&root.name)))
            .collect();
        type WalkOut = (
            Vec<Key>,
            Vec<(Key, PathBuf, Lang, i64, i64)>,
            Vec<Manifest>,
            Vec<crate::design::DesignFile>,
            Vec<(String, String, String)>,
            Vec<(String, String)>,
        );
        let active: Vec<(&Root, Vec<PathBuf>)> =
            active.iter().map(|&r| (r, self.left_out(r))).collect();
        // Each root is an independent tree: walk them in parallel, then merge in root order.
        let walked_roots: Vec<WalkOut> = active
            .par_iter()
            .map(|(root, left_out)| {
                let mut seen: Vec<Key> = Vec::new();
                let mut candidates = Vec::new();
                let mut manifests: Vec<Manifest> = Vec::new();
                let mut design_files: Vec<crate::design::DesignFile> = Vec::new();
                let mut design_notes: Vec<(String, String, String)> = Vec::new();
                let mut refused: Vec<(String, String)> = Vec::new();
                // Indexed design/manifest rows also mean this lazy root was active; refresh them normally.
                // A root nested inside this one is walked as its own repo, not twice.
                let nested = left_out.clone();
                let walker = ignore::WalkBuilder::new(&root.path)
                    .filter_entry(move |e| !nested.iter().any(|n| e.path() == n))
                    .build();
                for entry in walker {
                    let entry = match entry {
                        Ok(entry) => entry,
                        Err(e) => {
                            if let Some(rel) = refusal(&e, &root.path) {
                                refused.push((root.name.clone(), rel));
                            }
                            continue;
                        }
                    };
                    if !entry.file_type().is_some_and(|t| t.is_file()) {
                        continue;
                    }
                    let path = entry.path();
                    let rel = path
                        .strip_prefix(&root.path)
                        .unwrap_or(path)
                        .to_string_lossy()
                        .replace('\\', "/");
                    let lang = lang_of(path, &rel);
                    let manifest = is_manifest(&rel);
                    let design = crate::design::is_design_file(&rel);
                    let unsupported_design = crate::design::is_unsupported_design_file(&rel);
                    if lang.is_none() && !manifest && !design && !unsupported_design {
                        continue;
                    }
                    let meta = match entry.metadata() {
                        Ok(meta) => meta,
                        Err(e) => {
                            if refusal(&e, &root.path).is_some() {
                                refused.push((root.name.clone(), rel));
                            }
                            continue;
                        }
                    };
                    let mtime = meta
                        .modified()
                        .ok()
                        .and_then(|m| m.duration_since(UNIX_EPOCH).ok())
                        .map_or(0, |d| d.as_nanos() as i64);
                    let size = meta.len() as i64;
                    if manifest {
                        manifests.push(Manifest {
                            repo: root.name.clone(),
                            rel: rel.clone(),
                            mtime,
                            size,
                            abs: path.to_path_buf(),
                        });
                    }
                    if design {
                        design_files.push(crate::design::DesignFile {
                            repo: root.name.clone(),
                            rel: rel.clone(),
                            mtime,
                            size,
                            abs: path.to_path_buf(),
                        });
                    }
                    if unsupported_design {
                        design_notes.push((
                            root.name.clone(),
                            rel.clone(),
                            "unsupported design file (not parsed)".to_string(),
                        ));
                    }
                    let Some(lang) = lang else { continue };
                    let key = (root.name.clone(), rel);
                    seen.push(key.clone());
                    match known.get(&key) {
                        Some((_, m, s, _)) if *m == mtime && *s == size => {}
                        _ => candidates.push((key, path.to_path_buf(), lang, mtime, size)),
                    }
                }
                (
                    seen,
                    candidates,
                    manifests,
                    design_files,
                    design_notes,
                    refused,
                )
            })
            .collect();
        let mut seen: Vec<Key> = Vec::new();
        let mut candidates = Vec::new();
        let mut manifests: Vec<Manifest> = Vec::new();
        let mut design_files: Vec<crate::design::DesignFile> = Vec::new();
        let mut design_notes: Vec<(String, String, String)> = Vec::new();
        let mut refused: Vec<(String, String)> = Vec::new();
        for (s, c, m, d, n, r) in walked_roots {
            refused.extend(r);
            seen.extend(s);
            candidates.extend(c);
            manifests.extend(m);
            design_files.extend(d);
            design_notes.extend(n);
        }
        let walked = seen.len();
        let (parsed, unread) = parse_changed(candidates, &known);
        refused.extend(unread);
        // A run over some repos learns nothing about the others, so what they refused still stands.
        self.refused
            .retain(|(repo, _)| only.is_some_and(|o| !o.contains(repo)));
        self.refused.extend(refused);
        let mut out = Refresh {
            walked,
            ..Default::default()
        };
        let seen: std::collections::HashSet<&Key> = seen.iter().collect();
        // BEGIN IMMEDIATE + a re-read of known rows inside the lock: parallel refreshes wait for each
        // other instead of upgrading a deferred read txn and hitting SQLITE_BUSY/unique races.
        let tx = self
            .conn
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let known_now = known_files(&tx, only, &abs)?;
        let mut components_changed =
            write_parsed(&tx, &parsed, &known_now, &mut out, &mut changed)?;
        // A lookup refresh reparsed component sources since the design facts were last built. A refresh of some
        // repos builds none, so it leaves the mark.
        if only.is_none() {
            components_changed |= tx.execute("DELETE FROM components_pending", [])? > 0;
        }
        for (key, (id, ..)) in &known_now {
            if !seen.contains(key) {
                if crate::design::is_component_source(&key.1) {
                    components_changed = true;
                }
                drop_file_parts(&tx, *id)?;
                tx.execute("DELETE FROM files WHERE id=?1", [id])?;
                forget_file(&tx, key)?;
                changed.insert(key.0.clone());
                out.removed += 1;
            }
        }
        rebuild_modules(&tx, &manifests, only)?;
        tx.commit()?;
        let roots = self.fill_words()?;
        if !self.code_only && only.is_none() {
            crate::design::refresh(
                &mut self.conn,
                &roots,
                &design_files,
                &design_notes,
                components_changed,
            )?;
        }
        out.parts = match only {
            None => self
                .conn
                .query_row("SELECT count(*) FROM parts", [], |r| r.get::<_, i64>(0))?
                as usize,
            Some(repos) => {
                let mut st = self.conn.prepare(
                    "SELECT count(*) FROM parts p JOIN files f ON f.id=p.file_id WHERE f.repo=?1",
                )?;
                let mut parts = 0;
                for repo in repos {
                    parts += st.query_row([repo], |r| r.get::<_, i64>(0))?;
                }
                parts as usize
            }
        };
        if only.is_none() {
            self.checked(began);
            self.refreshed(t0.elapsed(), began);
        }
        out.ms = t0.elapsed().as_secs_f64() * 1e3;
        Ok((out, changed))
    }
}

type Candidate = ((String, String), PathBuf, Lang, i64, i64);

/// (repo, path) pairs.
type Unread = Vec<(String, String)>;

/// Read the files whose time or size moved, and parse those whose content did too. Also the ones that could not be read.
fn parse_changed(candidates: Vec<Candidate>, known: &FileRows) -> (Vec<(Parsed, f64)>, Unread) {
    let unread = std::sync::Mutex::new(Vec::new());
    let parsed = candidates
        .into_par_iter()
        .filter_map(|((repo, rel), path, lang, mtime, size)| {
            let t = Instant::now();
            let src = match std::fs::read(&path) {
                Ok(src) => src,
                Err(e) => {
                    if e.kind() != std::io::ErrorKind::NotFound
                        && let Ok(mut unread) = unread.lock()
                    {
                        unread.push((repo, rel));
                    }
                    return None;
                }
            };
            let hash = blake3::hash(&src).to_hex()[..32].to_string();
            let parsed = match known.get(&(repo.clone(), rel.clone())) {
                Some((_, _, _, h)) if *h == hash => None,
                // A failed parse writes nothing: the file keeps its parts and counts as unread, so it is tried again.
                _ => Some(parse::try_parse_file(lang, &src)?),
            };
            let ms = t.elapsed().as_secs_f64() * 1e3;
            let entries = parsed
                .as_ref()
                .map(|p| entry::scan(lang.name(), &rel, &parse::readable(&src), &p.parts))
                .unwrap_or_default();
            let (parts, imports, errors) = parsed
                .map(|p| (p.parts, p.imports, p.errors))
                .unwrap_or_default();
            Some((
                Parsed {
                    repo,
                    rel,
                    lang,
                    mtime,
                    size,
                    hash,
                    parts,
                    imports,
                    errors,
                    entries,
                },
                ms,
            ))
        })
        .collect();
    (parsed, unread.into_inner().unwrap_or_default())
}

/// Replace the rows of every file that changed; true when one of them holds design components.
fn write_parsed(
    tx: &rusqlite::Transaction,
    parsed: &[(Parsed, f64)],
    known_now: &FileRows,
    out: &mut Refresh,
    changed: &mut BTreeSet<String>,
) -> Result<bool> {
    let mut components_changed = false;
    for (p, ms) in parsed {
        let key = (p.repo.clone(), p.rel.clone());
        let unchanged = known_now.get(&key).is_some_and(|(_, _, _, h)| *h == p.hash);
        if unchanged {
            tx.execute(
                "UPDATE files SET mtime=?1, size=?2 WHERE repo=?3 AND path=?4",
                params![p.mtime, p.size, p.repo, p.rel],
            )?;
            continue;
        }
        if crate::design::is_component_source(&p.rel) {
            components_changed = true;
        }
        out.reparsed += 1;
        changed.insert(p.repo.clone());
        out.max_file_ms = out.max_file_ms.max(*ms);
        if let Some((id, ..)) = known_now.get(&key) {
            drop_file_parts(tx, *id)?;
        }
        tx.execute(
            "INSERT INTO files(repo, path, mtime, size, hash) VALUES(?1,?2,?3,?4,?5)
             ON CONFLICT(repo, path) DO UPDATE SET mtime=excluded.mtime, size=excluded.size, hash=excluded.hash",
            params![p.repo, p.rel, p.mtime, p.size, p.hash],
        )?;
        let file_id: i64 = tx.query_row(
            "SELECT id FROM files WHERE repo=?1 AND path=?2",
            params![p.repo, p.rel],
            |r| r.get(0),
        )?;
        match p.lang.revision() {
            Some(revision) => tx.execute(
                "INSERT OR REPLACE INTO file_language(repo, path, revision) VALUES(?1,?2,?3)",
                [&p.repo, &p.rel, revision],
            )?,
            None => forget_language(tx, &key)?,
        };
        tx.prepare_cached(
            "INSERT OR REPLACE INTO parsed_by(repo, path, design, hash, version) VALUES(?1,?2,0,?3,?4)",
        )?
        .execute(params![p.repo, p.rel, p.hash, PARSER_VERSION])?;
        // Community grammars miss new syntax: their errors speak of the grammar as often as of the file.
        let errors = p.errors.iter().filter(|_| p.lang.revision().is_none());
        for e in errors {
            tx.execute(
                "INSERT INTO syntax_errors(file_id, line, col, end_line, end_col, kind, missing, text)
                 VALUES(?1,?2,?3,?4,?5,?6,?7,?8)",
                params![
                    file_id,
                    e.line as i64,
                    e.col as i64,
                    e.end_line as i64,
                    e.end_col as i64,
                    e.kind,
                    e.missing as i64,
                    e.text
                ],
            )?;
        }
        // The repo name is searchable text: "which repo has this" is a question too.
        for spec in &p.imports {
            tx.execute(
                "INSERT INTO imports(file_id, spec) VALUES(?1,?2)",
                params![file_id, spec],
            )?;
        }
        let path_words = format!("{} {}", p.repo, p.rel);
        let path_words = parse::split_words(&path_words).join(" ");
        let mut part_ids: Vec<i64> = Vec::with_capacity(p.parts.len());
        for part in &p.parts {
            tx.execute(
                "INSERT INTO parts(file_id, lang, kind, name, qname, sig, doc, start_line, end_line,
                   start_byte, end_byte, chash, shash) VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13)",
                params![
                    file_id,
                    p.lang.name(),
                    part.kind,
                    part.name,
                    part.qname,
                    part.sig,
                    part.doc,
                    part.start_line as i64,
                    part.end_line as i64,
                    part.start_byte as i64,
                    part.end_byte as i64,
                    part.chash,
                    part.shash
                ],
            )?;
            let id = tx.last_insert_rowid();
            part_ids.push(id);
            for c in &part.calls {
                tx.execute(
                    "INSERT INTO refs(part_id, name, recv) VALUES(?1,?2,?3)",
                    params![id, c.name, c.recv],
                )?;
            }
            tx.execute(
                "INSERT INTO parts_fts(rowid, names, sig, doc, path) VALUES(?1,?2,?3,?4,?5)",
                params![
                    id,
                    crate::words::names(&part.qname),
                    parse::split_words(&part.sig).join(" "),
                    parse::split_words(&part.doc).join(" "),
                    path_words
                ],
            )?;
        }
        for e in &p.entries {
            tx.execute(
                "INSERT INTO entries(file_id, line, kind, label) VALUES(?1,?2,?3,?4)",
                params![file_id, e.line as i64, e.kind, e.label],
            )?;
            let eid = tx.last_insert_rowid();
            for &r in e.roots.iter().filter_map(|r| part_ids.get(*r)) {
                tx.execute(
                    "INSERT INTO entry_roots(entry_id, part_id) VALUES(?1,?2)",
                    params![eid, r],
                )?;
            }
            for name in &e.refs {
                tx.execute(
                    "INSERT INTO entry_refs(entry_id, name) VALUES(?1,?2)",
                    params![eid, name],
                )?;
            }
        }
    }
    Ok(components_changed)
}

fn forget_language(tx: &rusqlite::Transaction, (repo, path): &(String, String)) -> Result<usize> {
    let sql = "DELETE FROM file_language WHERE repo=?1 AND path=?2";
    Ok(tx.prepare_cached(sql)?.execute([repo, path])?)
}

/// What is kept about a file beside its row, dropped with it.
fn forget_file(tx: &rusqlite::Transaction, key: &(String, String)) -> Result<()> {
    forget_language(tx, key)?;
    let sql = "DELETE FROM parsed_by WHERE repo=?1 AND path=?2 AND design=0";
    tx.prepare_cached(sql)?.execute([&key.0, &key.1])?;
    Ok(())
}

fn drop_file_parts(tx: &rusqlite::Transaction, file_id: i64) -> Result<()> {
    tx.execute(
        "DELETE FROM parts_fts WHERE rowid IN (SELECT id FROM parts WHERE file_id=?1)",
        [file_id],
    )?;
    tx.execute(
        "DELETE FROM refs WHERE part_id IN (SELECT id FROM parts WHERE file_id=?1)",
        [file_id],
    )?;
    tx.execute("DELETE FROM imports WHERE file_id=?1", [file_id])?;
    tx.execute("DELETE FROM syntax_errors WHERE file_id=?1", [file_id])?;
    for t in ["entry_roots", "entry_refs"] {
        tx.execute(
            &format!("DELETE FROM {t} WHERE entry_id IN (SELECT id FROM entries WHERE file_id=?1)"),
            [file_id],
        )?;
    }
    tx.execute("DELETE FROM entries WHERE file_id=?1", [file_id])?;
    tx.execute("DELETE FROM parts WHERE file_id=?1", [file_id])?;
    Ok(())
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn another_checkout_adds_only_what_it_alone_has() {
        fn part<'a>(v: &'a [&'static str; 4]) -> [&'a str; 4] {
            *v
        }
        let kept = |mine| {
            let mut parts = vec![
                ["app", "a.py", "foo", "s1"],
                ["app", "a.py", "bar", "s2"],
                ["app@side", "a.py", "foo", "s9"],
                ["app@side", "b.py", "bar", "s2"],
                ["app@side", "new.py", "helper", "s1"],
                ["kit", "a.py", "foo", "s1"],
            ];
            one_checkout(&mut parts, mine, part);
            parts
                .iter()
                .map(|p| format!("{}:{}:{}", p[0], p[1], p[2]))
                .collect::<Vec<_>>()
        };
        assert_eq!(
            kept(None),
            [
                "app:a.py:foo",
                "app:a.py:bar",
                "app@side:new.py:helper",
                "kit:a.py:foo"
            ]
        );
        assert_eq!(
            kept(Some("app@side")),
            [
                "app@side:a.py:foo",
                "app@side:b.py:bar",
                "app@side:new.py:helper",
                "kit:a.py:foo"
            ]
        );
    }

    #[test]
    fn a_scoped_refresh_keeps_what_the_other_repos_refused() {
        let dir = tempfile::tempdir().unwrap();
        let shut = |name: &str| dir.path().join(name).join("shut");
        let mode = |path: PathBuf, mode| {
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).unwrap()
        };
        let roots = ["one", "two"].map(|name| {
            std::fs::create_dir_all(shut(name)).unwrap();
            mode(shut(name), 0o000);
            // Where permissions do not bind (a test run as root) there is nothing to refuse.
            if std::fs::read_dir(shut(name)).is_ok() {
                return None;
            }
            Some(Root {
                name: name.into(),
                path: dir.path().join(name),
                skip: Vec::new(),
                lazy: false,
            })
        });
        let Some(roots) = roots.into_iter().collect::<Option<Vec<_>>>() else {
            return;
        };
        let db = dir.path().join("index.db");
        let mut store = Store::open_roots(roots, Some(&db)).unwrap();
        let refused = |names: &[&str]| -> Vec<(String, String)> {
            names
                .iter()
                .map(|n| (n.to_string(), "shut".into()))
                .collect()
        };
        store.refresh().unwrap();
        assert_eq!(store.refused, refused(&["one", "two"]));

        let only = BTreeSet::from(["two".to_string()]);
        store.refresh_in(Some(&only)).unwrap();
        assert_eq!(store.refused, refused(&["one", "two"]));

        mode(shut("two"), 0o755);
        store.refresh_in(Some(&only)).unwrap();
        assert_eq!(store.refused, refused(&["one"]));

        mode(shut("one"), 0o755);
        store.refresh().unwrap();
        assert_eq!(store.refused, refused(&[]));
    }
}
