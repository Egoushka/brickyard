//! The vendored crate is the release it claims to be, and moves together with `wasmtime`.

use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};

fn read_toml(path: &Path) -> toml::Value {
    toml::from_str(&std::fs::read_to_string(path).unwrap()).unwrap()
}

fn files(dir: &Path, out: &mut Vec<PathBuf>) {
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            files(&path, out);
        } else {
            out.push(path);
        }
    }
}

fn vendored() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("vendor/wasmtime-c-api-impl")
}

#[test]
fn wasmtime_does_not_move_without_the_vendored_copy() {
    let lock = read_toml(&Path::new(env!("CARGO_MANIFEST_DIR")).join("Cargo.lock"));
    let locked = |name: &str| -> Vec<String> {
        lock["package"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|p| p["name"].as_str() == Some(name))
            .map(|p| p["version"].as_str().unwrap().to_string())
            .collect()
    };
    let recorded = read_toml(&vendored().join("UPSTREAM.toml"))["version"]
        .as_str()
        .unwrap()
        .to_string();
    let copied = read_toml(&vendored().join("Cargo.toml"))["package"]["version"]
        .as_str()
        .unwrap()
        .to_string();
    assert_eq!(copied, recorded, "UPSTREAM.toml does not describe the copy");
    let update = "follow vendor/wasmtime-c-api-impl/README.md to update the copy";
    assert_eq!(
        locked("wasmtime"),
        std::slice::from_ref(&recorded),
        "{update}"
    );
    assert_eq!(locked("wasmtime-c-api-impl"), [recorded], "{update}");
    let patched = lock["package"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["name"].as_str() == Some("wasmtime-c-api-impl"))
        .unwrap();
    assert!(
        patched.get("source").is_none(),
        "the build no longer uses the vendored copy"
    );
}

#[test]
fn the_vendored_files_are_the_released_ones() {
    let root = vendored();
    let mut found = vec![root.join("Cargo.toml")];
    files(&root.join("include"), &mut found);
    files(&root.join("src"), &mut found);
    let mut named: Vec<(String, PathBuf)> = found
        .into_iter()
        .map(|p| {
            (
                p.strip_prefix(&root)
                    .unwrap()
                    .to_str()
                    .unwrap()
                    .replace('\\', "/"),
                p,
            )
        })
        .collect();
    named.sort();
    let mut hash = Sha256::new();
    for (name, path) in named {
        let content = std::fs::read(path).unwrap();
        hash.update(format!("{name}\0{}\0", content.len()));
        hash.update(content);
    }
    let actual: String = hash.finalize().iter().map(|b| format!("{b:02x}")).collect();
    let recorded = read_toml(&root.join("UPSTREAM.toml"));
    assert_eq!(
        recorded["files_sha256"].as_str().unwrap(),
        actual,
        "a released file differs from UPSTREAM.toml"
    );
}

/// Someone else's code would drown ours in every answer. Git lists its files though `.gitignore` names them, so both
/// ways into the index are counted: the walk of a full refresh and the git listing of a lookup.
#[test]
fn the_index_of_this_repo_leaves_the_vendored_copy_out() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("index.db");
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let count = |like: &str| -> i64 {
        rusqlite::Connection::open(&db)
            .unwrap()
            .query_row(
                "SELECT count(*) FROM parts p JOIN files f ON f.id = p.file_id WHERE f.path LIKE ?1",
                [like],
                |r| r.get(0),
            )
            .unwrap()
    };
    let mut store = brickyard::store::Store::open(root, Some(&db)).unwrap();
    store.refresh().unwrap();
    assert!(count("src/%") > 0);
    assert_eq!(count("vendor/%"), 0, "by the walk");
    // One of our files looks changed, so the listing has work to do, which shows that it ran.
    let stamp = |set: &str| -> i64 {
        let db = rusqlite::Connection::open(&db).unwrap();
        db.execute_batch(set).unwrap();
        db.query_row(
            "SELECT mtime FROM files WHERE path = 'src/git.rs'",
            [],
            |r| r.get(0),
        )
        .unwrap()
    };
    assert_eq!(
        stamp("UPDATE files SET mtime = 0 WHERE path = 'src/git.rs'"),
        0
    );
    store.sync().unwrap();
    assert_ne!(stamp(""), 0);
    assert_eq!(count("vendor/%"), 0, "by the git listing");
}
