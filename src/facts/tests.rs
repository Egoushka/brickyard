use super::*;

fn count(conn: &Connection, sql: &str) -> i64 {
    conn.query_row(sql, [], |r| r.get(0)).unwrap()
}

fn index(path: &Path, repo: &str, failure: &str) -> Connection {
    let conn = Connection::open(path).unwrap();
    conn.execute_batch("CREATE TABLE files(repo TEXT)").unwrap();
    conn.execute_batch(MOVED_TABLES).unwrap();
    conn.execute("INSERT INTO files(repo) VALUES(?1)", [repo])
        .unwrap();
    conn.execute(
        "INSERT INTO test_failures(id, name) VALUES(?1, ?1)",
        [failure],
    )
    .unwrap();
    conn
}

#[test]
fn an_older_facts_file_migrates_forward_with_its_rows() {
    let conn = Connection::open_in_memory().unwrap();
    migrate(&conn, &MIGRATIONS[..1]).unwrap();
    conn.execute_batch("INSERT INTO ledger(kind, at) VALUES('waiver', 1)")
        .unwrap();
    migrate(&conn, MIGRATIONS).unwrap();
    assert_eq!(version(&conn).unwrap(), MIGRATIONS.len());
    assert_eq!(
        count(&conn, "SELECT count(*) FROM ledger WHERE origin=''"),
        1
    );
}

#[test]
fn a_migration_that_stops_leaves_the_file_as_it_was() {
    let conn = Connection::open_in_memory().unwrap();
    let broken = ["CREATE TABLE a(x)", "CREATE TABLE b(x); NOT SQL"];
    assert!(migrate(&conn, &broken).is_err());
    assert_eq!(version(&conn).unwrap(), 0);
    assert_eq!(count(&conn, "SELECT count(*) FROM sqlite_master"), 0);
}

#[test]
fn a_newer_facts_file_is_left_as_it_is() {
    let conn = Connection::open_in_memory().unwrap();
    migrate(&conn, MIGRATIONS).unwrap();
    conn.execute_batch("PRAGMA user_version=99").unwrap();
    migrate(&conn, MIGRATIONS).unwrap();
    assert_eq!(version(&conn).unwrap(), 99);
}

#[test]
fn no_migration_takes_anything_away() {
    for step in MIGRATIONS {
        let upper = step.to_ascii_uppercase();
        for word in ["DROP ", "DELETE ", "RENAME "] {
            assert!(!upper.contains(word), "{word}in {step}");
        }
    }
}

#[test]
fn a_move_cut_short_before_the_delete_is_repeated_without_doubles() {
    let dir = tempfile::tempdir().unwrap();
    let from = index(&dir.path().join("i.db"), "a", "tf-1");
    from.execute_batch("INSERT INTO ledger(kind, at) VALUES('waiver', 1)")
        .unwrap();
    let facts = open(&dir.path().join("f.db")).unwrap();
    copy(&from, &facts, "i.db").unwrap();
    take(&from, &facts, Path::new("i.db")).unwrap();
    assert_eq!(count(&facts, "SELECT count(*) FROM ledger"), 1);
    assert_eq!(count(&facts, "SELECT count(*) FROM test_failures"), 1);
    assert!(!held(&from).unwrap());
}

#[test]
fn facts_of_an_earlier_repo_list_are_gathered_once_for_each_row() {
    let dir = tempfile::tempdir().unwrap();
    let current = dir.path().join("ws-new.db");
    drop(index(&current, "a", "tf-current"));
    drop(index(&dir.path().join("ws-old.db"), "a@branch", "tf-old"));
    drop(index(
        &dir.path().join("ws-other.db"),
        "elsewhere",
        "tf-other",
    ));
    let facts = open(&dir.path().join("kept/facts.db")).unwrap();
    let repos = HashSet::from(["a".to_string()]);
    gather(&facts, &current, &repos).unwrap();
    let ids = "SELECT count(*) FROM test_failures WHERE id='tf-old'";
    assert_eq!(count(&facts, ids), 1);
    assert_eq!(count(&facts, "SELECT count(*) FROM test_failures"), 1);
    // The older index is only read, and a row read once is not taken again.
    facts.execute_batch("DELETE FROM test_failures").unwrap();
    gather(&facts, &current, &repos).unwrap();
    assert_eq!(count(&facts, "SELECT count(*) FROM test_failures"), 0);
}

#[test]
fn a_row_read_again_unchanged_does_not_undo_what_happened_to_it_since() {
    let dir = tempfile::tempdir().unwrap();
    let current = dir.path().join("ws-new.db");
    drop(index(&current, "a", "tf-current"));
    let old_path = dir.path().join("ws-old.db");
    let old = index(&old_path, "a", "tf-old");
    let facts = open(&dir.path().join("kept/facts.db")).unwrap();
    let repos = HashSet::from(["a".to_string()]);
    gather(&facts, &current, &repos).unwrap();
    facts
        .execute_batch("UPDATE test_failures SET reason='fixed' WHERE id='tf-old'")
        .unwrap();
    // An older binary still running adds a row to the old index.
    old.execute_batch("INSERT INTO test_failures(id, name) VALUES('tf-late', 'late')")
        .unwrap();
    gather(&facts, &current, &repos).unwrap();
    let fixed = "SELECT count(*) FROM test_failures WHERE id='tf-old' AND reason='fixed'";
    assert_eq!(count(&facts, fixed), 1);
    assert_eq!(count(&facts, "SELECT count(*) FROM test_failures"), 2);
    // That index opened as the current one again: the move keeps the fix too.
    take(&old, &facts, &old_path).unwrap();
    forget(&facts, &old_path).unwrap();
    assert_eq!(count(&facts, fixed), 1);
    assert_eq!(count(&old, "SELECT count(*) FROM test_failures"), 0);
    // Written there anew after the move, the same row is news.
    old.execute_batch("INSERT INTO test_failures(id, name) VALUES('tf-old', 'tf-old')")
        .unwrap();
    take(&old, &facts, &old_path).unwrap();
    assert_eq!(count(&facts, fixed), 0);
}

/// An index holding one campaign `x` with `items` items.
fn planned(path: &Path, items: i64) -> Connection {
    let conn = index(path, "a", "tf-1");
    conn.execute_batch("INSERT INTO campaigns(id, status, plan_json) VALUES('x', 'planned', '{}')")
        .unwrap();
    for idx in 0..items {
        conn.execute(
            "INSERT INTO campaign_items(campaign_id, idx, repo, path, at, op, new_name, detail, proof_required, tests, status)
             VALUES('x', ?1, 'a', 'lib.py', '', 'rename', 'n', '', 0, '', 'pending')",
            [idx],
        )
        .unwrap();
    }
    conn
}

#[test]
fn a_campaign_planned_again_leaves_no_item_of_the_earlier_plan() {
    let dir = tempfile::tempdir().unwrap();
    let current = dir.path().join("ws-new.db");
    drop(index(&current, "a", "tf-current"));
    drop(planned(&dir.path().join("ws-old.db"), 4));
    // Modified later, so read later.
    std::thread::sleep(std::time::Duration::from_millis(20));
    drop(planned(&dir.path().join("ws-later.db"), 2));
    let facts = open(&dir.path().join("kept/facts.db")).unwrap();
    let repos = HashSet::from(["a".to_string()]);
    gather(&facts, &current, &repos).unwrap();
    let items = "SELECT count(*) FROM campaign_items";
    assert_eq!(count(&facts, items), 2);
    // Read again unchanged, neither plan undoes what was applied since.
    facts
        .execute_batch("UPDATE campaign_items SET status='done' WHERE idx=0")
        .unwrap();
    gather(&facts, &current, &repos).unwrap();
    assert_eq!(count(&facts, items), 2);
    let done = "SELECT count(*) FROM campaign_items WHERE status='done'";
    assert_eq!(count(&facts, done), 1);
    // An index opened as the current one moves its plan the same way.
    let other = planned(&dir.path().join("ws-own.db"), 1);
    take(&other, &facts, &dir.path().join("ws-own.db")).unwrap();
    assert_eq!(count(&facts, items), 1);
}

#[test]
fn a_move_whose_delete_was_not_committed_does_not_undo_what_happened_since() {
    let dir = tempfile::tempdir().unwrap();
    let from = index(&dir.path().join("i.db"), "a", "tf-1");
    let facts = open(&dir.path().join("f.db")).unwrap();
    let cut = Transaction::new_unchecked(&from, TransactionBehavior::Immediate).unwrap();
    take(&cut, &facts, Path::new("i.db")).unwrap();
    cut.rollback().unwrap();
    assert!(held(&from).unwrap());
    facts
        .execute_batch("UPDATE test_failures SET reason='fixed'")
        .unwrap();
    take(&from, &facts, Path::new("i.db")).unwrap();
    let fixed = "SELECT count(*) FROM test_failures WHERE reason='fixed'";
    assert_eq!(count(&facts, fixed), 1);
}

#[test]
fn facts_of_a_worktree_of_the_workspace_are_the_main_checkouts() {
    let dir = tempfile::tempdir().unwrap();
    let main = dir.path().canonicalize().unwrap().join("ws");
    let tree = dir.path().canonicalize().unwrap().join("tree");
    let gitdir = main.join(".git/worktrees/tree");
    std::fs::create_dir_all(&gitdir).unwrap();
    std::fs::create_dir_all(&tree).unwrap();
    std::fs::write(tree.join(".git"), format!("gitdir: {}\n", gitdir.display())).unwrap();
    for at in [&main, &tree] {
        std::fs::write(at.join("repos.toml"), "").unwrap();
        assert_eq!(
            beside(&at.join("repos.toml")).unwrap(),
            main.join(".brickyard/facts.db")
        );
    }
}
