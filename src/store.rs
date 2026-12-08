//! SQLite store and incremental refresh.

use crate::parse::{self, Lang, Part};
use anyhow::{Context, Result};
use rayon::prelude::*;
use rusqlite::{Connection, params};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::{Instant, UNIX_EPOCH};

pub struct Store {
    pub root: PathBuf,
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

const SCHEMA: &str = "
PRAGMA journal_mode=WAL;
PRAGMA synchronous=NORMAL;
CREATE TABLE IF NOT EXISTS files(id INTEGER PRIMARY KEY, path TEXT UNIQUE NOT NULL,
  mtime INTEGER NOT NULL, size INTEGER NOT NULL, hash TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS parts(id INTEGER PRIMARY KEY, file_id INTEGER NOT NULL, lang TEXT NOT NULL,
  kind TEXT NOT NULL, name TEXT NOT NULL, qname TEXT NOT NULL, sig TEXT NOT NULL, doc TEXT NOT NULL,
  start_line INTEGER NOT NULL, end_line INTEGER NOT NULL, start_byte INTEGER NOT NULL, end_byte INTEGER NOT NULL,
  chash TEXT NOT NULL, shash TEXT NOT NULL);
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

struct Parsed {
    rel: String,
    lang: Lang,
    mtime: i64,
    size: i64,
    hash: String,
    parts: Vec<Part>,
}

impl Store {
    pub fn open(root: &Path, db: Option<&Path>) -> Result<Store> {
        let root = root
            .canonicalize()
            .with_context(|| format!("root {}", root.display()))?;
        let db = db
            .map(Path::to_path_buf)
            .unwrap_or_else(|| default_db(&root));
        if let Some(dir) = db.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let conn = Connection::open(&db).with_context(|| format!("open {}", db.display()))?;
        conn.execute_batch(SCHEMA)?;
        Ok(Store { root, conn })
    }

    /// Bring the store in line with the files on disk; only changed files are reparsed.
    pub fn refresh(&mut self) -> Result<Refresh> {
        let t0 = Instant::now();
        let known: HashMap<String, (i64, i64, i64, String)> = {
            let mut st = self
                .conn
                .prepare("SELECT path, id, mtime, size, hash FROM files")?;
            let rows = st.query_map([], |r| {
                Ok((r.get(0)?, (r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)))
            })?;
            rows.collect::<rusqlite::Result<_>>()?
        };
        let mut seen = Vec::new();
        let mut candidates = Vec::new();
        for entry in ignore::WalkBuilder::new(&self.root).build().flatten() {
            if !entry.file_type().is_some_and(|t| t.is_file()) {
                continue;
            }
            let path = entry.path();
            let rel = path
                .strip_prefix(&self.root)
                .unwrap_or(path)
                .to_string_lossy()
                .replace('\\', "/");
            let Some(lang) = Lang::from_path(&rel) else {
                continue;
            };
            let Ok(meta) = entry.metadata() else { continue };
            let mtime = meta
                .modified()
                .ok()
                .and_then(|m| m.duration_since(UNIX_EPOCH).ok())
                .map_or(0, |d| d.as_nanos() as i64);
            let size = meta.len() as i64;
            seen.push(rel.clone());
            match known.get(&rel) {
                Some((_, m, s, _)) if *m == mtime && *s == size => {}
                _ => candidates.push((rel, path.to_path_buf(), lang, mtime, size)),
            }
        }
        let walked = seen.len();
        let parsed: Vec<(Parsed, f64)> = candidates
            .into_par_iter()
            .filter_map(|(rel, path, lang, mtime, size)| {
                let t = Instant::now();
                let src = std::fs::read(&path).ok()?;
                let hash = blake3::hash(&src).to_hex()[..32].to_string();
                let parts = match known.get(&rel) {
                    Some((_, _, _, h)) if *h == hash => None,
                    _ => Some(parse::parse(lang, &src)),
                };
                let ms = t.elapsed().as_secs_f64() * 1e3;
                Some((
                    Parsed {
                        rel,
                        lang,
                        mtime,
                        size,
                        hash,
                        parts: parts.unwrap_or_default(),
                    },
                    ms,
                ))
            })
            .collect();
        let mut out = Refresh {
            walked,
            ..Default::default()
        };
        let seen: std::collections::HashSet<&str> = seen.iter().map(String::as_str).collect();
        let tx = self.conn.transaction()?;
        for (p, ms) in &parsed {
            let unchanged = known.get(&p.rel).is_some_and(|(_, _, _, h)| *h == p.hash);
            if unchanged {
                tx.execute(
                    "UPDATE files SET mtime=?1, size=?2 WHERE path=?3",
                    params![p.mtime, p.size, p.rel],
                )?;
                continue;
            }
            out.reparsed += 1;
            out.max_file_ms = out.max_file_ms.max(*ms);
            if let Some((id, ..)) = known.get(&p.rel) {
                drop_file_parts(&tx, *id)?;
            }
            tx.execute(
                "INSERT INTO files(path, mtime, size, hash) VALUES(?1,?2,?3,?4)
                 ON CONFLICT(path) DO UPDATE SET mtime=excluded.mtime, size=excluded.size, hash=excluded.hash",
                params![p.rel, p.mtime, p.size, p.hash],
            )?;
            let file_id: i64 =
                tx.query_row("SELECT id FROM files WHERE path=?1", [&p.rel], |r| r.get(0))?;
            let path_words = parse::split_words(&p.rel).join(" ");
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
        }
        for (path, (id, ..)) in &known {
            if !seen.contains(path.as_str()) {
                drop_file_parts(&tx, *id)?;
                tx.execute("DELETE FROM files WHERE id=?1", [id])?;
                out.removed += 1;
            }
        }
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
    tx.execute("DELETE FROM parts WHERE file_id=?1", [file_id])?;
    Ok(())
}
