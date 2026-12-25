//! `parts_words`: the text `find` ranks by. Besides a part's name, signature, doc and path it holds the words inside
//! its body, stemmed, so a question in the asker's own words can meet the code's.
//!
//! It is added next to the older `parts_fts` without a `SCHEMA_VERSION` bump. Triggers on `parts` keep the two in step
//! even when an older binary writes the store: a new part is queued in `parts_words_todo` and the next refresh reads
//! its body. The first fill commits file batch by file batch, so other processes get their turn at the write lock;
//! `parts_words_filling` exists until it is done, and until then `find` uses `parts_fts`.

use crate::parse;
use anyhow::Result;
use rayon::prelude::*;
use rusqlite::{Connection, OptionalExtension, Transaction, TransactionBehavior, params};
use std::path::PathBuf;

const CREATE: &str = "
DROP TABLE IF EXISTS parts_words;
DROP TABLE IF EXISTS parts_words_todo;
CREATE VIRTUAL TABLE parts_words USING fts5(names, sig, doc, path, body,
  tokenize='porter unicode61', content='', contentless_delete=1);
CREATE TABLE parts_words_todo(id INTEGER PRIMARY KEY);
CREATE TABLE IF NOT EXISTS parts_words_filling(x INTEGER);
INSERT INTO parts_words_todo SELECT id FROM parts;
CREATE TRIGGER parts_words_added AFTER INSERT ON parts BEGIN
  INSERT OR IGNORE INTO parts_words_todo VALUES(new.id);
END;
CREATE TRIGGER parts_words_removed AFTER DELETE ON parts BEGIN
  DELETE FROM parts_words WHERE rowid = old.id;
  DELETE FROM parts_words_todo WHERE id = old.id;
END;
";

/// Whether the table and its triggers exist. Dropping `parts` drops its triggers, so a rebuild resets this.
fn created(conn: &Connection) -> Result<bool> {
    Ok(conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='trigger' AND name='parts_words_added')",
        [],
        |r| r.get(0),
    )?)
}

/// Whether every part went through `parts_words` once, so `find` can rank by it.
pub fn ready(conn: &Connection) -> Result<bool> {
    let filling: bool = conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='parts_words_filling')",
        [],
        |r| r.get(0),
    )?;
    Ok(created(conn)? && !filling)
}

pub fn joined(s: &str) -> String {
    parse::split_words(s).join(" ")
}

/// The `names` text of a part: its qualified name as written and its words.
pub fn names(qname: &str) -> String {
    format!("{qname} {}", joined(qname))
}

struct Queued {
    file_id: i64,
    repo: String,
    path: String,
    hash: String,
    parts: Vec<Part>,
}

struct Part {
    id: i64,
    qname: String,
    sig: String,
    doc: String,
    start: i64,
    end: i64,
}

/// Every refresh runs this, the queue empty or not, so it must cost by the queue and not by the store. CROSS JOIN
/// fixes the order: left to itself SQLite reads every part to find the queued ones.
const QUEUED_FILES: &str = "SELECT DISTINCT f.id, f.repo, f.path, f.hash FROM parts_words_todo t
     CROSS JOIN parts p ON p.id = t.id CROSS JOIN files f ON f.id = p.file_id LIMIT ?1";

/// The queued parts of up to `n` files.
fn next_batch(conn: &Connection, n: usize) -> Result<Vec<Queued>> {
    let mut files = conn.prepare(QUEUED_FILES)?;
    let mut parts = conn.prepare(
        "SELECT p.id, p.qname, p.sig, p.doc, p.start_byte, p.end_byte
         FROM parts p JOIN parts_words_todo t ON t.id = p.id WHERE p.file_id = ?1",
    )?;
    let found = files.query_map([n as i64], |r| {
        Ok(Queued {
            file_id: r.get(0)?,
            repo: r.get(1)?,
            path: r.get(2)?,
            hash: r.get(3)?,
            parts: vec![],
        })
    })?;
    let mut batch = found.collect::<rusqlite::Result<Vec<_>>>()?;
    for f in &mut batch {
        let rows = parts.query_map([f.file_id], |r| {
            Ok(Part {
                id: r.get(0)?,
                qname: r.get(1)?,
                sig: r.get(2)?,
                doc: r.get(3)?,
                start: r.get(4)?,
                end: r.get(5)?,
            })
        })?;
        f.parts = rows.collect::<rusqlite::Result<_>>()?;
    }
    Ok(batch)
}

/// Path words, then names, sig, doc and body words per part.
fn texts(file: &Queued, roots: &[(String, PathBuf)]) -> (String, Vec<[String; 4]>) {
    // A file that changed since it was parsed has other byte ranges: its parts go in without a body, and the
    // refresh that parses it again queues them anew.
    let src = roots
        .iter()
        .find(|(name, _)| *name == file.repo)
        .and_then(|(_, dir)| std::fs::read(dir.join(&file.path)).ok())
        .filter(|src| blake3::hash(src).to_hex()[..32] == *file.hash)
        .unwrap_or_default();
    let text = |p: &Part| {
        let body = src.get(p.start as usize..p.end as usize);
        [
            names(&p.qname),
            joined(&p.sig),
            joined(&p.doc),
            joined(&String::from_utf8_lossy(body.unwrap_or_default())),
        ]
    };
    (
        joined(&format!("{} {}", file.repo, file.path)),
        file.parts.iter().map(text).collect(),
    )
}

/// Index every queued part. `roots` maps a repo name to its directory.
pub fn fill(conn: &Connection, roots: &[(String, PathBuf)]) -> Result<()> {
    if !created(conn)? {
        let tx = Transaction::new_unchecked(conn, TransactionBehavior::Immediate)?;
        // Another process may have created it while this one waited for the lock.
        if !created(&tx)? {
            tx.execute_batch(CREATE)?;
        }
        tx.commit()?;
    }
    loop {
        // Bodies are read outside the write lock; a batch keeps every thread busy and the lock short.
        let batch = next_batch(conn, rayon::current_num_threads() * 8)?;
        if batch.is_empty() {
            break;
        }
        let texts: Vec<_> = batch.par_iter().map(|f| texts(f, roots)).collect();
        let tx = Transaction::new_unchecked(conn, TransactionBehavior::Immediate)?;
        let mut taken = 0;
        {
            // Meanwhile another process may have indexed the part, or given its id to a part of another file.
            let mut hash =
                tx.prepare("SELECT hash FROM files WHERE id=?1 AND repo=?2 AND path=?3")?;
            let mut take = tx.prepare(
                "DELETE FROM parts_words_todo WHERE id=?1 AND EXISTS(SELECT 1 FROM parts
                 WHERE id=?1 AND file_id=?2 AND qname=?3 AND start_byte=?4 AND end_byte=?5)",
            )?;
            let mut add = tx.prepare(
                "INSERT INTO parts_words(rowid, names, sig, doc, path, body) VALUES(?1,?2,?3,?4,?5,?6)",
            )?;
            for (f, (path, texts)) in batch.iter().zip(&texts) {
                let now: Option<String> = hash
                    .query_row(params![f.file_id, f.repo, f.path], |r| r.get(0))
                    .optional()?;
                if now.as_ref() != Some(&f.hash) {
                    continue;
                }
                for (p, [names, sig, doc, body]) in f.parts.iter().zip(texts) {
                    if take.execute(params![p.id, f.file_id, p.qname, p.start, p.end])? == 1 {
                        taken += 1;
                        add.execute(params![p.id, names, sig, doc, path, body])?;
                    }
                }
            }
        }
        tx.commit()?;
        // Every file of the batch changed meanwhile: leave the rest to the next refresh instead of spinning.
        if taken == 0 {
            return Ok(());
        }
    }
    if !ready(conn)? {
        conn.execute_batch("DROP TABLE IF EXISTS parts_words_filling")?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The order of the join is the cost: a plan that starts at `parts` or `files` reads the whole store.
    #[test]
    fn finding_queued_files_reads_the_queue_and_looks_the_rest_up() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("a.py"), "def f():\n    return 1\n").unwrap();
        let db = dir.path().join("index.db");
        let mut store = crate::store::Store::open(dir.path(), Some(&db)).unwrap();
        store.refresh().unwrap();
        let conn = Connection::open(&db).unwrap();
        let mut plan = conn
            .prepare(&format!("EXPLAIN QUERY PLAN {QUEUED_FILES}"))
            .unwrap();
        let steps: Vec<String> = plan
            .query_map([1], |r| r.get(3))
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap();
        let reads_all: Vec<&String> = steps.iter().filter(|s| s.starts_with("SCAN")).collect();
        assert_eq!(reads_all, ["SCAN t"], "{steps:?}");
    }
}
