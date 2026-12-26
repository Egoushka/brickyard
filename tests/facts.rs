//! Facts that cannot be rebuilt stay through a new index format, an older binary and a change of the repo list.

use brickyard::campaign::{self, PlanMode};
use brickyard::store::Store;
use brickyard::triage;
use std::path::Path;
use std::process::Command;

const FAILED: &str = r#"{"failures": [{"name": "adds", "path": "lib.py", "message": "boom"}]}"#;
const COVERED: &str = "SF:lib.py\nDA:1,3\nDA:2,0\nend_of_record\n";

fn write(dir: &Path, rel: &str, text: &str) {
    let p = dir.join(rel);
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(p, text).unwrap();
}

fn count(conn: &rusqlite::Connection, table: &str) -> i64 {
    conn.query_row(&format!("SELECT count(*) FROM {table}"), [], |r| r.get(0))
        .unwrap()
}

/// What a binary from before the facts database writes: rows in the index's own tables.
fn old_rows(store: &Store) {
    store
        .conn
        .execute_batch(
            "INSERT INTO test_failures(id, name) VALUES('tf-1', 'adds');
             INSERT INTO coverage(path, line, hits) VALUES('lib.py', 1, 3);
             INSERT INTO ledger(kind, detail, at) VALUES('waiver', 'kept', 7);
             INSERT INTO ledger(kind, detail, at) VALUES('waiver', 'kept', 7);",
        )
        .unwrap();
}

#[test]
fn a_new_index_format_rebuilds_the_code_and_keeps_the_facts() {
    let dir = tempfile::tempdir().unwrap();
    write(
        dir.path(),
        "repo/lib.py",
        "def add(a, b):\n    return a + b\n",
    );
    let (root, db) = (dir.path().join("repo"), dir.path().join("s.db"));
    let mut store = Store::open(&root, Some(&db)).unwrap();
    store.refresh().unwrap();
    triage::import_test_failures(&store, None, FAILED).unwrap();
    triage::import_coverage(&store, None, COVERED).unwrap();
    // A format change is a schema number this binary does not know.
    store
        .conn
        .execute_batch("PRAGMA user_version=999;")
        .unwrap();
    drop(store);

    let mut store = Store::open(&root, Some(&db)).unwrap();
    assert_eq!(count(&store.conn, "parts"), 0, "the index was not rebuilt");
    store.refresh().unwrap();
    assert!(count(&store.conn, "parts") > 0);
    let facts = store.facts().unwrap();
    assert_eq!(count(facts, "test_failures"), 1);
    assert_eq!(count(facts, "coverage"), 2);
    assert_eq!(count(facts, "ledger"), 2);
}

#[test]
fn rows_an_older_binary_wrote_move_once() {
    let dir = tempfile::tempdir().unwrap();
    write(
        dir.path(),
        "repo/lib.py",
        "def add(a, b):\n    return a + b\n",
    );
    let (root, db) = (dir.path().join("repo"), dir.path().join("s.db"));
    let store = Store::open(&root, Some(&db)).unwrap();
    old_rows(&store);
    drop(store);

    for _ in 0..2 {
        let store = Store::open(&root, Some(&db)).unwrap();
        assert_eq!(count(&store.conn, "test_failures"), 0);
        assert_eq!(count(&store.conn, "ledger"), 0);
        let facts = store.facts().unwrap();
        assert_eq!(count(facts, "test_failures"), 1);
        assert_eq!(count(facts, "coverage"), 1);
        // Two alike lines are two events, not one.
        assert_eq!(count(facts, "ledger"), 2);
    }
}

#[test]
fn facts_in_an_index_of_an_older_format_are_saved_before_it_is_dropped() {
    let dir = tempfile::tempdir().unwrap();
    write(
        dir.path(),
        "repo/lib.py",
        "def add(a, b):\n    return a + b\n",
    );
    let (root, db) = (dir.path().join("repo"), dir.path().join("s.db"));
    let store = Store::open(&root, Some(&db)).unwrap();
    old_rows(&store);
    store.conn.execute_batch("PRAGMA user_version=1;").unwrap();
    drop(store);

    let store = Store::open(&root, Some(&db)).unwrap();
    let facts = store.facts().unwrap();
    assert_eq!(count(facts, "test_failures"), 1);
    assert_eq!(count(facts, "coverage"), 1);
    assert_eq!(count(facts, "ledger"), 2);
}

#[test]
fn a_closed_store_leaves_a_copy_a_backup_can_read() {
    let dir = tempfile::tempdir().unwrap();
    write(
        dir.path(),
        "repo/lib.py",
        "def add(a, b):\n    return a + b\n",
    );
    let (root, db) = (dir.path().join("repo"), dir.path().join("s.db"));
    let store = Store::open(&root, Some(&db)).unwrap();
    triage::import_test_failures(&store, None, FAILED).unwrap();
    let copy = brickyard::facts::copy_path(store.facts_path().unwrap());
    drop(store);
    let copy = rusqlite::Connection::open(copy).unwrap();
    assert_eq!(count(&copy, "test_failures"), 1);
}

#[test]
fn a_workspace_keeps_one_facts_file_through_a_change_of_its_repo_list() {
    let dir = tempfile::tempdir().unwrap();
    let ws = dir.path().join("ws");
    write(&ws, "a/lib.py", "def add(a, b):\n    return a + b\n");
    write(&ws, "b/lib.py", "def sub(a, b):\n    return a - b\n");
    write(dir.path(), "failed.json", FAILED);
    let row = |n: &str| {
        format!(
            "[[repo]]\nname = \"{n}\"\npath = \"{n}\"\nkind = \"personal\"\nstatus = \"active\"\n"
        )
    };
    write(&ws, "repos.toml", &row("a"));
    let run = |args: &[&str]| {
        let out = Command::new(env!("CARGO_BIN_EXE_brickyard"))
            .arg("--manifest")
            .arg(ws.join("repos.toml"))
            .args(args)
            .current_dir(&ws)
            .env("XDG_STATE_HOME", dir.path().join("state"))
            .output()
            .unwrap();
        assert!(out.status.success(), "{out:?}");
        String::from_utf8(out.stdout).unwrap()
    };
    let failed = dir.path().join("failed.json");
    run(&["tests", "import", failed.to_str().unwrap(), "--repo", "a"]);
    write(&ws, "repos.toml", &(row("a") + &row("b")));
    // The repo list changed, so the index is a new file. The ledger is still the workspace's.
    assert!(run(&["ledger"]).contains("tests-import"));
    assert!(ws.join(".brickyard/facts.db").is_file());
    assert_eq!(
        std::fs::read_to_string(ws.join(".brickyard/.gitignore")).unwrap(),
        "*\n"
    );
    assert!(run(&["doctor"]).contains("test_failures 1"));
}

/// From here on, writing the row `when` picks out of `table` fails.
fn fail_at(store: &Store, table: &str, when: &str) {
    store
        .facts()
        .unwrap()
        .execute_batch(&format!(
            "CREATE TRIGGER stop_{table} BEFORE INSERT ON {table} WHEN {when} BEGIN SELECT RAISE(ABORT, 'stop'); END"
        ))
        .unwrap();
}

#[test]
fn a_report_that_fails_part_way_leaves_nothing() {
    let dir = tempfile::tempdir().unwrap();
    write(
        dir.path(),
        "repo/lib.py",
        "def add(a, b):\n    return a + b\n",
    );
    let (root, db) = (dir.path().join("repo"), dir.path().join("s.db"));
    let mut store = Store::open(&root, Some(&db)).unwrap();
    store.refresh().unwrap();
    fail_at(&store, "coverage", "NEW.line = 2");
    fail_at(&store, "test_failures", "NEW.name = 'second'");
    fail_at(&store, "external_findings", "NEW.line = 2");

    assert!(triage::import_coverage(&store, None, COVERED).is_err());
    let two = r#"{"failures": [{"name": "first", "path": "lib.py"}, {"name": "second", "path": "lib.py"}]}"#;
    assert!(triage::import_test_failures(&store, None, two).is_err());
    let found = r#"[{"rule": "r", "path": "lib.py", "line": 1}, {"rule": "r", "path": "lib.py", "line": 2}]"#;
    assert!(triage::import_findings(&store, "agent-checks", None, found).is_err());

    let facts = store.facts().unwrap();
    for table in ["coverage", "test_failures", "external_findings", "ledger"] {
        assert_eq!(count(facts, table), 0, "{table}");
    }
}

#[test]
fn a_plan_that_cannot_be_saved_leaves_the_earlier_one() {
    let dir = tempfile::tempdir().unwrap();
    write(
        dir.path(),
        "repo/lib.py",
        "def add(a, b):\n    return a + b\n",
    );
    let (root, db) = (dir.path().join("repo"), dir.path().join("s.db"));
    let mut store = Store::open(&root, Some(&db)).unwrap();
    store.refresh().unwrap();
    let rename = |new: &str| {
        let mode = PlanMode::Rename {
            old: "add".into(),
            new: new.into(),
        };
        campaign::plan(&store, "x", None, mode, None)
    };
    rename("plus").unwrap();
    let before = count(store.facts().unwrap(), "campaign_items");
    assert!(before > 0);
    fail_at(&store, "campaign_items", "1");
    assert!(rename("sum").is_err());
    assert_eq!(count(store.facts().unwrap(), "campaign_items"), before);
}
