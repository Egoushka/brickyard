//! Lookups that answer before every file is checked. The files an answer names are compared with disk, a miss or a
//! moved file brings the index up to date first, and one background process nobody waits for checks the rest.

use crate::store::{Store, is_busy};
use anyhow::{Context, Result};
use std::ffi::OsString;
use std::fs::File;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// How to run this store's own refresh in another process. A store without one checks before it answers.
#[derive(Clone, Default)]
pub struct Background {
    /// The program to run it with; None for the one running now.
    pub program: Option<PathBuf>,
    /// The flags that chose what the store indexes.
    pub flags: Vec<OsString>,
    /// Whether `flags` alone chose it, so $BRICKYARD_MANIFEST must not reach the other process.
    pub flags_only: bool,
}

/// An answer, and what it leaned on in the index.
pub struct Answer {
    pub text: String,
    /// (repo, path) of the indexed files it names.
    pub used: Vec<(String, String)>,
    /// Something asked for was not found, or the index no longer fits a file it pointed into.
    pub missed: bool,
}

/// The answer, and a line to print after it when it may be behind the files on disk. `check` is false for a lookup
/// that asked for the index as it is.
pub fn answer(
    store: &mut Store,
    check: bool,
    build: impl Fn(&Store) -> Result<Answer>,
) -> Result<(String, Option<String>)> {
    if !check {
        return Ok((build(store)?.text, None));
    }
    if store.background.is_none() || !store.answers_first()? {
        store.sync()?;
        return Ok((build(store)?.text, None));
    }
    // One snapshot, so that a refresh that commits meanwhile cannot pass its rows off as what this answer read.
    let (first, stands) = {
        let _snapshot = store.snapshot()?;
        let first = build(store);
        let stands = match &first {
            Ok(a) => !a.missed && !store.moved(&a.used)?,
            Err(_) => false,
        };
        (first, stands)
    };
    if let Ok(a) = &first
        && stands
    {
        let note = (!a.used.is_empty()).then(|| behind(store));
        refresh_elsewhere(store, None);
        return Ok((first?.text, note));
    }
    match store.sync() {
        Ok(edited) => {
            let answer = build(store)?.text;
            refresh_elsewhere(store, edited);
            Ok((answer, None))
        }
        Err(e) if e.downcast_ref::<rusqlite::Error>().is_some_and(is_busy) => Ok((
            first?.text,
            Some("the index is being written by another process: this answer may be behind the files".into()),
        )),
        Err(e) => Err(e),
    }
}

/// How the line about an answer that may be behind begins.
pub const BEHIND: &str = "index checked";

/// "index checked 5m ago".
fn checked(store: &Store) -> String {
    let age = store.checked_ago().map_or_else(
        || "at an unknown time".to_string(),
        |age| {
            let s = age.as_secs();
            let (n, unit) = match s {
                0..60 => (s, "s"),
                60..3600 => (s / 60, "m"),
                3600..86400 => (s / 3600, "h"),
                _ => (s / 86400, "d"),
            };
            format!("{n}{unit} ago")
        },
    );
    format!("{BEHIND} {age}")
}

/// What may be missing from an answer whose names come from the index alone.
const MISSING: &str = "newer ones may be missing (`brickyard index`, MCP refresh, checks all)";

/// For an answer whose files were read as they are, changed or not.
pub(crate) fn may_miss(store: &Store) -> String {
    format!("{}: {MISSING}", checked(store))
}

fn behind(store: &Store) -> String {
    format!(
        "{}: the files named here are unchanged, {MISSING}",
        checked(store)
    )
}

/// A refresh an answer starts waits until the last one is this many times its own length old, so that on a small
/// tree and a large one alike the refreshes answers start take about a twentieth of one core at most. Nothing
/// cheaper than the walk a refresh begins with can tell that no file changed, so no answer asks first.
const REST: u32 = 19;

/// File times may come from a clock that lags the one a refresh notes its start by, by a tick of at most 10 ms.
const TICK: Duration = Duration::from_millis(10);

/// The variable that tells a refreshing process when it was asked for, in microseconds since 1970.
const ASKED: &str = "BRICKYARD_REFRESH_ASKED";

/// Whether the last full refresh is recent enough, for what it took, to leave the next one for later. A change this
/// answer read, `edited` being when it was made, ends the rest unless that refresh began after it: one that was
/// running while the file was written may have passed it already.
fn resting(store: &Store, edited: Option<SystemTime>) -> bool {
    store.last_refresh().is_some_and(|last| {
        last.ago < last.took.saturating_mul(REST)
            && edited.is_none_or(|at| last.began.is_some_and(|began| began > at + TICK))
    })
}

/// The file whose lock a refreshing process holds.
fn lock_file(store: &Store) -> Option<File> {
    File::create(store.beside("refreshing")?).ok()
}

/// Starts the refresh in another process, unless one is running or being started: the lock is taken here and handed
/// to the other process as its stdin, so it is never free in between, and the system releases it if that process is
/// killed. `edited` is when the newest change this answer read into the index was made: it leaves the rest of the
/// index behind, so the last refresh gets no rest unless it began later. A failure to start costs only freshness,
/// which the age in the note shows.
fn refresh_elsewhere(store: &Store, edited: Option<SystemTime>) {
    if resting(store, edited) {
        return;
    }
    let (Some(how), Some(db)) = (&store.background, store.file()) else {
        return;
    };
    let Some(program) = how.program.clone().or_else(|| std::env::current_exe().ok()) else {
        return;
    };
    let Some(held) = lock_file(store).filter(|f| f.try_lock().is_ok()) else {
        return;
    };
    let mut run = Command::new(program);
    run.args(&how.flags)
        .arg("--db")
        .arg(db)
        .args(["index", "--background"])
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    #[cfg(unix)]
    run.stdin(held);
    // Elsewhere a lock cannot be handed down: the other process takes it itself.
    #[cfg(not(unix))]
    {
        drop(held);
        run.stdin(Stdio::null());
    }
    if how.flags_only {
        run.env_remove("BRICKYARD_MANIFEST");
    }
    if let Ok(now) = SystemTime::now().duration_since(UNIX_EPOCH) {
        run.env(ASKED, now.as_micros().to_string());
    }
    // Its own group, so that ending the command that asked does not end it.
    #[cfg(unix)]
    std::os::unix::process::CommandExt::process_group(&mut run, 0);
    if let Ok(mut child) = run.spawn() {
        // A long-lived server must reap it.
        std::thread::spawn(move || child.wait());
    }
}

/// The lock file that the process which started this one left, locked, on stdin.
#[cfg(unix)]
fn handed_down(path: &std::path::Path) -> Option<File> {
    use std::os::{fd::AsFd, unix::fs::MetadataExt};
    // A copy the programs this process runs do not get.
    let given = File::from(std::io::stdin().as_fd().try_clone_to_owned().ok()?);
    let (is, wanted) = (given.metadata().ok()?, std::fs::metadata(path).ok()?);
    ((is.dev(), is.ino()) == (wanted.dev(), wanted.ino())).then_some(given)
}

#[cfg(not(unix))]
fn handed_down(_: &std::path::Path) -> Option<File> {
    None
}

/// What the other process does: refresh, unless one already is.
pub fn background(store: &mut Store) -> Result<()> {
    let held = store
        .beside("refreshing")
        .and_then(|path| handed_down(&path))
        .or_else(|| lock_file(store));
    // Taking again a lock that was handed down succeeds.
    let Some(_held) = held.filter(|f| f.try_lock().is_ok()) else {
        return Ok(());
    };
    store.refresh().context("background refresh")?;
    // Starting the process costs too, on a small tree more than the refresh: the rest is measured from the asking.
    let asked = std::env::var(ASKED).ok().and_then(|at| at.parse().ok());
    if let Some(asked) = asked.map(|at| UNIX_EPOCH + Duration::from_micros(at))
        && let Ok(whole) = asked.elapsed()
        && let Some(last) = store.last_refresh()
        && let Some(began) = last.began
    {
        store.refreshed(whole.max(last.took), began);
    }
    Ok(())
}

pub(crate) fn beside(db: &std::path::Path, what: &str) -> PathBuf {
    let mut name = db.as_os_str().to_owned();
    name.push(".");
    name.push(what);
    PathBuf::from(name)
}
