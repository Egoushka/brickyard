//! An edited proof row is not reused. Only calls older code has too, so this shows what that code did with one.

use brickyard::proof;
use brickyard::store::Store;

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

#[test]
fn an_edited_row_is_not_reused() {
    for edit in [
        "ok=1, exit_code=0",
        "command='true'",
        "evidence_hash=''",
        "tree_hash='0'",
    ] {
        let (_dir, store) = planted();
        proof::run(&store, "", "exit 3", false).unwrap();
        store
            .conn
            .execute(&format!("UPDATE proofs SET {edit}"), [])
            .unwrap();
        let again = proof::run(&store, "", "exit 3", false).unwrap();
        assert!(!again.cached && !again.ok, "{edit}");
        let after = proof::run(&store, "", "exit 3", false).unwrap();
        assert!(after.cached && !after.ok, "{edit}");
    }
}
