//! Lookups answer from the index, check the files they name, and leave the rest to a process nobody waits for.

use brickyard::fresh::BEHIND;
use std::path::Path;
use std::process::Command;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

fn write(path: &Path, text: &str) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, text).unwrap();
}

fn run(dir: &Path, args: &[&str]) -> String {
    let o = Command::new(env!("CARGO_BIN_EXE_brickyard"))
        .arg("--root")
        .arg(dir.join("code"))
        .arg("--db")
        .arg(dir.join("index.db"))
        .args(args)
        .output()
        .unwrap();
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    String::from_utf8(o.stdout).unwrap()
}

/// An indexed checkout: without git, only a full walk can tell what is new.
fn indexed() -> tempfile::TempDir {
    let d = tempfile::tempdir().unwrap();
    write(
        &d.path().join("code/a.py"),
        "def first_thing():\n    return 1\n",
    );
    let git = Command::new("git")
        .arg("-C")
        .arg(d.path().join("code"))
        .args(["init", "-q"])
        .status()
        .unwrap();
    assert!(git.success());
    run(d.path(), &["index"]);
    long_ago(d.path());
    d
}

/// As if the last refresh were long past, so that the next answer starts one.
fn long_ago(dir: &Path) {
    let _ = std::fs::remove_file(dir.join("index.db.refreshed"));
}

/// While this is held no other process starts, so what an answer saw is what its own process read.
fn no_other_process(dir: &Path) -> std::fs::File {
    let held = std::fs::File::create(dir.join("index.db.refreshing")).unwrap();
    held.lock().unwrap();
    held
}

/// Waits for the other process: `--no-refresh` reads the index and nothing else.
fn indexed_soon(dir: &Path, name: &str) {
    let until = Instant::now() + Duration::from_secs(60);
    while !run(dir, &["--no-refresh", "show", name]).contains("def ") {
        assert!(Instant::now() < until, "{name} never reached the index");
        std::thread::sleep(Duration::from_millis(50));
    }
}

#[test]
fn an_answer_whose_files_stand_comes_at_once_says_so_and_the_index_catches_up() {
    let d = indexed();
    write(
        &d.path().join("code/b.py"),
        "def second_thing():\n    return 2\n",
    );
    for args in [
        &["find", "first thing"][..],
        &["show", "first_thing"],
        &["callers", "first_thing"],
    ] {
        let out = run(d.path(), args);
        assert!(out.contains("first_thing"), "{out}");
        assert!(out.lines().any(|l| l.starts_with(BEHIND)), "{args:?} {out}");
    }
    indexed_soon(d.path(), "second_thing");
}

#[test]
fn a_named_file_that_changed_and_a_miss_are_read_before_the_answer() {
    let d = indexed();
    let _held = no_other_process(d.path());
    write(
        &d.path().join("code/a.py"),
        "# moved down\n\ndef first_thing():\n    return 100\n",
    );
    let out = run(d.path(), &["show", "first_thing"]);
    assert!(out.contains("a.py:3-4") && out.contains("100"), "{out}");
    assert!(!out.contains(BEHIND), "{out}");

    write(
        &d.path().join("code/c.py"),
        "def third_thing():\n    return 3\n",
    );
    let out = run(d.path(), &["show", "third_thing"]);
    assert!(out.contains("return 3"), "{out}");
    assert!(!out.contains(BEHIND), "{out}");
}

/// JSON has no room to say it may be behind.
#[test]
fn an_answer_that_names_only_a_module_says_how_old_it_is() {
    let d = indexed();
    write(&d.path().join("code/orphan.py"), "Y = 2\n");
    run(d.path(), &["index"]);
    let out = run(d.path(), &["callers", "orphan"]);
    assert!(out.starts_with("no other line calls"), "{out}");
    assert!(out.lines().any(|l| l.starts_with(BEHIND)), "{out}");
}

#[test]
fn json_is_checked_first() {
    let d = indexed();
    let _held = no_other_process(d.path());
    write(
        &d.path().join("code/b.py"),
        "def first_thing_again():\n    return 2\n",
    );
    let out = run(d.path(), &["find", "first thing", "--json"]);
    assert!(out.contains("first_thing_again"), "{out}");
}

#[test]
fn one_process_refreshes_at_a_time() {
    let d = indexed();
    write(
        &d.path().join("code/b.py"),
        "def second_thing():\n    return 2\n",
    );
    let held = no_other_process(d.path());
    run(d.path(), &["index", "--background"]);
    let out = run(d.path(), &["--no-refresh", "show", "second_thing"]);
    assert!(!out.contains("def "), "{out}");
    drop(held);
    run(d.path(), &["index", "--background"]);
    indexed_soon(d.path(), "second_thing");
}

/// Stands in for the refreshing process: notes its id and stays, holding whatever it was started with.
#[cfg(unix)]
mod started {
    use super::*;
    use brickyard::fresh::{self, Answer, Background};
    use brickyard::store::{Store, resolve_roots};
    use std::sync::Barrier;

    fn store(dir: &Path) -> Store {
        let roots = resolve_roots(&[dir.join("code")], None).unwrap();
        let mut store = Store::open_roots(roots, Some(&dir.join("index.db"))).unwrap();
        store.background = Some(Background {
            program: Some("sh".into()),
            flags: vec![dir.join("refresher.sh").into()],
            flags_only: false,
        });
        store
    }

    /// An answer that names `a.py`, which is what starts or leaves alone the other process.
    fn ask(store: &mut Store) {
        fresh::answer(store, true, |_| {
            Ok(Answer {
                text: String::new(),
                used: vec![(String::new(), "a.py".into())],
                missed: false,
            })
        })
        .unwrap();
    }

    struct Refreshers(tempfile::TempDir);

    impl Refreshers {
        fn new() -> Self {
            let d = indexed();
            let ids = d.path().join("started");
            write(
                &d.path().join("refresher.sh"),
                &format!("echo $$ >> '{}'\nexec sleep 30\n", ids.display()),
            );
            Refreshers(d)
        }

        fn ids(&self) -> Vec<String> {
            std::fs::read_to_string(self.0.path().join("started"))
                .unwrap_or_default()
                .lines()
                .map(str::to_string)
                .collect()
        }

        /// Every process started so far has had time to say so.
        fn count(&self) -> usize {
            std::thread::sleep(Duration::from_millis(500));
            self.ids().len()
        }

        fn end(&self, id: &str) {
            let _ = Command::new("kill").args(["-9", id]).status();
        }
    }

    impl Drop for Refreshers {
        fn drop(&mut self) {
            for id in self.ids() {
                self.end(&id);
            }
        }
    }

    fn now() -> u128 {
        let since = SystemTime::now().duration_since(UNIX_EPOCH).unwrap();
        since.as_micros()
    }

    /// As a refresh that took a minute, began at `began` and has just ended would leave it.
    fn note_refresh(dir: &Path, began: u128) {
        std::fs::write(dir.join("index.db.refreshed"), format!("60000000 {began}")).unwrap();
    }

    fn edit(dir: &Path) {
        write(
            &dir.join("code/a.py"),
            "def first_thing():\n    return 100\n",
        );
    }

    /// Longer than the tick a file's time may lag by.
    fn pause() {
        std::thread::sleep(Duration::from_millis(100));
    }

    #[test]
    fn a_change_from_before_the_last_refresh_began_is_left_to_its_rest() {
        let r = Refreshers::new();
        let dir = r.0.path();
        edit(dir);
        pause();
        note_refresh(dir, now());
        ask(&mut store(dir));
        assert_eq!(r.count(), 0, "{:?}", r.ids());
    }

    #[test]
    fn a_change_made_while_a_refresh_ran_starts_another() {
        for change in [edit, |dir: &Path| {
            std::fs::remove_file(dir.join("code/a.py")).unwrap()
        }] {
            let r = Refreshers::new();
            let dir = r.0.path();
            let began = now();
            pause();
            change(dir);
            // It ended after the change, and may have passed the file before it.
            pause();
            note_refresh(dir, began);
            ask(&mut store(dir));
            assert_eq!(r.count(), 1, "{:?}", r.ids());
        }
    }

    #[test]
    fn many_answers_at_once_after_an_edit_start_one_refresh() {
        let r = Refreshers::new();
        let dir = r.0.path();
        let stamp = dir.join("index.db.refreshed");
        // The real refresh, late enough that every answer has read the edit and its rest outlasts them.
        write(
            &dir.join("refresher.sh"),
            &format!(
                "echo $$ >> '{}'\nsleep 1\nexec '{}' --root '{}' \"$@\"\n",
                dir.join("started").display(),
                env!("CARGO_BIN_EXE_brickyard"),
                dir.join("code").display(),
            ),
        );
        edit(dir);
        pause();
        let ready = Barrier::new(30);
        std::thread::scope(|s| {
            for _ in 0..30 {
                s.spawn(|| {
                    let mut store = store(dir);
                    ready.wait();
                    ask(&mut store);
                });
            }
        });
        let until = Instant::now() + Duration::from_secs(60);
        while !stamp.exists() {
            assert!(Instant::now() < until, "the refresh never ended");
            std::thread::sleep(Duration::from_millis(20));
        }
        for _ in 0..3 {
            ask(&mut store(dir));
        }
        assert_eq!(r.count(), 1, "{:?}", r.ids());
        // The time from the asking counts, not only the refresh's own.
        let noted = std::fs::read_to_string(&stamp).unwrap();
        let took: u64 = noted.split(' ').next().unwrap().parse().unwrap();
        assert!(took >= 1_000_000, "{noted}");
        // It has ended: there is nothing left to kill.
        std::fs::remove_file(dir.join("started")).unwrap();
    }

    #[test]
    fn many_answers_at_once_start_one_refresh_and_a_killed_one_frees_the_next() {
        let r = Refreshers::new();
        let dir = r.0.path();
        let ready = Barrier::new(30);
        std::thread::scope(|s| {
            for _ in 0..30 {
                s.spawn(|| {
                    let mut store = store(dir);
                    ready.wait();
                    for _ in 0..3 {
                        ask(&mut store);
                    }
                });
            }
        });
        assert_eq!(r.count(), 1, "{:?}", r.ids());

        r.end(&r.ids()[0]);
        let mut store = store(dir);
        let until = Instant::now() + Duration::from_secs(60);
        while r.ids().len() < 2 {
            assert!(Instant::now() < until, "nothing started after the kill");
            std::thread::sleep(Duration::from_millis(50));
            ask(&mut store);
        }
        assert_eq!(r.count(), 2, "{:?}", r.ids());
    }

    #[test]
    fn a_finished_refresh_rests_unless_an_answer_read_a_changed_file() {
        let r = Refreshers::new();
        let dir = r.0.path();
        // A refresh that took a minute has just ended.
        note_refresh(dir, now());
        let mut store = store(dir);
        ask(&mut store);
        assert_eq!(r.count(), 0);
        let out = run(dir, &["show", "first_thing"]);
        assert!(
            out.lines()
                .any(|l| l.starts_with(&format!("{BEHIND} ")) && l.contains("ago")),
            "{out}"
        );

        write(
            &dir.join("code/a.py"),
            "def first_thing():\n    return 100\n",
        );
        ask(&mut store);
        assert_eq!(r.count(), 1);
    }
}
