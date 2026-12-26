//! Facts that cannot be rebuilt from the tree: test results, coverage, waivers, bugs, the ledger. The index beside them
//! is a cache that any format change may drop. This database has its own schema version, only migrates forward and
//! never drops.

use anyhow::{Context, Result};
use rusqlite::{
    Connection, OpenFlags, Transaction, TransactionBehavior, params_from_iter, types::Value,
};
use std::collections::HashSet;
use std::path::{Path, PathBuf};

use crate::store::LOCK_WAIT;

/// The folder beside a manifest that holds its workspace's facts. It ignores itself in git.
const DIR: &str = ".brickyard";
const DB: &str = "facts.db";

/// The tables that moved here out of the index database, where binaries older than this one still write them.
const MOVED: [&str; 15] = [
    "test_failures",
    "coverage",
    "codex_waivers",
    "ledger",
    "notified_findings",
    "bugs",
    "bug_links",
    "root_cause_groups",
    "root_cause_members",
    "change_misses",
    "design_misses",
    "design_taken",
    "external_findings",
    "campaigns",
    "campaign_items",
];

/// Their shape as they moved: the first migration here, and still made in the index for older binaries to write to.
pub(crate) const MOVED_TABLES: &str = "
CREATE TABLE IF NOT EXISTS test_failures(
  id TEXT PRIMARY KEY, repo TEXT NOT NULL DEFAULT '', name TEXT NOT NULL, path TEXT NOT NULL DEFAULT '',
  line INTEGER NOT NULL DEFAULT 0, reason TEXT NOT NULL DEFAULT '', message TEXT NOT NULL DEFAULT '',
  at INTEGER NOT NULL DEFAULT 0);
CREATE INDEX IF NOT EXISTS test_failures_repo_path ON test_failures(repo, path);
CREATE TABLE IF NOT EXISTS coverage(
  repo TEXT NOT NULL DEFAULT '', path TEXT NOT NULL, line INTEGER NOT NULL, hits INTEGER NOT NULL,
  at INTEGER NOT NULL DEFAULT 0, PRIMARY KEY(repo, path, line));
CREATE TABLE IF NOT EXISTS codex_waivers(finding_id TEXT PRIMARY KEY, rule_id TEXT NOT NULL, reason TEXT NOT NULL,
  scope TEXT NOT NULL DEFAULT '', at INTEGER NOT NULL DEFAULT 0, expires_at INTEGER);
CREATE TABLE IF NOT EXISTS ledger(id INTEGER PRIMARY KEY AUTOINCREMENT, kind TEXT NOT NULL,
  repo TEXT NOT NULL DEFAULT '', path TEXT NOT NULL DEFAULT '', finding_id TEXT NOT NULL DEFAULT '',
  agent TEXT NOT NULL DEFAULT '', detail TEXT NOT NULL DEFAULT '', at INTEGER NOT NULL DEFAULT 0);
CREATE INDEX IF NOT EXISTS ledger_at ON ledger(at);
CREATE TABLE IF NOT EXISTS notified_findings(finding_id TEXT PRIMARY KEY, at INTEGER NOT NULL DEFAULT 0);
CREATE TABLE IF NOT EXISTS bugs(
  id TEXT PRIMARY KEY, title TEXT NOT NULL, symptom TEXT NOT NULL DEFAULT '',
  repro TEXT NOT NULL DEFAULT '', stack TEXT NOT NULL DEFAULT '', status TEXT NOT NULL DEFAULT 'open',
  repo TEXT NOT NULL DEFAULT '', path TEXT NOT NULL DEFAULT '', fix_proof TEXT NOT NULL DEFAULT '',
  created_at INTEGER NOT NULL DEFAULT 0, closed_at INTEGER NOT NULL DEFAULT 0,
  group_id TEXT NOT NULL DEFAULT '');
CREATE INDEX IF NOT EXISTS bugs_status ON bugs(status);
CREATE TABLE IF NOT EXISTS bug_links(
  bug_id TEXT NOT NULL, kind TEXT NOT NULL, target TEXT NOT NULL,
  repo TEXT NOT NULL DEFAULT '', path TEXT NOT NULL DEFAULT '', detail TEXT NOT NULL DEFAULT '',
  PRIMARY KEY(bug_id, kind, target));
CREATE TABLE IF NOT EXISTS root_cause_groups(
  id TEXT PRIMARY KEY, title TEXT NOT NULL, status TEXT NOT NULL DEFAULT 'candidate',
  proof TEXT NOT NULL DEFAULT '', created_at INTEGER NOT NULL DEFAULT 0, updated_at INTEGER NOT NULL DEFAULT 0);
CREATE INDEX IF NOT EXISTS root_cause_groups_status ON root_cause_groups(status);
CREATE TABLE IF NOT EXISTS root_cause_members(
  group_id TEXT NOT NULL, kind TEXT NOT NULL, target TEXT NOT NULL,
  repo TEXT NOT NULL DEFAULT '', path TEXT NOT NULL DEFAULT '', detail TEXT NOT NULL DEFAULT '',
  PRIMARY KEY(group_id, kind, target));
CREATE INDEX IF NOT EXISTS root_cause_members_target ON root_cause_members(kind, target);
CREATE TABLE IF NOT EXISTS change_misses(candidate_chash TEXT NOT NULL, shash TEXT NOT NULL, reason TEXT NOT NULL,
  path TEXT NOT NULL DEFAULT '', at INTEGER NOT NULL DEFAULT 0, PRIMARY KEY(candidate_chash, shash));
CREATE TABLE IF NOT EXISTS design_misses(candidate_chash TEXT NOT NULL, shape TEXT NOT NULL, reason TEXT NOT NULL,
  path TEXT NOT NULL DEFAULT '', at INTEGER NOT NULL DEFAULT 0, PRIMARY KEY(candidate_chash, shape));
CREATE TABLE IF NOT EXISTS design_taken(repo TEXT NOT NULL, path TEXT NOT NULL, source_repo TEXT NOT NULL DEFAULT '',
  source_path TEXT NOT NULL DEFAULT '', source_chash TEXT NOT NULL DEFAULT '', part TEXT NOT NULL DEFAULT '',
  rules TEXT NOT NULL DEFAULT '', evidence TEXT NOT NULL DEFAULT '', at INTEGER NOT NULL DEFAULT 0,
  PRIMARY KEY(repo, path));
CREATE TABLE IF NOT EXISTS external_findings(
  id TEXT PRIMARY KEY, source TEXT NOT NULL, rule TEXT NOT NULL, level TEXT NOT NULL,
  repo TEXT NOT NULL DEFAULT '', path TEXT NOT NULL, line INTEGER NOT NULL DEFAULT 0,
  text TEXT NOT NULL DEFAULT '', detail TEXT NOT NULL DEFAULT '', message TEXT NOT NULL DEFAULT '',
  at INTEGER NOT NULL DEFAULT 0);
CREATE INDEX IF NOT EXISTS external_findings_repo_path ON external_findings(repo, path);
CREATE TABLE IF NOT EXISTS campaigns(id TEXT PRIMARY KEY, name TEXT NOT NULL DEFAULT '',
  status TEXT NOT NULL, plan_json TEXT NOT NULL, detail TEXT NOT NULL DEFAULT '',
  proof_cmd TEXT NOT NULL DEFAULT '', at INTEGER NOT NULL DEFAULT 0, updated_at INTEGER NOT NULL DEFAULT 0);
CREATE TABLE IF NOT EXISTS campaign_items(campaign_id TEXT NOT NULL, idx INTEGER NOT NULL,
  repo TEXT NOT NULL DEFAULT '', path TEXT NOT NULL DEFAULT '', at TEXT NOT NULL DEFAULT '',
  op TEXT NOT NULL, new_name TEXT NOT NULL DEFAULT '', detail TEXT NOT NULL DEFAULT '',
  proof_required INTEGER NOT NULL DEFAULT 0, tests INTEGER NOT NULL DEFAULT 0,
  status TEXT NOT NULL, PRIMARY KEY(campaign_id, idx));
";

/// Applied in order; `user_version` counts those applied. Only ever appended to, and only with statements an older
/// binary keeps working through (new tables and indexes, new columns with a default), so it may open a newer file.
const MIGRATIONS: &[&str] = &[
    MOVED_TABLES,
    // `origin` names the row of an index database a ledger line was moved from, so a move cut short is not doubled.
    "ALTER TABLE ledger ADD COLUMN origin TEXT NOT NULL DEFAULT '';
     CREATE UNIQUE INDEX IF NOT EXISTS ledger_origin ON ledger(origin) WHERE origin<>'';
     CREATE TABLE IF NOT EXISTS meta(key TEXT PRIMARY KEY, value TEXT NOT NULL DEFAULT '');",
    // One row per finding `check` said, kept through its states, and one row per run.
    "CREATE TABLE IF NOT EXISTS check_findings(
       repo TEXT NOT NULL, id TEXT NOT NULL, kind TEXT NOT NULL, rule TEXT NOT NULL, path TEXT NOT NULL,
       name TEXT NOT NULL, other TEXT NOT NULL DEFAULT '', branch TEXT NOT NULL DEFAULT '', state TEXT NOT NULL,
       first_at INTEGER NOT NULL, last_at INTEGER NOT NULL, PRIMARY KEY(repo, id));
     CREATE TABLE IF NOT EXISTS check_runs(
       id INTEGER PRIMARY KEY AUTOINCREMENT, repo TEXT NOT NULL, base TEXT NOT NULL, head TEXT NOT NULL DEFAULT '',
       stage TEXT NOT NULL, branch TEXT NOT NULL DEFAULT '', files INTEGER NOT NULL, findings INTEGER NOT NULL,
       cpu_ms INTEGER NOT NULL, at INTEGER NOT NULL);",
    // The newest answer per test file, as the repo's runner gave it (`results`).
    "CREATE TABLE IF NOT EXISTS test_results(
       repo TEXT NOT NULL, test TEXT NOT NULL, status TEXT NOT NULL, why TEXT NOT NULL DEFAULT '',
       passed_at INTEGER, tests INTEGER, inputs TEXT NOT NULL DEFAULT '', cpu_s REAL,
       tree TEXT NOT NULL DEFAULT '', at INTEGER NOT NULL, PRIMARY KEY(repo, test));",
];

/// Where the facts of the workspace a manifest describes are kept: beside it, so they are backed up with it and stay
/// through any change to its repo list. From a linked worktree of the workspace, the main checkout's.
pub fn beside(manifest: &Path) -> Result<PathBuf> {
    let manifest = manifest
        .canonicalize()
        .with_context(|| format!("manifest {}", manifest.display()))?;
    let dir = manifest.parent().context("a manifest has a folder")?;
    let dir = crate::worktree::checkout(dir)
        .and_then(|(top, main)| Some(main.join(dir.strip_prefix(&top).ok()?)))
        .unwrap_or_else(|| dir.to_path_buf());
    Ok(dir.join(DIR).join(DB))
}

/// The facts that go with an index database named by hand, or with one that has no manifest.
pub(crate) fn beside_index(db: &Path) -> PathBuf {
    db.with_extension(DB)
}

pub(crate) fn open(path: &Path) -> Result<Connection> {
    if let Some(dir) = path.parent().filter(|d| !d.as_os_str().is_empty()) {
        std::fs::create_dir_all(dir).with_context(|| format!("make {}", dir.display()))?;
        if dir.file_name().is_some_and(|n| n == DIR) {
            let ignore = dir.join(".gitignore");
            if !ignore.exists() {
                std::fs::write(&ignore, "*\n")
                    .with_context(|| format!("write {}", ignore.display()))?;
            }
        }
    }
    let conn = Connection::open(path).with_context(|| format!("open {}", path.display()))?;
    conn.busy_timeout(LOCK_WAIT)?;
    crate::store::ensure_wal(&conn).context("set journal_mode WAL")?;
    // A fact is written once: keep it through a power cut, not only through a killed process.
    conn.execute_batch("PRAGMA synchronous=FULL;")?;
    migrate(&conn, MIGRATIONS).with_context(|| format!("migrate {}", path.display()))?;
    Ok(conn)
}

fn version(conn: &Connection) -> Result<usize> {
    Ok(conn.query_row("PRAGMA user_version", [], |r| r.get::<_, i64>(0))? as usize)
}

/// All missing steps in one transaction: a step that fails, or a process killed in it, leaves the file as it was.
fn migrate(conn: &Connection, steps: &[&str]) -> Result<()> {
    if version(conn)? >= steps.len() {
        return Ok(());
    }
    let tx = Transaction::new_unchecked(conn, TransactionBehavior::Immediate)?;
    // Another process may have done it while this one waited for the lock.
    let have = version(&tx)?;
    if have < steps.len() {
        for step in &steps[have..] {
            tx.execute_batch(step)?;
        }
        tx.execute_batch(&format!("PRAGMA user_version={};", steps.len()))?;
    }
    tx.commit()?;
    Ok(())
}

fn columns(conn: &Connection, table: &str) -> Result<Vec<String>> {
    let mut st = conn.prepare("SELECT name FROM pragma_table_info(?1)")?;
    let names = st.query_map([table], |r| r.get(0))?;
    Ok(names.collect::<rusqlite::Result<_>>()?)
}

/// Whether an index database holds a row that belongs in the facts.
pub(crate) fn held(index: &Connection) -> Result<bool> {
    for table in MOVED {
        if !columns(index, table)?.is_empty()
            && index.query_row(&format!("SELECT EXISTS(SELECT 1 FROM {table})"), [], |r| {
                r.get(0)
            })?
        {
            return Ok(true);
        }
    }
    Ok(false)
}

/// A row as one string, the same for the same table, columns and values.
fn digest(table: &str, names: &[String], values: &[Value]) -> String {
    let mut hasher = blake3::Hasher::new();
    let mut add = |tag: u8, bytes: &[u8]| {
        hasher.update(&[tag]);
        hasher.update(&(bytes.len() as u64).to_le_bytes());
        hasher.update(bytes);
    };
    add(b't', table.as_bytes());
    for (name, value) in names.iter().zip(values) {
        add(b'c', name.as_bytes());
        match value {
            Value::Null => add(b'n', &[]),
            Value::Integer(i) => add(b'i', &i.to_le_bytes()),
            Value::Real(f) => add(b'r', &f.to_le_bytes()),
            Value::Text(t) => add(b's', t.as_bytes()),
            Value::Blob(b) => add(b'b', b),
        }
    }
    hasher.finalize().to_hex().to_string()
}

/// The `meta` keys of the rows read from one index, as a range.
fn marks_of(origin: &str) -> (String, String) {
    (format!("row:{origin}\u{1}"), format!("row:{origin}\u{2}"))
}

/// The rows of one table, as the columns both databases have.
#[derive(Default)]
struct Found {
    names: Vec<String>,
    rows: Vec<Vec<Value>>,
}

/// The rows of `table` in `from` that `filter` picks. A ledger line's number is the old file's own: it moves as part
/// of `origin`, not as the number here.
fn found(
    from: &Connection,
    into: &Connection,
    table: &str,
    filter: &str,
    key: &[Value],
    origin: &str,
) -> Result<Found> {
    let theirs = columns(from, table)?;
    if theirs.is_empty() {
        return Ok(Found::default());
    }
    let ours = columns(into, table)?;
    let ledger = table == "ledger";
    let mut names: Vec<String> = theirs
        .into_iter()
        .filter(|c| ours.contains(c) && !(ledger && (c == "id" || c == "origin")))
        .collect();
    let shared = names.len();
    let mut select = names.join(",");
    if ledger {
        names.push("origin".into());
        select.push_str(",id,at");
    }
    let mut read = from.prepare(&format!("SELECT {select} FROM {table}{filter}"))?;
    let mut read = read.query(params_from_iter(key))?;
    let mut rows = Vec::new();
    while let Some(row) = read.next()? {
        let mut values: Vec<Value> = (0..shared)
            .map(|i| row.get(i))
            .collect::<rusqlite::Result<_>>()?;
        if ledger {
            let (id, at): (i64, i64) = (row.get(shared)?, row.get(shared + 1)?);
            values.push(Value::Text(format!("{origin}#{id}@{at}")));
        }
        rows.push(values);
    }
    Ok(Found { names, rows })
}

/// The insert for a row of `table`: the later copy of a key wins, and a ledger line is only ever added.
fn insert(table: &str, names: &[String]) -> String {
    let verb = if table == "ledger" {
        "IGNORE"
    } else {
        "REPLACE"
    };
    format!(
        "INSERT OR {verb} INTO {table}({}) VALUES({})",
        names.join(","),
        vec!["?"; names.len()].join(",")
    )
}

/// Whether what `digest` names is new from `origin`. It is marked, so the same content read again is not.
fn unread(into: &Connection, origin: &str, digest: &str) -> Result<bool> {
    let mark = marks_of(origin).0 + digest;
    Ok(into.execute("INSERT OR IGNORE INTO meta(key) VALUES(?1)", [mark])? == 1)
}

fn copy_rows(
    from: &Connection,
    into: &Connection,
    origin: &str,
    table: &str,
    filter: &str,
) -> Result<()> {
    let Found { names, rows } = found(from, into, table, filter, &[], origin)?;
    if rows.is_empty() {
        return Ok(());
    }
    let mut write = into.prepare(&insert(table, &names))?;
    for values in rows {
        if unread(into, origin, &digest(table, &names, &values))? {
            write.execute(params_from_iter(values))?;
        }
    }
    Ok(())
}

/// A campaign and its items are one thing: a plan made again under the same name replaces the whole of it, so no
/// item of an earlier plan stays to be applied.
fn copy_campaigns(from: &Connection, into: &Connection, origin: &str) -> Result<()> {
    let campaigns = found(from, into, "campaigns", "", &[], origin)?;
    if campaigns.rows.is_empty() {
        return Ok(());
    }
    let id = campaigns
        .names
        .iter()
        .position(|n| n == "id")
        .context("campaigns have no id column")?;
    let has_items = !columns(from, "campaign_items")?.is_empty();
    for campaign in campaigns.rows {
        let key = [campaign[id].clone()];
        let items = found(
            from,
            into,
            "campaign_items",
            " WHERE campaign_id=?1 ORDER BY idx",
            &key,
            origin,
        )?;
        let mut parts = digest("campaigns", &campaigns.names, &campaign);
        for item in &items.rows {
            parts.push_str(&digest("campaign_items", &items.names, item));
        }
        if !unread(
            into,
            origin,
            blake3::hash(parts.as_bytes()).to_hex().as_str(),
        )? {
            continue;
        }
        into.execute(
            &insert("campaigns", &campaigns.names),
            params_from_iter(campaign),
        )?;
        if has_items {
            into.execute(
                "DELETE FROM campaign_items WHERE campaign_id=?1",
                params_from_iter(&key),
            )?;
            for item in items.rows {
                into.execute(
                    &insert("campaign_items", &items.names),
                    params_from_iter(item),
                )?;
            }
        }
    }
    Ok(())
}

/// Copy every moved row of `from` into `into`, the later copy of a key winning. What is read is marked with where it
/// was read and what it held, and marked content is left alone: a row read again unchanged never undoes what
/// happened to its copy since.
fn copy(from: &Connection, into: &Connection, origin: &str) -> Result<()> {
    for table in MOVED {
        match table {
            "campaigns" => copy_campaigns(from, into, origin)?,
            // An item of a campaign in this file went with it; one without is a row like any other.
            "campaign_items" if !columns(from, "campaigns")?.is_empty() => copy_rows(
                from,
                into,
                origin,
                table,
                " WHERE campaign_id NOT IN (SELECT id FROM campaigns)",
            )?,
            _ => copy_rows(from, into, origin, table, "")?,
        }
    }
    Ok(())
}

/// Move the rows an older binary left in an index database. The caller holds that database's write lock, and calls
/// `forget` once its deletes are committed. The rows are committed here first and stay marked until then, so a kill
/// or a failed commit in between repeats the move without loss and without undoing what happened to a row since.
pub(crate) fn take(index: &Connection, facts: &Connection, origin: &Path) -> Result<()> {
    let tx = Transaction::new_unchecked(facts, TransactionBehavior::Immediate)?;
    copy(index, &tx, &origin.to_string_lossy())?;
    tx.commit()?;
    for table in MOVED {
        if !columns(index, table)?.is_empty() {
            index.execute(&format!("DELETE FROM {table}"), [])?;
        }
    }
    Ok(())
}

/// The index no longer holds what was moved out of it: what an older binary writes there next is new, whatever it
/// holds.
pub(crate) fn forget(facts: &Connection, origin: &Path) -> Result<()> {
    let (from, to) = marks_of(&origin.to_string_lossy());
    facts.execute("DELETE FROM meta WHERE key>=?1 AND key<?2", [from, to])?;
    Ok(())
}

/// A workspace's index used to be named after its repo list, so facts may sit in an index of an earlier list, and an
/// older binary still running may add to one. Copy in what is new there: `copy` leaves a row it has read before. Those
/// files are only read. One that cannot be read is named and tried again next time.
pub(crate) fn gather(facts: &Connection, index: &Path, repos: &HashSet<String>) -> Result<()> {
    let Some(dir) = index.parent() else {
        return Ok(());
    };
    let mut others: Vec<(std::time::SystemTime, PathBuf)> = Vec::new();
    for entry in std::fs::read_dir(dir).with_context(|| format!("read {}", dir.display()))? {
        let path = entry?.path();
        let name = path.file_name().map(|n| n.to_string_lossy().into_owned());
        let is_index = name.is_some_and(|n| {
            n.ends_with(".db") && !n.ends_with(".facts.db") && n != "references.db"
        });
        if is_index && path != index {
            others.push((std::fs::metadata(&path)?.modified()?, path));
        }
    }
    // Oldest first: of two copies of one key the newer file's stays.
    others.sort();
    for (_, path) in &others {
        let read = || -> Result<()> {
            let from = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
            from.busy_timeout(LOCK_WAIT)?;
            if held(&from)? && shares_a_repo(&from, repos)? {
                let tx = Transaction::new_unchecked(facts, TransactionBehavior::Immediate)?;
                copy(&from, &tx, &path.to_string_lossy())?;
                tx.commit()?;
            }
            Ok(())
        };
        if let Err(e) = read() {
            eprintln!("brickyard: facts of {} not read: {e:#}", path.display());
        }
    }
    Ok(())
}

fn shares_a_repo(index: &Connection, repos: &HashSet<String>) -> Result<bool> {
    if columns(index, "files")?.is_empty() {
        return Ok(false);
    }
    let mut st = index.prepare("SELECT DISTINCT repo FROM files")?;
    let mut rows = st.query([])?;
    while let Some(row) = rows.next()? {
        if repos.contains(crate::store::base_repo(&row.get::<_, String>(0)?)) {
            return Ok(true);
        }
    }
    Ok(false)
}

/// The copy a file backup can always read whole: the live file and its log are two files, read at two moments.
pub fn copy_path(facts: &Path) -> PathBuf {
    let mut name = facts.as_os_str().to_owned();
    name.push(".copy");
    PathBuf::from(name)
}

/// Write that copy, replacing the last one in one rename.
pub(crate) fn keep_copy(facts: &Connection, path: &Path) -> Result<()> {
    let out = copy_path(path);
    let mut next = out.as_os_str().to_owned();
    next.push(format!(".{}", std::process::id()));
    let next = PathBuf::from(next);
    match std::fs::remove_file(&next) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e.into()),
        _ => {}
    }
    facts.execute("VACUUM INTO ?1", [next.to_string_lossy()])?;
    std::fs::File::open(&next)?.sync_all()?;
    std::fs::rename(&next, &out)?;
    Ok(())
}

/// One line for `doctor`: where the facts are, their version, what they hold.
pub(crate) fn summary(conn: &Connection, path: &Path) -> Result<String> {
    let mut counts = Vec::new();
    for table in MOVED {
        let n: i64 = conn.query_row(&format!("SELECT count(*) FROM {table}"), [], |r| r.get(0))?;
        if n > 0 {
            counts.push(format!("{table} {n}"));
        }
    }
    let counts = if counts.is_empty() {
        "no rows yet".to_string()
    } else {
        counts.join(", ")
    };
    Ok(format!(
        "{} version {} ({counts})",
        path.display(),
        version(conn)?
    ))
}

#[cfg(test)]
mod tests;
