//! The proof key and its evidence: what reuses a result, what asks for a new run, and what an old store keeps.

use brickyard::proof;
use brickyard::store::Store;
use std::path::Path;

fn planted() -> (tempfile::TempDir, Store) {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("repo");
    std::fs::create_dir_all(&root).unwrap();
    std::fs::write(
        root.join("lib.rs"),
        "pub fn add(a: i32, b: i32) -> i32 {\n    a + b\n}\n",
    )
    .unwrap();
    let mut store = Store::open(&root, Some(&dir.path().join("s.db"))).unwrap();
    store.refresh().unwrap();
    (dir, store)
}

/// Counts its runs outside the tree, so counting does not change the tree.
fn counting(dir: &Path) -> String {
    format!("echo x >> {}", dir.join("runs").display())
}

fn runs(dir: &Path) -> usize {
    std::fs::read_to_string(dir.join("runs")).map_or(0, |s| s.lines().count())
}

#[test]
fn the_same_tree_and_command_reuse_the_result() {
    let (dir, store) = planted();
    let cmd = counting(dir.path());
    let first = proof::run(&store, "", &cmd, false).unwrap();
    let again = proof::run(&store, "", &cmd, false).unwrap();
    assert!(!first.cached && again.cached);
    assert_eq!(first.key, again.key);
    assert_eq!(runs(dir.path()), 1);
    assert!(!proof::run(&store, "", &cmd, true).unwrap().cached);
    assert_eq!(runs(dir.path()), 2);
}

#[test]
fn a_changed_tree_or_command_runs_again() {
    let (dir, store) = planted();
    let cmd = counting(dir.path());
    let base = proof::run(&store, "", &cmd, false).unwrap();

    let other = proof::run(&store, "", &format!("{cmd}; true"), false).unwrap();
    assert!(!other.cached && other.key != base.key);

    let notes = dir.path().join("repo/notes.txt");
    std::fs::write(&notes, "an unindexed input").unwrap();
    let tree = proof::run(&store, "", &cmd, false).unwrap();
    assert!(!tree.cached && tree.key != base.key);
    std::fs::remove_file(&notes).unwrap();
    assert!(proof::run(&store, "", &cmd, false).unwrap().cached);
}

/// Build output is an input too, and a change there must not stand in for a change in the source.
#[test]
fn a_change_in_an_ignored_directory_does_not_hide_a_source_change() {
    let (dir, store) = planted();
    let root = dir.path().join("repo");
    std::fs::write(root.join(".gitignore"), "target/\n").unwrap();
    std::fs::create_dir(root.join("target")).unwrap();
    std::fs::write(root.join("target/out"), "one").unwrap();
    // Old enough for every digest to be remembered.
    std::thread::sleep(std::time::Duration::from_millis(2100));
    let cmd = counting(dir.path());
    let base = proof::run(&store, "", &cmd, false).unwrap();
    assert!(proof::run(&store, "", &cmd, false).unwrap().cached);

    std::fs::write(root.join("target/out"), "two").unwrap();
    let built = proof::run(&store, "", &cmd, false).unwrap();
    assert!(!built.cached && built.key != base.key);

    std::fs::write(root.join("target/out"), "three").unwrap();
    std::fs::write(root.join("lib.rs"), "pub fn add() {}\n").unwrap();
    let both = proof::run(&store, "", &cmd, false).unwrap();
    assert!(!both.cached && both.key != built.key);

    // The build output is back to what was proven; the source is not.
    std::fs::write(root.join("target/out"), "two").unwrap();
    let source = proof::run(&store, "", &cmd, false).unwrap();
    assert!(!source.cached && source.key != built.key);
    assert_eq!(runs(dir.path()), 4);
}

#[test]
fn an_edited_row_is_not_accepted() {
    for edit in [
        "ok=1, exit_code=0",
        "command='true'",
        "evidence_hash=''",
        "tree_hash='0'",
    ] {
        let (_dir, store) = planted();
        let failed = proof::run(&store, "", "exit 3", false).unwrap();
        store
            .conn
            .execute(&format!("UPDATE proofs SET {edit}"), [])
            .unwrap();
        let refused = proof::recorded(&store, &failed.key)
            .unwrap_err()
            .to_string();
        assert!(refused.contains("evidence hash"), "{edit}: {refused}");
    }
}

/// Digests are remembered, so an edit that keeps size and mtime must still be seen.
#[cfg(unix)]
#[test]
fn a_remembered_digest_does_not_hide_an_edit() {
    let (dir, store) = planted();
    let file = dir.path().join("repo/lib.rs");
    let link = dir.path().join("repo/link");
    std::os::unix::fs::symlink("a", &link).unwrap();
    // Old enough to be remembered.
    std::thread::sleep(std::time::Duration::from_millis(2100));
    let before = proof::tree_hash(&store, "").unwrap();
    let kept: i64 = store
        .conn
        .query_row("SELECT count(*) FROM proof_files", [], |r| r.get(0))
        .unwrap();
    assert_eq!(kept, 1);
    assert_eq!(proof::tree_hash(&store, "").unwrap(), before);

    let mtime = std::fs::metadata(&file).unwrap().modified().unwrap();
    let text = std::fs::read_to_string(&file).unwrap();
    std::fs::write(&file, text.replace("a + b", "a - b")).unwrap();
    std::fs::File::options()
        .write(true)
        .open(&file)
        .unwrap()
        .set_modified(mtime)
        .unwrap();
    let edited = proof::tree_hash(&store, "").unwrap();
    assert_ne!(edited, before);

    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o755)).unwrap();
    let executable = proof::tree_hash(&store, "").unwrap();
    assert_ne!(executable, edited);

    std::fs::remove_file(&link).unwrap();
    std::os::unix::fs::symlink("b", &link).unwrap();
    assert_ne!(proof::tree_hash(&store, "").unwrap(), executable);

    std::fs::remove_file(&file).unwrap();
    proof::tree_hash(&store, "").unwrap();
    let kept: i64 = store
        .conn
        .query_row("SELECT count(*) FROM proof_files", [], |r| r.get(0))
        .unwrap();
    assert_eq!(kept, 0);
}

#[test]
fn an_older_store_opens_with_its_data() {
    let (dir, store) = planted();
    let db = dir.path().join("s.db");
    // Back to the tables as they were before remembered digests, at the same schema version.
    store
        .conn
        .execute_batch(
            "DROP TABLE proof_files;
             ALTER TABLE proofs DROP COLUMN tree_hash;
             ALTER TABLE proofs DROP COLUMN evidence_hash;
             INSERT INTO proofs(proof_key, repo, command, ok, exit_code, output, ms, at)
               VALUES('aaaaaaaaaaaaaaaaaaaaaaaa','','cargo test',1,0,'',12.5,7),
                     ('bbbbbbbbbbbbbbbbbbbbbbbb','','cargo test',0,1,'',12.5,7);
             INSERT INTO bugs(id, title) VALUES('bug-1','kept');
             INSERT INTO codex_waivers(finding_id, rule_id, reason) VALUES('f','r','kept');",
        )
        .unwrap();
    let parts: i64 = store
        .conn
        .query_row("SELECT count(*) FROM parts", [], |r| r.get(0))
        .unwrap();
    drop(store);

    for _ in 0..2 {
        let store = Store::open(&dir.path().join("repo"), Some(&db)).unwrap();
        let count = |sql: &str| {
            store
                .conn
                .query_row(sql, [], |r| r.get::<_, i64>(0))
                .unwrap()
        };
        assert_eq!(count("SELECT count(*) FROM parts"), parts);
        // Bugs and waivers moved out of the index into the facts database.
        let fact = |sql: &str| {
            store
                .facts()
                .unwrap()
                .query_row(sql, [], |r| r.get::<_, i64>(0))
                .unwrap()
        };
        assert_eq!(fact("SELECT count(*) FROM bugs WHERE title='kept'"), 1);
        assert_eq!(fact("SELECT count(*) FROM codex_waivers"), 1);
        assert_eq!(count("SELECT count(*) FROM bugs"), 0);
        assert_eq!(
            proof::recorded(&store, &"a".repeat(24)).unwrap(),
            Some((true, "cargo test".into()))
        );
        assert_eq!(
            proof::recorded(&store, &"b".repeat(24)).unwrap(),
            Some((false, "cargo test".into()))
        );
    }
    let store = Store::open(&dir.path().join("repo"), Some(&db)).unwrap();
    assert!(!proof::run(&store, "", "true", false).unwrap().cached);
    assert!(proof::run(&store, "", "true", false).unwrap().cached);
}
