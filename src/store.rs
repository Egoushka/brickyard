//! SQLite store and incremental refresh.

use crate::entry;
use crate::parse::{self, Lang, Part};
use anyhow::{Context, Result};
use rayon::prelude::*;
use rusqlite::{Connection, params};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::{Instant, UNIX_EPOCH};

/// One indexed tree. `name` is empty for a single-root store and the repo name in a workspace store.
#[derive(Debug, Clone)]
pub struct Root {
    pub name: String,
    pub path: PathBuf,
    /// Directories under `path` this root never walks: repos the manifest lists that are not roots of their own.
    pub skip: Vec<PathBuf>,
}

impl PartialEq for Root {
    fn eq(&self, o: &Root) -> bool {
        self.name == o.name && self.path == o.path
    }
}

pub struct Store {
    /// First root; the only one for a per-root store.
    pub root: PathBuf,
    pub roots: Vec<Root>,
    pub conn: Connection,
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

/// Bumped when the tables change; an older store is only a cache, so it is dropped and rebuilt.
const SCHEMA_VERSION: i64 = 4;

const SCHEMA: &str = "
PRAGMA journal_mode=WAL;
PRAGMA synchronous=NORMAL;
CREATE TABLE IF NOT EXISTS files(id INTEGER PRIMARY KEY, repo TEXT NOT NULL DEFAULT '', path TEXT NOT NULL,
  mtime INTEGER NOT NULL, size INTEGER NOT NULL, hash TEXT NOT NULL, UNIQUE(repo, path));
CREATE TABLE IF NOT EXISTS parts(id INTEGER PRIMARY KEY, file_id INTEGER NOT NULL, lang TEXT NOT NULL,
  kind TEXT NOT NULL, name TEXT NOT NULL, qname TEXT NOT NULL, sig TEXT NOT NULL, doc TEXT NOT NULL,
  start_line INTEGER NOT NULL, end_line INTEGER NOT NULL, start_byte INTEGER NOT NULL, end_byte INTEGER NOT NULL,
  chash TEXT NOT NULL, shash TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS refs(part_id INTEGER NOT NULL, name TEXT NOT NULL, recv TEXT NOT NULL);
CREATE INDEX IF NOT EXISTS refs_part ON refs(part_id);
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
CREATE TABLE IF NOT EXISTS imports(file_id INTEGER NOT NULL, spec TEXT NOT NULL);
CREATE INDEX IF NOT EXISTS imports_file ON imports(file_id);
CREATE TABLE IF NOT EXISTS manifests(repo TEXT NOT NULL, path TEXT NOT NULL, mtime INTEGER NOT NULL, size INTEGER NOT NULL);
CREATE TABLE IF NOT EXISTS modules(repo TEXT NOT NULL, dir TEXT NOT NULL, name TEXT NOT NULL, kind TEXT NOT NULL);
CREATE INDEX IF NOT EXISTS parts_name ON parts(name);
CREATE INDEX IF NOT EXISTS parts_file ON parts(file_id);
CREATE INDEX IF NOT EXISTS parts_shash ON parts(shash);
CREATE INDEX IF NOT EXISTS parts_qname ON parts(qname);
CREATE VIRTUAL TABLE IF NOT EXISTS parts_fts USING fts5(names, sig, doc, path, tokenize='unicode61');
";

/// Default store location: `$XDG_STATE_HOME/brickyard/<hash of root>.db`.
pub fn default_db(root: &Path) -> PathBuf {
    let base = std::env::var_os("XDG_STATE_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/state")))
        .unwrap_or_else(|| PathBuf::from("."));
    let key = blake3::hash(root.to_string_lossy().as_bytes()).to_hex();
    base.join("brickyard").join(format!("{}.db", &key[..16]))
}

/// Store location for a set of roots: one hash over the sorted root paths.
pub fn default_db_roots(roots: &[Root]) -> PathBuf {
    if let [only] = roots
        && only.name.is_empty()
    {
        return default_db(&only.path);
    }
    let mut paths: Vec<String> = roots
        .iter()
        .map(|r| format!("{}={}", r.name, r.path.to_string_lossy()))
        .collect();
    paths.sort();
    let base = default_db(Path::new("workspace"));
    let key = blake3::hash(paths.join("\n").as_bytes()).to_hex();
    base.with_file_name(format!("ws-{}.db", &key[..16]))
}

/// Repos a manifest (`repos.toml`) lists as active and ours: kind personal or infra, never work or oss.
/// A `[workspace]` table is the manifest's own directory: it becomes the root `workspace`, which never walks
/// into any `[[repo]]` directory, whatever its kind or status (a repo that is not ours must not be indexed
/// through the workspace; an active one is its own root).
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
    struct Doc {
        #[serde(default)]
        repo: Vec<Row>,
        workspace: Option<toml::Value>,
    }
    let text = std::fs::read_to_string(manifest)
        .with_context(|| format!("manifest {}", manifest.display()))?;
    let doc: Doc =
        toml::from_str(&text).with_context(|| format!("parse {}", manifest.display()))?;
    let base = match manifest.parent() {
        Some(p) if !p.as_os_str().is_empty() => p,
        _ => Path::new("."),
    };
    let skip: Vec<PathBuf> = doc
        .repo
        .iter()
        .map(|r| base.join(&r.path))
        .filter(|p| p != base)
        .collect();
    let mut roots = Vec::new();
    if doc.workspace.is_some() {
        roots.push(Root {
            name: "workspace".into(),
            path: base.to_path_buf(),
            skip,
        });
    }
    roots.extend(
        doc.repo
            .into_iter()
            .filter(|r| r.status == "active" && (r.kind == "personal" || r.kind == "infra"))
            .map(|r| Root {
                path: base.join(&r.path),
                name: r.name,
                skip: Vec::new(),
            })
            .filter(|r| r.path.is_dir()),
    );
    Ok(roots)
}

/// Pick what to index: explicit `--root`s win, then `--manifest`, then a `repos.toml` in the current
/// directory or above it, then the current directory alone.
pub fn resolve_roots(roots: &[PathBuf], manifest: Option<&Path>) -> Result<Vec<Root>> {
    if let Some(m) = manifest {
        return manifest_roots(m);
    }
    if !roots.is_empty() {
        let mut r = plain_roots(roots)?;
        if let [only] = r.as_mut_slice() {
            only.name.clear();
        }
        return Ok(r);
    }
    let cwd = std::env::current_dir()?;
    for dir in cwd.ancestors() {
        let m = dir.join("repos.toml");
        if m.is_file() {
            let r = manifest_roots(&m)?;
            if !r.is_empty() {
                return Ok(r);
            }
        }
    }
    let mut r = plain_roots(&[PathBuf::from(".")])?;
    r[0].name.clear();
    Ok(r)
}

/// Roots from plain paths: the directory name is the repo name; a clash gets its parent's name too.
pub fn plain_roots(paths: &[PathBuf]) -> Result<Vec<Root>> {
    let mut roots: Vec<Root> = Vec::new();
    for p in paths {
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
        });
    }
    Ok(roots)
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

/// Language of an extensionless file from its shebang. Only the first line is read, and only when the
/// file starts with `#!`.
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
fn rebuild_modules(tx: &rusqlite::Transaction, seen: &[Manifest]) -> Result<()> {
    let mut have: Vec<(String, String, i64, i64)> = {
        let mut st = tx.prepare("SELECT repo, path, mtime, size FROM manifests")?;
        st.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))?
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
    tx.execute("DELETE FROM manifests", [])?;
    tx.execute("DELETE FROM modules", [])?;
    for m in seen {
        tx.execute(
            "INSERT INTO manifests(repo, path, mtime, size) VALUES(?1,?2,?3,?4)",
            params![m.repo, m.rel, m.mtime, m.size],
        )?;
        let Ok(bytes) = std::fs::read(&m.abs) else {
            continue;
        };
        let Some((name, kind)) = module_of(&m.rel, &String::from_utf8_lossy(&bytes)) else {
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

impl Store {
    pub fn open(root: &Path, db: Option<&Path>) -> Result<Store> {
        let root = root
            .canonicalize()
            .with_context(|| format!("root {}", root.display()))?;
        Store::open_roots(
            vec![Root {
                name: String::new(),
                path: root,
                skip: Vec::new(),
            }],
            db,
        )
    }

    /// One store over many roots. A single unnamed root is the per-root store of v0.
    pub fn open_roots(roots: Vec<Root>, db: Option<&Path>) -> Result<Store> {
        let first = roots.first().context("no roots to index")?.path.clone();
        let db = db
            .map(Path::to_path_buf)
            .unwrap_or_else(|| default_db_roots(&roots));
        if let Some(dir) = db.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let conn = Connection::open(&db).with_context(|| format!("open {}", db.display()))?;
        let have: i64 = conn.query_row("PRAGMA user_version", [], |r| r.get(0))?;
        if have != SCHEMA_VERSION {
            conn.execute_batch(
                "DROP TABLE IF EXISTS parts_fts; DROP TABLE IF EXISTS parts; DROP TABLE IF EXISTS files;
                 DROP TABLE IF EXISTS refs; DROP TABLE IF EXISTS imports; DROP TABLE IF EXISTS manifests; DROP TABLE IF EXISTS modules;
                 DROP TABLE IF EXISTS entries; DROP TABLE IF EXISTS entry_roots; DROP TABLE IF EXISTS entry_refs; DROP TABLE IF EXISTS heads; DROP TABLE IF EXISTS changed;",
            )?;
        }
        conn.execute_batch(SCHEMA)?;
        conn.execute_batch(&format!("PRAGMA user_version={SCHEMA_VERSION};"))?;
        Ok(Store {
            root: first,
            roots,
            conn,
        })
    }

    /// Point the store at a new root list (a manifest changed, a repo was cloned since the server started); the
    /// next refresh indexes the difference. Returns whether anything changed, skip lists included.
    pub fn set_roots(&mut self, roots: Vec<Root>) -> bool {
        let same = roots.len() == self.roots.len()
            && roots
                .iter()
                .zip(&self.roots)
                .all(|(a, b)| a.name == b.name && a.path == b.path && a.skip == b.skip);
        if same || roots.is_empty() {
            return false;
        }
        self.root = roots[0].path.clone();
        self.roots = roots;
        true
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

    /// Bring the store in line with the files on disk; only changed files are reparsed.
    pub fn refresh(&mut self) -> Result<Refresh> {
        let t0 = Instant::now();
        type Key = (String, String);
        let known: HashMap<Key, (i64, i64, i64, String)> = {
            let mut st = self
                .conn
                .prepare("SELECT repo, path, id, mtime, size, hash FROM files")?;
            let rows = st.query_map([], |r| {
                Ok((
                    (r.get(0)?, r.get(1)?),
                    (r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?),
                ))
            })?;
            rows.collect::<rusqlite::Result<_>>()?
        };
        let mut seen: Vec<Key> = Vec::new();
        let mut candidates = Vec::new();
        let mut manifests: Vec<Manifest> = Vec::new();
        for root in &self.roots {
            // A root nested inside this one is walked as its own repo, not twice.
            let mut nested: Vec<PathBuf> = self
                .roots
                .iter()
                .filter(|o| o.path != root.path && o.path.starts_with(&root.path))
                .map(|o| o.path.clone())
                .collect();
            nested.extend(root.skip.iter().cloned());
            let walker = ignore::WalkBuilder::new(&root.path)
                .filter_entry(move |e| !nested.iter().any(|n| e.path() == n))
                .build();
            for entry in walker.flatten() {
                if !entry.file_type().is_some_and(|t| t.is_file()) {
                    continue;
                }
                let path = entry.path();
                let rel = path
                    .strip_prefix(&root.path)
                    .unwrap_or(path)
                    .to_string_lossy()
                    .replace('\\', "/");
                let lang = Lang::from_path(&rel).or_else(|| script_lang(path, &rel));
                let manifest = is_manifest(&rel);
                if lang.is_none() && !manifest {
                    continue;
                }
                let Ok(meta) = entry.metadata() else { continue };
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
                let Some(lang) = lang else { continue };
                let key = (root.name.clone(), rel);
                seen.push(key.clone());
                match known.get(&key) {
                    Some((_, m, s, _)) if *m == mtime && *s == size => {}
                    _ => candidates.push((key, path.to_path_buf(), lang, mtime, size)),
                }
            }
        }
        let walked = seen.len();
        let parsed: Vec<(Parsed, f64)> = candidates
            .into_par_iter()
            .filter_map(|((repo, rel), path, lang, mtime, size)| {
                let t = Instant::now();
                let src = std::fs::read(&path).ok()?;
                let hash = blake3::hash(&src).to_hex()[..32].to_string();
                let parsed = match known.get(&(repo.clone(), rel.clone())) {
                    Some((_, _, _, h)) if *h == hash => None,
                    _ => Some(parse::parse_file(lang, &src)),
                };
                let ms = t.elapsed().as_secs_f64() * 1e3;
                let fresh = parsed.is_some();
                let (parts, imports) = parsed.map(|p| (p.parts, p.imports)).unwrap_or_default();
                let entries = if fresh {
                    entry::scan(lang.name(), &rel, &String::from_utf8_lossy(&src), &parts)
                } else {
                    Vec::new()
                };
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
                        entries,
                    },
                    ms,
                ))
            })
            .collect();
        let mut out = Refresh {
            walked,
            ..Default::default()
        };
        let seen: std::collections::HashSet<&Key> = seen.iter().collect();
        let tx = self.conn.transaction()?;
        for (p, ms) in &parsed {
            let key = (p.repo.clone(), p.rel.clone());
            let unchanged = known.get(&key).is_some_and(|(_, _, _, h)| *h == p.hash);
            if unchanged {
                tx.execute(
                    "UPDATE files SET mtime=?1, size=?2 WHERE repo=?3 AND path=?4",
                    params![p.mtime, p.size, p.repo, p.rel],
                )?;
                continue;
            }
            out.reparsed += 1;
            out.max_file_ms = out.max_file_ms.max(*ms);
            if let Some((id, ..)) = known.get(&key) {
                drop_file_parts(&tx, *id)?;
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
                let names = format!(
                    "{} {}",
                    part.qname,
                    parse::split_words(&part.qname).join(" ")
                );
                tx.execute(
                    "INSERT INTO parts_fts(rowid, names, sig, doc, path) VALUES(?1,?2,?3,?4,?5)",
                    params![
                        id,
                        names,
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

        for (key, (id, ..)) in &known {
            if !seen.contains(key) {
                drop_file_parts(&tx, *id)?;
                tx.execute("DELETE FROM files WHERE id=?1", [id])?;
                out.removed += 1;
            }
        }
        rebuild_modules(&tx, &manifests)?;
        tx.commit()?;
        out.parts = self
            .conn
            .query_row("SELECT count(*) FROM parts", [], |r| r.get::<_, i64>(0))?
            as usize;
        out.ms = t0.elapsed().as_secs_f64() * 1e3;
        Ok(out)
    }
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
