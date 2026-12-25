//! `find` by the words inside a part, and the table that holds them staying in step with the parts.

use brickyard::query::{self, FindOpts};
use brickyard::store::{Root, Store};
use std::path::{Path, PathBuf};

fn write(dir: &Path, rel: &str, text: &str) {
    let p = dir.join(rel);
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(p, text).unwrap();
}

fn found(s: &Store, q: &str, here: Option<&str>) -> Vec<String> {
    let opts = FindOpts {
        limit: Some(10),
        here: here.map(str::to_string),
        ..Default::default()
    };
    let hits = query::find(s, q, &opts).unwrap();
    hits.into_iter().map(|h| h.qname).collect()
}

fn root(name: &str, path: PathBuf) -> Root {
    Root {
        name: name.into(),
        path: path.canonicalize().unwrap(),
        skip: vec![],
        lazy: false,
    }
}

const PROBE: &str = "def probe(x):\n    return terminate_children(x)\n";

#[test]
fn a_part_is_found_by_other_forms_of_the_words_in_its_body() {
    let dir = tempfile::tempdir().unwrap();
    write(dir.path(), "a.py", PROBE);
    write(dir.path(), "b.py", "def other(x):\n    return x\n");
    let mut s = Store::open(dir.path(), Some(&dir.path().join(".by.db"))).unwrap();
    s.refresh().unwrap();
    assert_eq!(found(&s, "terminating a child", None), ["probe"]);
    // Part of a word still matches, next to a whole one too.
    assert_eq!(found(&s, "prob", None), ["probe"]);
    // An unrelated part that holds the short form whole does not hide the longer one.
    write(dir.path(), "c.py", "def prob(x):\n    return x\n");
    s.refresh().unwrap();
    assert_eq!(found(&s, "prob", None), ["prob", "probe"]);

    write(
        dir.path(),
        "a.py",
        "def probe(x):\n    return launch_rocket(x)\n",
    );
    s.refresh().unwrap();
    assert!(found(&s, "terminating", None).is_empty());
    assert_eq!(found(&s, "launching rockets", None), ["probe"]);

    std::fs::remove_file(dir.path().join("a.py")).unwrap();
    s.refresh().unwrap();
    assert!(found(&s, "launching rockets", None).is_empty());
}

#[test]
fn a_store_from_an_older_binary_is_searched_as_before_and_filled_by_the_next_refresh() {
    let dir = tempfile::tempdir().unwrap();
    write(dir.path(), "a.py", PROBE);
    let mut s = Store::open(dir.path(), Some(&dir.path().join(".by.db"))).unwrap();
    s.refresh().unwrap();
    s.conn
        .execute_batch(
            "DROP TRIGGER parts_words_added; DROP TRIGGER parts_words_removed;
             DROP TABLE parts_words; DROP TABLE parts_words_todo;",
        )
        .unwrap();
    assert_eq!(found(&s, "probe", None), ["probe"]);
    assert!(found(&s, "terminate", None).is_empty());
    s.refresh().unwrap();
    assert_eq!(found(&s, "terminate", None), ["probe"]);
}

#[test]
fn parts_an_older_binary_writes_are_picked_up_and_its_deletes_leave_nothing_behind() {
    let dir = tempfile::tempdir().unwrap();
    write(dir.path(), "a.py", PROBE);
    let mut s = Store::open(dir.path(), Some(&dir.path().join(".by.db"))).unwrap();
    s.refresh().unwrap();
    // What an older binary does to a changed file: it knows `parts` and nothing of `parts_words`.
    s.conn
        .execute_batch(
            "CREATE TEMP TABLE old AS SELECT * FROM parts; DELETE FROM parts;
             INSERT INTO parts SELECT * FROM old;",
        )
        .unwrap();
    let count = |t: &str| -> i64 {
        let sql = format!("SELECT count(*) FROM {t}");
        s.conn.query_row(&sql, [], |r| r.get(0)).unwrap()
    };
    assert_eq!((count("parts_words_todo"), count("parts")), (1, 1));
    let left = "SELECT count(*) FROM parts_words WHERE parts_words MATCH 'terminate'";
    let left: i64 = s.conn.query_row(left, [], |r| r.get(0)).unwrap();
    assert_eq!(left, 0);
    s.refresh().unwrap();
    assert_eq!(found(&s, "terminate", None), ["probe"]);
}

#[test]
fn the_callers_repo_and_working_code_rank_first() {
    let dir = tempfile::tempdir().unwrap();
    let body = |name: &str| format!("def {name}(x):\n    return terminate_children(x)\n");
    write(dir.path(), "one/a.py", &body("in_one"));
    write(dir.path(), "two/a.py", &body("in_two"));
    write(dir.path(), "two/tests/test_a.py", &body("in_two_tests"));
    let roots = vec![
        root("one", dir.path().join("one")),
        root("two", dir.path().join("two")),
    ];
    let mut s = Store::open_roots(roots, Some(&dir.path().join("by.db"))).unwrap();
    s.refresh().unwrap();
    let q = "terminate children";
    assert_eq!(found(&s, q, Some("one"))[0], "in_one");
    assert_eq!(found(&s, q, Some("two"))[0], "in_two");
    assert_eq!(found(&s, q, Some("two")).len(), 3);
    assert_eq!(found(&s, q, None)[2], "in_two_tests");
    assert_eq!(
        found(&s, "test terminate children", Some("two"))[0],
        "in_two_tests"
    );
}

#[test]
fn a_directory_names_its_repo_and_the_top_of_a_workspace_names_none() {
    let dir = tempfile::tempdir().unwrap();
    write(dir.path(), "bin/a.py", PROBE);
    write(dir.path(), "one/src/a.py", PROBE);
    write(dir.path(), "one/.claude/worktrees/x/a.py", PROBE);
    let mut tree = root("one@x", dir.path().join("one/.claude/worktrees/x"));
    tree.lazy = true;
    let roots = vec![
        root("top", dir.path().to_path_buf()),
        root("one", dir.path().join("one")),
        tree,
    ];
    let s = Store::open_roots(roots, Some(&dir.path().join("by.db"))).unwrap();
    let at = |rel: &str| s.repo_at(&dir.path().join(rel));
    assert_eq!(at("bin"), Some("top"));
    assert_eq!(at("one/src"), Some("one"));
    assert_eq!(at("one"), Some("one"));
    assert_eq!(at("one/.claude/worktrees/x"), Some("one"));
    assert_eq!(at("."), None);
    assert_eq!(s.repo_at(Path::new("/")), None);
}

#[test]
fn a_worktree_ranks_its_own_copy_up_and_a_symlinked_root_is_recognised() {
    let dir = tempfile::tempdir().unwrap();
    write(dir.path(), "real/one/a.py", PROBE);
    write(dir.path(), "real/one/.claude/worktrees/x/a.py", PROBE);
    write(dir.path(), "real/two/a.py", PROBE);
    std::os::unix::fs::symlink(dir.path().join("real"), dir.path().join("link")).unwrap();
    // Roots as a manifest reached through a symlink gives them: not canonical.
    let link = |name: &str, rel: &str| Root {
        name: name.into(),
        path: dir.path().join("link").join(rel),
        skip: vec![],
        lazy: false,
    };
    let roots = vec![
        link("one", "one"),
        link("one@x", "one/.claude/worktrees/x"),
        link("two", "two"),
    ];
    let mut s = Store::open_roots(roots, Some(&dir.path().join("by.db"))).unwrap();
    s.refresh().unwrap();
    let here = s.repo_at(&dir.path().join("real/one/.claude/worktrees/x"));
    assert_eq!(here, Some("one"));
    let opts = FindOpts {
        limit: Some(3),
        here: here.map(str::to_string),
        ..Default::default()
    };
    let hits = query::find(&s, "terminate children", &opts).unwrap();
    let repos: Vec<&str> = hits.iter().map(|h| h.repo.as_str()).collect();
    assert_eq!(repos[2], "two", "{repos:?}");
    assert!(repos.contains(&"one@x"), "{repos:?}");
}

#[test]
fn a_fill_that_cannot_get_the_lock_leaves_the_rest_queued_and_the_search_working() {
    let dir = tempfile::tempdir().unwrap();
    write(dir.path(), "a.py", PROBE);
    let db = dir.path().join(".by.db");
    let mut s = Store::open(dir.path(), Some(&db)).unwrap();
    s.refresh().unwrap();
    s.conn
        .execute_batch(
            "INSERT INTO parts_words_todo SELECT id FROM parts;
             DELETE FROM parts_words;
             CREATE TABLE parts_words_filling(x INTEGER);",
        )
        .unwrap();
    // Unfinished: the older table answers.
    assert_eq!(found(&s, "probe", None), ["probe"]);
    assert!(found(&s, "terminate", None).is_empty());

    let other = Store::open(dir.path(), Some(&db)).unwrap();
    other.conn.execute_batch("BEGIN IMMEDIATE").unwrap();
    s.conn
        .busy_timeout(std::time::Duration::from_millis(1))
        .unwrap();
    let roots = [(String::new(), dir.path().to_path_buf())];
    assert!(brickyard::words::fill(&s.conn, &roots).is_err());
    assert_eq!(found(&s, "probe", None), ["probe"]);
    other.conn.execute_batch("ROLLBACK").unwrap();

    s.refresh().unwrap();
    assert_eq!(found(&s, "terminate", None), ["probe"]);
}
