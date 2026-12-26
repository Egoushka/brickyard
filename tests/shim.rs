//! A test never writes a file that it then executes: it asks `common::program` for one.

#![cfg(unix)]

mod common;

use std::path::Path;
use std::process::Command;

#[test]
fn a_program_a_test_asks_for_runs_its_body_with_its_arguments() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("say");
    common::program(&path, "printf '%s|' \"$@\"\n");
    let o = Command::new(&path).args(["a b", "c"]).output().unwrap();
    assert!(o.status.success(), "{o:?}");
    assert_eq!(String::from_utf8_lossy(&o.stdout), "a b|c|");
}

#[test]
fn no_test_marks_a_file_it_wrote_as_executable() {
    let tests = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests");
    let mut found = Vec::new();
    for entry in std::fs::read_dir(tests).unwrap() {
        let path = entry.unwrap().path();
        let name = path.file_name().unwrap().to_string_lossy().into_owned();
        // proof.rs changes a mode to change a tree hash and runs nothing.
        if !name.ends_with(".rs") || name == "shim.rs" || name == "proof.rs" {
            continue;
        }
        let text = std::fs::read_to_string(&path).unwrap();
        for (i, line) in text.lines().enumerate() {
            if line.contains("from_mode(0o755)") {
                found.push(format!("{name}:{}", i + 1));
            }
        }
    }
    assert!(found.is_empty(), "use common::program: {found:?}");
}
